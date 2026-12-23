//! Query-time read-only cross-repository Star Map federation (`DEV-31` Phase 3).
//! Never merges SQLite databases: aggregates endpoints and matches frontend `fetch`/`axios`
//! callers across linked directories dynamically on demand, keeping `.env*` 100% blocked.

use super::endpoints::extract_workspace_endpoints;
use super::impact::{get_endpoint_chain_json, get_impact_radius_json};
use crate::fs::confined_index_source;
use crate::python::endpoints::ExtractedEndpoint;
use crate::python::indexer::discover_source_files;
use crate::search::has_sensitive_segment;
use crate::semantic::LinkedWorkspaceTarget;
use crate::storage::StorageDb;
use crate::typescript::indexer::is_script_source;
use crate::typescript::parser::{TypeScriptDialect, TypeScriptParser};
use crate::typescript::requests::extract_requests;
use ae_domain::error::{DomainError, ErrorCode};
use ae_domain::sha256::sha256_prefixed;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;

const MAX_CROSS_REPO_SCAN_FILES: usize = 400;
const MAX_CROSS_REPO_FILE_BYTES: u64 = 1024 * 1024;
const MAX_CROSS_REPO_CALLERS: usize = 40;

#[derive(Debug, Clone)]
struct CrossRepoHit {
    workspace_label: String,
    workspace_path: String,
    relative_path: String,
    api: &'static str,
    http_method: &'static str,
    normalized_path: String,
    start_byte: usize,
    end_byte: usize,
}

fn dir_key(path: &Path) -> String {
    let disp = crate::worktree::display_path(path).replace('\\', "/");
    let trimmed = disp.trim_end_matches('/');
    if cfg!(windows) {
        trimmed.to_ascii_lowercase()
    } else {
        trimmed.to_string()
    }
}

fn scan_directory_requests(
    root: &Path,
    label: &str,
    wanted_paths: &BTreeSet<String>,
) -> Vec<CrossRepoHit> {
    if wanted_paths.is_empty() || !root.is_dir() {
        return Vec::new();
    }
    let Ok(canon_root) = root.canonicalize() else {
        return Vec::new();
    };
    let mut files = Vec::new();
    let skip = BTreeSet::new();
    if discover_source_files(&canon_root, &canon_root, &skip, is_script_source, &mut files).is_err() {
        return Vec::new();
    }
    files.sort();
    let Ok(mut parser) = TypeScriptParser::new() else {
        return Vec::new();
    };
    let ws_path_str = crate::worktree::display_path(&canon_root);
    let mut hits = Vec::new();

    for rel in files.into_iter().take(MAX_CROSS_REPO_SCAN_FILES) {
        if hits.len() >= MAX_CROSS_REPO_CALLERS {
            break;
        }
        if has_sensitive_segment(&rel) {
            continue;
        }
        let Some(dialect) = TypeScriptDialect::detect(&rel) else {
            continue;
        };
        let Ok(safe_path) = confined_index_source(&canon_root, &rel) else {
            continue;
        };
        let Ok(meta) = fs::metadata(&safe_path) else {
            continue;
        };
        if meta.len() > MAX_CROSS_REPO_FILE_BYTES {
            continue;
        }
        let Ok(bytes) = fs::read(&safe_path) else {
            continue;
        };
        if !bytes.windows(5).any(|w| matches!(w, b"fetch" | b"axios")) {
            continue;
        }
        for site in extract_requests(&mut parser, dialect, &bytes) {
            if !wanted_paths.contains(&site.path) {
                continue;
            }
            hits.push(CrossRepoHit {
                workspace_label: label.to_string(),
                workspace_path: ws_path_str.clone(),
                relative_path: rel.clone(),
                api: site.api,
                http_method: site.method,
                normalized_path: site.path,
                start_byte: site.span.start,
                end_byte: site.span.end,
            });
            if hits.len() >= MAX_CROSS_REPO_CALLERS {
                break;
            }
        }
    }
    hits
}

pub fn list_linked_endpoints_json(
    active_label: &str,
    active_root: &Path,
    linked: &[LinkedWorkspaceTarget],
) -> Value {
    let mut out = Vec::new();
    let active_path_str = crate::worktree::display_path(active_root);
    for ep in extract_workspace_endpoints(active_root) {
        if has_sensitive_segment(&ep.relative_path) {
            continue;
        }
        let mut item = ep.to_json();
        if let Some(obj) = item.as_object_mut() {
            obj.insert("workspaceLabel".into(), json!(active_label));
            obj.insert("workspacePath".into(), json!(active_path_str));
            obj.insert("isLinked".into(), json!(false));
        }
        out.push(item);
    }
    for target in linked {
        if !target.root_path.is_dir() {
            continue;
        }
        let path_str = crate::worktree::display_path(&target.root_path);
        for ep in extract_workspace_endpoints(&target.root_path) {
            if has_sensitive_segment(&ep.relative_path) {
                continue;
            }
            let mut item = ep.to_json();
            if let Some(obj) = item.as_object_mut() {
                obj.insert("workspaceLabel".into(), json!(target.label));
                obj.insert("workspacePath".into(), json!(path_str));
                obj.insert("isLinked".into(), json!(true));
            }
            out.push(item);
        }
    }
    Value::Array(out)
}

fn match_endpoint_in_list<'a>(
    endpoints: &'a [ExtractedEndpoint],
    query: &str,
) -> Option<&'a ExtractedEndpoint> {
    let q = query.trim();
    if let Some(exact) = endpoints.iter().find(|e| e.endpoint_id == q) {
        return Some(exact);
    }
    let ql = q.to_ascii_lowercase();
    endpoints.iter().find(|e| {
        let full = format!("{} {}", e.http_method, e.raw_path).to_ascii_lowercase();
        let norm = format!("{} {}", e.http_method, e.normalized_path).to_ascii_lowercase();
        full == ql
            || norm == ql
            || e.raw_path.to_ascii_lowercase().contains(&ql)
            || e.normalized_path.to_ascii_lowercase().contains(&ql)
            || e.handler_name.to_ascii_lowercase() == ql
    })
}

fn build_fallback_endpoint_chain(
    ep: &ExtractedEndpoint,
    ws_label: &str,
    ws_path: &str,
) -> Value {
    let ep_node_id = format!("api-endpoint:{}", ep.endpoint_id);
    let topo = sha256_prefixed(format!("linked-fallback:{ep_node_id}").as_bytes());
    let mut ep_json = ep.to_json();
    if let Some(obj) = ep_json.as_object_mut() {
        obj.insert("workspaceLabel".into(), json!(ws_label));
        obj.insert("workspacePath".into(), json!(ws_path));
    }
    json!({
        "snapshotId": "linked-static",
        "endpoint": ep_json,
        "steps": [{
            "stage": "handler",
            "id": ep_node_id,
            "label": ep.handler_name,
            "file": ep.relative_path,
            "byteStart": ep.start_byte,
            "byteEnd": ep.end_byte,
            "workspaceLabel": ws_label,
            "workspacePath": ws_path,
        }],
        "frontendCalls": [],
        "recommendedTests": [],
        "unknownGaps": [],
        "subgraph": {
            "source": "real",
            "mode": "api",
            "hops": 2,
            "focusNodeId": ep_node_id,
            "snapshotId": "linked-static",
            "topologyHash": topo,
            "truncated": false,
            "nodes": [{
                "id": ep_node_id,
                "label": format!("[{ws_label}] {} {}", ep.http_method, ep.normalized_path),
                "kind": "HttpEndpoint",
                "file": ep.relative_path,
                "byteStart": ep.start_byte,
                "byteEnd": ep.end_byte,
                "workspaceLabel": ws_label,
                "workspacePath": ws_path,
                "x": 0.0,
                "y": 0.0,
                "size": 12,
                "color": "#d97706",
            }],
            "edges": [],
        }
    })
}

fn tag_owner_nodes_and_steps(chain: &mut Value, owner_label: &str, owner_path: &str) {
    if let Some(ep) = chain.get_mut("endpoint").and_then(Value::as_object_mut) {
        ep.insert("workspaceLabel".into(), json!(owner_label));
        ep.insert("workspacePath".into(), json!(owner_path));
    }
    if let Some(steps) = chain.get_mut("steps").and_then(Value::as_array_mut) {
        for st in steps {
            if let Some(obj) = st.as_object_mut() {
                obj.entry("workspaceLabel").or_insert_with(|| json!(owner_label));
                obj.entry("workspacePath").or_insert_with(|| json!(owner_path));
            }
        }
    }
    if let Some(nodes) = chain
        .get_mut("subgraph")
        .and_then(|s| s.get_mut("nodes"))
        .and_then(Value::as_array_mut)
    {
        for node in nodes {
            if let Some(obj) = node.as_object_mut() {
                obj.entry("workspaceLabel").or_insert_with(|| json!(owner_label));
                obj.entry("workspacePath").or_insert_with(|| json!(owner_path));
            }
        }
    }
}

fn append_cross_repo_callers_to_chain(
    chain: &mut Value,
    hits: &[CrossRepoHit],
    endpoint_id: &str,
    endpoint_method: &str,
) {
    if hits.is_empty() {
        return;
    }
    let ep_node_id = format!("api-endpoint:{endpoint_id}");
    let target_id = chain["subgraph"]["nodes"]
        .as_array()
        .and_then(|nodes| {
            nodes
                .iter()
                .find(|n| n["id"].as_str() == Some(ep_node_id.as_str()))
                .or_else(|| nodes.first())
                .and_then(|n| n["id"].as_str())
                .map(str::to_string)
        })
        .unwrap_or(ep_node_id);

    let mut extra_calls = Vec::new();
    let mut extra_nodes = Vec::new();
    let mut extra_edges = Vec::new();
    for (i, hit) in hits.iter().enumerate() {
        if endpoint_method != "ANY" && hit.http_method != endpoint_method {
            continue;
        }
        let key = format!("{}\0{}\0{}\0{}", hit.workspace_path, hit.relative_path, hit.start_byte, hit.end_byte);
        let site_id = format!("linked-api-request:{}", sha256_prefixed(key.as_bytes()));
        extra_calls.push(json!({
            "api": hit.api,
            "httpMethod": hit.http_method,
            "normalizedPath": hit.normalized_path,
            "relativePath": hit.relative_path,
            "startByte": hit.start_byte,
            "endByte": hit.end_byte,
            "callerLabel": format!("[{}] {}", hit.workspace_label, hit.relative_path),
            "workspaceLabel": hit.workspace_label,
            "workspacePath": hit.workspace_path,
            "status": "inferred",
            "candidates": [],
        }));
        let angle = (i as f64 + 1.0) * 0.9;
        extra_nodes.push(json!({
            "id": site_id,
            "label": format!("[{}] {} · {} {}", hit.workspace_label, hit.api, hit.http_method, hit.normalized_path),
            "kind": "ApiCall",
            "file": hit.relative_path,
            "byteStart": hit.start_byte,
            "byteEnd": hit.end_byte,
            "workspaceLabel": hit.workspace_label,
            "workspacePath": hit.workspace_path,
            "x": -34.0 - (i as f64 * 4.0),
            "y": angle.sin() * 24.0,
            "size": 8,
            "color": "#0d9488",
        }));
        let edge_id = sha256_prefixed(format!("CALLS_API\0{site_id}\0{target_id}").as_bytes());
        extra_edges.push(json!({
            "id": edge_id,
            "source": site_id,
            "target": target_id,
            "relation": "CALLS_API",
            "assertion": "inferred",
        }));
    }
    if extra_calls.is_empty() {
        return;
    }
    if let Some(arr) = chain.get_mut("frontendCalls").and_then(Value::as_array_mut) {
        arr.extend(extra_calls);
    }
    if let Some(nodes) = chain.get_mut("subgraph").and_then(|s| s.get_mut("nodes")).and_then(Value::as_array_mut) {
        nodes.extend(extra_nodes);
    }
    if let Some(edges) = chain.get_mut("subgraph").and_then(|s| s.get_mut("edges")).and_then(Value::as_array_mut) {
        edges.extend(extra_edges);
    }
    if let Some(sub) = chain.get_mut("subgraph").and_then(Value::as_object_mut) {
        let old = sub.get("topologyHash").and_then(Value::as_str).unwrap_or("");
        sub.insert(
            "topologyHash".into(),
            json!(sha256_prefixed(format!("{old}:linked:{}", hits.len()).as_bytes())),
        );
    }
}

#[allow(clippy::too_many_arguments)]
pub fn get_linked_endpoint_chain_json(
    active_db: Option<&StorageDb>,
    active_ws_id: &str,
    active_label: &str,
    active_root: &Path,
    linked: &[LinkedWorkspaceTarget],
    endpoint_query: &str,
    owner_workspace_path: Option<&str>,
    max_depth: usize,
) -> Result<Value, DomainError> {
    let active_path_str = crate::worktree::display_path(active_root);
    let mut candidates: Vec<(String, String, &Path, Option<&Path>)> = Vec::new();
    candidates.push((active_ws_id.to_string(), active_label.to_string(), active_root, None));
    for target in linked {
        candidates.push((
            target.workspace_id.clone(),
            target.label.clone(),
            target.root_path.as_path(),
            Some(target.db_path.as_path()),
        ));
    }

    let owner_filter = owner_workspace_path
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| dir_key(Path::new(s)));

    let mut matched: Option<(String, String, &Path, Option<&Path>, ExtractedEndpoint)> = None;
    for (ws_id, label, root, db_path) in &candidates {
        if let Some(ref want) = owner_filter
            && dir_key(root) != *want
        {
            continue;
        }
        let eps = extract_workspace_endpoints(root);
        if let Some(ep) = match_endpoint_in_list(&eps, endpoint_query) {
            matched = Some((ws_id.clone(), label.clone(), *root, *db_path, ep.clone()));
            break;
        }
    }
    let Some((owner_ws_id, owner_label, owner_root, owner_db_path, ep)) = matched else {
        return Err(DomainError::new(
            ErrorCode::NotFound,
            format!("No HTTP endpoint matching '{endpoint_query}' across active or linked directories"),
        ));
    };

    let owner_path_str = crate::worktree::display_path(owner_root);
    let mut chain = if owner_db_path.is_none() {
        match active_db {
            Some(db) => get_endpoint_chain_json(db, &owner_ws_id, owner_root, &ep.endpoint_id, max_depth)
                .unwrap_or_else(|_| build_fallback_endpoint_chain(&ep, &owner_label, &owner_path_str)),
            None => build_fallback_endpoint_chain(&ep, &owner_label, &owner_path_str),
        }
    } else if let Some(dbp) = owner_db_path
        && dbp.is_file()
        && let Ok(db) = StorageDb::open_read_only(dbp)
    {
        get_endpoint_chain_json(&db, &owner_ws_id, owner_root, &ep.endpoint_id, max_depth)
            .unwrap_or_else(|_| build_fallback_endpoint_chain(&ep, &owner_label, &owner_path_str))
    } else {
        build_fallback_endpoint_chain(&ep, &owner_label, &owner_path_str)
    };
    tag_owner_nodes_and_steps(&mut chain, &owner_label, &owner_path_str);

    // Scan all OTHER directories in the cluster for frontend fetch/axios callers!
    let owner_key = dir_key(owner_root);
    let mut wanted = BTreeSet::new();
    wanted.insert(ep.normalized_path.clone());
    let mut cross_hits = Vec::new();
    if dir_key(active_root) != owner_key {
        cross_hits.extend(scan_directory_requests(active_root, active_label, &wanted));
    }
    for target in linked {
        if dir_key(&target.root_path) != owner_key {
            cross_hits.extend(scan_directory_requests(&target.root_path, &target.label, &wanted));
        }
    }
    append_cross_repo_callers_to_chain(&mut chain, &cross_hits, &ep.endpoint_id, &ep.http_method);
    if let Some(obj) = chain.as_object_mut() {
        obj.insert("activePath".into(), json!(active_path_str));
    }
    Ok(chain)
}

pub fn get_linked_impact_radius_json(
    db: &StorageDb,
    workspace_id: &str,
    active_label: &str,
    workspace_root: &Path,
    linked: &[LinkedWorkspaceTarget],
    changed_files: &[String],
    identity_ids: &[String],
) -> Result<Value, DomainError> {
    let mut impact = get_impact_radius_json(db, workspace_id, workspace_root, changed_files, identity_ids)?;
    let affected = impact["affectedEndpoints"].as_array().cloned().unwrap_or_default();
    if affected.is_empty() || linked.is_empty() {
        if let Some(obj) = impact.as_object_mut() {
            obj.insert("crossRepoCallers".into(), json!([]));
        }
        return Ok(impact);
    }

    let mut wanted = BTreeSet::new();
    let mut ep_lookup = BTreeMap::new();
    for ep in &affected {
        if let (Some(method), Some(norm), Some(ep_id)) = (
            ep["httpMethod"].as_str(),
            ep["normalizedPath"].as_str(),
            ep["endpointId"].as_str(),
        ) {
            wanted.insert(norm.to_string());
            let handler = ep["handlerName"].as_str().unwrap_or("");
            let file = ep["relativePath"].as_str().unwrap_or("");
            // Keep ambiguous requests in the report without inventing a graph edge.
            ep_lookup.entry((method, norm)).and_modify(|v| *v = None)
                .or_insert(Some((ep_id, handler, file)));
        }
    }

    let active_key = dir_key(workspace_root);
    let mut hits = Vec::new();
    for target in linked {
        if dir_key(&target.root_path) != active_key {
            hits.extend(scan_directory_requests(&target.root_path, &target.label, &wanted));
        }
    }

    let mut callers_json = Vec::new();
    let mut extra_nodes = Vec::new();
    let mut extra_edges = Vec::new();
    let existing_nodes = impact["subgraph"]["nodes"].as_array().cloned().unwrap_or_default();

    for (i, hit) in hits.iter().enumerate() {
        let matched_ep = ep_lookup
            .get(&(hit.http_method, hit.normalized_path.as_str()))
            .or_else(|| ep_lookup.get(&("ANY", hit.normalized_path.as_str())));
        let Some(target) = matched_ep else {
            continue;
        };
        let (ep_id, handler_name, file) = target.unwrap_or_default();
        let key = format!("{}\0{}\0{}\0{}", hit.workspace_path, hit.relative_path, hit.start_byte, hit.end_byte);
        let site_id = format!("linked-impact-call:{}", sha256_prefixed(key.as_bytes()));
        callers_json.push(json!({
            "workspaceLabel": hit.workspace_label,
            "workspacePath": hit.workspace_path,
            "relativePath": hit.relative_path,
            "api": hit.api,
            "httpMethod": hit.http_method,
            "normalizedPath": hit.normalized_path,
            "startByte": hit.start_byte,
            "endByte": hit.end_byte,
            "targetEndpointId": ep_id,
        }));
        let target_node_id = existing_nodes
            .iter()
            .find(|n| {
                !handler_name.is_empty() && n["file"] == file && n["label"]
                    .as_str()
                    .is_some_and(|l| l == handler_name || l.ends_with(&format!(".{handler_name}")))
            })
            .and_then(|n| n["id"].as_str())
            .map(str::to_string);
        if let Some(target_id) = target_node_id {
            let angle = (i as f64 + 1.0) * 0.85;
            extra_nodes.push(json!({
                "id": site_id,
                "label": format!("[{}] {} · {} {}", hit.workspace_label, hit.api, hit.http_method, hit.normalized_path),
                "kind": "ApiCall",
                "file": hit.relative_path,
                "byteStart": hit.start_byte,
                "byteEnd": hit.end_byte,
                "workspaceLabel": hit.workspace_label,
                "workspacePath": hit.workspace_path,
                "x": -36.0 - (i as f64 * 4.0),
                "y": angle.sin() * 24.0,
                "size": 8,
                "color": "#0d9488",
            }));
            let edge_id = sha256_prefixed(format!("CALLS_API\0{site_id}\0{target_id}").as_bytes());
            extra_edges.push(json!({
                "id": edge_id,
                "source": site_id,
                "target": target_id,
                "relation": "CALLS_API",
                "assertion": "inferred",
            }));
        }
    }

    if let Some(nodes) = impact.get_mut("subgraph").and_then(|s| s.get_mut("nodes")).and_then(Value::as_array_mut) {
        let active_path = crate::worktree::display_path(workspace_root);
        for n in nodes.iter_mut() {
            if let Some(obj) = n.as_object_mut() {
                obj.entry("workspaceLabel").or_insert_with(|| json!(active_label));
                obj.entry("workspacePath").or_insert_with(|| json!(active_path));
            }
        }
        nodes.extend(extra_nodes);
    }
    if let Some(edges) = impact.get_mut("subgraph").and_then(|s| s.get_mut("edges")).and_then(Value::as_array_mut) {
        edges.extend(extra_edges);
    }
    if let Some(obj) = impact.as_object_mut() {
        obj.insert("crossRepoCallers".into(), Value::Array(callers_json));
    }
    Ok(impact)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::python::{PythonIndexOptions, PythonIndexer};
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn federates_cross_repo_frontend_fetch_to_backend_endpoint_chain_and_impact() {
        let nanos = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
        let base = crate::test_temp_dir().join(format!("ae-linked-api-{}-{nanos}", std::process::id()));
        let api_dir = base.join("api-server");
        let web_dir = base.join("web-frontend");
        fs::create_dir_all(api_dir.join("app")).unwrap();
        fs::create_dir_all(web_dir.join("src")).unwrap();

        fs::write(
            api_dir.join("app/orders.py"),
            "from fastapi import FastAPI\napp = FastAPI()\n@app.post('/api/orders')\ndef create_order():\n    return {'id': 1}\n",
        )
        .unwrap();
        fs::write(
            web_dir.join("src/orderApi.ts"),
            "export async function submitOrder(body: unknown) {\n  return fetch('/api/orders', { method: 'POST', body: JSON.stringify(body) });\n}\n",
        )
        .unwrap();
        fs::write(web_dir.join(".env"), "TOKEN=fetch('/api/orders')\n").unwrap();
        fs::write(
            api_dir.join("app/unrelated.py"),
            "from fastapi import FastAPI\napp = FastAPI()\n@app.post('/api/unrelated')\ndef create_order():\n    return {}\n",
        )
        .unwrap();

        let mut idx = PythonIndexer::new().unwrap();
        let api_db_path = base.join("api.sqlite");
        let mut api_db = StorageDb::open_read_write(&api_db_path).unwrap();
        let ws = idx
            .index_workspace(&api_dir, &PythonIndexOptions { workspace_id: "ws-api".into(), ..Default::default() })
            .unwrap();
        api_db.publish_snapshot(&ws.to_publish_request(None, None, vec![], vec![])).unwrap();

        let linked = vec![LinkedWorkspaceTarget {
            workspace_id: "ws-web".into(),
            label: "web-frontend".into(),
            root_path: web_dir.clone(),
            db_path: base.join("web-missing.sqlite"),
        }];

        let listed = list_linked_endpoints_json("api-server", &api_dir, &linked);
        assert_eq!(listed.as_array().unwrap().len(), 2);
        assert_eq!(listed[0]["workspaceLabel"], "api-server");

        let chain = get_linked_endpoint_chain_json(
            Some(&api_db),
            "ws-api",
            "api-server",
            &api_dir,
            &linked,
            "POST /api/orders",
            None,
            6,
        )
        .unwrap();
        let calls = chain["frontendCalls"].as_array().unwrap();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0]["workspaceLabel"], "web-frontend");
        assert_eq!(calls[0]["relativePath"], "src/orderApi.ts");
        assert!(chain["subgraph"]["edges"].as_array().unwrap().iter().any(|e| e["relation"] == "CALLS_API"));
        assert!(!chain.to_string().contains(".env"));

        let impact = get_linked_impact_radius_json(
            &api_db,
            "ws-api",
            "api-server",
            &api_dir,
            &linked,
            &["app/orders.py".to_string()],
            &[],
        )
        .unwrap();
        let cross = impact["crossRepoCallers"].as_array().unwrap();
        assert!(impact["affectedEndpoints"].as_array().unwrap().iter()
            .all(|ep| ep["relativePath"] == "app/orders.py"));
        assert_eq!(cross.len(), 1);
        assert_eq!(cross[0]["workspaceLabel"], "web-frontend");
        assert!(impact["subgraph"]["edges"].as_array().unwrap().iter().any(|e| e["relation"] == "CALLS_API"));

        drop(api_db);
        let _ = fs::remove_dir_all(base);
    }
}
