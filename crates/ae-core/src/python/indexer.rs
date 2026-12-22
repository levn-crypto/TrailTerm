//! Incremental Tier 2 Python workspace indexer and static relation resolver.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;

use ae_domain::identity::{
    edge_key, edge_version, file_version, node_identity, node_version, snapshot_id,
};
use ae_domain::sha256::sha256_prefixed;
use ae_domain::error::{DomainError, ErrorCode};

use super::parser::{CalleeKind, ParsedFile, ParsedImport, PythonParser};
use super::{
    ByteRange, IndexDiagnostic, IndexStats, IndexedEdge, IndexedNode, IndexedWorkspace,
    PythonIndexOptions, SourceRef, UnresolvedRelation,
};
use crate::storage::{CapturedFile, PublishRequest};

const IGNORED_DIRS: &[&str] = &[
    ".git",
    "__pycache__",
    ".pytest_cache",
    "target",
    "node_modules",
    ".venv",
    "venv",
    ".mypy_cache",
    ".ruff_cache",
    ".tox",
    "dist",
    "build",
    ".aeditor",
];

struct CachedFile {
    content_hash: String,
    module_name: String,
    parsed: ParsedFile,
}

struct CachedUnit {
    file: CapturedFile,
    unit: FileUnit,
    nodes: Vec<IndexedNode>,
}

struct IndexedBaseline {
    root: PathBuf,
    options: PythonIndexOptions,
    source_root: String,
    snapshot: String,
    files: BTreeMap<String, CachedUnit>,
}

/// Changes derived against an exact indexed parent. Storage checks the parent and epoch again.
pub struct PreparedIndexDelta {
    pub(crate) request: PublishRequest,
    pub(crate) affected_paths: BTreeSet<String>,
    pub reused_files: usize,
    pub parsed_files: usize,
    syntax_errors: Vec<IndexDiagnostic>,
    parent_snapshot: String,
    replacements: BTreeMap<String, CachedUnit>,
}

impl PreparedIndexDelta {
    pub fn snapshot_id(&self) -> &str {
        &self.request.snapshot_id
    }

    pub fn syntax_errors(&self) -> &[IndexDiagnostic] {
        &self.syntax_errors
    }
}

/// Stateful native Python indexer that reuses a single Tree-sitter parser and per-file parse cache.
pub struct PythonIndexer {
    parser: PythonParser,
    cache: HashMap<String, CachedFile>,
    baseline: Option<IndexedBaseline>,
}

impl PythonIndexer {
    pub fn new() -> Result<Self, DomainError> {
        Ok(Self {
            parser: PythonParser::new()?,
            cache: HashMap::new(),
            baseline: None,
        })
    }

    /// Clears the in-memory parse cache (forces a cold full parse on the next call).
    pub fn clear_cache(&mut self) {
        self.cache.clear();
        self.baseline = None;
    }

    /// Indexes all Python files under `workspace_root`, reusing cached parses for unchanged files.
    pub fn index_workspace(
        &mut self,
        workspace_root: &Path,
        options: &PythonIndexOptions,
    ) -> Result<IndexedWorkspace, DomainError> {
        self.baseline = None;
        let t_discover = Instant::now();
        let mut rel_paths = Vec::new();
        discover_py_files(workspace_root, workspace_root, &options.skip_paths, &mut rel_paths)?;
        rel_paths.sort();
        let discover_ms = u64::try_from(t_discover.elapsed().as_millis()).unwrap_or(u64::MAX);

        let effective_source_root = resolve_source_root(workspace_root, &options.source_root);
        let live_set: HashSet<&str> = rel_paths.iter().map(String::as_str).collect();
        self.cache.retain(|k, _| live_set.contains(k.as_str()));

        let t_parse = Instant::now();
        let empty_sig_hash = sha256_prefixed(b"");
        let mut files_out = Vec::with_capacity(rel_paths.len());
        let mut nodes_out: Vec<IndexedNode> = Vec::with_capacity(rel_paths.len() * 6);
        let mut units: Vec<FileUnit> = Vec::with_capacity(rel_paths.len());
        let mut parsed_files = 0usize;
        let mut cached_files = 0usize;

        for rel in &rel_paths {
            let full_path = workspace_root.join(rel);
            let bytes = fs::read(&full_path).map_err(|err| {
                DomainError::new(
                    ErrorCode::StorageError,
                    format!("failed to read '{}': {err}", full_path.display()),
                )
            })?;
            let content_hash = sha256_prefixed(&bytes);
            let module_name = compute_module_name(rel, &effective_source_root);
            let parsed = match self.cache.get(rel) {
                Some(c) if c.content_hash == content_hash && c.module_name == module_name => {
                    cached_files += 1;
                    c.parsed.clone()
                }
                _ => {
                    parsed_files += 1;
                    let p = self.parser.parse(rel, &module_name, &bytes)?;
                    self.cache.insert(
                        rel.clone(),
                        CachedFile {
                            content_hash: content_hash.clone(),
                            module_name: module_name.clone(),
                            parsed: p.clone(),
                        },
                    );
                    p
                }
            };
            let fver = file_version(&options.workspace_id, rel, &content_hash);
            let unit = build_file_unit(
                options,
                &empty_sig_hash,
                rel,
                &fver,
                &content_hash,
                &bytes,
                Arc::new(parsed),
                &mut nodes_out,
            );
            files_out.push(CapturedFile {
                relative_path: rel.clone(),
                file_version_id: fver,
                content_hash,
                bytes,
                generation: None,
            });
            units.push(unit);
        }
        let parse_ms = u64::try_from(t_parse.elapsed().as_millis()).unwrap_or(u64::MAX);

        let t_resolve = Instant::now();
        let references: Vec<_> = nodes_out.iter().collect();
        let (edges_out, unresolved_out, diagnostics_out) =
            resolve_relations(&units, &references, None);
        let resolve_ms = u64::try_from(t_resolve.elapsed().as_millis()).unwrap_or(u64::MAX);

        let capture = units.into_iter().zip(&files_out).map(|(mut unit, file)| {
            let start = unit.file_node_idx;
            let end = start + unit.decl_node_indices.len() + 1;
            unit.file_node_idx = 0;
            for index in &mut unit.decl_node_indices { *index -= start; }
            (file.relative_path.clone(), CachedUnit { file: file.clone(), unit, nodes: nodes_out[start..end].to_vec() })
        }).collect();
        let indexed = finalize_workspace(
            options,
            files_out,
            nodes_out,
            edges_out,
            unresolved_out,
            diagnostics_out,
            IndexStats {
                total_files: rel_paths.len(),
                parsed_files,
                cached_files,
                total_nodes: 0,
                total_edges: 0,
                unresolved_count: 0,
                diagnostic_count: 0,
                discover_ms,
                parse_ms,
                resolve_ms,
            },
        )?;
        if !indexed.has_syntax_errors() {
            self.baseline = Some(IndexedBaseline {
                root: workspace_root.to_owned(),
                options: options.clone(),
                source_root: effective_source_root,
                snapshot: indexed.snapshot_id.clone(),
                files: capture,
            });
        }
        Ok(indexed)
    }

    /// Reindex an authoritative set of saved paths without mutating the warm baseline.
    /// Call [`Self::commit_delta`] only after `StorageDb::publish_index_delta` succeeds so
    /// syntax errors or failed DB publishes never desync or discard the warm baseline.
    pub fn index_dirty(
        &mut self,
        root: &Path,
        options: &PythonIndexOptions,
        epoch: i64,
        parent: &str,
        paths: &[&str],
    ) -> Result<Option<PreparedIndexDelta>, DomainError> {
        let Some(baseline) = self.baseline.as_ref() else { return Ok(None) };
        if baseline.root != root || &baseline.options != options || baseline.snapshot != parent
            || baseline.source_root != resolve_source_root(root, &options.source_root)
            || paths.iter().any(|path| !baseline.files.contains_key(*path))
        {
            return Ok(None);
        }

        let mut replacements: BTreeMap<String, CachedUnit> = BTreeMap::new();
        let mut changed = BTreeSet::new();
        let mut changed_modules = HashSet::new();
        let empty_sig_hash = sha256_prefixed(b"");
        for rel in paths.iter().copied().collect::<BTreeSet<_>>() {
            // A replaced link, deleted file or changed directory requires rediscovery.
            let mut full_path = root.to_owned();
            for part in Path::new(rel).components() {
                full_path.push(part);
                let Ok(kind) = fs::symlink_metadata(&full_path) else { return Ok(None) };
                if kind.file_type().is_symlink() { return Ok(None) }
                #[cfg(windows)]
                {
                    use std::os::windows::fs::MetadataExt;
                    if kind.file_attributes() & 0x400 != 0 { return Ok(None) }
                }
            }
            if !full_path.is_file() { return Ok(None) }
            let bytes = fs::read(&full_path).map_err(|e| {
                DomainError::new(ErrorCode::StorageError, format!("failed to read '{rel}': {e}"))
            })?;
            let content_hash = sha256_prefixed(&bytes);
            let entry = &baseline.files[rel];
            if content_hash == entry.file.content_hash { continue; }

            let module = entry.unit.module_name.clone();
            let parsed = Arc::new(self.parser.parse(rel, &module, &bytes)?);
            let file_version_id = file_version(&options.workspace_id, rel, &content_hash);
            let mut nodes = Vec::new();
            let unit = build_file_unit(options, &empty_sig_hash, rel, &file_version_id,
                &content_hash, &bytes, parsed, &mut nodes);
            let file = CapturedFile { relative_path: rel.into(), file_version_id, content_hash, bytes, generation: None };
            replacements.insert(rel.to_owned(), CachedUnit { file, unit, nodes });
            changed.insert(rel.to_owned());
            changed_modules.insert(module);
        }

        let affected_paths = baseline.files.iter().filter(|(path, orig)| {
            let entry = replacements.get(path.as_str()).unwrap_or(orig);
            changed.contains(path.as_str()) || imports_changed_module(&entry.unit, &changed_modules)
        }).map(|(path, _)| path.clone()).collect::<BTreeSet<_>>();

        let mut needed_modules: HashSet<String> = HashSet::new();
        for rel in &affected_paths {
            let entry = replacements.get(rel.as_str()).unwrap_or(&baseline.files[rel]);
            collect_imported_modules(&entry.unit, &mut needed_modules);
        }

        let mut versions: Vec<&str> = Vec::with_capacity(baseline.files.len() * 4);
        let mut manifest = String::with_capacity(baseline.files.len() * 160);
        let mut subset_nodes: Vec<&IndexedNode> = Vec::new();
        let mut subset_units: Vec<FileUnit> = Vec::new();
        use std::fmt::Write;
        for (path, orig) in &baseline.files {
            let entry = replacements.get(path.as_str()).unwrap_or(orig);
            for n in &entry.nodes {
                versions.push(n.version_id.as_str());
            }
            if !manifest.is_empty() { manifest.push('\n'); }
            let file = &entry.file;
            write!(manifest, "{} {} {}", file.relative_path, file.file_version_id, file.content_hash)
                .expect("writing to String cannot fail");
            if affected_paths.contains(path) || needed_modules.contains(&entry.unit.module_name) {
                let offset = subset_nodes.len();
                subset_nodes.extend(&entry.nodes);
                let mut unit = entry.unit.clone();
                unit.file_node_idx += offset;
                for index in &mut unit.decl_node_indices { *index += offset; }
                subset_units.push(unit);
            }
        }
        let next_snapshot = snapshot_id(&options.workspace_id, &versions);
        let (edges, _, diagnostics) = resolve_relations(&subset_units, &subset_nodes, Some(&affected_paths));
        let syntax_errors = diagnostics.into_iter().filter(|d| d.code == "syntax_error").collect::<Vec<_>>();
        let indexed = IndexedWorkspace {
            schema_version: 1,
            workspace_id: options.workspace_id.clone(),
            snapshot_id: next_snapshot,
            files: replacements.values().map(|entry| entry.file.clone()).collect(),
            nodes: replacements.values().flat_map(|entry| entry.nodes.iter().cloned()).collect(),
            edges,
            unresolved: vec![],
            diagnostics: vec![],
            stats: IndexStats::default(),
        };
        let mut request = indexed.to_publish_request(Some(epoch), Some(parent.to_owned()), vec![], vec![]);
        request.source_manifest_hash = sha256_prefixed(manifest.as_bytes());
        let reused_files = baseline.files.len() - changed.len();
        Ok(Some(PreparedIndexDelta {
            request,
            affected_paths,
            reused_files,
            parsed_files: changed.len(),
            syntax_errors,
            parent_snapshot: parent.to_owned(),
            replacements,
        }))
    }

    /// Commits a published delta into the warm baseline and per-file parse cache.
    /// Must only be called after `StorageDb::publish_index_delta` succeeds.
    pub fn commit_delta(&mut self, delta: PreparedIndexDelta) {
        if !delta.syntax_errors.is_empty() {
            return;
        }
        let Some(baseline) = self.baseline.as_mut() else { return };
        if baseline.snapshot != delta.parent_snapshot {
            return;
        }
        for (path, unit) in delta.replacements {
            self.cache.insert(
                path.clone(),
                CachedFile {
                    content_hash: unit.file.content_hash.clone(),
                    module_name: unit.unit.module_name.clone(),
                    parsed: (*unit.unit.parsed).clone(),
                },
            );
            baseline.files.insert(path, unit);
        }
        baseline.snapshot = delta.request.snapshot_id;
    }
}

#[derive(Clone)]
struct FileUnit {
    relative_path: String,
    module_name: String,
    file_version_id: String,
    content_hash: String,
    file_node_idx: usize,
    decl_node_indices: Vec<usize>,
    top_level_symbols: Arc<HashMap<String, usize>>,
    nested_by_owner: Arc<HashMap<usize, HashMap<String, usize>>>,
    parsed: Arc<ParsedFile>,
}

#[allow(clippy::too_many_arguments)]
fn build_file_unit(
    options: &PythonIndexOptions,
    empty_sig_hash: &str,
    rel: &str,
    file_ver: &str,
    file_hash: &str,
    bytes: &[u8],
    parsed: Arc<ParsedFile>,
    nodes_out: &mut Vec<IndexedNode>,
) -> FileUnit {
    let file_id = node_identity(
        &options.lineage,
        "python",
        "File",
        &parsed.module_name,
        rel,
        empty_sig_hash,
    );
    let file_node_ver = node_version(&file_id, &options.workspace_id, file_hash);
    let file_node_idx = nodes_out.len();
    nodes_out.push(IndexedNode {
        identity_id: file_id,
        version_id: file_node_ver,
        kind: "File".to_string(),
        qualified_name: rel.to_string(),
        roles: Vec::new(),
        signature_hash: empty_sig_hash.to_string(),
        content_hash: file_hash.to_string(),
        source: SourceRef {
            relative_path: rel.to_string(),
            file_version_id: file_ver.to_string(),
            content_hash: file_hash.to_string(),
            byte_range: ByteRange { start: 0, end: bytes.len() },
        },
    });

    let mut decl_node_indices = Vec::with_capacity(parsed.decls.len());
    let mut top_level_symbols = HashMap::new();
    let mut nested_by_owner: HashMap<usize, HashMap<String, usize>> = HashMap::new();

    for (decl_idx, decl) in parsed.decls.iter().enumerate() {
        let sig_hash = sha256_prefixed(decl.canonical_signature.as_bytes());
        let decl_content_hash = sha256_prefixed(&bytes[decl.start..decl.end]);
        let id = node_identity(
            &options.lineage,
            "python",
            decl.kind,
            &parsed.module_name,
            &decl.decl_key,
            &sig_hash,
        );
        let ver = node_version(&id, &options.workspace_id, &decl_content_hash);
        let qname = if parsed.module_name.is_empty() {
            decl.qualified_suffix.clone()
        } else {
            format!("{}.{}", parsed.module_name, decl.qualified_suffix)
        };
        let roles = if decl.is_test {
            vec!["test".to_string()]
        } else {
            Vec::new()
        };
        let node_idx = nodes_out.len();
        nodes_out.push(IndexedNode {
            identity_id: id,
            version_id: ver,
            kind: decl.kind.to_string(),
            qualified_name: qname,
            roles,
            signature_hash: sig_hash,
            content_hash: decl_content_hash,
            source: SourceRef {
                relative_path: rel.to_string(),
                file_version_id: file_ver.to_string(),
                content_hash: file_hash.to_string(),
                byte_range: ByteRange { start: decl.start, end: decl.end },
            },
        });
        decl_node_indices.push(node_idx);
        match decl.owner_decl_idx {
            None => {
                top_level_symbols.insert(decl.name.clone(), decl_idx);
            }
            Some(owner_idx) => {
                nested_by_owner
                    .entry(owner_idx)
                    .or_default()
                    .insert(decl.name.clone(), decl_idx);
            }
        }
    }

    FileUnit {
        relative_path: rel.to_string(),
        module_name: parsed.module_name.clone(),
        file_version_id: file_ver.to_string(),
        content_hash: file_hash.to_string(),
        file_node_idx,
        decl_node_indices,
        top_level_symbols: Arc::new(top_level_symbols),
        nested_by_owner: Arc::new(nested_by_owner),
        parsed,
    }
}

pub(crate) struct PendingEdge {
    relation_type: &'static str,
    source_node_idx: usize,
    target_node_idx: usize,
    evidence: Vec<SourceRef>,
}

fn resolve_relations(
    units: &[FileUnit],
    nodes: &[&IndexedNode],
    affected_paths: Option<&BTreeSet<String>>,
) -> (Vec<IndexedEdge>, Vec<UnresolvedRelation>, Vec<IndexDiagnostic>) {
    let mut module_map: HashMap<&str, usize> = HashMap::with_capacity(units.len());
    for (idx, u) in units.iter().enumerate() {
        if !u.module_name.is_empty() {
            module_map.insert(u.module_name.as_str(), idx);
        }
    }

    let mut edge_map: BTreeMap<String, PendingEdge> = BTreeMap::new();
    let mut unresolved = Vec::new();
    let mut diagnostics = Vec::new();

    for (unit_idx, unit) in units.iter().enumerate() {
        if affected_paths.is_some_and(|paths| !paths.contains(&unit.relative_path)) { continue; }
        for err in &unit.parsed.syntax_errors {
            diagnostics.push(IndexDiagnostic {
                code: "syntax_error".to_string(),
                message: err.message.clone(),
                source_identity: None,
                target_identity: None,
                source: make_ref(unit, err.start, err.end),
            });
        }

        // Map local symbol name -> (target_unit_idx, target_decl_idx)
        let mut sym_scope: HashMap<String, (usize, usize)> = unit
            .top_level_symbols
            .iter()
            .map(|(k, &d)| (k.clone(), (unit_idx, d)))
            .collect();
        // Map module alias -> target_unit_idx
        let mut mod_aliases: HashMap<String, usize> = HashMap::new();

        for imp in &unit.parsed.imports {
            match imp {
                ParsedImport::Module { module, alias, start, end } => {
                    if let Some(&target_idx) = module_map.get(module.as_str()) {
                        add_edge(
                            &mut edge_map,
                            nodes,
                            "IMPORTS",
                            unit.file_node_idx,
                            units[target_idx].file_node_idx,
                            make_ref(unit, *start, *end),
                        );
                        let bind_name = alias.as_deref().unwrap_or(module.as_str());
                        mod_aliases.insert(bind_name.to_string(), target_idx);
                    }
                }
                ParsedImport::From { relative_dots, module, members, start, end } => {
                    let Some(resolved_mod) =
                        resolve_from_module(unit, *relative_dots, module.as_deref())
                    else {
                        continue;
                    };
                    if let Some(&target_idx) = module_map.get(resolved_mod.as_str()) {
                        add_edge(
                            &mut edge_map,
                            nodes,
                            "IMPORTS",
                            unit.file_node_idx,
                            units[target_idx].file_node_idx,
                            make_ref(unit, *start, *end),
                        );
                        for (orig, alias) in members {
                            let bind = alias.as_deref().unwrap_or(orig.as_str()).to_string();
                            if let Some(&decl_idx) = units[target_idx].top_level_symbols.get(orig) {
                                sym_scope.insert(bind, (target_idx, decl_idx));
                            } else {
                                let sub_mod = format!("{resolved_mod}.{orig}");
                                if let Some(&sub_idx) = module_map.get(sub_mod.as_str()) {
                                    add_edge(
                                        &mut edge_map,
                                        nodes,
                                        "IMPORTS",
                                        unit.file_node_idx,
                                        units[sub_idx].file_node_idx,
                                        make_ref(unit, *start, *end),
                                    );
                                    mod_aliases.insert(bind, sub_idx);
                                }
                            }
                        }
                    } else if *relative_dots > 0 && module.is_none() {
                        // `from . import sibling_mod`
                        for (orig, alias) in members {
                            let sub_mod = if resolved_mod.is_empty() {
                                orig.clone()
                            } else {
                                format!("{resolved_mod}.{orig}")
                            };
                            if let Some(&sub_idx) = module_map.get(sub_mod.as_str()) {
                                add_edge(
                                    &mut edge_map,
                                    nodes,
                                    "IMPORTS",
                                    unit.file_node_idx,
                                    units[sub_idx].file_node_idx,
                                    make_ref(unit, *start, *end),
                                );
                                let bind = alias.as_deref().unwrap_or(orig.as_str()).to_string();
                                mod_aliases.insert(bind, sub_idx);
                            }
                        }
                    }
                }
            }
        }

        resolve_calls_and_refs(
            unit_idx,
            units,
            nodes,
            &sym_scope,
            &mod_aliases,
            &mut edge_map,
            &mut unresolved,
            &mut diagnostics,
        );
    }

    let edges = finalize_edges(edge_map, nodes);
    (edges, unresolved, diagnostics)
}

#[allow(clippy::too_many_arguments)]
fn resolve_calls_and_refs(
    unit_idx: usize,
    units: &[FileUnit],
    nodes: &[&IndexedNode],
    sym_scope: &HashMap<String, (usize, usize)>,
    mod_aliases: &HashMap<String, usize>,
    edge_map: &mut BTreeMap<String, PendingEdge>,
    unresolved: &mut Vec<UnresolvedRelation>,
    diagnostics: &mut Vec<IndexDiagnostic>,
) {
    let unit = &units[unit_idx];
    for call in &unit.parsed.calls {
        let owner_decl = &unit.parsed.decls[call.owner_decl_idx];
        let owner_node_idx = unit.decl_node_indices[call.owner_decl_idx];
        let site = make_ref(unit, call.start, call.end);

        match &call.callee {
            CalleeKind::Dynamic => {
                unresolved.push(UnresolvedRelation {
                    source_identity: nodes[owner_node_idx].identity_id.clone(),
                    relation_type: "CALLS".to_string(),
                    reason: "dynamic".to_string(),
                    source: site,
                });
            }
            CalleeKind::Direct(name) => {
                if owner_decl.params.iter().any(|p| p == name) {
                    unresolved.push(UnresolvedRelation {
                        source_identity: nodes[owner_node_idx].identity_id.clone(),
                        relation_type: "CALLS".to_string(),
                        reason: "dynamic".to_string(),
                        source: site,
                    });
                    continue;
                }
                let target = unit
                    .nested_by_owner
                    .get(&call.owner_decl_idx)
                    .and_then(|m| m.get(name))
                    .map(|&d| (unit_idx, d))
                    .or_else(|| sym_scope.get(name).copied());

                if let Some((t_unit_idx, t_decl_idx)) = target {
                    emit_resolved_call(
                        owner_decl.is_test,
                        owner_node_idx,
                        units,
                        t_unit_idx,
                        t_decl_idx,
                        call.arg_count,
                        call.has_star_or_kw,
                        false,
                        site,
                        nodes,
                        edge_map,
                        diagnostics,
                    );
                } else if !is_python_builtin(name) {
                    unresolved.push(UnresolvedRelation {
                        source_identity: nodes[owner_node_idx].identity_id.clone(),
                        relation_type: "CALLS".to_string(),
                        reason: "unbound".to_string(),
                        source: site,
                    });
                }
            }
            CalleeKind::Attribute { object, attr } => {
                if object == "self"
                    && let Some(class_idx) = owner_decl.owner_decl_idx
                    && unit.parsed.decls[class_idx].kind == "Class"
                    && let Some(&m_idx) = unit
                        .nested_by_owner
                        .get(&class_idx)
                        .and_then(|m| m.get(attr))
                {
                    emit_resolved_call(
                        owner_decl.is_test,
                        owner_node_idx,
                        units,
                        unit_idx,
                        m_idx,
                        call.arg_count,
                        call.has_star_or_kw,
                        true,
                        site,
                        nodes,
                        edge_map,
                        diagnostics,
                    );
                } else if let Some(&t_unit_idx) = mod_aliases.get(object)
                    && let Some(&t_decl_idx) = units[t_unit_idx].top_level_symbols.get(attr)
                {
                    emit_resolved_call(
                        owner_decl.is_test,
                        owner_node_idx,
                        units,
                        t_unit_idx,
                        t_decl_idx,
                        call.arg_count,
                        call.has_star_or_kw,
                        false,
                        site,
                        nodes,
                        edge_map,
                        diagnostics,
                    );
                }
            }
            CalleeKind::OtherAttribute => {}
        }
    }

    for r in &unit.parsed.refs {
        let owner_decl = &unit.parsed.decls[r.owner_decl_idx];
        if owner_decl.params.iter().any(|p| p == &r.name) {
            continue;
        }
        let target = unit
            .nested_by_owner
            .get(&r.owner_decl_idx)
            .and_then(|m| m.get(&r.name))
            .map(|&d| (unit_idx, d))
            .or_else(|| sym_scope.get(&r.name).copied());
        if let Some((t_unit_idx, t_decl_idx)) = target
            && units[t_unit_idx].parsed.decls[t_decl_idx].kind == "Function"
        {
            let owner_node_idx = unit.decl_node_indices[r.owner_decl_idx];
            let target_node_idx = units[t_unit_idx].decl_node_indices[t_decl_idx];
            add_edge(
                edge_map,
                nodes,
                "REFERENCES",
                owner_node_idx,
                target_node_idx,
                make_ref(unit, r.start, r.end),
            );
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn emit_resolved_call(
    owner_is_test: bool,
    owner_node_idx: usize,
    units: &[FileUnit],
    t_unit_idx: usize,
    t_decl_idx: usize,
    arg_count: usize,
    has_star_or_kw: bool,
    bound_self: bool,
    site: SourceRef,
    nodes: &[&IndexedNode],
    edge_map: &mut BTreeMap<String, PendingEdge>,
    diagnostics: &mut Vec<IndexDiagnostic>,
) {
    let target_decl = &units[t_unit_idx].parsed.decls[t_decl_idx];
    if target_decl.kind != "Function" {
        return;
    }
    let target_node_idx = units[t_unit_idx].decl_node_indices[t_decl_idx];
    if !has_star_or_kw {
        let self_offset = usize::from(
            bound_self
                && target_decl
                    .params
                    .first()
                    .is_some_and(|p| p == "self" || p == "cls"),
        );
        let min_needed = target_decl.arity.min.saturating_sub(self_offset);
        let max_allowed = target_decl.arity.max.map(|m| m.saturating_sub(self_offset));
        let too_few = arg_count < min_needed;
        let too_many = max_allowed.is_some_and(|m| arg_count > m);
        if too_few || too_many {
            diagnostics.push(IndexDiagnostic {
                code: "argument_count_mismatch".to_string(),
                message: format!(
                    "call passes {arg_count} argument(s) to '{}'",
                    nodes[target_node_idx].qualified_name
                ),
                source_identity: Some(nodes[owner_node_idx].identity_id.clone()),
                target_identity: Some(nodes[target_node_idx].identity_id.clone()),
                source: site,
            });
            return;
        }
    }
    add_edge(edge_map, nodes, "CALLS", owner_node_idx, target_node_idx, site.clone());
    if owner_is_test {
        add_edge(edge_map, nodes, "TESTS", owner_node_idx, target_node_idx, site);
    }
}

pub(crate) fn add_edge(
    edge_map: &mut BTreeMap<String, PendingEdge>,
    nodes: &[&IndexedNode],
    relation_type: &'static str,
    source_node_idx: usize,
    target_node_idx: usize,
    site: SourceRef,
) {
    let key = edge_key(
        relation_type,
        &nodes[source_node_idx].identity_id,
        &nodes[target_node_idx].identity_id,
    );
    edge_map
        .entry(key)
        .or_insert_with(|| PendingEdge {
            relation_type,
            source_node_idx,
            target_node_idx,
            evidence: Vec::new(),
        })
        .evidence
        .push(site);
}

pub(crate) fn finalize_edges(
    edge_map: BTreeMap<String, PendingEdge>,
    nodes: &[&IndexedNode],
) -> Vec<IndexedEdge> {
    let mut out = Vec::with_capacity(edge_map.len());
    for (key, mut pending) in edge_map {
        pending.evidence.sort_by(|a, b| {
            (&a.relative_path, a.byte_range.start, a.byte_range.end)
                .cmp(&(&b.relative_path, b.byte_range.start, b.byte_range.end))
        });
        pending.evidence.dedup();
        let src = &nodes[pending.source_node_idx];
        let dst = &nodes[pending.target_node_idx];
        let serialized_sites: Vec<String> = pending
            .evidence
            .iter()
            .map(SourceRef::to_canonical_json)
            .collect();
        let site_refs: Vec<&str> = serialized_sites.iter().map(String::as_str).collect();
        let ever = edge_version(
            &key,
            &src.version_id,
            &dst.version_id,
            "observed_static",
            &site_refs,
        );
        out.push(IndexedEdge {
            edge_key: key,
            edge_version_id: ever,
            relation_type: pending.relation_type.to_string(),
            source_identity: src.identity_id.clone(),
            target_identity: dst.identity_id.clone(),
            source_version: src.version_id.clone(),
            target_version: dst.version_id.clone(),
            assertion: "observed_static".to_string(),
            evidence: pending.evidence,
        });
    }
    out
}

pub(crate) fn finalize_workspace(
    options: &PythonIndexOptions,
    files: Vec<CapturedFile>,
    mut nodes: Vec<IndexedNode>,
    mut edges: Vec<IndexedEdge>,
    mut unresolved: Vec<UnresolvedRelation>,
    mut diagnostics: Vec<IndexDiagnostic>,
    mut stats: IndexStats,
) -> Result<IndexedWorkspace, DomainError> {
    // Deterministic file + source-order version list matches Phase 0 snapshot_id compatibility
    // while remaining 100% invariant between full and incremental runs.
    let ordered_versions: Vec<&str> = nodes.iter().map(|n| n.version_id.as_str()).collect();
    let snap_id = snapshot_id(&options.workspace_id, &ordered_versions);

    nodes.sort_by(|a, b| (&a.identity_id, &a.version_id).cmp(&(&b.identity_id, &b.version_id)));
    edges.sort_by(|a, b| (&a.edge_key, &a.edge_version_id).cmp(&(&b.edge_key, &b.edge_version_id)));
    unresolved.sort_by(|a, b| {
        (
            &a.source.relative_path,
            a.source.byte_range.start,
            a.source.byte_range.end,
            &a.source_identity,
            &a.relation_type,
            &a.reason,
        )
            .cmp(&(
                &b.source.relative_path,
                b.source.byte_range.start,
                b.source.byte_range.end,
                &b.source_identity,
                &b.relation_type,
                &b.reason,
            ))
    });
    diagnostics.sort_by(|a, b| {
        (
            &a.source.relative_path,
            a.source.byte_range.start,
            a.source.byte_range.end,
            &a.code,
        )
            .cmp(&(
                &b.source.relative_path,
                b.source.byte_range.start,
                b.source.byte_range.end,
                &b.code,
            ))
    });

    stats.total_nodes = nodes.len();
    stats.total_edges = edges.len();
    stats.unresolved_count = unresolved.len();
    stats.diagnostic_count = diagnostics.len();

    Ok(IndexedWorkspace {
        schema_version: 1,
        workspace_id: options.workspace_id.clone(),
        snapshot_id: snap_id,
        files,
        nodes,
        edges,
        unresolved,
        diagnostics,
        stats,
    })
}

fn make_ref(unit: &FileUnit, start: usize, end: usize) -> SourceRef {
    SourceRef {
        relative_path: unit.relative_path.clone(),
        file_version_id: unit.file_version_id.clone(),
        content_hash: unit.content_hash.clone(),
        byte_range: ByteRange { start, end },
    }
}

fn discover_py_files(
    root: &Path,
    dir: &Path,
    skip_paths: &std::collections::BTreeSet<String>,
    out: &mut Vec<String>,
) -> Result<(), DomainError> {
    discover_source_files(root, dir, skip_paths, |path| path.ends_with(".py"), out)
}

pub(crate) fn discover_source_files(
    root: &Path,
    dir: &Path,
    skip_paths: &std::collections::BTreeSet<String>,
    supported: fn(&str) -> bool,
    out: &mut Vec<String>,
) -> Result<(), DomainError> {
    let entries = fs::read_dir(dir).map_err(|err| {
        DomainError::new(
            ErrorCode::StorageError,
            format!("failed to read directory '{}': {err}", dir.display()),
        )
    })?;
    for entry in entries {
        let entry = entry.map_err(|err| {
            DomainError::new(ErrorCode::StorageError, format!("dir entry error: {err}"))
        })?;
        let ft = entry.file_type().map_err(|err| {
            DomainError::new(ErrorCode::StorageError, format!("file_type error: {err}"))
        })?;
        if ft.is_symlink() {
            continue;
        }
        let path = entry.path();
        if ft.is_dir() {
            let name = entry.file_name();
            if let Some(name_str) = name.to_str()
                && (IGNORED_DIRS.contains(&name_str) || crate::search::is_excluded_dir_name(name_str)
                    || crate::search::is_sensitive_file_name(name_str))
            {
                continue;
            }
            discover_source_files(root, &path, skip_paths, supported, out)?;
        } else if ft.is_file() {
            let rel = path
                .strip_prefix(root)
                .map_err(|err| DomainError::new(ErrorCode::InternalError, err.to_string()))?
                .to_string_lossy()
                .replace('\\', "/");
            if supported(&rel) && !crate::search::has_sensitive_segment(&rel) && !skip_paths.contains(&rel) {
                out.push(rel);
            }
        }
    }
    Ok(())
}

fn resolve_source_root(workspace_root: &Path, configured: &str) -> String {
    if configured == "auto" {
        if workspace_root.join("src").is_dir() {
            return "src".to_string();
        }
        return ".".to_string();
    }
    configured.trim_matches('/').to_string()
}

fn compute_module_name(relative_path: &str, source_root: &str) -> String {
    let stripped = if !source_root.is_empty() && source_root != "." {
        let prefix = format!("{source_root}/");
        relative_path.strip_prefix(&prefix).unwrap_or(relative_path)
    } else {
        relative_path
    };
    let no_ext = stripped.strip_suffix(".py").unwrap_or(stripped);
    let dotted = no_ext.replace('/', ".");
    if dotted == "__init__" {
        String::new()
    } else {
        dotted
            .strip_suffix(".__init__")
            .unwrap_or(&dotted)
            .to_string()
    }
}

fn collect_imported_modules(unit: &FileUnit, out: &mut HashSet<String>) {
    for import in &unit.parsed.imports {
        match import {
            ParsedImport::Module { module, .. } => {
                out.insert(module.clone());
            }
            ParsedImport::From { relative_dots, module, members, .. } => {
                if let Some(base) = resolve_from_module(unit, *relative_dots, module.as_deref()) {
                    if !base.is_empty() {
                        out.insert(base.clone());
                    }
                    for (member, _) in members {
                        if base.is_empty() {
                            out.insert(member.clone());
                        } else {
                            out.insert(format!("{base}.{member}"));
                        }
                    }
                }
            }
        }
    }
}

fn imports_changed_module(unit: &FileUnit, modules: &HashSet<String>) -> bool {
    unit.parsed.imports.iter().any(|import| match import {
        ParsedImport::Module { module, .. } => modules.contains(module),
        ParsedImport::From { relative_dots, module, members, .. } => {
            resolve_from_module(unit, *relative_dots, module.as_deref()).is_some_and(|base| {
                modules.contains(&base) || members.iter().any(|(member, _)| {
                    if base.is_empty() { modules.contains(member) }
                    else { modules.contains(&format!("{base}.{member}")) }
                })
            })
        }
    })
}

fn resolve_from_module(
    unit: &FileUnit,
    relative_dots: usize,
    module: Option<&str>,
) -> Option<String> {
    if relative_dots == 0 {
        return module.map(ToString::to_string);
    }
    let parts: Vec<&str> = unit
        .module_name
        .split('.')
        .filter(|s| !s.is_empty())
        .collect();
    let drop_levels = if unit.parsed.is_package_init {
        relative_dots.saturating_sub(1)
    } else {
        relative_dots
    };
    if drop_levels > parts.len() {
        return None;
    }
    let kept = &parts[..parts.len() - drop_levels];
    match (kept.is_empty(), module) {
        (true, Some(m)) => Some(m.to_string()),
        (true, None) => Some(String::new()),
        (false, Some(m)) => Some(format!("{}.{m}", kept.join("."))),
        (false, None) => Some(kept.join(".")),
    }
}

fn is_python_builtin(name: &str) -> bool {
    matches!(
        name,
        "abs" | "all" | "any" | "ascii" | "bin" | "bool" | "breakpoint" | "bytearray"
            | "bytes" | "callable" | "chr" | "classmethod" | "compile" | "complex"
            | "delattr" | "dict" | "dir" | "divmod" | "enumerate" | "eval" | "exec"
            | "filter" | "float" | "format" | "frozenset" | "getattr" | "globals"
            | "hasattr" | "hash" | "help" | "hex" | "id" | "input" | "int"
            | "isinstance" | "issubclass" | "iter" | "len" | "list" | "locals" | "map"
            | "max" | "memoryview" | "min" | "next" | "object" | "oct" | "open" | "ord"
            | "pow" | "print" | "property" | "range" | "repr" | "reversed" | "round"
            | "set" | "setattr" | "slice" | "sorted" | "staticmethod" | "str" | "sum"
            | "super" | "tuple" | "type" | "vars" | "zip" | "__import__"
            | "Exception" | "BaseException" | "ValueError" | "TypeError" | "KeyError"
            | "IndexError" | "RuntimeError" | "AttributeError" | "AssertionError"
            | "NotImplementedError" | "OSError" | "IOError" | "FileNotFoundError"
            | "StopIteration" | "ZeroDivisionError"
    )
}
