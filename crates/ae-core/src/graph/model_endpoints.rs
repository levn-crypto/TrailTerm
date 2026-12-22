//! Static links from Python HTTP endpoints to model classes in the published graph.

use super::{GraphEdge, GraphNode, HeadGraph, load_head_graph};
use crate::python::endpoints::{ExtractedEndpoint, extract_endpoints_from_sources};
use crate::python::parser::{ParsedFile, ParsedImport, PythonParser};
use crate::search::has_sensitive_segment;
use crate::storage::StorageDb;
use ae_domain::error::{DomainError, ErrorCode};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
use tree_sitter::{Node, Tree};

struct PythonFile {
    source: String,
    tree: Tree,
    module: String,
    bindings: HashMap<String, String>,
}

impl PythonFile {
    fn new(source: String, tree: Tree, parsed: ParsedFile, module: String) -> Self {
        let mut bindings = HashMap::new();
        for import in parsed.imports {
            match import {
                ParsedImport::Module { module, alias, .. } => {
                    let head = module.split('.').next().unwrap_or(&module);
                    if let Some(alias) = alias {
                        bindings.insert(alias, module);
                    } else {
                        bindings.insert(head.to_string(), head.to_string());
                    }
                }
                ParsedImport::From {
                    relative_dots,
                    module: imported,
                    members,
                    ..
                } => {
                    let parts: Vec<_> = module.split('.').filter(|p| !p.is_empty()).collect();
                    let remove = relative_dots.saturating_sub(usize::from(parsed.is_package_init));
                    if remove > parts.len() {
                        continue;
                    }
                    let mut prefix = if relative_dots == 0 {
                        Vec::new()
                    } else {
                        parts[..parts.len() - remove].to_vec()
                    };
                    prefix.extend(imported.as_deref());
                    for (name, alias) in members {
                        bindings.insert(
                            alias.unwrap_or_else(|| name.clone()),
                            join_name(&prefix.join("."), &name),
                        );
                    }
                }
            }
        }
        Self {
            source,
            tree,
            module,
            bindings,
        }
    }

    fn text(&self, node: Node<'_>) -> &str {
        self.source.get(node.byte_range()).unwrap_or_default()
    }

    fn qualify(&self, name: &str) -> String {
        let (head, tail) = name.split_once('.').unwrap_or((name, ""));
        if let Some(binding) = self.bindings.get(head) {
            join_name(binding, tail)
        } else {
            join_name(&self.module, name)
        }
    }
}

fn join_name(prefix: &str, name: &str) -> String {
    match (prefix.is_empty(), name.is_empty()) {
        (true, _) => name.to_string(),
        (_, true) => prefix.to_string(),
        _ => format!("{prefix}.{name}"),
    }
}

fn known_base(name: &str) -> Option<&'static str> {
    let (module, class) = name.rsplit_once('.')?;
    match (module.split('.').next()?, class) {
        (
            "sqlalchemy",
            "DeclarativeBase" | "DeclarativeBaseNoMeta" | "declarative_base" | "generate_base",
        ) => Some("sqlalchemy"),
        ("django", "Model") if module.starts_with("django.db.models") => Some("django"),
        ("sqlmodel", "SQLModel") => Some("sqlmodel"),
        ("pydantic", "BaseModel" | "RootModel") => Some("pydantic"),
        _ => None,
    }
}

fn sqlalchemy_factory_base(file: &PythonFile, name: &str) -> bool {
    let mut cursor = file.tree.root_node().walk();
    for statement in file.tree.root_node().named_children(&mut cursor) {
        let assignment = statement
            .named_child(0)
            .filter(|n| n.kind() == "assignment");
        let id = assignment.and_then(|n| n.child_by_field_name("left"));
        let Some(call) = assignment
            .and_then(|n| n.child_by_field_name("right"))
            .filter(|n| n.kind() == "call")
        else {
            continue;
        };
        if id.is_some_and(|id| file.text(id) == name)
            && let Some(fun) = call.child_by_field_name("function")
            && known_base(&file.qualify(file.text(fun))) == Some("sqlalchemy")
        {
            return true;
        }
    }
    false
}

fn model_kind(
    model: &GraphNode,
    classes: &HashMap<&str, &GraphNode>,
    files: &BTreeMap<&str, PythonFile>,
    visiting: &mut HashSet<String>,
) -> Option<&'static str> {
    if !visiting.insert(model.id.clone()) {
        return None;
    }
    let file = files.get(model.file.as_str())?;
    let class = file.tree.root_node().named_descendant_for_byte_range(
        model.byte_start.try_into().ok()?,
        model.byte_end.try_into().ok()?,
    )?;
    let bases = class.child_by_field_name("superclasses")?;
    let mut cursor = bases.walk();
    for base in bases.named_children(&mut cursor) {
        let base = if base.kind() == "subscript" {
            base.child_by_field_name("value").unwrap_or(base)
        } else {
            base
        };
        if !matches!(base.kind(), "identifier" | "attribute") {
            continue;
        }
        let reference = file.qualify(file.text(base));
        if let Some(kind) = known_base(&reference).or_else(|| {
            classes
                .get(reference.as_str())
                .and_then(|node| model_kind(node, classes, files, visiting))
        }) {
            return Some(kind);
        }
        let (module, name) = reference
            .rsplit_once('.')
            .unwrap_or(("", reference.as_str()));
        if files
            .values()
            .any(|candidate| candidate.module == module && sqlalchemy_factory_base(candidate, name))
        {
            return Some("sqlalchemy");
        }
    }
    None
}

fn model_users<'a>(
    file: &PythonFile,
    node: Node<'_>,
    functions: &HashMap<usize, &'a str>,
    models: &HashMap<&str, &'a str>,
    owner: Option<&'a str>,
    uses: &mut BTreeSet<(&'a str, &'a str)>,
) {
    let owner = match node.kind() {
        "decorated_definition" => node
            .child_by_field_name("definition")
            .and_then(|def| functions.get(&def.start_byte()).copied()),
        "function_definition" => functions.get(&node.start_byte()).copied(),
        "class_definition" => None,
        _ => owner,
    };
    if let Some(owner) = owner
        && matches!(node.kind(), "identifier" | "attribute")
        && !node.parent().is_some_and(|parent| {
            ["name", "attribute", "left"]
                .iter()
                .any(|field| parent.child_by_field_name(*field) == Some(node))
                && matches!(
                    parent.kind(),
                    "function_definition"
                        | "attribute"
                        | "assignment"
                        | "keyword_argument"
                        | "typed_parameter"
                        | "typed_default_parameter"
                )
        })
        && let Some(&model) = models.get(file.qualify(file.text(node)).as_str())
    {
        uses.insert((owner, model));
    }
    if matches!(
        node.kind(),
        "import_statement" | "import_from_statement" | "string" | "comment"
    ) {
        return;
    }
    let mut cursor = node.walk();
    for child in node.named_children(&mut cursor) {
        model_users(file, child, functions, models, owner, uses);
    }
}

fn endpoints_reaching_model<'a>(
    graph: &'a HeadGraph,
    files: &BTreeMap<&str, PythonFile>,
    endpoints: Vec<ExtractedEndpoint>,
    mut users: HashSet<&'a str>,
) -> Vec<ExtractedEndpoint> {
    let mut callers: HashMap<_, Vec<_>> = HashMap::new();
    for edge in graph.edges.iter().filter(|e| e.relation == "CALLS") {
        callers
            .entry(edge.target.as_str())
            .or_default()
            .push(edge.source.as_str());
    }
    let mut pending: VecDeque<_> = users.iter().copied().collect();
    while let Some(id) = pending.pop_front() {
        for &caller in callers.get(id).into_iter().flatten() {
            if users.insert(caller) {
                pending.push_back(caller);
            }
        }
    }
    let mut functions: HashMap<_, Vec<_>> = HashMap::new();
    for node in graph
        .nodes
        .values()
        .filter(|n| n.kind == "Function" && !has_sensitive_segment(&n.file))
    {
        let name = node.label.rsplit('.').next().unwrap_or(&node.label);
        functions.entry(name).or_default().push(node);
    }
    endpoints
        .into_iter()
        .filter(|ep| {
            let handler_matches =
                functions
                    .get(ep.handler_name.as_str())
                    .is_some_and(|candidates| {
                        candidates.iter().any(|n| {
                            n.file == ep.relative_path
                                && n.byte_start >= ep.start_byte as i64
                                && n.byte_end <= ep.end_byte as i64
                                && users.contains(n.id.as_str())
                        })
                    });
            let django_matches = ep.framework == "django"
                && files.get(ep.relative_path.as_str()).is_some_and(|file| {
                    let Some(route_call) = file
                        .tree
                        .root_node()
                        .named_descendant_for_byte_range(ep.start_byte, ep.end_byte)
                    else {
                        return false;
                    };
                    let Some(view) = route_call
                        .child_by_field_name("arguments")
                        .and_then(|args| args.named_child(1))
                    else {
                        return false;
                    };
                    let target = file.text(view);
                    let name = file.qualify(target.strip_suffix(".as_view()").unwrap_or(target));
                    graph.nodes.values().any(|node| {
                        users.contains(node.id.as_str())
                            && (node.label == name
                                || (target.ends_with(".as_view()")
                                    && node.label.rsplit_once('.').is_some_and(
                                        |(owner, method)| {
                                            owner == name
                                                && matches!(
                                                    method,
                                                    "dispatch"
                                                        | "get"
                                                        | "head"
                                                        | "post"
                                                        | "put"
                                                        | "patch"
                                                        | "delete"
                                                        | "options"
                                                )
                                        },
                                    )))
                    })
                });
            handler_matches
                || django_matches
                || ep.depends.iter().chain(&ep.middlewares).any(|name| {
                    functions.get(name.as_str()).is_some_and(|candidates| {
                        let mut local = candidates.iter().filter(|n| n.file == ep.relative_path);
                        if let Some(node) = local.next() {
                            local.next().is_none() && users.contains(node.id.as_str())
                        } else {
                            candidates.len() == 1 && users.contains(candidates[0].id.as_str())
                        }
                    })
                })
        })
        .collect()
}

struct PythonSources<'a> {
    files: BTreeMap<&'a str, PythonFile>,
    classes: HashMap<&'a str, &'a GraphNode>,
    functions: BTreeMap<&'a str, HashMap<usize, &'a str>>,
}

fn load_python_sources<'a>(
    db: &StorageDb,
    workspace_id: &str,
    graph: &'a HeadGraph,
) -> Result<PythonSources<'a>, DomainError> {
    let mut parser = PythonParser::new()?;
    let mut files = BTreeMap::new();
    let mut by_file: HashMap<_, Vec<_>> = HashMap::new();
    for node in graph
        .nodes
        .values()
        .filter(|n| n.file.ends_with(".py") && !has_sensitive_segment(&n.file))
    {
        by_file.entry(node.file.as_str()).or_default().push(node);
    }
    for (&path, nodes) in &by_file {
        let Some(document) = nodes.iter().find(|n| n.kind == "File") else {
            continue;
        };
        let Ok(raw) = db.query_snapshot_source_json(workspace_id, &graph.snapshot_id, &document.id)
        else {
            continue;
        };
        let Ok(value) = serde_json::from_str::<Value>(&raw) else {
            continue;
        };
        let Some(source) = value["text"].as_str() else {
            continue;
        };
        let (parsed, tree) = parser.parse_with_tree(path, "", source.as_bytes())?;
        let module = parsed
            .decls
            .iter()
            .filter(|decl| decl.owner_decl_idx.is_none())
            .find_map(|decl| {
                nodes
                    .iter()
                    .find(|n| n.byte_start == decl.start as i64 && n.kind == decl.kind)
                    .and_then(|n| {
                        n.label
                            .strip_suffix(&decl.qualified_suffix)
                            .map(|prefix| prefix.trim_end_matches('.').to_string())
                    })
            })
            .unwrap_or_else(|| {
                if path == "__init__.py" {
                    return String::new();
                }
                path.trim_end_matches(".py")
                    .replace('/', ".")
                    .trim_end_matches(".__init__")
                    .to_string()
            });
        files.insert(
            path,
            PythonFile::new(source.to_string(), tree, parsed, module),
        );
    }
    let classes = graph
        .nodes
        .values()
        .filter(|n| n.kind == "Class" && files.contains_key(n.file.as_str()))
        .map(|n| (n.label.as_str(), n))
        .collect();
    let functions = by_file
        .into_iter()
        .map(|(path, nodes)| {
            let positions = nodes
                .into_iter()
                .filter(|n| n.kind == "Function")
                .filter_map(|n| {
                    usize::try_from(n.byte_start)
                        .ok()
                        .map(|start| (start, n.id.as_str()))
                })
                .collect();
            (path, positions)
        })
        .collect();
    Ok(PythonSources {
        files,
        classes,
        functions,
    })
}

pub(super) fn endpoint_model_edges(
    db: &StorageDb,
    workspace_id: &str,
    graph: &HeadGraph,
    selected: &BTreeSet<String>,
) -> Result<Vec<GraphEdge>, DomainError> {
    if selected.is_empty() {
        return Ok(Vec::new());
    }
    let sources = load_python_sources(db, workspace_id, graph)?;
    let models: HashMap<_, _> = sources
        .classes
        .iter()
        .filter(|(_, node)| {
            model_kind(node, &sources.classes, &sources.files, &mut HashSet::new()).is_some()
        })
        .map(|(&label, node)| (label, node.id.as_str()))
        .collect();
    let mut uses = BTreeSet::new();
    if !models.is_empty() {
        for (path, file) in &sources.files {
            let functions: HashMap<_, _> = sources.functions[path]
                .iter()
                .filter(|(_, id)| selected.contains(**id))
                .map(|(&start, &id)| (start, id))
                .collect();
            if !functions.is_empty() {
                model_users(
                    file,
                    file.tree.root_node(),
                    &functions,
                    &models,
                    None,
                    &mut uses,
                );
            }
        }
    }
    Ok(uses
        .into_iter()
        .map(|(source, target)| GraphEdge {
            id: format!("model-reference:{source}:{target}"),
            relation: "REFERENCES".to_string(),
            source: source.to_string(),
            target: target.to_string(),
        })
        .collect())
}

pub fn get_model_endpoints_json(
    db: &StorageDb,
    workspace_id: &str,
    model_identity: &str,
) -> Result<Value, DomainError> {
    let graph = load_head_graph(db, workspace_id)?;
    let model = graph
        .nodes
        .get(model_identity)
        .filter(|node| {
            node.kind == "Class" && node.file.ends_with(".py") && !has_sensitive_segment(&node.file)
        })
        .ok_or_else(|| {
            DomainError::new(
                ErrorCode::NotFound,
                "model class not found in head snapshot",
            )
        })?;
    let sources = load_python_sources(db, workspace_id, &graph)?;
    let framework = model_kind(model, &sources.classes, &sources.files, &mut HashSet::new());
    let mut endpoints = Vec::new();
    if framework.is_some() {
        let mut uses = BTreeSet::new();
        let models = HashMap::from([(model.label.as_str(), model.id.as_str())]);
        for (path, file) in &sources.files {
            model_users(
                file,
                file.tree.root_node(),
                &sources.functions[path],
                &models,
                None,
                &mut uses,
            );
        }
        if !uses.is_empty() {
            let routes = extract_endpoints_from_sources(
                sources
                    .files
                    .iter()
                    .map(|(&path, file)| (path, file.source.as_str())),
            );
            endpoints = endpoints_reaching_model(
                &graph,
                &sources.files,
                routes,
                uses.into_iter().map(|(user, _)| user).collect(),
            );
        }
    }
    Ok(json!({
        "snapshot_id": graph.snapshot_id,
        "model": { "identityId": model.id, "label": model.label, "file": model.file, "framework": framework },
        "endpoints": endpoints.iter().map(ExtractedEndpoint::to_json).collect::<Vec<_>>(),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::python::{PythonIndexOptions, PythonIndexer};
    use crate::semantic::{SemanticEngine, SessionManager, TOOL_NAMES, tool_schemas_json};
    use std::fs;

    #[test]
    fn resolves_model_aliases_and_transitive_http_access_through_the_mcp_tool() {
        let root = std::env::temp_dir().join(format!("ae-model-endpoints-{}", std::process::id()));
        fs::create_dir_all(&root).unwrap();
        for (path, source) in [
            (
                "models.py",
                "from pydantic import BaseModel as Schema\nfrom django.db import models as db\nfrom sqlalchemy.orm import declarative_base as make_base\nfrom sqlmodel import SQLModel\nBase = make_base()\nclass Input(Schema): pass\nclass Account(db.Model): pass\nclass Record(Base): pass\nclass Product(SQLModel, table=True): pass\nclass Ordinary: pass\n",
            ),
            (
                "service.py",
                "from models import Input as Payload\nimport models as orm\ndef create():\n    return Payload()\ndef all_accounts():\n    return orm.Account.objects.all()\ndef products():\n    return orm.Product()\n",
            ),
            (
                "routes.py",
                "from fastapi import FastAPI\nfrom models import Record, Input\nfrom service import create, all_accounts, products\napp = FastAPI()\n@app.post('/input')\ndef submit():\n    return create()\n@app.get('/records')\ndef get_records():\n    return Record()\n@app.get('/products')\ndef get_products():\n    return products()\n@app.get('/other')\ndef other():\n    return 'Input'\ndef accounts():\n    return all_accounts()\n",
            ),
            (
                "urls.py",
                "from django.urls import path\nimport routes as views\nurlpatterns = [path('accounts/', views.accounts)]\n",
            ),
        ] {
            fs::write(root.join(path), source).unwrap();
        }
        let mut db = StorageDb::open_in_memory().unwrap();
        let options = PythonIndexOptions {
            workspace_id: "ws-model".into(),
            ..Default::default()
        };
        let bundle = PythonIndexer::new()
            .unwrap()
            .index_workspace(&root, &options)
            .unwrap();
        db.publish_snapshot(&bundle.to_publish_request(None, None, vec![], vec![]))
            .unwrap();
        let graph = load_head_graph(&db, "ws-model").unwrap();
        let mut sessions = SessionManager::new();
        let (_, token) = sessions.create_session("ws-model").unwrap();
        let schemas = tool_schemas_json();
        assert_eq!(
            schemas
                .as_array()
                .unwrap()
                .iter()
                .map(|v| v["name"].as_str().unwrap())
                .collect::<Vec<_>>(),
            TOOL_NAMES
        );

        for (name, framework, route) in [
            ("Input", "pydantic", "/input"),
            ("Account", "django", "/accounts"),
            ("Record", "sqlalchemy", "/records"),
            ("Product", "sqlmodel", "/products"),
        ] {
            let model = graph
                .nodes
                .values()
                .find(|n| n.label == format!("models.{name}"))
                .unwrap();
            let result = SemanticEngine::call_tool(
                &db,
                &mut sessions,
                None,
                &token,
                "model-query",
                "get_model_endpoints",
                &json!({
                    "model_identity": model.id,
                }),
            )
            .unwrap();
            assert_eq!(result["model"]["framework"], framework, "{name}");
            let endpoints = result["endpoints"].as_array().unwrap();
            assert_eq!(endpoints.len(), 1, "{name}: {endpoints:?}");
            assert_eq!(endpoints[0]["normalizedPath"], route, "{name}");
            let forward = super::super::impact::get_endpoint_chain_json(
                &db,
                "ws-model",
                &root,
                endpoints[0]["endpointId"].as_str().unwrap(),
                6,
            )
            .unwrap();
            assert!(
                forward["steps"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|step| { step["stage"] == "model" && step["id"] == model.id }),
                "{name}: {forward}"
            );
        }
        let ordinary = graph
            .nodes
            .values()
            .find(|n| n.label == "models.Ordinary")
            .unwrap();
        let result = get_model_endpoints_json(&db, "ws-model", &ordinary.id).unwrap();
        assert!(result["model"]["framework"].is_null());
        assert_eq!(result["endpoints"], json!([]));
        fs::remove_dir_all(root).unwrap();
    }
}
