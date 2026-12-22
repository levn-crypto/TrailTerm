//! Java declarations and statically bound calls in the shared workspace snapshot.

use super::facts::{Access, Call, Class, JavaFacts, Receiver, extract};
use super::parser::JavaParser;
use crate::fs::confined_index_source;
use crate::fs::document_service::validate_relative_path;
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

pub fn is_java_source(path: &str) -> bool {
    path.ends_with(".java")
}

struct CachedFile {
    hash: String,
    facts: Arc<JavaFacts>,
}

struct FileEntry {
    source: CapturedFile,
    facts: Arc<JavaFacts>,
    node: usize,
}

struct ClassEntry<'a> {
    file: usize,
    class: &'a Class,
    methods: Vec<usize>,
}

struct Declarations<'a> {
    classes: Vec<ClassEntry<'a>>,
    by_type: BTreeMap<&'a str, Vec<usize>>,
    files: &'a [FileEntry],
}

pub struct JavaIndexer {
    parser: JavaParser,
    cache: BTreeMap<String, CachedFile>,
    has_sources: bool,
    source_roots: Vec<String>,
    test_annotations: Vec<String>,
}

impl JavaIndexer {
    pub fn new() -> Result<Self, DomainError> {
        Ok(Self {
            parser: JavaParser::new()?,
            cache: BTreeMap::new(),
            has_sources: false,
            source_roots: Vec::new(),
            test_annotations: [
                "org.junit.Test",
                "org.junit.jupiter.api.Test",
                "org.junit.jupiter.params.ParameterizedTest",
            ]
            .into_iter()
            .map(str::to_string)
            .collect(),
        })
    }

    /// Set explicit workspace-relative source roots. With none provided, discover all Java source.
    pub fn set_source_roots(&mut self, roots: &[String]) -> Result<(), DomainError> {
        self.source_roots = roots
            .iter()
            .map(|path| validate_relative_path(path))
            .collect::<Result<_, _>>()?;
        Ok(())
    }

    pub fn has_sources(&self) -> bool {
        self.has_sources
    }

    pub fn covers(&self, path: &str) -> bool {
        is_java_source(path)
            && (self.source_roots.is_empty()
                || self.source_roots.iter().any(|root| {
                    path.strip_prefix(root)
                        .is_some_and(|tail| tail.starts_with('/'))
                }))
    }

    pub fn extend_workspace(
        &mut self,
        root: &Path,
        options: &PythonIndexOptions,
        workspace: &mut IndexedWorkspace,
    ) -> Result<(), DomainError> {
        let root = root.canonicalize().map_err(storage_error)?;
        let mut paths = Vec::new();
        if self.source_roots.is_empty() {
            discover_source_files(
                &root,
                &root,
                &options.skip_paths,
                is_java_source,
                &mut paths,
            )?;
        } else {
            for source in &self.source_roots {
                let directory = confined_index_source(&root, source)?;
                discover_source_files(
                    &root,
                    &directory,
                    &options.skip_paths,
                    is_java_source,
                    &mut paths,
                )?;
            }
        }
        paths.sort();
        paths.dedup();
        self.has_sources = !paths.is_empty();
        self.cache
            .retain(|path, _| paths.binary_search(path).is_ok());
        if self.has_sources {
            workspace.extend_language(self.index_files(&root, options, paths)?);
        }
        Ok(())
    }

    fn index_files(
        &mut self,
        root: &Path,
        options: &PythonIndexOptions,
        paths: Vec<String>,
    ) -> Result<IndexedWorkspace, DomainError> {
        let mut files = Vec::new();
        let mut nodes = Vec::new();
        let mut diagnostics = Vec::new();
        let mut stats = IndexStats {
            total_files: paths.len(),
            ..Default::default()
        };
        for path in paths {
            let bytes = fs::read(confined_index_source(root, &path)?).map_err(storage_error)?;
            if std::str::from_utf8(&bytes).is_err() {
                return Err(DomainError::new(
                    ErrorCode::InvalidArgument,
                    format!("Java source is not valid UTF-8: {path}"),
                ));
            }
            let hash = sha256_prefixed(&bytes);
            let facts = match self.cache.get(&path) {
                Some(cached) if cached.hash == hash => {
                    stats.cached_files += 1;
                    Arc::clone(&cached.facts)
                }
                _ => {
                    let facts = Arc::new(extract(&self.parser.parse(&bytes)?, &bytes));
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
                file_version_id: file_version(&options.workspace_id, &path, &hash),
                relative_path: path,
                content_hash: hash,
                bytes,
                generation: None,
            };
            let file_node = nodes.len();
            nodes.push(node(
                options,
                &file,
                "File",
                &file.relative_path,
                "",
                0..file.bytes.len(),
                Vec::new(),
            ));
            if let Some(span) = &facts.syntax_error {
                diagnostics.push(IndexDiagnostic {
                    code: "syntax_error".into(),
                    message: "Java syntax error".into(),
                    source_identity: Some(nodes[file_node].identity_id.clone()),
                    target_identity: None,
                    source: source_ref(&file, span.clone()),
                });
            }
            files.push(FileEntry {
                source: file,
                facts,
                node: file_node,
            });
        }
        let declarations = self.declarations(options, &files, &mut nodes);
        let (edges, unresolved) = declarations.relations(&nodes);
        let files = files.into_iter().map(|entry| entry.source).collect();
        finalize_workspace(options, files, nodes, edges, unresolved, diagnostics, stats)
    }

    fn declarations<'a>(
        &self,
        options: &PythonIndexOptions,
        files: &'a [FileEntry],
        nodes: &mut Vec<IndexedNode>,
    ) -> Declarations<'a> {
        let mut result = Declarations {
            classes: Vec::new(),
            by_type: BTreeMap::new(),
            files,
        };
        for (file, entry) in files.iter().enumerate() {
            for class in &entry.facts.classes {
                let kind = if class.kind == "interface" {
                    "Interface"
                } else {
                    "Class"
                };
                let roles = if matches!(class.kind, "enum" | "record" | "annotation") {
                    vec![class.kind.to_string()]
                } else {
                    Vec::new()
                };
                nodes.push(node(
                    options,
                    &entry.source,
                    kind,
                    &class.qualified_name,
                    class.kind,
                    class.span.clone(),
                    roles,
                ));
                let mut methods = Vec::new();
                for method in &class.methods {
                    let is_test = method.annotations.iter().any(|annotation| {
                        self.test_annotations
                            .iter()
                            .any(|name| entry.facts.annotation_matches(annotation, name))
                    });
                    let roles = if method.constructor {
                        vec!["constructor".into()]
                    } else if is_test {
                        vec!["test".into()]
                    } else {
                        Vec::new()
                    };
                    methods.push(nodes.len());
                    nodes.push(node(
                        options,
                        &entry.source,
                        if is_test { "Test" } else { "Function" },
                        &format!("{}.{}", class.qualified_name, method.name),
                        &method.signature,
                        method.span.clone(),
                        roles,
                    ));
                }
                result
                    .by_type
                    .entry(&class.qualified_name)
                    .or_default()
                    .push(result.classes.len());
                result.classes.push(ClassEntry {
                    file,
                    class,
                    methods,
                });
            }
        }
        result
    }
}

fn node(
    opts: &PythonIndexOptions,
    file: &CapturedFile,
    kind: &str,
    label: &str,
    signature: &str,
    span: Range<usize>,
    roles: Vec<String>,
) -> IndexedNode {
    let signature_hash = sha256_prefixed(signature.as_bytes());
    let identity_id = node_identity(
        &opts.lineage,
        "java",
        kind,
        &file.relative_path,
        label,
        &signature_hash,
    );
    let content_hash = sha256_prefixed(&file.bytes[span.clone()]);
    IndexedNode {
        version_id: node_version(&identity_id, &opts.workspace_id, &content_hash),
        identity_id,
        kind: kind.into(),
        qualified_name: label.into(),
        roles,
        signature_hash,
        content_hash,
        source: source_ref(file, span),
    }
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

fn storage_error(error: std::io::Error) -> DomainError {
    DomainError::new(
        ErrorCode::StorageError,
        format!("Cannot read Java source: {error}"),
    )
}

fn qualify(package: &str, name: &str) -> String {
    if package.is_empty() {
        name.to_string()
    } else {
        format!("{package}.{name}")
    }
}

impl Declarations<'_> {
    fn unique_type(&self, name: &str) -> Option<usize> {
        let slice = self.by_type.get(name)?;
        if let [index] = slice.as_slice() {
            Some(*index)
        } else {
            None
        }
    }

    fn visible(&self, target: usize, from: usize) -> bool {
        let class = &self.classes[target];
        target == from
            || match class.class.access {
                Access::Public => true,
                Access::Package => {
                    self.files[class.file].facts.package
                        == self.files[self.classes[from].file].facts.package
                }
                Access::Private => self.classes[from].file == class.file,
            }
    }

    fn resolve_type(&self, name: &str, from: usize) -> Option<usize> {
        if name.ends_with("[]") || name.ends_with("...") {
            return None;
        }
        let raw = name.split('<').next()?;
        let current = &self.classes[from];
        let facts = &self.files[current.file].facts;
        let visible_type = |name: &str| {
            self.unique_type(name)
                .filter(|&target| self.visible(target, from))
        };
        if raw.contains('.')
            && let Some(target) = visible_type(raw)
        {
            return Some(target);
        }
        let (head, tail) = raw.split_once('.').unwrap_or((raw, ""));
        let import_name = |base: &str| {
            if tail.is_empty() {
                base.to_string()
            } else {
                format!("{base}.{tail}")
            }
        };
        let explicit: Vec<_> = facts
            .imports
            .iter()
            .filter(|import| {
                !import.is_static
                    && !import.wildcard
                    && import.name.rsplit('.').next() == Some(head)
            })
            .collect();
        match explicit.as_slice() {
            [import] => return visible_type(&import_name(&import.name)),
            [] => {}
            _ => return None,
        }
        if current.class.name == raw {
            return Some(from);
        }
        let mut scope = current.class.qualified_name.as_str();
        while scope != facts.package && !scope.is_empty() {
            if let Some(target) = visible_type(&qualify(scope, raw)) {
                return Some(target);
            }
            scope = scope.rsplit_once('.').map_or("", |(outer, _)| outer);
        }
        let same_package = qualify(&facts.package, raw);
        if self.by_type.contains_key(same_package.as_str()) {
            return visible_type(&same_package);
        }
        let mut wildcard = facts
            .imports
            .iter()
            .filter(|import| import.wildcard && !import.is_static)
            .filter_map(|import| visible_type(&qualify(&import.name, raw)));
        let target = wildcard.next()?;
        if wildcard.any(|index| index != target) {
            None
        } else {
            Some(target)
        }
    }

    fn method_target(
        &self,
        class: usize,
        from: usize,
        call: &Call,
        static_only: bool,
    ) -> Result<Option<usize>, ()> {
        let target = &self.classes[class];
        let mut candidates =
            target
                .class
                .methods
                .iter()
                .zip(&target.methods)
                .filter(|(method, _)| {
                    !method.constructor
                        && method.name == call.name
                        && (!static_only || method.is_static)
                        && (call.arity == method.arity
                            || (method.varargs && call.arity >= method.arity.saturating_sub(1)))
                });
        let Some((method, &id)) = candidates.next() else {
            return Ok(None);
        };
        if candidates.next().is_some()
            || !method.has_body
            || (!static_only && class != from && target.class.kind == "interface")
        {
            return Err(());
        }
        let same_package = self.files[target.file].facts.package
            == self.files[self.classes[from].file].facts.package;
        let accessible = match method.access {
            Access::Public => true,
            Access::Package => same_package,
            Access::Private => class == from,
        };
        if accessible { Ok(Some(id)) } else { Err(()) }
    }

    fn resolve_call(
        &self,
        from: usize,
        call: &Call,
        static_context: bool,
    ) -> Result<Option<usize>, ()> {
        match &call.receiver {
            Receiver::Unknown => Ok(None),
            Receiver::Instance(name) | Receiver::Type(name) => {
                let Some(target) = self.resolve_type(name, from) else {
                    return Ok(None);
                };
                self.method_target(
                    target,
                    from,
                    call,
                    matches!(call.receiver, Receiver::Type(_)),
                )
            }
            Receiver::Own => {
                if let Some(target) = self.method_target(from, from, call, static_context)? {
                    return Ok(Some(target));
                }
                let facts = &self.files[self.classes[from].file].facts;
                let mut targets = BTreeSet::new();
                for import in facts.imports.iter().filter(|import| import.is_static) {
                    let owner = if import.wildcard {
                        import.name.as_str()
                    } else if let Some((owner, member)) = import.name.rsplit_once('.')
                        && member == call.name
                    {
                        owner
                    } else {
                        continue;
                    };
                    if let Some(class) = self
                        .unique_type(owner)
                        .filter(|&class| self.visible(class, from))
                        && let Some(target) = self.method_target(class, from, call, true)?
                    {
                        targets.insert(target);
                    }
                }
                if targets.len() > 1 {
                    Err(())
                } else {
                    Ok(targets.first().copied())
                }
            }
        }
    }

    fn relations(
        &self,
        nodes: &[IndexedNode],
    ) -> (Vec<crate::python::IndexedEdge>, Vec<UnresolvedRelation>) {
        let references: Vec<_> = nodes.iter().collect();
        let mut edges = BTreeMap::new();
        let mut unresolved = Vec::new();
        for file in self.files {
            for import in &file.facts.imports {
                let owner = if !import.is_static && import.wildcard {
                    continue;
                } else if import.is_static && !import.wildcard {
                    import
                        .name
                        .rsplit_once('.')
                        .map_or(import.name.as_str(), |(owner, _)| owner)
                } else {
                    &import.name
                };
                if let Some(target) = self.unique_type(owner) {
                    let target_file = self.files[self.classes[target].file].node;
                    if target_file != file.node {
                        add_edge(
                            &mut edges,
                            &references,
                            "IMPORTS",
                            file.node,
                            target_file,
                            source_ref(&file.source, import.span.clone()),
                        );
                    }
                }
            }
        }
        for (from, class) in self.classes.iter().enumerate() {
            let file = &self.files[class.file].source;
            for (method, &node) in class.class.methods.iter().zip(&class.methods) {
                for call in &method.calls {
                    let source = source_ref(file, call.span.clone());
                    match self.resolve_call(from, call, method.is_static) {
                        Ok(Some(target)) if target != node => {
                            add_edge(
                                &mut edges,
                                &references,
                                "CALLS",
                                node,
                                target,
                                source.clone(),
                            );
                            if nodes[node].kind == "Test" {
                                add_edge(&mut edges, &references, "TESTS", node, target, source);
                            }
                        }
                        Ok(Some(_)) => {}
                        other => unresolved.push(UnresolvedRelation {
                            source_identity: nodes[node].identity_id.clone(),
                            relation_type: "CALLS".into(),
                            reason: if other.is_err() {
                                "target_not_proven".into()
                            } else {
                                "target_not_resolved".into()
                            },
                            source,
                        }),
                    }
                }
            }
        }
        (finalize_edges(edges, &references), unresolved)
    }
}
