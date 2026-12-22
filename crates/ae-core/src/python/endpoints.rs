//! Static Tree-sitter Python HTTP Endpoint Extractor for FastAPI, Flask, and Django (`DEV-27-01..03`).
//! Strictly pure static AST parsing — never imports or executes repository code.

use crate::search::{has_sensitive_segment, is_excluded_dir_name, is_sensitive_file_name};
use ae_domain::sha256::sha256_prefixed;
use regex::Regex;
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use tree_sitter::{Node, Parser};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EndpointSource {
    pub relative_path: String,
    pub start_byte: usize,
    pub end_byte: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExtractedEndpoint {
    pub endpoint_id: String,
    pub framework: &'static str,
    pub http_method: String,
    pub raw_path: String,
    pub normalized_path: String,
    pub handler_name: String,
    pub relative_path: String,
    pub start_byte: usize,
    pub end_byte: usize,
    pub resolution_status: &'static str, // "resolved" | "partial" | "unknown"
    pub middlewares: Vec<String>,
    pub middleware_sources: Vec<Option<EndpointSource>>,
    pub depends: Vec<String>,
    pub tags: Vec<String>,
}

impl ExtractedEndpoint {
    pub fn to_json(&self) -> Value {
        json!({
            "endpointId": self.endpoint_id,
            "framework": self.framework,
            "httpMethod": self.http_method,
            "rawPath": self.raw_path,
            "normalizedPath": self.normalized_path,
            "handlerName": self.handler_name,
            "relativePath": self.relative_path,
            "startByte": self.start_byte,
            "endByte": self.end_byte,
            "resolutionStatus": self.resolution_status,
            "middlewares": self.middlewares,
            "depends": self.depends,
            "tags": self.tags,
        })
    }
}

pub fn normalize_route_path(raw: &str) -> String {
    static RE_BRACES: OnceLock<Regex> = OnceLock::new();
    static RE_ANGLES: OnceLock<Regex> = OnceLock::new();
    let r1 = RE_BRACES.get_or_init(|| Regex::new(r"\{[^{}]+\}").unwrap());
    let r2 = RE_ANGLES.get_or_init(|| Regex::new(r"<[^<>]+>").unwrap());
    let s1 = r1.replace_all(raw.trim(), "{param}");
    let s2 = r2.replace_all(&s1, "{param}");
    let mut cleaned = String::new();
    let mut prev_slash = false;
    for ch in s2.chars() {
        if ch == '/' {
            if !prev_slash {
                cleaned.push('/');
            }
            prev_slash = true;
        } else {
            prev_slash = false;
            cleaned.push(ch);
        }
    }
    if !cleaned.starts_with('/') {
        cleaned.insert(0, '/');
    }
    if cleaned.len() > 1 && cleaned.ends_with('/') {
        cleaned.pop();
    }
    cleaned
}

pub(crate) fn join_route_prefix(prefix: &str, path: &str) -> String {
    let p = prefix.trim().trim_end_matches('/');
    let tail = path.trim();
    if p.is_empty() {
        if tail.starts_with('/') { tail.to_string() } else { format!("/{tail}") }
    } else if tail.is_empty() || tail == "/" {
        if p.starts_with('/') { p.to_string() } else { format!("/{p}") }
    } else {
        let lp = if p.starts_with('/') { p.to_string() } else { format!("/{p}") };
        format!("{lp}/{}", tail.trim_start_matches('/'))
    }
}

fn unquote_py_str(raw: &str) -> Option<(String, bool)> {
    let t = raw.trim();
    if t.starts_with(['f', 'F']) {
        let stripped = t.trim_start_matches(['f', 'F', 'r', 'R']).trim_matches(['"', '\'']);
        return Some((stripped.to_string(), true)); // dynamic f-string -> partial
    }
    let body = t.trim_start_matches(['r', 'R', 'u', 'U']);
    for q in ["\"\"\"", "'''", "\"", "'"] {
        if body.len() >= q.len() * 2 && body.starts_with(q) && body.ends_with(q) {
            return Some((body[q.len()..body.len() - q.len()].to_string(), false));
        }
    }
    None
}

fn node_text<'a>(node: Node<'_>, src: &'a [u8]) -> &'a str {
    node.utf8_text(src).unwrap_or("")
}

fn collect_py_files(root: &Path, dir: &Path, out: &mut Vec<(String, PathBuf)>) {
    let Ok(rd) = fs::read_dir(dir) else { return; };
    for entry in rd.flatten() {
        let Ok(ft) = entry.file_type() else { continue; };
        let name = entry.file_name().to_string_lossy().to_string();
        let path = entry.path();
        if ft.is_dir() {
            if !is_excluded_dir_name(&name) && !is_sensitive_file_name(&name) {
                collect_py_files(root, &path, out);
            }
        } else if ft.is_file() && name.ends_with(".py") && !is_sensitive_file_name(&name)
            && let Ok(rel) = path.strip_prefix(root)
        {
            out.push((rel.to_string_lossy().replace('\\', "/"), path));
        }
    }
}

type RouterMeta = (&'static str, String, Vec<String>, Vec<String>);

#[derive(Default)]
struct FileWebInfo {
    routers: HashMap<String, RouterMeta>, // var -> (fw, prefix, deps, tags)
    middlewares: Vec<String>,
    imports: HashMap<String, String>, // local_name -> module_rel_hint
    mounts: Vec<(String, String, String)>, // (target_var_or_mod, prefix, kind)
    raw_routes: Vec<RawRoute>,
    django_includes: Vec<(String, String)>, // (prefix, module_dot_path)
}

struct RawRoute {
    owner_var: String,
    framework: &'static str,
    http_method: String,
    path: String,
    partial: bool,
    handler_name: String,
    start_byte: usize,
    end_byte: usize,
    depends: Vec<String>,
}

fn extract_depends_names(text: &str) -> Vec<String> {
    static RE: OnceLock<Regex> = OnceLock::new();
    let re = RE.get_or_init(|| Regex::new(r"\b(?:Depends|Security)\(\s*([A-Za-z_][A-Za-z0-9_.]*)").unwrap());
    let mut out = Vec::new();
    for cap in re.captures_iter(text) {
        let name = cap[1].to_string();
        if !out.contains(&name) {
            out.push(name);
        }
    }
    out
}

fn extract_kw_str(call_text: &str, key: &str) -> Option<(String, bool)> {
    let pat = format!(r#"\b{key}\s*=\s*(f?["'][^"']*["'])"#);
    let re = Regex::new(&pat).ok()?;
    let m = re.captures(call_text)?.get(1)?.as_str();
    unquote_py_str(m)
}

fn parse_call_args(call: Node<'_>, src: &[u8]) -> Vec<String> {
    let mut args = Vec::new();
    let Some(arg_list) = call.child_by_field_name("arguments") else { return args; };
    let mut cur = arg_list.walk();
    for child in arg_list.named_children(&mut cur) {
        args.push(node_text(child, src).trim().to_string());
    }
    args
}

fn scan_python_file(rel: &str, src_str: &str) -> FileWebInfo {
    let mut info = FileWebInfo::default();
    let mut parser = Parser::new();
    if parser.set_language(&tree_sitter_python::LANGUAGE.into()).is_err() {
        return info;
    }
    let Some(tree) = parser.parse(src_str, None) else { return info; };
    let src = src_str.as_bytes();
    let root = tree.root_node();
    let mut stack = vec![root];

    while let Some(node) = stack.pop() {
        let kind = node.kind();
        if kind == "import_from_statement" {
            let txt = node_text(node, src);
            if let Some(rest) = txt.strip_prefix("from ")
                && let Some((mod_part, imp_part)) = rest.split_once(" import ")
            {
                let mod_clean = mod_part.trim().to_string();
                for item in imp_part.split(',') {
                    let item = item.trim();
                    let local = item.split(" as ").last().unwrap_or(item).trim();
                    if !local.is_empty() {
                        info.imports.insert(local.to_string(), mod_clean.clone());
                    }
                }
            }
        } else if kind == "assignment" {
            let txt = node_text(node, src);
            if let Some(left) = node.child_by_field_name("left")
                && let Some(right) = node.child_by_field_name("right")
            {
                let lhs = node_text(left, src).trim().to_string();
                let rhs = node_text(right, src).trim();
                if rhs.starts_with("FastAPI(") {
                    info.routers.insert(lhs, ("fastapi", String::new(), extract_depends_names(rhs), Vec::new()));
                } else if rhs.starts_with("APIRouter(") {
                    let prefix = extract_kw_str(rhs, "prefix").map(|x| x.0).unwrap_or_default();
                    info.routers.insert(lhs, ("fastapi", prefix, extract_depends_names(rhs), Vec::new()));
                } else if rhs.starts_with("Flask(") {
                    info.routers.insert(lhs, ("flask", String::new(), Vec::new(), Vec::new()));
                } else if rhs.starts_with("Blueprint(") {
                    let prefix = extract_kw_str(rhs, "url_prefix").map(|x| x.0).unwrap_or_default();
                    info.routers.insert(lhs, ("flask", prefix, Vec::new(), Vec::new()));
                } else if lhs == "urlpatterns" {
                    parse_django_urlpatterns(rel, right, src, &mut info);
                }
            }
            let _ = txt;
        } else if kind == "call" {
            inspect_call_node(node, src, &mut info);
        } else if kind == "decorated_definition" {
            inspect_decorated_def(rel, node, src, &mut info);
        }
        let mut w = node.walk();
        for ch in node.named_children(&mut w) {
            stack.push(ch);
        }
    }
    info
}

fn inspect_call_node(node: Node<'_>, src: &[u8], info: &mut FileWebInfo) {
    let Some(func) = node.child_by_field_name("function") else { return; };
    let ftxt = node_text(func, src).trim();
    let full = node_text(node, src);
    let args = parse_call_args(node, src);
    if ftxt.ends_with(".include_router") {
        if let Some(first) = args.first() {
            let prefix = extract_kw_str(full, "prefix").map(|x| x.0).unwrap_or_default();
            info.mounts.push((first.split('.').next().unwrap_or(first).to_string(), prefix, "fastapi".into()));
        }
    } else if ftxt.ends_with(".register_blueprint") {
        if let Some(first) = args.first() {
            let prefix = extract_kw_str(full, "url_prefix").map(|x| x.0).unwrap_or_default();
            info.mounts.push((first.split('.').next().unwrap_or(first).to_string(), prefix, "flask".into()));
        }
    } else if ftxt.ends_with(".add_middleware")
        && let Some(first) = args.first()
    {
        info.middlewares.push(first.trim().to_string());
    }
}

fn methods_arg_re() -> &'static Regex {
    static RE_M: OnceLock<Regex> = OnceLock::new();
    RE_M.get_or_init(|| Regex::new(r#"methods\s*=\s*\[([^\]]+)\]"#).unwrap())
}

fn inspect_decorated_def(_rel: &str, node: Node<'_>, src: &[u8], info: &mut FileWebInfo) {
    let Some(def_node) = node.child_by_field_name("definition") else { return; };
    let handler_name = def_node
        .child_by_field_name("name")
        .map(|n| node_text(n, src).trim().to_string())
        .unwrap_or_default();
    if handler_name.is_empty() {
        return;
    }
    let def_sig_text = def_node
        .child_by_field_name("parameters")
        .map(|n| node_text(n, src))
        .unwrap_or("");
    let sig_deps = extract_depends_names(def_sig_text);

    let mut w = node.walk();
    for ch in node.named_children(&mut w) {
        if ch.kind() != "decorator" {
            continue;
        }
        let dtxt = node_text(ch, src).trim().trim_start_matches('@');
        let Some((head, rest)) = dtxt.split_once('(') else { continue; };
        let Some((owner, method_raw)) = head.rsplit_once('.') else { continue; };
        let method_lc = method_raw.trim().to_ascii_lowercase();
        let owner = owner.trim();

        if method_lc == "middleware" || method_lc == "before_request" {
            info.middlewares.push(handler_name.clone());
            continue;
        }

        let is_http = matches!(
            method_lc.as_str(),
            "get" | "post" | "put" | "delete" | "patch" | "options" | "head" | "route" | "api_route"
        );
        if !is_http {
            continue;
        }

        let first_arg = rest.split([',', ')']).next().unwrap_or("").trim();
        let (path_val, partial) = match unquote_py_str(first_arg) {
            Some((s, p)) => (s, p),
            None => (first_arg.to_string(), true),
        };
        let fw = info
            .routers
            .get(owner)
            .map(|r| r.0)
            .unwrap_or(if method_lc == "route" { "flask" } else { "fastapi" });

        let mut methods = Vec::new();
        if method_lc == "route" || method_lc == "api_route" {
            let re = methods_arg_re();
            if let Some(caps) = re.captures(rest) {
                for tok in caps[1].split(',') {
                    if let Some((m, _)) = unquote_py_str(tok) {
                        methods.push(m.to_ascii_uppercase());
                    }
                }
            }
            if methods.is_empty() {
                methods.push("GET".into());
            }
        } else {
            methods.push(method_lc.to_ascii_uppercase());
        }

        let mut deps = extract_depends_names(rest);
        for d in &sig_deps {
            if !deps.contains(d) {
                deps.push(d.clone());
            }
        }

        for http_method in methods {
            info.raw_routes.push(RawRoute {
                owner_var: owner.to_string(),
                framework: fw,
                http_method,
                path: path_val.clone(),
                partial,
                handler_name: handler_name.clone(),
                start_byte: def_node.start_byte(),
                end_byte: def_node.end_byte(),
                depends: deps.clone(),
            });
        }
    }
}

fn parse_django_urlpatterns(_rel: &str, list_node: Node<'_>, src: &[u8], info: &mut FileWebInfo) {
    let mut stack = vec![list_node];
    while let Some(n) = stack.pop() {
        if n.kind() == "call" {
            let fn_name = n
                .child_by_field_name("function")
                .map(|f| node_text(f, src).trim())
                .unwrap_or("");
            if fn_name == "path" || fn_name == "re_path" || fn_name.ends_with(".path") {
                let args = parse_call_args(n, src);
                if args.len() >= 2 {
                    let (route, partial) = unquote_py_str(&args[0]).unwrap_or((args[0].clone(), true));
                    let target = args[1].trim();
                    if let Some(inc_inner) = target.strip_prefix("include(").and_then(|s| s.strip_suffix(')')) {
                        let first = inc_inner.split(',').next().unwrap_or("").trim();
                        if let Some((mod_name, _)) = unquote_py_str(first) {
                            info.django_includes.push((route, mod_name));
                        }
                    } else {
                        let clean_handler = target
                            .strip_suffix(".as_view()")
                            .unwrap_or(target)
                            .split('.')
                            .next_back()
                            .unwrap_or(target)
                            .trim()
                            .to_string();
                        info.raw_routes.push(RawRoute {
                            owner_var: "urlpatterns".into(),
                            framework: "django",
                            http_method: "ANY".into(),
                            path: route,
                            partial,
                            handler_name: clean_handler,
                            start_byte: n.start_byte(),
                            end_byte: n.end_byte(),
                            depends: Vec::new(),
                        });
                    }
                }
                continue;
            }
        }
        let mut w = n.walk();
        for ch in n.named_children(&mut w) {
            stack.push(ch);
        }
    }
}

fn mod_to_rel_candidates(mod_path: &str) -> Vec<String> {
    let base = mod_path.trim_start_matches('.').replace('.', "/");
    vec![format!("{base}.py"), format!("{base}/__init__.py")]
}

pub fn extract_workspace_endpoints(root: &Path) -> Vec<ExtractedEndpoint> {
    let mut py_files = Vec::new();
    collect_py_files(root, root, &mut py_files);
    py_files.sort_by(|a, b| a.0.cmp(&b.0));

    collect_endpoints(py_files.into_iter().filter_map(|(rel, path)| {
        let src = fs::read_to_string(path).ok()?;
        Some((rel.clone(), scan_python_file(&rel, &src)))
    }).collect())
}

pub(crate) fn extract_endpoints_from_sources<'a>(
    sources: impl Iterator<Item = (&'a str, &'a str)>,
) -> Vec<ExtractedEndpoint> {
    collect_endpoints(sources.filter(|(path, _)| !has_sensitive_segment(path))
        .map(|(path, source)| (path.to_string(), scan_python_file(path, source))).collect())
}

fn collect_endpoints(per_file: BTreeMap<String, FileWebInfo>) -> Vec<ExtractedEndpoint> {

    // Collect global middlewares & mounted prefixes per file
    let mut global_mws: Vec<String> = Vec::new();
    let mut file_mount_prefixes: HashMap<String, String> = HashMap::new();
    for info in per_file.values() {
        for mw in &info.middlewares {
            if !global_mws.contains(mw) {
                global_mws.push(mw.clone());
            }
        }
        for (target_var, prefix, _) in &info.mounts {
            if let Some(mod_hint) = info.imports.get(target_var) {
                for cand in mod_to_rel_candidates(mod_hint) {
                    if per_file.contains_key(&cand) && !prefix.is_empty() {
                        file_mount_prefixes.insert(cand, prefix.clone());
                    }
                }
            } else if !prefix.is_empty() {
                for (frel, finfo) in &per_file {
                    if finfo.routers.contains_key(target_var) {
                        file_mount_prefixes.insert(frel.clone(), prefix.clone());
                    }
                }
            }
        }
        for (d_prefix, d_mod) in &info.django_includes {
            for cand in mod_to_rel_candidates(d_mod) {
                if per_file.contains_key(&cand) {
                    file_mount_prefixes.insert(cand, d_prefix.clone());
                }
            }
        }
    }

    let mut out = Vec::new();
    let mut seen_ids = HashSet::new();
    for (rel, info) in &per_file {
        let mount_prefix = file_mount_prefixes.get(rel).cloned().unwrap_or_default();
        for route in &info.raw_routes {
            let (router_prefix, router_deps, tags) = info
                .routers
                .get(&route.owner_var)
                .map(|r| (r.1.clone(), r.2.clone(), r.3.clone()))
                .unwrap_or_default();
            let with_router = join_route_prefix(&router_prefix, &route.path);
            let full_raw = join_route_prefix(&mount_prefix, &with_router);
            let normalized = normalize_route_path(&full_raw);
            let id_seed = format!(
                "ep:v1|{}|{}|{}|{}|{}",
                route.framework, route.http_method, normalized, rel, route.handler_name
            );
            let endpoint_id = sha256_prefixed(id_seed.as_bytes());
            if !seen_ids.insert(endpoint_id.clone()) {
                continue;
            }
            let mut deps = router_deps;
            for d in &route.depends {
                if !deps.contains(d) {
                    deps.push(d.clone());
                }
            }
            out.push(ExtractedEndpoint {
                endpoint_id,
                framework: route.framework,
                http_method: route.http_method.clone(),
                raw_path: full_raw,
                normalized_path: normalized,
                handler_name: route.handler_name.clone(),
                relative_path: rel.clone(),
                start_byte: route.start_byte,
                end_byte: route.end_byte,
                resolution_status: if route.partial { "partial" } else { "resolved" },
                middlewares: global_mws.clone(),
                middleware_sources: Vec::new(),
                depends: deps,
                tags,
            });
        }
    }
    out.sort_by(|a, b| {
        a.normalized_path
            .cmp(&b.normalized_path)
            .then_with(|| a.http_method.cmp(&b.http_method))
            .then_with(|| a.relative_path.cmp(&b.relative_path))
    });
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn extracts_fastapi_flask_django_routes_and_partial_fstring() {
        let nonce = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
        let dir = std::env::temp_dir().join(format!("ae-ep-{nonce}"));
        fs::create_dir_all(dir.join("app")).unwrap();
        fs::write(
            dir.join("app/main.py"),
            "from fastapi import FastAPI\nfrom app.users import router as user_router\napp = FastAPI()\napp.include_router(user_router, prefix='/api')\n@app.middleware('http')\nasync def auth_mw(req, call_next):\n    return await call_next(req)\n",
        ).unwrap();
        fs::write(
            dir.join("app/users.py"),
            "from fastapi import APIRouter, Depends\nrouter = APIRouter(prefix='/users')\n@router.get('/{user_id}')\ndef get_user(user_id: int, db=Depends(get_db)):\n    return db\n@router.post(f'/dyn/{ver}')\ndef dyn_route():\n    return 1\n",
        ).unwrap();
        fs::write(
            dir.join("app/flask_bp.py"),
            "from flask import Blueprint\nbp = Blueprint('orders', __name__, url_prefix='/orders')\n@bp.route('/<int:oid>', methods=['GET', 'DELETE'])\ndef order_detail(oid):\n    return oid\n",
        ).unwrap();
        fs::write(
            dir.join("app/urls.py"),
            "from django.urls import path\nurlpatterns = [path('items/<uuid:pk>/', ItemView.as_view())]\n",
        ).unwrap();

        let eps = extract_workspace_endpoints(&dir);
        let fa = eps.iter().find(|e| e.handler_name == "get_user").expect("fastapi route");
        assert_eq!(fa.framework, "fastapi");
        assert_eq!(fa.http_method, "GET");
        assert_eq!(fa.normalized_path, "/api/users/{param}");
        assert_eq!(fa.depends, vec!["get_db"]);
        assert_eq!(fa.middlewares, vec!["auth_mw"]);
        assert_eq!(fa.resolution_status, "resolved");

        let dyn_ep = eps.iter().find(|e| e.handler_name == "dyn_route").expect("partial route");
        assert_eq!(dyn_ep.resolution_status, "partial");

        let fl = eps.iter().find(|e| e.handler_name == "order_detail" && e.http_method == "DELETE").expect("flask route");
        assert_eq!(fl.framework, "flask");
        assert_eq!(fl.normalized_path, "/orders/{param}");

        let dj = eps.iter().find(|e| e.handler_name == "ItemView").expect("django route");
        assert_eq!(dj.framework, "django");
        assert_eq!(dj.normalized_path, "/items/{param}");

        let _ = fs::remove_dir_all(&dir);
    }
}
