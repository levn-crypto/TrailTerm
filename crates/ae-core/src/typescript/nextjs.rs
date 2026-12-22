//! Next.js file-based HTTP endpoints for App Router and Pages API routes.

use super::config::TypeScriptConfig;
use super::facts::{Export, ModuleFacts, extract};
use super::indexer::{resolve_export, resolve_module};
use super::parser::{TypeScriptDialect, TypeScriptParser};
use super::read_script;
use crate::python::endpoints::{EndpointSource, ExtractedEndpoint, normalize_route_path};
use ae_domain::sha256::sha256_prefixed;
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::path::Path;

const APP_METHODS: &[&str] = &["GET", "POST", "PUT", "PATCH", "DELETE", "HEAD", "OPTIONS"];

#[derive(Clone, Copy)]
enum Router {
    App,
    Pages,
}

struct RouteFile<'a> {
    path: &'a str,
    raw_path: String,
    normalized_path: String,
    router: Router,
}

fn route_file<'a>(path: &'a str, app: &str, pages: &str) -> Option<RouteFile<'a>> {
    let (router, mut segments) = if let Some(relative) = path.strip_prefix(app) {
        let mut parts: Vec<_> = relative.split('/').collect();
        if !matches!(
            parts.pop(),
            Some("route.js" | "route.jsx" | "route.ts" | "route.tsx")
        ) {
            return None;
        }
        let mut route = Vec::new();
        for part in parts {
            if part.starts_with('_')
                || part.starts_with('@')
                || part.starts_with("(.)")
                || part.starts_with("(..)")
                || part.starts_with("(...)")
            {
                return None;
            }
            if !(part.starts_with('(') && part.ends_with(')')) {
                route.push(part);
            }
        }
        (Router::App, route)
    } else if let Some(relative) = path.strip_prefix(pages) {
        let path = relative
            .strip_suffix(".ts")
            .or_else(|| relative.strip_suffix(".js"))?;
        if path.ends_with(".d") {
            return None;
        }
        let mut route: Vec<_> = path.split('/').collect();
        if route.last() == Some(&"index") {
            route.pop();
        }
        (Router::Pages, route)
    } else {
        return None;
    };
    if matches!(router, Router::Pages) {
        segments.insert(0, "api");
    }
    let raw_path = format!("/{}", segments.join("/"));
    let normalized_path = segments
        .iter()
        .map(|segment| {
            if segment.starts_with('[') && segment.ends_with(']') {
                "{param}"
            } else {
                *segment
            }
        })
        .collect::<Vec<_>>()
        .join("/");
    Some(RouteFile {
        path,
        raw_path,
        normalized_path: normalize_route_path(&normalized_path),
        router,
    })
}

fn parse_facts(root: &Path, path: &str, parser: &mut TypeScriptParser) -> Option<ModuleFacts> {
    let source = read_script(root, path)?;
    let tree = parser
        .parse(TypeScriptDialect::detect(path)?, &source)
        .ok()?;
    Some(extract(&tree, &source))
}

fn export_names(router: Router) -> &'static [&'static str] {
    match router {
        Router::App => APP_METHODS,
        Router::Pages => &["default"],
    }
}

fn external_module<'a>(facts: &'a ModuleFacts, export: &'a Export) -> Option<&'a str> {
    match export {
        Export::ReExport { module, .. } => Some(module),
        Export::Local(local) => facts
            .imports
            .iter()
            .find(|binding| !binding.type_only && binding.local == *local)
            .map(|binding| binding.module.as_str()),
    }
}

fn load_export_dependencies(
    root: &Path,
    sources: &[String],
    parser: &mut TypeScriptParser,
    config: &TypeScriptConfig,
    modules: &mut BTreeMap<String, ModuleFacts>,
) {
    let paths: BTreeMap<_, _> = sources.iter().cloned().map(|path| (path, ())).collect();
    let mut pending: VecDeque<_> = modules.keys().cloned().collect();
    let mut visited = BTreeSet::new();
    while let Some(path) = pending.pop_front() {
        if !visited.insert(path.clone()) {
            continue;
        }
        let facts = &modules[&path];
        let dependencies: BTreeSet<_> = facts
            .exports
            .values()
            .filter_map(|export| external_module(facts, export))
            .filter_map(|specifier| resolve_module(&path, specifier, config, &paths))
            .collect();
        for dep in dependencies {
            if !modules.contains_key(dep) {
                modules.insert(
                    dep.into(),
                    parse_facts(root, dep, parser).unwrap_or_default(),
                );
                pending.push_back(dep.into());
            }
        }
    }
}

pub(super) fn extract_workspace_nextjs_endpoints(
    root: &Path,
    sources: &[String],
) -> Vec<ExtractedEndpoint> {
    // Next's root app and pages directories take precedence over their src counterparts.
    let app = if root.join("app").is_dir() {
        "app/"
    } else {
        "src/app/"
    };
    let pages = if root.join("pages").is_dir() {
        "pages/api/"
    } else {
        "src/pages/api/"
    };
    let routes: Vec<_> = sources
        .iter()
        .filter_map(|path| route_file(path, app, pages))
        .collect();
    if routes.is_empty() {
        return Vec::new();
    }

    let Ok(mut parser) = TypeScriptParser::new() else {
        return Vec::new();
    };
    let mut modules: BTreeMap<_, _> = routes
        .iter()
        .filter_map(|route| {
            parse_facts(root, route.path, &mut parser).map(|facts| (route.path.to_string(), facts))
        })
        .collect();
    let config = TypeScriptConfig::load(root, "tsconfig.json").unwrap_or_default();
    let imports_required = routes.iter().any(|route| {
        modules.get(route.path).is_some_and(|facts| {
            export_names(route.router).iter().any(|name| {
                facts
                    .exports
                    .get(*name)
                    .and_then(|export| external_module(facts, export))
                    .is_some()
            })
        })
    });
    if imports_required {
        load_export_dependencies(root, sources, &mut parser, &config, &mut modules);
    }
    routes
        .iter()
        .flat_map(|route| {
            export_names(route.router)
                .iter()
                .filter_map(|name| endpoint(route, name, &config, &modules))
        })
        .collect()
}

fn endpoint(
    route: &RouteFile<'_>,
    export_name: &str,
    config: &TypeScriptConfig,
    modules: &BTreeMap<String, ModuleFacts>,
) -> Option<ExtractedEndpoint> {
    let entry = modules.get(route.path)?;
    entry.exports.get(export_name)?;
    let mut handler_name = export_name;
    let mut status = "partial";
    let mut site = EndpointSource {
        relative_path: route.path.into(),
        start_byte: 0,
        end_byte: 0,
    };
    if let Some((path, name)) = resolve_export(route.path, export_name, config, modules) {
        let mut declarations = modules
            .get(path)?
            .declarations
            .iter()
            .filter(|decl| decl.name == name);
        if let Some(decl) = declarations.next() {
            if decl.kind != "Function" && !decl.dynamic_callable {
                return None;
            }
            handler_name = name;
            site = EndpointSource {
                relative_path: path.into(),
                start_byte: decl.span.start,
                end_byte: decl.span.end,
            };
            if decl.kind == "Function" && declarations.next().is_none() {
                status = "resolved";
            }
        }
    }
    let method = if matches!(route.router, Router::Pages) {
        "ANY"
    } else {
        export_name
    };
    let id_seed = format!("nextjs:v1|{}|{}|{}", route.path, method, route.raw_path);
    Some(ExtractedEndpoint {
        endpoint_id: sha256_prefixed(id_seed.as_bytes()),
        framework: "nextjs",
        http_method: method.into(),
        raw_path: route.raw_path.clone(),
        normalized_path: route.normalized_path.clone(),
        handler_name: handler_name.into(),
        relative_path: site.relative_path,
        start_byte: site.start_byte,
        end_byte: site.end_byte,
        resolution_status: status,
        middlewares: Vec::new(),
        middleware_sources: Vec::new(),
        depends: Vec::new(),
        tags: Vec::new(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::graph::{endpoints::extract_workspace_endpoints, impact::get_endpoint_chain_json};
    use crate::python::{PythonIndexOptions, PythonIndexer};
    use crate::storage::StorageDb;
    use crate::typescript::indexer::TypeScriptIndexer;
    use std::fs;

    fn write(root: &Path, file: &str, text: &str) {
        let path = root.join(file);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    #[test]
    fn app_and_pages_routes_link_static_exports_to_handler_and_service_nodes() {
        let root = std::env::temp_dir().join(format!("ae-nextjs-routes-{}", std::process::id()));
        let app_file = "src/app/(public)/api/team/[id]/route.ts";
        for (file, text) in [
            (
                "tsconfig.json",
                r#"{"compilerOptions":{"baseUrl":".","paths":{"@server/*":["src/*"]}}}"#,
            ),
            (
                app_file,
                "import { createTeam } from '@server/team';\nexport { lookup as GET } from '@server/routes';\nexport const POST = (async () => createTeam());\nexport function OPTIONS() { return null; }\nexport const DELETE = withAuth(createTeam);\nexport const PATCH = 1;\n",
            ),
            (
                "src/routes.ts",
                "export { fetchTeam as lookup } from './team';\n",
            ),
            (
                "src/team.ts",
                "import { fetchRecord } from './db';\nexport function fetchTeam() { return fetchRecord(); }\nexport function createTeam() { return 1; }\n",
            ),
            (
                "src/db.ts",
                "export function fetchRecord() { return 'team'; }\n",
            ),
            (
                "src/app/(public)/api/docs/[...slug]/route.jsx",
                "export const HEAD = () => null;\n",
            ),
            (
                "src/app/_private/route.ts",
                "export function GET() { return null; }\n",
            ),
            (
                "src/app/(.)intercept/route.ts",
                "export function GET() { return null; }\n",
            ),
            (
                "src/pages/api/index.js",
                "export default function handler(req, res) { return res.json({ ok: true }); }\n",
            ),
            (
                "src/pages/api/exports/[[...name]].js",
                "import { fetchRecord } from '../../../db';\nexport default (req, res) => res.json(fetchRecord());\n",
            ),
            (
                "src/pages/api/status/index.ts",
                "export default function (req, res) { return res.status(200).end(); }\n",
            ),
            (
                "src/pages/api/named.ts",
                "export const helper = () => null;\n",
            ),
            (
                ".env_private/route.ts",
                "export function GET() { return null; }\n",
            ),
        ] {
            write(&root, file, text);
        }

        let endpoints = extract_workspace_endpoints(&root);
        let endpoint = |method: &str, path: &str| {
            endpoints
                .iter()
                .find(|ep| ep.http_method == method && ep.normalized_path == path)
                .unwrap()
        };
        assert_eq!(endpoints.len(), 8, "{endpoints:?}");
        let get = endpoint("GET", "/api/team/{param}");
        assert_eq!(get.raw_path, "/api/team/[id]");
        assert_eq!(get.relative_path, "src/team.ts");
        assert_eq!(get.handler_name, "fetchTeam");
        assert_eq!(get.resolution_status, "resolved");
        assert_eq!(
            endpoint("POST", "/api/team/{param}").resolution_status,
            "resolved"
        );
        assert_eq!(
            endpoint("DELETE", "/api/team/{param}").resolution_status,
            "partial"
        );
        assert_eq!(
            endpoint("HEAD", "/api/docs/{param}").raw_path,
            "/api/docs/[...slug]"
        );
        let pages = endpoint("ANY", "/api/exports/{param}");
        assert_eq!(pages.raw_path, "/api/exports/[[...name]]");
        assert_eq!(pages.handler_name, "default");
        assert_eq!(pages.resolution_status, "resolved");
        assert_eq!(endpoint("ANY", "/api/status").resolution_status, "resolved");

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
        for (endpoint, handler_file) in [
            (get, "src/team.ts"),
            (pages, "src/pages/api/exports/[[...name]].js"),
        ] {
            let chain = get_endpoint_chain_json(
                &db,
                &options.workspace_id,
                &root,
                &endpoint.endpoint_id,
                6,
            )
            .unwrap();
            let steps = chain["steps"].as_array().unwrap();
            assert!(
                steps.iter().any(|s| s["stage"] == "handler"
                    && s["file"] == handler_file
                    && s["id"].is_string()),
                "{chain}"
            );
            assert!(
                steps
                    .iter()
                    .any(|s| s["stage"] == "service" && s["label"] == "src.db.fetchRecord"),
                "{chain}"
            );
        }
        let original = fs::read_to_string(root.join(app_file)).unwrap();
        write(&root, app_file, &format!("// Unrelated edit\n{original}"));
        assert!(
            extract_workspace_endpoints(&root)
                .iter()
                .any(|ep| ep.endpoint_id == get.endpoint_id)
        );
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn root_router_folders_override_their_src_counterparts() {
        let root = std::env::temp_dir().join(format!("ae-nextjs-layout-{}", std::process::id()));
        for (file, text) in [
            ("app/route.ts", "export function GET() { return null; }"),
            (
                "src/app/shadowed/route.ts",
                "export function GET() { return null; }",
            ),
            ("pages/api/index.js", "export default () => null;"),
            ("src/pages/api/shadowed.js", "export default () => null;"),
        ] {
            write(&root, file, text);
        }
        let mut routes: Vec<_> = extract_workspace_endpoints(&root)
            .into_iter()
            .map(|ep| ep.raw_path)
            .collect();
        routes.sort();
        assert_eq!(routes, ["/", "/api"]);
        fs::remove_dir_all(root).unwrap();
    }
}
