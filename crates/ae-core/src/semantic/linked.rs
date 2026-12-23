//! Read-only cross-repository MCP query federation (`DEV-31` Phase 2).
//!
//! Security & `D-11` invariants:
//! - Adds ZERO new MCP tools (exact 12 static tools preserved for KV-Cache stability).
//! - Only queries directories pre-authorized by the trusted desktop host via `LinkedWorkspaceTarget`.
//! - Opens linked SQLite databases strictly read-only; write operations do not exist here.
//! - Sensitive files (`.env*`, keys, secrets) remain 100% physically blocked across all linked directories.

use std::path::{Path, PathBuf};

use ae_domain::error::{DomainError, ErrorCode};
use serde_json::{Value, json};

use super::session::AuthContext;
use super::tools::{
    handle_call_graph, handle_endpoint_chain, handle_get_symbol, handle_get_symbol_source,
    handle_impact_radius, handle_model_endpoints, handle_overview, handle_search_symbols_unpaged,
};
use crate::search::{SearchOptions, search_workspace};
use crate::storage::StorageDb;

const MAX_LINKED_TEXT_MATCHES: usize = 200;
const MAX_LINKED_SYMBOL_RESULTS: usize = 16;

#[derive(Debug, Clone)]
pub struct LinkedWorkspaceTarget {
    pub workspace_id: String,
    pub label: String,
    pub root_path: PathBuf,
    pub db_path: PathBuf,
}

fn dir_label(root: Option<&Path>, ws_id: &str) -> String {
    root.and_then(|p| p.file_name())
        .map(|s| s.to_string_lossy().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| ws_id.to_string())
}

fn select_targets<'a>(
    linked: &'a [LinkedWorkspaceTarget],
    requested_dir: Option<&str>,
) -> Result<(bool, Vec<&'a LinkedWorkspaceTarget>), DomainError> {
    let Some(filter) = requested_dir.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok((true, linked.iter().collect()));
    };
    let lower = filter.to_ascii_lowercase();
    let matched: Vec<&LinkedWorkspaceTarget> = linked
        .iter()
        .filter(|item| {
            item.label.to_ascii_lowercase() == lower
                || item.workspace_id.to_ascii_lowercase() == lower
        })
        .collect();
    if matched.is_empty() {
        return Err(DomainError::new(
            ErrorCode::PermissionDenied,
            format!("Linked directory '{filter}' is not explicitly linked to the bound workspace"),
        ));
    }
    Ok((false, matched))
}

fn linked_overview(
    bound_db: Option<&StorageDb>,
    bound_root: Option<&Path>,
    auth: &AuthContext,
    linked: &[LinkedWorkspaceTarget],
    request_id: &str,
) -> Result<Value, DomainError> {
    let mut base = match bound_db {
        Some(db) => handle_overview(db, bound_root, auth, request_id)?,
        None => json!({
            "request_id": request_id,
            "workspace_id": auth.workspace_id,
            "snapshot_id": null,
            "data": { "files": 0, "symbols": 0, "indexed": false },
        }),
    };
    let mut linked_summaries = Vec::with_capacity(linked.len());
    for target in linked {
        let mut entry = json!({
            "workspace_id": target.workspace_id,
            "label": target.label,
            "root_path": crate::worktree::display_path(&target.root_path),
            "indexed": false,
            "files": 0,
            "symbols": 0,
        });
        if target.db_path.is_file()
            && let Ok(db) = StorageDb::open_read_only(&target.db_path)
            && let Ok(ov) = handle_overview(
                &db,
                Some(&target.root_path),
                &AuthContext {
                    session_id: auth.session_id.clone(),
                    workspace_id: target.workspace_id.clone(),
                    auth_revision: auth.auth_revision,
                },
                request_id,
            )
        {
            entry["indexed"] = json!(true);
            entry["snapshot_id"] = ov["snapshot_id"].clone();
            entry["files"] = ov["data"]["files"].clone();
            entry["symbols"] = ov["data"]["symbols"].clone();
            entry["languages"] = ov["data"]["languages"].clone();
        }
        linked_summaries.push(entry);
    }
    if let Some(obj) = base.as_object_mut() {
        obj.insert("scope".into(), json!("linked"));
        if let Some(data) = obj.get_mut("data").and_then(Value::as_object_mut) {
            data.insert("linked_workspaces".into(), Value::Array(linked_summaries));
        }
    }
    Ok(base)
}

fn linked_search_text(
    bound_root: Option<&Path>,
    auth: &AuthContext,
    targets: &[&LinkedWorkspaceTarget],
    include_bound: bool,
    request_id: &str,
    args: &Value,
) -> Result<Value, DomainError> {
    let query = args.get("query").and_then(Value::as_str).unwrap_or("").trim();
    if query.is_empty() {
        return Err(DomainError::new(ErrorCode::InvalidArgument, "query is required"));
    }
    let max_total = args
        .get("max_matches")
        .and_then(Value::as_u64)
        .unwrap_or(80)
        .clamp(1, MAX_LINKED_TEXT_MATCHES as u64) as usize;
    let case_sensitive = args.get("case_sensitive").and_then(Value::as_bool).unwrap_or(false);
    let whole_word = args.get("whole_word").and_then(Value::as_bool).unwrap_or(false);
    let use_regex = args.get("use_regex").and_then(Value::as_bool).unwrap_or(false);
    let path_prefix = args
        .get("path_prefix")
        .and_then(Value::as_str)
        .map(str::to_string);

    let mut search_roots: Vec<(String, String, &Path)> = Vec::new();
    if include_bound && let Some(root) = bound_root {
        search_roots.push((auth.workspace_id.clone(), dir_label(Some(root), &auth.workspace_id), root));
    }
    for t in targets {
        if t.root_path.is_dir() {
            search_roots.push((t.workspace_id.clone(), t.label.clone(), t.root_path.as_path()));
        }
    }

    let mut remaining = max_total;
    let mut total_matches = 0usize;
    let mut truncated = false;
    let mut combined_files = Vec::new();
    for (ws_id, label, root) in search_roots {
        if remaining == 0 {
            truncated = true;
            break;
        }
        let opts = SearchOptions {
            query: query.to_string(),
            case_sensitive,
            whole_word,
            use_regex,
            path_prefix: path_prefix.clone(),
            max_matches: remaining,
        };
        let Ok(res) = search_workspace(root, &opts) else {
            continue;
        };
        total_matches += res.total_matches;
        remaining = remaining.saturating_sub(res.total_matches);
        truncated |= res.truncated;
        for f in res.files {
            combined_files.push(json!({
                "workspaceId": ws_id,
                "workspaceLabel": label,
                "relativePath": f.relative_path,
                "fileHash": f.file_hash,
                "hits": f.hits.into_iter().map(|m| json!({
                    "line": m.line,
                    "col": m.col,
                    "byteStart": m.byte_start,
                    "byteEnd": m.byte_end,
                    "matchText": m.match_text,
                    "lineText": m.line_text,
                })).collect::<Vec<_>>(),
            }));
        }
    }

    Ok(json!({
        "request_id": request_id,
        "workspace_id": auth.workspace_id,
        "scope": "linked",
        "truncated": truncated,
        "data": {
            "query": query,
            "totalFiles": combined_files.len(),
            "totalMatches": total_matches,
            "truncated": truncated,
            "files": combined_files,
        }
    }))
}

fn linked_search_symbols(
    bound_db: Option<&StorageDb>,
    bound_root: Option<&Path>,
    auth: &AuthContext,
    targets: &[&LinkedWorkspaceTarget],
    include_bound: bool,
    request_id: &str,
    args: &Value,
) -> Result<Value, DomainError> {
    let limit = args
        .get("limit")
        .and_then(Value::as_u64)
        .unwrap_or(8)
        .clamp(1, MAX_LINKED_SYMBOL_RESULTS as u64) as usize;
    let mut items = Vec::new();
    let mut truncated = false;

    if include_bound
        && let Some(db) = bound_db
        && let Ok((found, more)) = handle_search_symbols_unpaged(db, auth, args, limit)
    {
        truncated |= more;
        let label = dir_label(bound_root, &auth.workspace_id);
        for mut item in found {
            if let Some(obj) = item.as_object_mut() {
                obj.insert("workspace_id".into(), json!(auth.workspace_id));
                obj.insert("workspace_label".into(), json!(label));
            }
            items.push(item);
        }
    }

    for target in targets {
        if items.len() >= limit {
            truncated = true;
            break;
        }
        if !target.db_path.is_file() {
            continue;
        }
        let Ok(db) = StorageDb::open_read_only(&target.db_path) else {
            continue;
        };
        let target_auth = AuthContext {
            session_id: auth.session_id.clone(),
            workspace_id: target.workspace_id.clone(),
            auth_revision: auth.auth_revision,
        };
        let rem = limit.saturating_sub(items.len());
        if let Ok((found, more)) = handle_search_symbols_unpaged(&db, &target_auth, args, rem) {
            truncated |= more;
            for mut item in found {
                if let Some(obj) = item.as_object_mut() {
                    obj.insert("workspace_id".into(), json!(target.workspace_id));
                    obj.insert("workspace_label".into(), json!(target.label));
                }
                items.push(item);
            }
        }
    }

    Ok(json!({
        "request_id": request_id,
        "workspace_id": auth.workspace_id,
        "scope": "linked",
        "truncated": truncated,
        "data": { "candidates": items },
    }))
}

fn run_single_workspace_tool(
    db: &StorageDb,
    root: Option<&Path>,
    auth: &AuthContext,
    request_id: &str,
    tool: &str,
    args: &Value,
) -> Result<Value, DomainError> {
    match tool {
        "get_symbol" => handle_get_symbol(db, auth, request_id, args),
        "get_symbol_source" => handle_get_symbol_source(db, auth, request_id, args),
        "get_callers" => handle_call_graph(db, auth, request_id, args, true),
        "get_callees" => handle_call_graph(db, auth, request_id, args, false),
        "get_endpoint_chain" => handle_endpoint_chain(db, root, auth, request_id, args),
        "get_impact_radius" => handle_impact_radius(db, root, auth, request_id, args),
        "get_model_endpoints" => handle_model_endpoints(db, auth, request_id, args),
        _ => Err(DomainError::new(
            ErrorCode::InvalidArgument,
            format!("Tool '{tool}' does not support scope='linked'"),
        )),
    }
}

fn tag_linked_result(mut payload: Value, ws_id: &str, label: &str) -> Value {
    if let Some(obj) = payload.as_object_mut() {
        obj.insert("scope".into(), json!("linked"));
        obj.insert("matched_workspace_id".into(), json!(ws_id));
        obj.insert("matched_workspace_label".into(), json!(label));
    }
    payload
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn execute_linked_tool(
    bound_db: Option<&StorageDb>,
    bound_root: Option<&Path>,
    auth: &AuthContext,
    linked: &[LinkedWorkspaceTarget],
    request_id: &str,
    tool: &str,
    args: &Value,
) -> Result<Value, DomainError> {
    let requested_dir = args.get("linked_dir").and_then(Value::as_str);
    let (include_bound, targets) = select_targets(linked, requested_dir)?;

    match tool {
        "get_project_overview" => linked_overview(bound_db, bound_root, auth, linked, request_id),
        "search_workspace_text" => {
            linked_search_text(bound_root, auth, &targets, include_bound, request_id, args)
        }
        "search_symbols" => {
            linked_search_symbols(bound_db, bound_root, auth, &targets, include_bound, request_id, args)
        }
        "get_symbol"
        | "get_symbol_source"
        | "get_callers"
        | "get_callees"
        | "get_endpoint_chain"
        | "get_impact_radius"
        | "get_model_endpoints" => {
            let mut last_err: Option<DomainError> = None;
            if include_bound && let Some(db) = bound_db {
                match run_single_workspace_tool(db, bound_root, auth, request_id, tool, args) {
                    Ok(res) => {
                        let label = dir_label(bound_root, &auth.workspace_id);
                        return Ok(tag_linked_result(res, &auth.workspace_id, &label));
                    }
                    Err(err) => last_err = Some(err),
                }
            }
            for target in targets {
                if !target.db_path.is_file() {
                    continue;
                }
                let Ok(db) = StorageDb::open_read_only(&target.db_path) else {
                    continue;
                };
                let target_auth = AuthContext {
                    session_id: auth.session_id.clone(),
                    workspace_id: target.workspace_id.clone(),
                    auth_revision: auth.auth_revision,
                };
                match run_single_workspace_tool(
                    &db,
                    Some(&target.root_path),
                    &target_auth,
                    request_id,
                    tool,
                    args,
                ) {
                    Ok(res) => return Ok(tag_linked_result(res, &target.workspace_id, &target.label)),
                    Err(err) => last_err = Some(err),
                }
            }
            Err(last_err.unwrap_or_else(|| {
                DomainError::new(
                    ErrorCode::NotFound,
                    "No matching symbol or endpoint found across bound or linked workspaces",
                )
            }))
        }
        _ => Err(DomainError::new(
            ErrorCode::InvalidArgument,
            format!("Tool '{tool}' does not support scope='linked'"),
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::python::{PythonIndexOptions, PythonIndexer};
    use crate::semantic::{SemanticEngine, SessionManager, TOOL_NAMES, tool_schemas_json};
    use std::fs;
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn linked_mcp_queries_cross_repo_read_only_and_enforces_security_boundaries() {
        // D-11: exact 12 static MCP tools must remain unchanged.
        assert_eq!(TOOL_NAMES.len(), 12);
        assert_eq!(tool_schemas_json().as_array().unwrap().len(), 12);

        let nanos = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
        let base = crate::test_temp_dir().join(format!("ae-linked-mcp-{}-{nanos}", std::process::id()));
        let web_dir = base.join("web");
        let api_dir = base.join("api-server");
        let flutter_dir = base.join("flutter-app");
        for d in [&web_dir, &api_dir, &flutter_dir] {
            fs::create_dir_all(d).unwrap();
        }
        fs::write(web_dir.join("client.py"), "def fetch_orders():\n    return '/orders'\n").unwrap();
        fs::write(
            api_dir.join("routes.py"),
            "from fastapi import FastAPI\napp = FastAPI()\n@app.post('/orders')\ndef create_order():\n    return {'ok': True}\n",
        )
        .unwrap();
        fs::write(api_dir.join(".env"), "API_KEY=ULTRA_SECRET_API_999\n").unwrap();
        fs::write(flutter_dir.join("order_view.dart"), "class OrderWidget { final path = '/orders'; }\n").unwrap();
        fs::write(flutter_dir.join(".env"), "MOBILE_KEY=ULTRA_SECRET_FLUTTER_888\n").unwrap();

        let mut idx = PythonIndexer::new().unwrap();
        let web_db_path = base.join("ws-web.sqlite");
        let api_db_path = base.join("ws-api.sqlite");
        let mut web_db = StorageDb::open_read_write(&web_db_path).unwrap();
        let web_ws = idx
            .index_workspace(&web_dir, &PythonIndexOptions { workspace_id: "ws-web".into(), ..Default::default() })
            .unwrap();
        web_db.publish_snapshot(&web_ws.to_publish_request(None, None, vec![], vec![])).unwrap();

        let mut api_db = StorageDb::open_read_write(&api_db_path).unwrap();
        let api_ws = idx
            .index_workspace(&api_dir, &PythonIndexOptions { workspace_id: "ws-api".into(), ..Default::default() })
            .unwrap();
        api_db.publish_snapshot(&api_ws.to_publish_request(None, None, vec![], vec![])).unwrap();
        drop(api_db);

        let linked = vec![
            LinkedWorkspaceTarget {
                workspace_id: "ws-api".into(),
                label: "api-server".into(),
                root_path: api_dir.clone(),
                db_path: api_db_path.clone(),
            },
            LinkedWorkspaceTarget {
                workspace_id: "ws-flutter".into(),
                label: "flutter-app".into(),
                root_path: flutter_dir.clone(),
                db_path: base.join("ws-flutter-missing.sqlite"),
            },
        ];

        let mut sessions = SessionManager::new();
        let (_, token) = sessions.create_session("ws-web").unwrap();

        // 1. Default scope ("current") MUST NOT see api-server symbols.
        let cur_search = SemanticEngine::call_tool_with_linked(
            Some(&web_db), &mut sessions, None, Some(&web_dir), &linked, &token, "req-1",
            "search_symbols", &json!({ "query": "create_order" }),
        ).unwrap();
        assert!(cur_search["data"]["candidates"].as_array().unwrap().is_empty());

        // 2. scope="linked" overview sees both indexed api-server & unindexed flutter-app.
        let ov = SemanticEngine::call_tool_with_linked(
            Some(&web_db), &mut sessions, None, Some(&web_dir), &linked, &token, "req-2",
            "get_project_overview", &json!({ "scope": "linked" }),
        ).unwrap();
        let linked_ws = ov["data"]["linked_workspaces"].as_array().unwrap();
        assert_eq!(linked_ws.len(), 2);
        assert_eq!(linked_ws[0]["indexed"], true);
        assert_eq!(linked_ws[1]["indexed"], false);

        // 3. scope="linked" finds api-server symbol + source + endpoint chain!
        let sym_res = SemanticEngine::call_tool_with_linked(
            Some(&web_db), &mut sessions, None, Some(&web_dir), &linked, &token, "req-3",
            "search_symbols", &json!({ "query": "create_order", "scope": "linked" }),
        ).unwrap();
        let cands = sym_res["data"]["candidates"].as_array().unwrap();
        assert_eq!(cands.len(), 1);
        assert_eq!(cands[0]["workspace_label"], "api-server");
        let id = cands[0]["identity_id"].as_str().unwrap().to_string();

        let src_res = SemanticEngine::call_tool_with_linked(
            Some(&web_db), &mut sessions, None, Some(&web_dir), &linked, &token, "req-4",
            "get_symbol_source", &json!({ "identity_id": id, "scope": "linked" }),
        ).unwrap();
        assert_eq!(src_res["matched_workspace_label"], "api-server");
        assert!(src_res["data"]["text"].as_str().unwrap().contains("def create_order"));

        let ep_res = SemanticEngine::call_tool_with_linked(
            Some(&web_db), &mut sessions, None, Some(&web_dir), &linked, &token, "req-5",
            "get_endpoint_chain", &json!({ "endpoint_query": "POST /orders", "scope": "linked" }),
        ).unwrap();
        assert_eq!(ep_res["matched_workspace_label"], "api-server");

        // 4. Tech-stack agnostic: search_workspace_text finds Dart file in unindexed flutter-app!
        let dart_res = SemanticEngine::call_tool_with_linked(
            Some(&web_db), &mut sessions, None, Some(&web_dir), &linked, &token, "req-6",
            "search_workspace_text", &json!({ "query": "OrderWidget", "scope": "linked" }),
        ).unwrap();
        assert_eq!(dart_res["data"]["totalMatches"], 1);
        assert_eq!(dart_res["data"]["files"][0]["workspaceLabel"], "flutter-app");

        // 5. Hard security redlines: .env secrets blocked across ALL linked dirs + unlinked dir denied!
        let sec_res = SemanticEngine::call_tool_with_linked(
            Some(&web_db), &mut sessions, None, Some(&web_dir), &linked, &token, "req-7",
            "search_workspace_text", &json!({ "query": "ULTRA_SECRET", "scope": "linked" }),
        ).unwrap();
        assert_eq!(sec_res["data"]["totalMatches"], 0);

        let denied = SemanticEngine::call_tool_with_linked(
            Some(&web_db), &mut sessions, None, Some(&web_dir), &linked, &token, "req-8",
            "search_workspace_text", &json!({ "query": "x", "scope": "linked", "linked_dir": "unauthorized-repo" }),
        ).unwrap_err();
        assert_eq!(denied["code"], "PERMISSION_DENIED");

        drop(web_db);
        let _ = fs::remove_dir_all(base);
    }
}
