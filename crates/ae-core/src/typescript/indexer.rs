//! Static TypeScript symbols and conservative cross-file bindings.

use super::config::{TypeScriptConfig, workspace_path};
use super::facts::{Declaration, Export, ModuleFacts, extract};
use super::parser::{TypeScriptDialect, TypeScriptParser};
use crate::fs::confined_index_source;
use crate::python::indexer::{add_edge, discover_source_files, finalize_edges, finalize_workspace};
use crate::python::{
    ByteRange, IndexDiagnostic, IndexStats, IndexedNode, IndexedWorkspace, PythonIndexOptions,
    SourceRef, UnresolvedRelation,
};
use crate::storage::CapturedFile;
use ae_domain::error::{DomainError, ErrorCode};
use ae_domain::identity::{file_version, node_identity, node_version};
use ae_domain::sha256::sha256_prefixed;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::ops::Range;
use std::path::Path;
use std::sync::Arc;

struct CachedFile {
    hash: String,
    facts: Arc<ModuleFacts>,
}

struct FileSymbols {
    facts: Arc<ModuleFacts>,
    file_node: usize,
    locals: BTreeMap<String, Vec<usize>>,
    declarations: Vec<usize>,
}

pub struct TypeScriptIndexer {
    parser: TypeScriptParser,
    cache: BTreeMap<String, CachedFile>,
    configs: BTreeSet<String>,
    has_sources: bool,
}

const MAX_SCRIPT_SOURCE_BYTES: usize = 256 * 1024;
const MINIFIED_PROBE_BYTES: usize = 4096;

fn is_generated_script_path(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    let name = lower.rsplit('/').next().unwrap_or(&lower);
    name.ends_with(".min.js")
        || name.ends_with(".min.mjs")
        || name.ends_with(".min.cjs")
        || name.ends_with(".bundle.js")
        || name.ends_with(".chunk.js")
        || (name.starts_with("chunk-") && name.ends_with(".js"))
        || lower.contains("/static/js/")
        || lower.contains("/public/static/")
        || lower.starts_with("static/js/")
        || lower.starts_with("public/static/")
}

fn is_minified_js_content(path: &str, bytes: &[u8]) -> bool {
    if bytes.len() > MAX_SCRIPT_SOURCE_BYTES {
        return true;
    }
    let lower = path.to_ascii_lowercase();
    let is_js = lower.ends_with(".js") || lower.ends_with(".mjs") || lower.ends_with(".cjs");
    if !is_js || bytes.len() < 8 * 1024 {
        return false;
    }
    let sample = &bytes[..bytes.len().min(MINIFIED_PROBE_BYTES)];
    let newlines = sample.iter().filter(|&&b| b == b'\n').count();
    if newlines == 0 {
        return true;
    }
    sample.len() / newlines > 400
}

pub fn is_script_source(path: &str) -> bool {
    !is_generated_script_path(path) && TypeScriptDialect::detect(path).is_some()
}

pub fn is_typescript_config(path: &str) -> bool {
    let name = path.rsplit('/').next().unwrap_or(path);
    name.starts_with("tsconfig.") && (name.ends_with(".json") || name.ends_with(".jsonc"))
}

impl TypeScriptIndexer {
    pub fn new() -> Result<Self, DomainError> {
        Ok(Self {
            parser: TypeScriptParser::new()?,
            cache: BTreeMap::new(),
            configs: BTreeSet::new(),
            has_sources: false,
        })
    }

    pub fn has_sources(&self) -> bool {
        self.has_sources
    }

    pub fn tracks(&self, path: &str) -> bool {
        is_script_source(path) || is_typescript_config(path) || self.configs.contains(path)
    }

    pub fn extend_workspace(
        &mut self,
        root: &Path,
        options: &PythonIndexOptions,
        workspace: &mut IndexedWorkspace,
    ) -> Result<(), DomainError> {
        let root = root.canonicalize().map_err(|e| storage_error(".", e))?;
        let mut files = Vec::new();
        discover_source_files(
            &root,
            &root,
            &options.skip_paths,
            is_script_source,
            &mut files,
        )?;
        files.sort();
        self.has_sources = !files.is_empty();
        self.cache
            .retain(|path, _| files.binary_search(path).is_ok());
        if files.is_empty() {
            self.configs.clear();
            return Ok(());
        }

        let config = if root.join("tsconfig.json").is_file() {
            TypeScriptConfig::load(&root, "tsconfig.json")?
        } else {
            TypeScriptConfig::default()
        };
        self.configs = config.config_files.clone();
        workspace.extend_language(self.index_files(&root, options, &config, files)?);
        Ok(())
    }

    fn index_files(
        &mut self,
        root: &Path,
        opts: &PythonIndexOptions,
        config: &TypeScriptConfig,
        paths: Vec<String>,
    ) -> Result<IndexedWorkspace, DomainError> {
        let mut files = Vec::new();
        let mut nodes = Vec::new();
        let mut modules = BTreeMap::new();
        let mut diagnostics = Vec::new();
        let mut stats = IndexStats {
            total_files: paths.len(),
            ..Default::default()
        };

        for path in paths {
            let safe_path = confined_index_source(root, &path)?;
            let bytes = fs::read(safe_path).map_err(|e| storage_error(&path, e))?;
            if is_minified_js_content(&path, &bytes) {
                continue;
            }
            if std::str::from_utf8(&bytes).is_err() {
                return Err(DomainError::new(
                    ErrorCode::InvalidArgument,
                    format!("TypeScript source is not valid UTF-8: {path}"),
                ));
            }
            let hash = sha256_prefixed(&bytes);
            let facts = match self.cache.get(&path) {
                Some(cached) if cached.hash == hash => {
                    stats.cached_files += 1;
                    Arc::clone(&cached.facts)
                }
                _ => {
                    let dialect =
                        TypeScriptDialect::detect(&path).expect("discovered TypeScript source");
                    let tree = self.parser.parse(dialect, &bytes)?;
                    let mut facts = extract(&tree, &bytes);
                    let routes = super::express::scan(&tree, &bytes, &facts);
                    facts.declarations.extend(routes.inline);
                    let facts = Arc::new(facts);
                    self.cache.insert(
                        path.clone(),
                        CachedFile {
                            hash: hash.clone(),
                            facts: Arc::clone(&facts),
                        },
                    );
                    stats.parsed_files += 1;
                    facts
                }
            };
            let file = CapturedFile {
                file_version_id: file_version(&opts.workspace_id, &path, &hash),
                relative_path: path.clone(),
                content_hash: hash,
                bytes,
                generation: None,
            };
            let module = module_label(&path, config.root_dir.as_deref());
            let file_node = nodes.len();
            nodes.push(make_node(
                opts,
                &file,
                "File",
                &path,
                "file",
                "",
                0..file.bytes.len(),
            ));
            if let Some(span) = &facts.syntax_error {
                diagnostics.push(IndexDiagnostic {
                    code: "syntax_error".into(),
                    message: "TypeScript syntax error".into(),
                    source_identity: Some(nodes[file_node].identity_id.clone()),
                    target_identity: None,
                    source: source_ref(&file, span.clone()),
                });
            }
            let mut symbols = FileSymbols {
                facts,
                file_node,
                locals: BTreeMap::new(),
                declarations: Vec::new(),
            };
            let mut ordinal = BTreeMap::<(&str, &str, &str), usize>::new();
            for Declaration {
                name,
                kind,
                signature,
                span,
                ..
            } in &symbols.facts.declarations
            {
                let duplicate = ordinal.entry((kind, name, signature)).or_default();
                *duplicate += 1;
                let key = format!("{name}#{duplicate}");
                let index = nodes.len();
                nodes.push(make_node(
                    opts,
                    &file,
                    kind,
                    &format!("{module}.{name}"),
                    &key,
                    signature,
                    span.clone(),
                ));
                symbols.locals.entry(name.clone()).or_default().push(index);
                symbols.declarations.push(index);
            }
            modules.insert(path, symbols);
            files.push(file);
        }

        let node_refs: Vec<_> = nodes.iter().collect();
        let mut edges = BTreeMap::new();
        let mut unresolved = Vec::new();
        for file in &files {
            let path = &file.relative_path;
            let symbols = &modules[path];
            for (specifier, span) in &symbols.facts.dependencies {
                let site = source_ref(file, span.clone());
                if let Some(target) = resolve_module(path, specifier, config, &modules)
                    && target != path
                {
                    add_edge(
                        &mut edges,
                        &node_refs,
                        "IMPORTS",
                        symbols.file_node,
                        modules[target].file_node,
                        site,
                    );
                } else {
                    unresolved.push(unresolved_site(&nodes[symbols.file_node], "IMPORTS", site));
                }
            }
            for (&index, decl) in symbols.declarations.iter().zip(&symbols.facts.declarations) {
                for (name, span) in &decl.calls {
                    let site = source_ref(file, span.clone());
                    let target = resolve_call(path, name, config, &modules)
                        .filter(|&target| nodes[target].kind == "Function");
                    if let Some(target) = target {
                        if index != target {
                            add_edge(&mut edges, &node_refs, "CALLS", index, target, site);
                        }
                    } else {
                        unresolved.push(unresolved_site(&nodes[index], "CALLS", site));
                    }
                }
            }
        }
        let edges = finalize_edges(edges, &node_refs);
        finalize_workspace(opts, files, nodes, edges, unresolved, diagnostics, stats)
    }
}

fn storage_error(path: &str, error: std::io::Error) -> DomainError {
    DomainError::new(
        ErrorCode::StorageError,
        format!("Cannot read TypeScript source '{path}': {error}"),
    )
}

fn module_label(path: &str, root_dir: Option<&str>) -> String {
    let path = root_dir
        .filter(|root| !root.is_empty())
        .and_then(|root| path.strip_prefix(root))
        .and_then(|suffix| suffix.strip_prefix('/'))
        .unwrap_or(path);
    path.rsplit_once('.')
        .map_or(path, |(module, _)| module)
        .replace('/', ".")
}

fn source_ref(file: &CapturedFile, span: Range<usize>) -> SourceRef {
    SourceRef {
        relative_path: file.relative_path.clone(),
        file_version_id: file.file_version_id.clone(),
        content_hash: file.content_hash.clone(),
        byte_range: ByteRange {
            start: span.start,
            end: span.end,
        },
    }
}

fn make_node(
    opts: &PythonIndexOptions,
    file: &CapturedFile,
    kind: &str,
    label: &str,
    key: &str,
    signature: &str,
    span: Range<usize>,
) -> IndexedNode {
    let signature_hash = sha256_prefixed(signature.as_bytes());
    let identity_id = node_identity(
        &opts.lineage,
        TypeScriptDialect::detect(&file.relative_path)
            .expect("indexed script extension")
            .language_id(),
        kind,
        &file.relative_path,
        key,
        &signature_hash,
    );
    let content_hash = sha256_prefixed(&file.bytes[span.clone()]);
    IndexedNode {
        version_id: node_version(&identity_id, &opts.workspace_id, &content_hash),
        identity_id,
        kind: kind.into(),
        qualified_name: label.into(),
        roles: Vec::new(),
        signature_hash,
        content_hash,
        source: source_ref(file, span),
    }
}

fn unresolved_site(node: &IndexedNode, relation: &str, site: SourceRef) -> UnresolvedRelation {
    UnresolvedRelation {
        source_identity: node.identity_id.clone(),
        relation_type: relation.into(),
        reason: "target_not_resolved".into(),
        source: site,
    }
}

fn resolve_call(
    path: &str,
    name: &str,
    config: &TypeScriptConfig,
    modules: &BTreeMap<String, FileSymbols>,
) -> Option<usize> {
    let (path, name) = resolve_binding(path, name, config, modules, |module| &module.facts)?;
    unique(modules.get(path)?.locals.get(name)?)
}

fn unique(candidates: &[usize]) -> Option<usize> {
    if let [only] = candidates {
        Some(*only)
    } else {
        None
    }
}

pub(super) fn resolve_binding<'a, T>(
    path: &'a str,
    name: &'a str,
    config: &TypeScriptConfig,
    modules: &'a BTreeMap<String, T>,
    facts: impl Fn(&T) -> &ModuleFacts,
) -> Option<(&'a str, &'a str)> {
    resolve_binding_from(path, name, config, modules, facts, false)
}

pub(super) fn resolve_export<'a>(
    path: &'a str,
    name: &'a str,
    config: &TypeScriptConfig,
    modules: &'a BTreeMap<String, ModuleFacts>,
) -> Option<(&'a str, &'a str)> {
    resolve_binding_from(path, name, config, modules, |facts| facts, true)
}

fn resolve_binding_from<'a, T>(
    mut path: &'a str,
    mut name: &'a str,
    config: &TypeScriptConfig,
    modules: &'a BTreeMap<String, T>,
    facts: impl Fn(&T) -> &ModuleFacts,
    mut exported: bool,
) -> Option<(&'a str, &'a str)> {
    let mut visited = BTreeSet::new();
    while visited.insert((path, name, exported)) {
        let module = facts(modules.get(path)?);
        if exported {
            match module.exports.get(name)? {
                Export::Local(local) => {
                    name = local;
                    exported = false;
                }
                Export::ReExport {
                    module,
                    name: target,
                } => {
                    path = resolve_module(path, module, config, modules)?;
                    name = target;
                }
            }
            continue;
        }
        let mut imports = module
            .imports
            .iter()
            .filter(|binding| binding.local == name);
        let Some(binding) = imports.next() else {
            return Some((path, name));
        };
        if binding.type_only || imports.next().is_some() {
            return None;
        }
        path = resolve_module(path, &binding.module, config, modules)?;
        name = &binding.name;
        exported = true;
    }
    None
}

pub(super) fn resolve_module<'a, T>(
    path: &str,
    specifier: &str,
    config: &TypeScriptConfig,
    modules: &'a BTreeMap<String, T>,
) -> Option<&'a str> {
    if specifier.starts_with("./") || specifier.starts_with("../") {
        let base = path.rsplit_once('/').map_or("", |(dir, _)| dir);
        return match_file(base, specifier, modules);
    }
    if let Some(mappings) = &config.paths {
        let best = mappings
            .entries
            .iter()
            .filter_map(|(alias, targets)| {
                if alias == specifier {
                    return Some((usize::MAX, "", targets));
                }
                let (prefix, suffix) = alias.split_once('*')?;
                let segment = specifier.strip_prefix(prefix)?.strip_suffix(suffix)?;
                Some((prefix.len(), segment, targets))
            })
            .max_by_key(|(specificity, _, _)| *specificity);
        if let Some((_, segment, targets)) = best {
            let base = config.base_url.as_deref().unwrap_or(&mappings.directory);
            return targets
                .iter()
                .find_map(|target| match_file(base, &target.replace('*', segment), modules));
        }
    }
    match_file(config.base_url.as_deref()?, specifier, modules)
}

fn match_file<'a, T>(
    base: &str,
    relative: &str,
    files: &'a BTreeMap<String, T>,
) -> Option<&'a str> {
    let rel = workspace_path(base, relative).ok()?;
    if let Some((file, _)) = files.get_key_value(&rel) {
        return Some(file);
    }
    if let Some((stem, extension)) = rel.rsplit_once('.') {
        let typelike = match extension {
            "mjs" => Some("mts"),
            "cjs" => Some("cts"),
            _ => None,
        };
        if let Some(extension) = typelike {
            return files
                .get_key_value(&format!("{stem}.{extension}"))
                .map(|(name, _)| name.as_str());
        }
    }
    let basename = rel
        .strip_suffix(".js")
        .or_else(|| rel.strip_suffix(".jsx"))
        .unwrap_or(&rel);
    [
        format!("{basename}.ts"),
        format!("{basename}.tsx"),
        format!("{basename}.js"),
        format!("{basename}.jsx"),
        format!("{basename}/index.ts"),
        format!("{basename}/index.tsx"),
        format!("{basename}/index.js"),
        format!("{basename}/index.jsx"),
    ]
    .into_iter()
    .find_map(|candidate| {
        files
            .get_key_value(&candidate)
            .map(|(name, _)| name.as_str())
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::graph::load_head_graph;
    use crate::python::PythonIndexer;
    use crate::storage::StorageDb;

    #[test]
    fn publishes_typescript_calls_and_reuses_unchanged_files_with_cold_equivalence() {
        let root = std::env::temp_dir().join(format!("ae-ts-graph-{}", std::process::id()));
        fs::create_dir_all(root.join("src/lib")).unwrap();
        fs::write(
            root.join("tsconfig.json"),
            r#"{"compilerOptions":{"baseUrl":".","rootDir":"src","paths":{"@lib":["src/lib"]}}}"#,
        )
        .unwrap();
        fs::write(
            root.join("src/lib/index.ts"),
            "export { twice } from './math.js';\n",
        )
        .unwrap();
        fs::write(
            root.join("src/lib/math.ts"),
            "export function twice(n: number) { return n * 2; }\n",
        )
        .unwrap();
        fs::write(root.join("src/panel.tsx"), "import { twice as double } from '@lib';\nimport type { twice as typeOnly } from '@lib';\nexport const Panel = () => <p>{double(2)}</p>;\nexport function Shadow(double: (n: number) => number) { return double(2); }\nexport function TypeOnly() { return typeOnly(2); }\n").unwrap();
        fs::write(root.join(".env_secret.ts"), "invalid { ").unwrap();
        let opts = PythonIndexOptions::default();
        let mut python = PythonIndexer::new().unwrap();
        let mut typescript = TypeScriptIndexer::new().unwrap();
        let mut first = python.index_workspace(&root, &opts).unwrap();
        typescript
            .extend_workspace(&root, &opts, &mut first)
            .unwrap();
        assert_eq!(first.files.len(), 3);
        assert!(!first.has_syntax_errors());

        let mut db = StorageDb::open_in_memory().unwrap();
        db.publish_snapshot(&first.to_publish_request(None, None, vec![], vec![]))
            .unwrap();
        let graph = load_head_graph(&db, &opts.workspace_id).unwrap();
        let calls: Vec<_> = graph
            .edges
            .iter()
            .filter(|edge| edge.relation == "CALLS")
            .collect();
        assert_eq!(calls.len(), 1);
        assert_eq!(graph.nodes[&calls[0].source].label, "panel.Panel");
        assert_eq!(graph.nodes[&calls[0].target].label, "lib.math.twice");

        fs::write(
            root.join("src/lib/math.ts"),
            "export function twice(n: number) { return n + n; }\n",
        )
        .unwrap();
        let mut warm = python.index_workspace(&root, &opts).unwrap();
        typescript
            .extend_workspace(&root, &opts, &mut warm)
            .unwrap();
        let mut cold = PythonIndexer::new()
            .unwrap()
            .index_workspace(&root, &opts)
            .unwrap();
        TypeScriptIndexer::new()
            .unwrap()
            .extend_workspace(&root, &opts, &mut cold)
            .unwrap();
        assert_eq!(warm.stats.cached_files, 2);
        assert_ne!(warm.snapshot_id, first.snapshot_id);
        assert_eq!(warm.snapshot_id, cold.snapshot_id);
        assert_eq!(warm.edges, cold.edges);
        assert_eq!(warm.nodes, cold.nodes);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn skips_generated_and_minified_js_bundles() {
        assert!(!is_script_source("web/public/static/js/h265web/extjs.js"));
        assert!(!is_script_source("src/main/resources/static/static/js/chunk-libs.b2eb0196.js"));
        assert!(!is_script_source("lib/jquery.min.js"));
        assert!(is_script_source("web/src/api/channel.js"));
        assert!(is_script_source("trollee-player-electron/electron/main/index.ts"));

        let minified = vec![b'a'; 10 * 1024];
        assert!(is_minified_js_content("vendor/lib.js", &minified));
        let readable = "export function ok() {\n  return 1;\n}\n".repeat(400);
        assert!(!is_minified_js_content("src/app.js", readable.as_bytes()));
    }
}
