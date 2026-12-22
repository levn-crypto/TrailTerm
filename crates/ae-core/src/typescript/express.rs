//! Static Express route registrations and mounted routers (`DEV-30-01`).

use super::config::TypeScriptConfig;
use super::facts::{
    Declaration, ModuleFacts, arguments, children, extract, field, own_calls, signature,
    string_literal, text,
};
use super::indexer::resolve_binding;
use super::parser::{TypeScriptDialect, TypeScriptParser};
use super::read_script;
use crate::python::endpoints::{
    EndpointSource, ExtractedEndpoint, join_route_prefix, normalize_route_path,
};
use ae_domain::sha256::sha256_prefixed;
use regex::Regex;
use std::collections::{BTreeMap, BTreeSet};
use std::ops::Range;
use std::path::Path;
use std::sync::OnceLock;
use tree_sitter::{Node, Tree};

#[derive(Default)]
pub(super) struct ExpressScan {
    // True for an application, false for a standalone Router.
    instances: BTreeMap<String, bool>,
    routes: Vec<Route>,
    mounts: Vec<Mount>,
    pub inline: Vec<Declaration>,
}

struct Route {
    receiver: String,
    method: &'static str,
    path: String,
    callbacks: Vec<Option<String>>,
    span: Range<usize>,
    occurrence: usize,
}

struct Mount {
    receiver: String,
    prefix: String,
    child: String,
}

struct File {
    facts: ModuleFacts,
    express: ExpressScan,
}

fn http_method(method: &str) -> Option<&'static str> {
    match method {
        "get" => Some("GET"),
        "post" => Some("POST"),
        "put" => Some("PUT"),
        "patch" => Some("PATCH"),
        "delete" => Some("DELETE"),
        "head" => Some("HEAD"),
        "options" => Some("OPTIONS"),
        "all" => Some("ANY"),
        _ => None,
    }
}

fn literal_path<'a>(node: Node<'_>, source: &'a [u8]) -> Option<&'a str> {
    string_literal(node, source)
        .filter(|path| path.starts_with('/') && !path.chars().any(char::is_control))
}

fn constructor(call: Node<'_>, source: &[u8], imports: &BTreeMap<&str, &str>) -> Option<bool> {
    if call.kind() != "call_expression" {
        return None;
    }
    let function = call.child_by_field_name("function")?;
    match function.kind() {
        "identifier" => match *imports.get(text(function, source))? {
            "default" => Some(true),
            "Router" => Some(false),
            _ => None,
        },
        "member_expression"
            if field(function, "property", source) == "Router"
                && matches!(
                    imports.get(field(function, "object", source)),
                    Some(&"default" | &"*")
                ) =>
        {
            Some(false)
        }
        _ => None,
    }
}

fn flatten_callbacks<'a>(nodes: &[Node<'a>], depth: usize, out: &mut Vec<Node<'a>>) {
    for node in nodes {
        if node.kind() == "array" && depth < 8 {
            flatten_callbacks(&children(*node), depth + 1, out);
        } else if node.kind() != "comment" {
            out.push(*node);
        }
    }
}

pub(super) fn scan(tree: &Tree, source: &[u8], module: &ModuleFacts) -> ExpressScan {
    let mut result = ExpressScan::default();
    if module.syntax_error.is_some() {
        return result;
    }
    let imports: BTreeMap<_, _> = module
        .imports
        .iter()
        .filter(|binding| binding.module == "express" && !binding.type_only)
        .map(|binding| (binding.local.as_str(), binding.name.as_str()))
        .collect();
    if imports.is_empty() {
        return result;
    }

    let statements = children(tree.root_node());
    for statement in &statements {
        let decl = statement
            .child_by_field_name("declaration")
            .unwrap_or(*statement);
        if decl.kind() != "lexical_declaration" || field(decl, "kind", source) != "const" {
            continue;
        }
        for var in children(decl)
            .into_iter()
            .filter(|node| node.kind() == "variable_declarator")
        {
            let Some(name) = var
                .child_by_field_name("name")
                .filter(|node| node.kind() == "identifier")
            else {
                continue;
            };
            if let Some(app) = var
                .child_by_field_name("value")
                .and_then(|call| constructor(call, source, &imports))
            {
                result.instances.insert(text(name, source).into(), app);
            }
        }
    }

    let mut occurrences = BTreeMap::<(&str, &str, &str), usize>::new();
    for statement in statements
        .into_iter()
        .filter(|node| node.kind() == "expression_statement")
    {
        let Some(call) = statement
            .named_child(0)
            .filter(|node| node.kind() == "call_expression")
        else {
            continue;
        };
        let Some(fun) = call
            .child_by_field_name("function")
            .filter(|node| node.kind() == "member_expression")
        else {
            continue;
        };
        let receiver = field(fun, "object", source);
        if !result.instances.contains_key(receiver) {
            continue;
        }
        let operation = field(fun, "property", source);
        let args = arguments(call);
        if operation == "use" {
            let Some((first, rest)) = args.split_first() else {
                continue;
            };
            let (prefix, targets) = if let Some(prefix) = literal_path(*first, source) {
                (prefix, rest)
            } else if rest.is_empty() && first.kind() == "identifier" {
                ("/", args.as_slice())
            } else {
                continue;
            };
            for target in targets.iter().filter(|arg| arg.kind() == "identifier") {
                result.mounts.push(Mount {
                    receiver: receiver.into(),
                    prefix: prefix.into(),
                    child: text(*target, source).into(),
                });
            }
            continue;
        }
        let Some(method) = http_method(operation) else {
            continue;
        };
        let [path, handlers @ ..] = args.as_slice() else {
            continue;
        };
        let Some(path) = literal_path(*path, source) else {
            continue;
        };
        let mut callbacks = Vec::new();
        flatten_callbacks(handlers, 0, &mut callbacks);
        if callbacks.is_empty() {
            continue;
        }
        let count = occurrences.entry((receiver, operation, path)).or_default();
        *count += 1;
        let callbacks = callbacks
            .into_iter()
            .enumerate()
            .map(|(index, node)| match node.kind() {
                "identifier" => Some(text(node, source).to_string()),
                "arrow_function" | "function_expression" | "generator_function" => {
                    let label = format!("{receiver} {method} {path} #{}.{}", *count, index + 1);
                    result.inline.push(Declaration {
                        name: label.clone(),
                        kind: "Function",
                        signature: signature(node, source),
                        span: node.byte_range(),
                        calls: own_calls(node, source),
                        dynamic_callable: false,
                    });
                    Some(label)
                }
                _ => None,
            })
            .collect();
        result.routes.push(Route {
            receiver: receiver.into(),
            method,
            path: path.into(),
            callbacks,
            span: call.byte_range(),
            occurrence: *count,
        });
    }
    result
}

type RouterRef<'a> = (&'a str, &'a str);

fn prefixes<'a>(
    router: RouterRef<'a>,
    modules: &BTreeMap<String, File>,
    parents: &BTreeMap<RouterRef<'a>, Vec<(RouterRef<'a>, &'a str)>>,
    active: &mut BTreeSet<RouterRef<'a>>,
    remaining: &mut usize,
) -> BTreeSet<String> {
    if *remaining == 0 || active.len() >= 32 || !active.insert(router) {
        return BTreeSet::new();
    }
    *remaining -= 1;
    let roots = if let Some(mounts) = parents.get(&router) {
        mounts
            .iter()
            .flat_map(|(parent, prefix)| {
                prefixes(*parent, modules, parents, active, remaining)
                    .into_iter()
                    .map(|base| join_route_prefix(&base, prefix))
            })
            .collect()
    } else if modules[router.0].express.instances[router.1] {
        BTreeSet::from([String::new()])
    } else {
        BTreeSet::new()
    };
    active.remove(&router);
    roots
}

fn callable(
    path: &str,
    name: &str,
    config: &TypeScriptConfig,
    modules: &BTreeMap<String, File>,
) -> Option<EndpointSource> {
    let (path, name) = resolve_binding(path, name, config, modules, |file| &file.facts)?;
    let mut declarations = modules[path]
        .facts
        .declarations
        .iter()
        .filter(|decl| decl.kind == "Function" && decl.name == name);
    let decl = declarations.next()?;
    if declarations.next().is_some() {
        return None;
    }
    Some(EndpointSource {
        relative_path: path.into(),
        start_byte: decl.span.start,
        end_byte: decl.span.end,
    })
}

fn normalize_express_route(raw: &str) -> String {
    static PARAMETER: OnceLock<Regex> = OnceLock::new();
    let params = PARAMETER.get_or_init(|| {
        Regex::new(r":[A-Za-z_$][A-Za-z0-9_$]*").expect("Express parameter pattern")
    });
    normalize_route_path(&params.replace_all(raw, "{param}"))
}

fn parse_script(parser: &mut TypeScriptParser, path: &str, source: &[u8]) -> Option<File> {
    let tree = parser
        .parse(TypeScriptDialect::detect(path)?, source)
        .ok()?;
    let mut facts = extract(&tree, source);
    let mut express = scan(&tree, source, &facts);
    facts.declarations.append(&mut express.inline);
    Some(File { facts, express })
}

pub(super) fn extract_workspace_express_endpoints(
    root: &Path,
    sources: &[String],
) -> Vec<ExtractedEndpoint> {
    let Ok(mut parser) = TypeScriptParser::new() else {
        return Vec::new();
    };
    let config = TypeScriptConfig::load(root, "tsconfig.json").unwrap_or_default();
    let mut modules = BTreeMap::new();
    let mut unresolved_sources = Vec::new();
    for path in sources {
        let Some(source) = read_script(root, path) else {
            continue;
        };
        if source
            .windows(9)
            .any(|window| window == b"'express'" || window == b"\"express\"")
        {
            if let Some(file) = parse_script(&mut parser, path, &source) {
                modules.insert(path.clone(), file);
            }
        } else {
            unresolved_sources.push(path);
        }
    }
    if modules.values().all(|file| file.express.routes.is_empty()) {
        return Vec::new();
    }
    for path in unresolved_sources {
        if let Some(source) = read_script(root, path)
            && let Some(file) = parse_script(&mut parser, path, &source)
        {
            modules.insert(path.clone(), file);
        }
    }

    let mut parents: BTreeMap<_, Vec<_>> = BTreeMap::new();
    for (path, file) in &modules {
        for mount in &file.express.mounts {
            if let Some((target_path, target_name)) =
                resolve_binding(path, &mount.child, &config, &modules, |file| &file.facts)
                && modules[target_path]
                    .express
                    .instances
                    .contains_key(target_name)
            {
                parents
                    .entry((target_path, target_name))
                    .or_default()
                    .push((
                        (path.as_str(), mount.receiver.as_str()),
                        mount.prefix.as_str(),
                    ));
            }
        }
    }

    let mut endpoints = Vec::new();
    for (path, file) in &modules {
        for route in &file.express.routes {
            let mut prefixes = prefixes(
                (path, &route.receiver),
                &modules,
                &parents,
                &mut BTreeSet::new(),
                &mut 256,
            );
            let unmounted = prefixes.is_empty();
            if unmounted {
                prefixes.insert(String::new());
            }
            let (handler, middlewares) = route.callbacks.split_last().expect("route has a handler");
            let handler = handler.as_deref();
            let location = handler.and_then(|name| callable(path, name, &config, &modules));
            let middleware_sources: Vec<_> = middlewares
                .iter()
                .map(|name| {
                    name.as_deref()
                        .and_then(|name| callable(path, name, &config, &modules))
                })
                .collect();
            for prefix in prefixes {
                let raw_path = join_route_prefix(&prefix, &route.path);
                let normalized_path = normalize_express_route(&raw_path);
                let seed = format!(
                    "express:v1|{}|{}|{}|{}|{}|{}",
                    route.method, raw_path, path, route.receiver, route.path, route.occurrence
                );
                let resolved = !unmounted
                    && location.is_some()
                    && middleware_sources.iter().all(Option::is_some);
                endpoints.push(ExtractedEndpoint {
                    endpoint_id: sha256_prefixed(seed.as_bytes()),
                    framework: "express",
                    http_method: route.method.into(),
                    raw_path,
                    normalized_path,
                    handler_name: handler.unwrap_or_default().into(),
                    relative_path: location
                        .as_ref()
                        .map_or_else(|| path.clone(), |loc| loc.relative_path.clone()),
                    start_byte: location
                        .as_ref()
                        .map_or(route.span.start, |loc| loc.start_byte),
                    end_byte: location.as_ref().map_or(route.span.end, |loc| loc.end_byte),
                    resolution_status: if resolved { "resolved" } else { "partial" },
                    middlewares: middlewares
                        .iter()
                        .map(|name| name.clone().unwrap_or_default())
                        .collect(),
                    middleware_sources: middleware_sources.clone(),
                    depends: Vec::new(),
                    tags: Vec::new(),
                });
            }
        }
    }
    endpoints
}

#[cfg(test)]
mod tests {
    use crate::graph::{endpoints::extract_workspace_endpoints, impact::get_endpoint_chain_json};
    use crate::python::{PythonIndexOptions, PythonIndexer};
    use crate::storage::StorageDb;
    use crate::typescript::indexer::TypeScriptIndexer;
    use std::fs;

    #[test]
    fn routes_link_mounted_typescript_routers_and_commonjs_handlers_to_calls() {
        let root = std::env::temp_dir().join(format!("ae-express-routes-{}", std::process::id()));
        fs::create_dir_all(&root).unwrap();
        for (path, code) in [
            (
                "server.ts",
                "import express from 'express';\nimport { router as api } from './routes.js';\nconst app = express();\napp.use('/v1', api);\napp.use('/v2', api);\napp.get('setting');\n",
            ),
            (
                "routes.ts",
                "import { Router as newRouter } from 'express';\nimport { requireSession as authorize, getUser as handle } from './handlers';\nimport { readUser } from './service';\nexport const router = newRouter();\nrouter.get('/users/:id', authorize, handle);\nrouter.post('/inline', (req, res) => res.json(readUser()));\nrouter.get('/dynamic', makeHandler());\nconst cache = new Map();\ncache.get('/false', handle);\n",
            ),
            (
                "handlers.ts",
                "import { readUser } from './service';\nexport function requireSession(req, res, next) { next(); }\nexport function getUser(req, res) { return res.json(readUser()); }\n",
            ),
            (
                "service.ts",
                "export function readUser() { return 'user'; }\n",
            ),
            (
                "jobs.cjs",
                "const express = require('express');\nconst { serve: handler } = require('./worker.cjs');\nconst app = express();\napp.all('/jobs', handler);\n",
            ),
            (
                "worker.cjs",
                "const { data } = require('./data.cjs');\nfunction serve(req, res) { return res.json(data()); }\nexports.serve = serve;\n",
            ),
            (
                "data.cjs",
                "function data() { return 1; }\nexports.data = data;\n",
            ),
            (
                ".env_private.ts",
                "import express from 'express'; const app = express(); app.get('/private', () => 1);",
            ),
        ] {
            fs::write(root.join(path), code).unwrap();
        }

        let endpoints = extract_workspace_endpoints(&root);
        assert_eq!(endpoints.len(), 7);
        let pick = |name: &str| {
            endpoints
                .iter()
                .find(|ep| ep.normalized_path == name)
                .unwrap()
        };
        let named = pick("/v1/users/{param}");
        assert_eq!(named.relative_path, "handlers.ts");
        assert_eq!(named.handler_name, "handle");
        assert_eq!(named.http_method, "GET");
        assert_eq!(named.resolution_status, "resolved");
        assert_ne!(named.endpoint_id, pick("/v2/users/{param}").endpoint_id);
        assert_eq!(pick("/jobs").http_method, "ANY");
        assert_eq!(pick("/v1/dynamic").resolution_status, "partial");

        let options = PythonIndexOptions::default();
        let mut indexed = PythonIndexer::new()
            .unwrap()
            .index_workspace(&root, &options)
            .unwrap();
        TypeScriptIndexer::new()
            .unwrap()
            .extend_workspace(&root, &options, &mut indexed)
            .unwrap();
        let mut db = StorageDb::open_in_memory().unwrap();
        db.publish_snapshot(&indexed.to_publish_request(None, None, vec![], vec![]))
            .unwrap();

        for (path, handler_file, service_label) in [
            ("/v1/users/{param}", "handlers.ts", "service.readUser"),
            ("/v2/inline", "routes.ts", "service.readUser"),
            ("/jobs", "worker.cjs", "data.data"),
        ] {
            let ep = pick(path);
            let chain =
                get_endpoint_chain_json(&db, &options.workspace_id, &root, &ep.endpoint_id, 6)
                    .unwrap();
            let steps = chain["steps"].as_array().unwrap();
            assert!(
                steps
                    .iter()
                    .any(|step| step["stage"] == "handler" && step["file"] == handler_file),
                "{path}: {chain}"
            );
            assert!(
                steps
                    .iter()
                    .any(|step| step["stage"] == "service" && step["label"] == service_label),
                "{path}: {chain}"
            );
            if path.contains("users") {
                assert!(steps.iter().any(|step| step["stage"] == "middleware"
                    && step["label"] == "handlers.requireSession"));
            }
        }
        let routes = fs::read_to_string(root.join("routes.ts")).unwrap();
        fs::write(
            root.join("routes.ts"),
            format!("// Unrelated edit\n{routes}"),
        )
        .unwrap();
        let refreshed = extract_workspace_endpoints(&root);
        assert!(
            refreshed
                .iter()
                .any(|ep| ep.endpoint_id == named.endpoint_id)
        );
        fs::remove_dir_all(root).unwrap();
    }
}
