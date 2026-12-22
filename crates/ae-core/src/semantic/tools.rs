//! Production implementation of the 7 read-only semantic MCP tools (`contracts/semantic-api.md`).

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::time::Instant;

use ae_domain::error::{DomainError, ErrorCode};
use ae_domain::sha256::sha256_prefixed;
use rusqlite::{OptionalExtension, params};
use serde_json::{Value, json};

use super::error_envelope;
use super::session::{AuditEntry, AuditLogger, AuthContext, CursorPayload, SessionManager, now_ms};
use crate::storage::StorageDb;

/// Exact names of the 11 frozen semantic MCP tools (S1 7 + S2-3 search + S2-4 endpoint/impact/cycles).
pub const TOOL_NAMES: [&str; 12] = [
    "get_project_overview",
    "get_index_status",
    "search_symbols",
    "get_symbol",
    "get_symbol_source",
    "get_callers",
    "get_callees",
    "search_workspace_text",
    "get_endpoint_chain",
    "get_impact_radius",
    "get_dependency_cycles",
    "get_model_endpoints",
];

const MAX_SOURCE_FILE_BYTES: usize = 8 * 1024 * 1024;
const MAX_GRAPH_NODES: usize = 500;
const MAX_GRAPH_EDGES: usize = 1500;

/// Returns MCP `tools/list` JSON schemas for all 7 semantic tools.
pub fn tool_schemas_json() -> Value {
    json!([
        {
            "name": "get_project_overview",
            "description": "Return snapshot overview (modules, files, symbols, languages) for the bound workspace (or include linked directories when scope='linked').",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "scope": { "type": "string", "enum": ["current", "linked"] }
                },
                "additionalProperties": false
            }
        },
        {
            "name": "get_index_status",
            "description": "Return index readiness, freshness, and dirty scopes for head or a pinned snapshot.",
            "inputSchema": {
                "type": "object",
                "properties": { "snapshot_id": { "type": "string" } }
            }
        },
        {
            "name": "search_symbols",
            "description": "Literal ranked symbol search with snapshot-pinned pagination cursors.",
            "inputSchema": {
                "type": "object",
                "required": ["query"],
                "properties": {
                    "query": { "type": "string" },
                    "snapshot_id": { "type": "string" },
                    "kinds": { "type": "array", "items": { "type": "string" } },
                    "languages": { "type": "array", "items": { "type": "string" } },
                    "path_prefix": { "type": "string" },
                    "limit": { "type": "integer", "minimum": 1, "maximum": 8 },
                    "cursor": { "type": "string" },
                    "scope": { "type": "string", "enum": ["current", "linked"] },
                    "linked_dir": { "type": "string" }
                }
            }
        },
        {
            "name": "get_symbol",
            "description": "Fetch symbol metadata, hashes, roles, and source anchor from a pinned snapshot.",
            "inputSchema": {
                "type": "object",
                "required": ["identity_id"],
                "properties": {
                    "identity_id": { "type": "string" },
                    "snapshot_id": { "type": "string" },
                    "scope": { "type": "string", "enum": ["current", "linked"] },
                    "linked_dir": { "type": "string" }
                }
            }
        },
        {
            "name": "get_symbol_source",
            "description": "Fetch SHA-256-verified UTF-8 source slice for a symbol from a pinned snapshot.",
            "inputSchema": {
                "type": "object",
                "required": ["identity_id"],
                "properties": {
                    "identity_id": { "type": "string" },
                    "snapshot_id": { "type": "string" },
                    "max_bytes": { "type": "integer", "minimum": 1, "maximum": 1024 },
                    "scope": { "type": "string", "enum": ["current", "linked"] },
                    "linked_dir": { "type": "string" }
                }
            }
        },
        {
            "name": "get_callers",
            "description": "Traverse incoming CALLS edges up to 3 hops within a pinned snapshot.",
            "inputSchema": {
                "type": "object",
                "required": ["identity_id"],
                "properties": {
                    "identity_id": { "type": "string" },
                    "snapshot_id": { "type": "string" },
                    "hops": { "type": "integer", "minimum": 0, "maximum": 3 },
                    "include_inferred": { "type": "boolean" }
                }
            }
        },
        {
            "name": "get_callees",
            "description": "Traverse outgoing CALLS edges up to 3 hops within a pinned snapshot.",
            "inputSchema": {
                "type": "object",
                "required": ["identity_id"],
                "properties": {
                    "identity_id": { "type": "string" },
                    "snapshot_id": { "type": "string" },
                    "hops": { "type": "integer", "minimum": 0, "maximum": 3 },
                    "include_inferred": { "type": "boolean" }
                }
            }
        },
        {
            "name": "search_workspace_text",
            "description": "Controlled linear-time full-text/regex search within the bound workspace (strictly excludes .env, keys, binaries, and build dirs).",
            "inputSchema": {
                "type": "object",
                "required": ["query"],
                "properties": {
                    "query": { "type": "string" },
                    "case_sensitive": { "type": "boolean" },
                    "whole_word": { "type": "boolean" },
                    "use_regex": { "type": "boolean" },
                    "path_prefix": { "type": "string" },
                    "max_matches": { "type": "integer", "minimum": 1, "maximum": 200 },
                    "scope": { "type": "string", "enum": ["current", "linked"] },
                    "linked_dir": { "type": "string" }
                }
            }
        },
        {
            "name": "get_endpoint_chain",
            "description": "Trace an HTTP endpoint (FastAPI, Flask, Django, Express, Next.js, or Spring Boot) from middleware through the handler to statically resolved callees.",
            "inputSchema": {
                "type": "object",
                "required": ["endpoint_query"],
                "properties": {
                    "endpoint_query": { "type": "string" },
                    "max_depth": { "type": "integer", "minimum": 1, "maximum": 12 },
                    "scope": { "type": "string", "enum": ["current", "linked"] },
                    "linked_dir": { "type": "string" }
                }
            }
        },
        {
            "name": "get_impact_radius",
            "description": "Compute 1-2 hop reverse impact radius, affected HTTP endpoints, and recommended test files for changed files or symbol IDs.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "changed_files": { "type": "array", "items": { "type": "string" } },
                    "identity_ids": { "type": "array", "items": { "type": "string" } },
                    "scope": { "type": "string", "enum": ["current", "linked"] },
                    "linked_dir": { "type": "string" }
                }
            }
        },
        {
            "name": "get_dependency_cycles",
            "description": "Detect file-level or symbol-level circular dependency rings via Tarjan SCC (excluding self-loops).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "level": { "type": "string", "enum": ["file", "symbol"] }
                }
            }
        },
        {
            "name": "get_model_endpoints",
            "description": "Find HTTP endpoints that statically reference a SQLAlchemy, Django, SQLModel, or Pydantic class, directly or through a call chain in the published head.",
            "inputSchema": {
                "type": "object",
                "required": ["model_identity"],
                "properties": {
                    "model_identity": { "type": "string" },
                    "scope": { "type": "string", "enum": ["current", "linked"] },
                    "linked_dir": { "type": "string" }
                }
            }
        }
    ])
}

/// Stateless dispatcher executing tools against an open `StorageDb` and `SessionManager`.
pub struct SemanticEngine;

impl SemanticEngine {
    /// Authenticates `bearer_token`, dispatches a tool, re-checks revocation before returning,
    /// and emits a desensitized NDJSON audit record if `audit` is provided.
    pub fn call_tool(
        db: &StorageDb,
        sessions: &mut SessionManager,
        audit: Option<&AuditLogger>,
        bearer_token: &str,
        request_id: &str,
        tool: &str,
        args: &Value,
    ) -> Result<Value, Value> {
        Self::call_tool_with_root(db, sessions, audit, None, bearer_token, request_id, tool, args)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn call_tool_with_root(
        db: &StorageDb,
        sessions: &mut SessionManager,
        audit: Option<&AuditLogger>,
        workspace_root: Option<&std::path::Path>,
        bearer_token: &str,
        request_id: &str,
        tool: &str,
        args: &Value,
    ) -> Result<Value, Value> {
        Self::call_tool_with_linked(
            Some(db),
            sessions,
            audit,
            workspace_root,
            &[],
            bearer_token,
            request_id,
            tool,
            args,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn call_tool_with_linked(
        db_opt: Option<&StorageDb>,
        sessions: &mut SessionManager,
        audit: Option<&AuditLogger>,
        workspace_root: Option<&std::path::Path>,
        linked: &[super::LinkedWorkspaceTarget],
        bearer_token: &str,
        request_id: &str,
        tool: &str,
        args: &Value,
    ) -> Result<Value, Value> {
        let t0 = Instant::now();
        let req_ws = args.get("workspace_id").and_then(Value::as_str);
        let auth = match sessions.authenticate(bearer_token, req_ws) {
            Ok(a) => a,
            Err(err) => {
                log_audit(audit, tool, request_id, req_ws, None, "error", Some(err.code.as_str()), false, t0);
                return Err(error_envelope(err.code.as_str(), &err.message, Some(request_id), err.retryable));
            }
        };

        let scope = args.get("scope").and_then(Value::as_str).unwrap_or("current");
        let require_db = || {
            db_opt.ok_or_else(|| {
                DomainError::new(
                    ErrorCode::SourceUnavailable,
                    "Bound workspace has no semantic index snapshot yet",
                )
            })
        };
        let result = match scope {
            "linked" => super::linked::execute_linked_tool(
                db_opt,
                workspace_root,
                &auth,
                linked,
                request_id,
                tool,
                args,
            ),
            "current" => match tool {
                "get_project_overview" => require_db().and_then(|db| handle_overview(db, workspace_root, &auth, request_id)),
                "get_index_status" => require_db().and_then(|db| handle_index_status(db, &auth, request_id, args)),
                "search_symbols" => require_db().and_then(|db| handle_search_symbols(db, sessions, &auth, request_id, args)),
                "get_symbol" => require_db().and_then(|db| handle_get_symbol(db, &auth, request_id, args)),
                "get_symbol_source" => require_db().and_then(|db| handle_get_symbol_source(db, &auth, request_id, args)),
                "get_callers" => require_db().and_then(|db| handle_call_graph(db, &auth, request_id, args, true)),
                "get_callees" => require_db().and_then(|db| handle_call_graph(db, &auth, request_id, args, false)),
                "search_workspace_text" => handle_search_workspace_text(workspace_root, &auth, request_id, args),
                "get_endpoint_chain" => require_db().and_then(|db| handle_endpoint_chain(db, workspace_root, &auth, request_id, args)),
                "get_impact_radius" => require_db().and_then(|db| handle_impact_radius(db, workspace_root, &auth, request_id, args)),
                "get_dependency_cycles" => require_db().and_then(|db| handle_dependency_cycles(db, &auth, request_id, args)),
                "get_model_endpoints" => require_db().and_then(|db| handle_model_endpoints(db, &auth, request_id, args)),
                _ => Err(DomainError::new(ErrorCode::InvalidArgument, format!("unsupported tool '{tool}'"))),
            },
            other => Err(DomainError::new(
                ErrorCode::InvalidArgument,
                format!("unsupported scope '{other}' (expected 'current' or 'linked')"),
            )),
        };

        // In-flight revocation re-check before delivering payload (contracts/semantic-api.md §59).
        if let Err(rev_err) = sessions.verify_active(&auth) {
            log_audit(audit, tool, request_id, Some(&auth.workspace_id), None, "error", Some(rev_err.code.as_str()), false, t0);
            return Err(error_envelope(rev_err.code.as_str(), &rev_err.message, Some(request_id), rev_err.retryable));
        }

        match result {
            Ok(payload) => {
                let snap = payload.get("snapshot_id").and_then(Value::as_str);
                let trunc = payload.get("truncated").and_then(Value::as_bool).unwrap_or(false);
                log_audit(audit, tool, request_id, Some(&auth.workspace_id), snap, "ok", None, trunc, t0);
                Ok(payload)
            }
            Err(err) => {
                log_audit(audit, tool, request_id, Some(&auth.workspace_id), None, "error", Some(err.code.as_str()), false, t0);
                Err(error_envelope(err.code.as_str(), &err.message, Some(request_id), err.retryable))
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn log_audit(
    audit: Option<&AuditLogger>,
    tool: &str,
    request_id: &str,
    workspace_id: Option<&str>,
    snapshot_id: Option<&str>,
    status: &'static str,
    error_code: Option<&str>,
    truncated: bool,
    t0: Instant,
) {
    if let Some(logger) = audit {
        logger.record(&AuditEntry {
            ts_ms: now_ms(),
            tool: tool.to_string(),
            request_id: Some(request_id.to_string()),
            workspace_id: workspace_id.map(ToString::to_string),
            snapshot_id: snapshot_id.map(ToString::to_string),
            status,
            error_code: error_code.map(ToString::to_string),
            truncated,
            elapsed_ms: u64::try_from(t0.elapsed().as_millis()).unwrap_or(u64::MAX),
        });
    }
}

struct ResolvedSnap {
    snapshot_id: String,
    base_snapshot_id: Option<String>,
    snapshot_seq: i64,
    is_head: bool,
    dirty_count: usize,
}

fn resolve_snapshot(
    db: &StorageDb,
    workspace_id: &str,
    requested_snapshot: Option<&str>,
) -> Result<ResolvedSnap, DomainError> {
    let head: Option<String> = db
        .conn
        .query_row(
            "SELECT snapshot_id FROM workspace_heads WHERE workspace_id=?1",
            params![workspace_id],
            |r| r.get(0),
        )
        .optional()
        .map_err(|e| DomainError::new(ErrorCode::StorageError, e.to_string()))?;

    let dirty_count = db.query_dirty_scopes(workspace_id)?.len();

    let target = match requested_snapshot {
        Some(snap) => {
            validate_id(snap, "snapshot_id")?;
            snap.to_string()
        }
        None => head.clone().ok_or_else(|| {
            DomainError::new(ErrorCode::IndexNotReady, "workspace has no published snapshot head")
        })?,
    };

    let seq: Option<i64> = db
        .conn
        .query_row(
            "SELECT snapshot_seq FROM graph_snapshots WHERE workspace_id=?1 AND snapshot_id=?2",
            params![workspace_id, &target],
            |r| r.get(0),
        )
        .optional()
        .map_err(|e| DomainError::new(ErrorCode::StorageError, e.to_string()))?;

    let Some(snapshot_seq) = seq else {
        return Err(DomainError::new(
            ErrorCode::SnapshotExpired,
            "requested snapshot does not exist or has expired",
        ));
    };

    let base_snapshot_id = db.snapshot_base(workspace_id, &target)?;
    Ok(ResolvedSnap {
        is_head: head.as_deref() == Some(target.as_str()),
        snapshot_id: target,
        base_snapshot_id,
        snapshot_seq,
        dirty_count,
    })
}

fn envelope(
    request_id: &str,
    workspace_id: &str,
    snap: &ResolvedSnap,
    truncated: bool,
    next_cursor: Option<String>,
    data: Value,
) -> Value {
    let idx_status = if snap.dirty_count > 0 { "Dirty" } else { "Ready" };
    json!({
        "request_id": request_id,
        "workspace_id": workspace_id,
        "snapshot_id": snap.snapshot_id,
        "index_status": idx_status,
        "freshness": {
            "head": if snap.is_head { "current" } else { "stale" },
            "dirty_scope_count": snap.dirty_count
        },
        "coverage": "tier2_python",
        "truncated": truncated,
        "next_cursor": next_cursor,
        "warnings": [],
        "data": data,
    })
}

pub(super) fn handle_overview(
    db: &StorageDb,
    workspace_root: Option<&std::path::Path>,
    auth: &AuthContext,
    request_id: &str,
) -> Result<Value, DomainError> {
    let snap = resolve_snapshot(db, &auth.workspace_id, None)?;
    let (paths, modules, symbols) = if let Some(base) = snap.base_snapshot_id.as_deref() {
        let mut stmt = db
            .conn
            .prepare(
                "SELECT relative_path FROM snapshot_files
                 WHERE workspace_id=?1 AND snapshot_id=?3
                   AND NOT EXISTS (SELECT 1 FROM snapshot_delta_superseded_files sf WHERE sf.workspace_id=?1 AND sf.snapshot_id=?2 AND sf.relative_path=snapshot_files.relative_path)
                 UNION ALL
                 SELECT relative_path FROM snapshot_delta_files WHERE workspace_id=?1 AND snapshot_id=?2
                 ORDER BY relative_path",
            )
            .map_err(|e| DomainError::new(ErrorCode::StorageError, e.to_string()))?;
        let paths: Vec<String> = stmt
            .query_map(params![&auth.workspace_id, &snap.snapshot_id, base], |r| r.get(0))
            .map_err(|e| DomainError::new(ErrorCode::StorageError, e.to_string()))?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| DomainError::new(ErrorCode::StorageError, e.to_string()))?;
        let count_kinds = |clause: &str| -> Result<i64, DomainError> {
            let sql = format!(
                "SELECT (SELECT count(*) FROM snapshot_nodes n WHERE n.workspace_id=?1 AND n.snapshot_id=?3 AND {clause}
                         AND NOT EXISTS (SELECT 1 FROM snapshot_delta_superseded_files sf WHERE sf.workspace_id=?1 AND sf.snapshot_id=?2 AND sf.relative_path=n.relative_path))
                      + (SELECT count(*) FROM snapshot_delta_nodes n WHERE n.workspace_id=?1 AND n.snapshot_id=?2 AND {clause})"
            );
            db.conn
                .query_row(&sql, params![&auth.workspace_id, &snap.snapshot_id, base], |r| r.get(0))
                .map_err(|e| DomainError::new(ErrorCode::StorageError, e.to_string()))
        };
        (paths, count_kinds("n.node_type='Module'")?, count_kinds("n.node_type IN ('Class','Function','Variable','Interface')")?)
    } else {
        let mut stmt = db
            .conn
            .prepare("SELECT relative_path FROM snapshot_files WHERE workspace_id=?1 AND snapshot_id=?2 ORDER BY relative_path")
            .map_err(|e| DomainError::new(ErrorCode::StorageError, e.to_string()))?;
        let paths: Vec<String> = stmt
            .query_map(params![&auth.workspace_id, &snap.snapshot_id], |r| r.get(0))
            .map_err(|e| DomainError::new(ErrorCode::StorageError, e.to_string()))?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| DomainError::new(ErrorCode::StorageError, e.to_string()))?;
        let modules: i64 = db
            .conn
            .query_row(
                "SELECT count(*) FROM snapshot_nodes WHERE workspace_id=?1 AND snapshot_id=?2 AND node_type='Module'",
                params![&auth.workspace_id, &snap.snapshot_id],
                |r| r.get(0),
            )
            .map_err(|e| DomainError::new(ErrorCode::StorageError, e.to_string()))?;
        let symbols: i64 = db
            .conn
            .query_row(
                "SELECT count(*) FROM snapshot_nodes WHERE workspace_id=?1 AND snapshot_id=?2 AND node_type IN ('Class','Function','Variable','Interface')",
                params![&auth.workspace_id, &snap.snapshot_id],
                |r| r.get(0),
            )
            .map_err(|e| DomainError::new(ErrorCode::StorageError, e.to_string()))?;
        (paths, modules, symbols)
    };

    let mut lang_counts: BTreeMap<&'static str, usize> = BTreeMap::new();
    for p in &paths {
        *lang_counts.entry(file_language(p)).or_insert(0) += 1;
    }
    let languages: Vec<Value> = lang_counts
        .into_iter()
        .map(|(language, files)| json!({ "language": language, "files": files }))
        .collect();

    let dependencies: Vec<Value> = workspace_root
        .map(|root| {
            crate::python::dependencies::extract_workspace_dependencies(root)
                .into_iter()
                .map(|d| d.to_json())
                .collect()
        })
        .unwrap_or_default();

    Ok(envelope(
        request_id,
        &auth.workspace_id,
        &snap,
        false,
        None,
        json!({
            "status": "SnapshotAvailable",
            "snapshot_seq": snap.snapshot_seq.to_string(),
            "modules": modules,
            "files": paths.len(),
            "symbols": symbols,
            "languages": languages,
            "dependencies": dependencies,
        }),
    ))
}

fn handle_index_status(
    db: &StorageDb,
    auth: &AuthContext,
    request_id: &str,
    args: &Value,
) -> Result<Value, DomainError> {
    let req_snap = args.get("snapshot_id").and_then(Value::as_str);
    match resolve_snapshot(db, &auth.workspace_id, req_snap) {
        Ok(snap) => {
            let dirty = db.query_dirty_scopes(&auth.workspace_id)?;
            let dirty_paths: Vec<String> = dirty.into_iter().map(|d| d.relative_path).collect();
            let status = if dirty_paths.is_empty() { "Ready" } else { "Dirty" };
            Ok(envelope(
                request_id,
                &auth.workspace_id,
                &snap,
                false,
                None,
                json!({
                    "status": status,
                    "snapshot_seq": snap.snapshot_seq.to_string(),
                    "dirty_scopes": dirty_paths,
                }),
            ))
        }
        Err(err) if err.code == ErrorCode::IndexNotReady && req_snap.is_none() => Ok(json!({
            "request_id": request_id,
            "workspace_id": auth.workspace_id,
            "snapshot_id": null,
            "index_status": "NotReady",
            "freshness": { "head": "none", "dirty_scope_count": 0 },
            "coverage": "unknown",
            "truncated": false,
            "next_cursor": null,
            "warnings": [],
            "data": { "status": "NotReady", "dirty_scopes": [] }
        })),
        Err(err) => Err(err),
    }
}

pub(super) fn handle_search_symbols_unpaged(
    db: &StorageDb,
    auth: &AuthContext,
    args: &Value,
    limit: usize,
) -> Result<(Vec<Value>, bool), DomainError> {
    let query = args
        .get("query")
        .and_then(Value::as_str)
        .filter(|q| !q.is_empty() && q.len() <= 128)
        .ok_or_else(|| DomainError::new(ErrorCode::InvalidArgument, "query must be 1..=128 UTF-8 bytes"))?;
    let path_prefix = args.get("path_prefix").and_then(Value::as_str);
    let kinds = parse_string_list(args.get("kinds"))?;
    let languages = parse_string_list(args.get("languages"))?;
    let snap = resolve_snapshot(db, &auth.workspace_id, None)?;
    let candidates = query_ranked_candidates(db, &auth.workspace_id, &snap, query, &kinds, &languages, path_prefix)?;
    let truncated = candidates.len() > limit;
    let mut page: Vec<Value> = candidates.into_iter().take(limit).collect();
    for item in &mut page {
        if let Some(obj) = item.as_object_mut() {
            obj.insert("snapshot_id".into(), json!(snap.snapshot_id));
        }
    }
    Ok((page, truncated))
}

fn handle_search_symbols(
    db: &StorageDb,
    sessions: &mut SessionManager,
    auth: &AuthContext,
    request_id: &str,
    args: &Value,
) -> Result<Value, DomainError> {
    let query = args
        .get("query")
        .and_then(Value::as_str)
        .filter(|q| !q.is_empty() && q.len() <= 128)
        .ok_or_else(|| DomainError::new(ErrorCode::InvalidArgument, "query must be 1..=128 UTF-8 bytes"))?;
    let path_prefix = args.get("path_prefix").and_then(Value::as_str);
    if let Some(p) = path_prefix
        && p.len() > 128
    {
        return Err(DomainError::new(ErrorCode::InvalidArgument, "path_prefix exceeds 128 bytes"));
    }
    let limit = match args.get("limit").and_then(Value::as_u64) {
        Some(v) if (1..=8).contains(&v) => v as usize,
        Some(_) => return Err(DomainError::new(ErrorCode::InvalidArgument, "limit must be 1..=8")),
        None => 4usize,
    };
    let kinds: Vec<String> = parse_string_list(args.get("kinds"))?;
    let languages: Vec<String> = parse_string_list(args.get("languages"))?;
    let filter_fp = format!("{kinds:?}|{languages:?}|{path_prefix:?}");
    let req_snap = args.get("snapshot_id").and_then(Value::as_str);

    let (pinned_snap, offset) = match args.get("cursor").and_then(Value::as_str) {
        Some(cur_id) => {
            let cur = sessions.resolve_cursor(auth, cur_id, req_snap, query, &filter_fp, limit)?;
            (Some(cur.snapshot_id), cur.offset)
        }
        None => (req_snap.map(ToString::to_string), 0usize),
    };
    let snap = resolve_snapshot(db, &auth.workspace_id, pinned_snap.as_deref())?;
    let candidates = query_ranked_candidates(db, &auth.workspace_id, &snap, query, &kinds, &languages, path_prefix)?;
    let page_end = (offset + limit).min(candidates.len());
    let truncated = page_end < candidates.len();
    let page = if offset < candidates.len() {
        candidates[offset..page_end].to_vec()
    } else {
        Vec::new()
    };
    let next_cursor = if truncated {
        Some(sessions.issue_cursor(
            auth,
            CursorPayload {
                cursor_id: String::new(),
                session_id: auth.session_id.clone(),
                auth_revision: auth.auth_revision,
                workspace_id: auth.workspace_id.clone(),
                snapshot_id: snap.snapshot_id.clone(),
                query: query.to_string(),
                filter_fingerprint: filter_fp,
                limit,
                offset: page_end,
            },
        )?)
    } else {
        None
    };

    Ok(envelope(
        request_id,
        &auth.workspace_id,
        &snap,
        truncated,
        next_cursor,
        json!({ "candidates": page }),
    ))
}

fn query_ranked_candidates(
    db: &StorageDb,
    workspace_id: &str,
    snap: &ResolvedSnap,
    query: &str,
    kinds: &[String],
    languages: &[String],
    path_prefix: Option<&str>,
) -> Result<Vec<Value>, DomainError> {
    let q_low = query.to_ascii_lowercase();
    type RawNode = (String, String, String, String, String, String, String, i64, i64);
    let raw_rows: Vec<RawNode> = if let Some(base) = snap.base_snapshot_id.as_deref() {
        let mut stmt = db
            .conn
            .prepare(
                "SELECT identity_id, version_id, node_type, qualified_name, relative_path,
                        file_version_id, file_hash, start_byte, end_byte
                 FROM snapshot_nodes n
                 WHERE n.workspace_id=?1 AND n.snapshot_id=?3
                   AND NOT EXISTS (SELECT 1 FROM snapshot_delta_superseded_files sf WHERE sf.workspace_id=?1 AND sf.snapshot_id=?2 AND sf.relative_path=n.relative_path)
                 UNION ALL
                 SELECT identity_id, version_id, node_type, qualified_name, relative_path,
                        file_version_id, file_hash, start_byte, end_byte
                 FROM snapshot_delta_nodes WHERE workspace_id=?1 AND snapshot_id=?2",
            )
            .map_err(|e| DomainError::new(ErrorCode::StorageError, e.to_string()))?;
        stmt.query_map(params![workspace_id, &snap.snapshot_id, base], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?, r.get(7)?, r.get(8)?))
        })
        .map_err(|e| DomainError::new(ErrorCode::StorageError, e.to_string()))?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| DomainError::new(ErrorCode::StorageError, e.to_string()))?
    } else {
        let mut stmt = db
            .conn
            .prepare(
                "SELECT identity_id, version_id, node_type, qualified_name, relative_path,
                        file_version_id, file_hash, start_byte, end_byte
                 FROM snapshot_nodes WHERE workspace_id=?1 AND snapshot_id=?2",
            )
            .map_err(|e| DomainError::new(ErrorCode::StorageError, e.to_string()))?;
        stmt.query_map(params![workspace_id, &snap.snapshot_id], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?, r.get(7)?, r.get(8)?))
        })
        .map_err(|e| DomainError::new(ErrorCode::StorageError, e.to_string()))?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| DomainError::new(ErrorCode::StorageError, e.to_string()))?
    };

    let mut ranked: Vec<(u8, String, String, Value)> = Vec::new();
    for (id, ver, ntype, qname, rel, fver, fhash, sbyte, ebyte) in raw_rows {
        if !kinds.is_empty() && !kinds.iter().any(|k| k == &ntype) {
            continue;
        }
        let lang = file_language(&rel);
        if !languages.is_empty() && !languages.iter().any(|l| l == lang) {
            continue;
        }
        if let Some(pref) = path_prefix
            && rel != pref
            && !rel.starts_with(&format!("{}/", pref.trim_end_matches('/')))
        {
            continue;
        }
        let qname_low = qname.to_ascii_lowercase();
        let rel_low = rel.to_ascii_lowercase();
        let ident_low = qname.rsplit('.').next().unwrap_or(&qname).to_ascii_lowercase();
        let matched = if qname_low == q_low {
            Some((100u8, "exact_qualified_name"))
        } else if rel_low == q_low {
            Some((90, "exact_path"))
        } else if ident_low == q_low {
            Some((80, "exact_identifier"))
        } else if ident_low.starts_with(&q_low) || qname_low.starts_with(&q_low) {
            Some((60, "prefix"))
        } else if qname_low.contains(&q_low) || rel_low.contains(&q_low) {
            Some((40, "substring"))
        } else {
            None
        };
        if let Some((score, reason)) = matched {
            let item = json!({
                "identity_id": id,
                "version_id": ver,
                "type": ntype,
                "qualified_name": qname,
                "score": score,
                "match_reason": reason,
                "source": {
                    "relative_path": rel,
                    "file_version_id": fver,
                    "content_hash": fhash,
                    "byte_range": { "start": sbyte, "end": ebyte }
                }
            });
            ranked.push((score, qname_low, id, item));
        }
    }
    ranked.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)).then_with(|| a.2.cmp(&b.2)));
    Ok(ranked.into_iter().map(|(_, _, _, v)| v).collect())
}

pub(super) fn handle_get_symbol(
    db: &StorageDb,
    auth: &AuthContext,
    request_id: &str,
    args: &Value,
) -> Result<Value, DomainError> {
    let identity_id = args
        .get("identity_id")
        .and_then(Value::as_str)
        .ok_or_else(|| DomainError::new(ErrorCode::InvalidArgument, "missing identity_id"))?;
    validate_id(identity_id, "identity_id")?;
    let snap = resolve_snapshot(db, &auth.workspace_id, args.get("snapshot_id").and_then(Value::as_str))?;

    type SymRow = (String, String, String, String, String, String, String, String, String, i64, i64);
    let map_sym = |r: &rusqlite::Row<'_>| -> rusqlite::Result<SymRow> {
        Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?, r.get(7)?, r.get(8)?, r.get(9)?, r.get(10)?))
    };
    let row = if let Some(base) = snap.base_snapshot_id.as_deref() {
        db.conn
            .query_row(
                "SELECT version_id, node_type, qualified_name, roles_json, signature_hash,
                        declaration_hash, relative_path, file_version_id, file_hash, start_byte, end_byte
                 FROM snapshot_delta_nodes WHERE workspace_id=?1 AND snapshot_id=?2 AND identity_id=?3",
                params![&auth.workspace_id, &snap.snapshot_id, identity_id],
                map_sym,
            )
            .optional()
            .map_err(|e| DomainError::new(ErrorCode::StorageError, e.to_string()))?
            .or(
                db.conn
                    .query_row(
                        "SELECT version_id, node_type, qualified_name, roles_json, signature_hash,
                                declaration_hash, relative_path, file_version_id, file_hash, start_byte, end_byte
                         FROM snapshot_nodes n
                         WHERE n.workspace_id=?1 AND n.snapshot_id=?3 AND n.identity_id=?4
                           AND NOT EXISTS (SELECT 1 FROM snapshot_delta_superseded_files sf WHERE sf.workspace_id=?1 AND sf.snapshot_id=?2 AND sf.relative_path=n.relative_path)",
                        params![&auth.workspace_id, &snap.snapshot_id, base, identity_id],
                        map_sym,
                    )
                    .optional()
                    .map_err(|e| DomainError::new(ErrorCode::StorageError, e.to_string()))?,
            )
    } else {
        db.conn
            .query_row(
                "SELECT version_id, node_type, qualified_name, roles_json, signature_hash,
                        declaration_hash, relative_path, file_version_id, file_hash, start_byte, end_byte
                 FROM snapshot_nodes WHERE workspace_id=?1 AND snapshot_id=?2 AND identity_id=?3",
                params![&auth.workspace_id, &snap.snapshot_id, identity_id],
                map_sym,
            )
            .optional()
            .map_err(|e| DomainError::new(ErrorCode::StorageError, e.to_string()))?
    };

    let Some((ver, ntype, qname, roles_raw, sig_hash, decl_hash, rel, fver, fhash, sbyte, ebyte)) = row else {
        return Err(DomainError::new(ErrorCode::NotFound, "symbol not found in snapshot"));
    };
    let roles: Value = serde_json::from_str(&roles_raw).unwrap_or(Value::Null);
    Ok(envelope(
        request_id,
        &auth.workspace_id,
        &snap,
        false,
        None,
        json!({
            "identity_id": identity_id,
            "version_id": ver,
            "type": ntype,
            "qualified_name": qname,
            "language": file_language(&rel),
            "roles": roles,
            "signature_hash": sig_hash,
            "content_hash": decl_hash,
            "signature": null,
            "tier": null,
            "source_kind": null,
            "quality": null,
            "source": {
                "relative_path": rel,
                "file_version_id": fver,
                "content_hash": fhash,
                "byte_range": { "start": sbyte, "end": ebyte }
            }
        }),
    ))
}

pub(super) fn handle_get_symbol_source(
    db: &StorageDb,
    auth: &AuthContext,
    request_id: &str,
    args: &Value,
) -> Result<Value, DomainError> {
    let identity_id = args
        .get("identity_id")
        .and_then(Value::as_str)
        .ok_or_else(|| DomainError::new(ErrorCode::InvalidArgument, "missing identity_id"))?;
    validate_id(identity_id, "identity_id")?;
    let max_bytes = match args.get("max_bytes").and_then(Value::as_u64) {
        Some(v) if (1..=1024).contains(&v) => v as usize,
        Some(_) => return Err(DomainError::new(ErrorCode::InvalidArgument, "max_bytes must be 1..=1024")),
        None => 1024usize,
    };
    let snap = resolve_snapshot(db, &auth.workspace_id, args.get("snapshot_id").and_then(Value::as_str))?;

    type SrcRow = (String, String, String, String, i64, i64, Vec<u8>);
    let map_src = |r: &rusqlite::Row<'_>| -> rusqlite::Result<SrcRow> {
        Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?))
    };
    let row = if let Some(base) = snap.base_snapshot_id.as_deref() {
        db.conn
            .query_row(
                "SELECT n.version_id, n.relative_path, n.file_version_id, n.file_hash, n.start_byte, n.end_byte, b.source_bytes
                 FROM snapshot_delta_nodes n
                 JOIN snapshot_delta_files f USING(workspace_id, snapshot_id, relative_path)
                 JOIN source_blobs b ON b.content_hash = f.content_hash
                 WHERE n.workspace_id=?1 AND n.snapshot_id=?2 AND n.identity_id=?3",
                params![&auth.workspace_id, &snap.snapshot_id, identity_id],
                map_src,
            )
            .optional()
            .map_err(|e| DomainError::new(ErrorCode::StorageError, e.to_string()))?
            .or(
                db.conn
                    .query_row(
                        "SELECT n.version_id, n.relative_path, n.file_version_id, n.file_hash, n.start_byte, n.end_byte, b.source_bytes
                         FROM snapshot_nodes n
                         JOIN snapshot_sources s USING(workspace_id, snapshot_id, relative_path)
                         JOIN source_blobs b ON b.content_hash = s.content_hash
                         WHERE n.workspace_id=?1 AND n.snapshot_id=?3 AND n.identity_id=?4
                           AND NOT EXISTS (SELECT 1 FROM snapshot_delta_superseded_files sf WHERE sf.workspace_id=?1 AND sf.snapshot_id=?2 AND sf.relative_path=n.relative_path)",
                        params![&auth.workspace_id, &snap.snapshot_id, base, identity_id],
                        map_src,
                    )
                    .optional()
                    .map_err(|e| DomainError::new(ErrorCode::StorageError, e.to_string()))?,
            )
    } else {
        db.conn
            .query_row(
                "SELECT n.version_id, n.relative_path, n.file_version_id, n.file_hash, n.start_byte, n.end_byte, b.source_bytes
                 FROM snapshot_nodes n
                 JOIN snapshot_sources s USING(workspace_id, snapshot_id, relative_path)
                 JOIN source_blobs b ON b.content_hash = s.content_hash
                 WHERE n.workspace_id=?1 AND n.snapshot_id=?2 AND n.identity_id=?3",
                params![&auth.workspace_id, &snap.snapshot_id, identity_id],
                map_src,
            )
            .optional()
            .map_err(|e| DomainError::new(ErrorCode::StorageError, e.to_string()))?
    };

    let Some((ver, rel, fver, fhash, sbyte, ebyte, bytes)) = row else {
        return Err(DomainError::new(ErrorCode::NotFound, "symbol not found in snapshot"));
    };
    if bytes.len() > MAX_SOURCE_FILE_BYTES {
        return Err(DomainError::new(ErrorCode::ResourceExhausted, "captured file exceeds 8 MiB limit"));
    }
    if sha256_prefixed(&bytes) != fhash {
        return Err(DomainError::new(ErrorCode::SourceUnavailable, "captured source SHA-256 mismatch"));
    }
    let start = usize::try_from(sbyte).unwrap_or(usize::MAX);
    let end = usize::try_from(ebyte).unwrap_or(usize::MAX);
    if start > end || end > bytes.len() {
        return Err(DomainError::new(ErrorCode::SourceUnavailable, "symbol byte range out of bounds"));
    }
    let slice = &bytes[start..end];
    let full_str = std::str::from_utf8(slice)
        .map_err(|_| DomainError::new(ErrorCode::SourceUnavailable, "source slice is not valid UTF-8"))?;

    let (returned, truncated) = if full_str.len() <= max_bytes {
        (full_str, false)
    } else {
        let mut cut = max_bytes;
        while cut > 0 && !full_str.is_char_boundary(cut) {
            cut -= 1;
        }
        if cut == 0 {
            return Err(DomainError::new(
                ErrorCode::ResourceExhausted,
                "max_bytes cannot fit a single UTF-8 character",
            ));
        }
        (&full_str[..cut], true)
    };
    let actual_end = start + returned.len();
    Ok(envelope(
        request_id,
        &auth.workspace_id,
        &snap,
        truncated,
        None,
        json!({
            "identity_id": identity_id,
            "version_id": ver,
            "relative_path": rel,
            "file_version_id": fver,
            "content_hash": fhash,
            "encoding": "utf-8",
            "text": returned,
            "byte_range": { "start": start, "end": actual_end },
        }),
    ))
}

#[derive(Clone)]
struct NodeRow {
    identity_id: String,
    version_id: String,
    node_type: String,
    qualified_name: String,
    relative_path: String,
    start_byte: i64,
    end_byte: i64,
}

fn load_node(db: &StorageDb, ws: &str, snap: &ResolvedSnap, id: &str) -> Result<Option<NodeRow>, DomainError> {
    let map_node = |r: &rusqlite::Row<'_>| -> rusqlite::Result<NodeRow> {
        Ok(NodeRow {
            identity_id: r.get(0)?,
            version_id: r.get(1)?,
            node_type: r.get(2)?,
            qualified_name: r.get(3)?,
            relative_path: r.get(4)?,
            start_byte: r.get(5)?,
            end_byte: r.get(6)?,
        })
    };
    if let Some(base) = snap.base_snapshot_id.as_deref() {
        if let Some(hit) = db
            .conn
            .query_row(
                "SELECT identity_id, version_id, node_type, qualified_name, relative_path, start_byte, end_byte
                 FROM snapshot_delta_nodes WHERE workspace_id=?1 AND snapshot_id=?2 AND identity_id=?3",
                params![ws, &snap.snapshot_id, id],
                map_node,
            )
            .optional()
            .map_err(|e| DomainError::new(ErrorCode::StorageError, e.to_string()))?
        {
            return Ok(Some(hit));
        }
        return db
            .conn
            .query_row(
                "SELECT identity_id, version_id, node_type, qualified_name, relative_path, start_byte, end_byte
                 FROM snapshot_nodes n
                 WHERE n.workspace_id=?1 AND n.snapshot_id=?3 AND n.identity_id=?4
                   AND NOT EXISTS (SELECT 1 FROM snapshot_delta_superseded_files sf WHERE sf.workspace_id=?1 AND sf.snapshot_id=?2 AND sf.relative_path=n.relative_path)",
                params![ws, &snap.snapshot_id, base, id],
                map_node,
            )
            .optional()
            .map_err(|e| DomainError::new(ErrorCode::StorageError, e.to_string()));
    }
    db.conn
        .query_row(
            "SELECT identity_id, version_id, node_type, qualified_name, relative_path, start_byte, end_byte
             FROM snapshot_nodes WHERE workspace_id=?1 AND snapshot_id=?2 AND identity_id=?3",
            params![ws, &snap.snapshot_id, id],
            map_node,
        )
        .optional()
        .map_err(|e| DomainError::new(ErrorCode::StorageError, e.to_string()))
}

pub(super) fn handle_call_graph(
    db: &StorageDb,
    auth: &AuthContext,
    request_id: &str,
    args: &Value,
    inbound: bool,
) -> Result<Value, DomainError> {
    let root_id = args
        .get("identity_id")
        .and_then(Value::as_str)
        .ok_or_else(|| DomainError::new(ErrorCode::InvalidArgument, "missing identity_id"))?;
    validate_id(root_id, "identity_id")?;
    let hops = match args.get("hops").and_then(Value::as_u64) {
        Some(v) if v <= 3 => v as usize,
        Some(_) => return Err(DomainError::new(ErrorCode::InvalidArgument, "hops must be 0..=3")),
        None => 1usize,
    };
    let include_inferred = args.get("include_inferred").and_then(Value::as_bool).unwrap_or(false);
    let snap = resolve_snapshot(db, &auth.workspace_id, args.get("snapshot_id").and_then(Value::as_str))?;

    let root = load_node(db, &auth.workspace_id, &snap, root_id)?
        .ok_or_else(|| DomainError::new(ErrorCode::NotFound, "root symbol not found in snapshot"))?;

    let mut nodes: HashMap<String, (NodeRow, usize)> = HashMap::new();
    nodes.insert(root.identity_id.clone(), (root.clone(), 0));
    let mut edges_out: Vec<Value> = Vec::new();
    let mut seen_edges: HashSet<String> = HashSet::new();
    let mut queue: VecDeque<(String, usize)> = VecDeque::new();
    queue.push_back((root.identity_id.clone(), 0));
    let mut frontier: Vec<String> = Vec::new();
    let mut truncated_reason: Option<&'static str> = None;

    type EdgeTuple = (String, String, String, String, String, String, String);
    let col = if inbound { "target_identity" } else { "source_identity" };

    while let Some((cur_id, depth)) = queue.pop_front() {
        if depth >= hops {
            continue;
        }
        let rows: Vec<EdgeTuple> = if let Some(base) = snap.base_snapshot_id.as_deref() {
            let sql = format!(
                "SELECT edge_key, edge_version_id, source_identity, source_version, target_identity, target_version, assertion
                 FROM snapshot_edges e
                 WHERE e.workspace_id=?1 AND e.snapshot_id=?3 AND e.{col}=?4 AND e.relation_type='CALLS'
                   AND NOT EXISTS (SELECT 1 FROM snapshot_delta_superseded_edge_nodes se WHERE se.workspace_id=?1 AND se.snapshot_id=?2 AND se.source_identity=e.source_identity)
                 UNION ALL
                 SELECT edge_key, edge_version_id, source_identity, source_version, target_identity, target_version, assertion
                 FROM snapshot_delta_edges
                 WHERE workspace_id=?1 AND snapshot_id=?2 AND {col}=?4 AND relation_type='CALLS'
                 ORDER BY edge_key"
            );
            let mut stmt = db.conn.prepare(&sql).map_err(|e| DomainError::new(ErrorCode::StorageError, e.to_string()))?;
            stmt.query_map(params![&auth.workspace_id, &snap.snapshot_id, base, &cur_id], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?))
            })
            .map_err(|e| DomainError::new(ErrorCode::StorageError, e.to_string()))?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| DomainError::new(ErrorCode::StorageError, e.to_string()))?
        } else {
            let sql = format!(
                "SELECT edge_key, edge_version_id, source_identity, source_version, target_identity, target_version, assertion
                 FROM snapshot_edges WHERE workspace_id=?1 AND snapshot_id=?2 AND {col}=?3 AND relation_type='CALLS'
                 ORDER BY edge_key"
            );
            let mut stmt = db.conn.prepare(&sql).map_err(|e| DomainError::new(ErrorCode::StorageError, e.to_string()))?;
            stmt.query_map(params![&auth.workspace_id, &snap.snapshot_id, &cur_id], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?))
            })
            .map_err(|e| DomainError::new(ErrorCode::StorageError, e.to_string()))?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| DomainError::new(ErrorCode::StorageError, e.to_string()))?
        };

        for (ekey, ever, sid, sver, tid, tver, assertion) in rows {
            if !include_inferred && assertion != "observed_static" {
                continue;
            }
            if !seen_edges.insert(ekey.clone()) {
                continue;
            }
            let neighbor_id = if inbound { &sid } else { &tid };
            if !nodes.contains_key(neighbor_id) {
                if nodes.len() >= MAX_GRAPH_NODES {
                    truncated_reason = Some("node_limit");
                    frontier.push(neighbor_id.clone());
                    continue;
                }
                if let Some(n) = load_node(db, &auth.workspace_id, &snap, neighbor_id)? {
                    nodes.insert(neighbor_id.clone(), (n, depth + 1));
                    queue.push_back((neighbor_id.clone(), depth + 1));
                } else {
                    continue;
                }
            }
            if edges_out.len() >= MAX_GRAPH_EDGES {
                truncated_reason = Some("edge_limit");
                frontier.push(neighbor_id.clone());
                continue;
            }
            let (ev_count, rep_ev) = load_representative_evidence(db, &auth.workspace_id, &snap, &ekey)?;
            edges_out.push(json!({
                "edge_key": ekey,
                "edge_version_id": ever,
                "type": "CALLS",
                "source_identity": sid,
                "source_version": sver,
                "target_identity": tid,
                "target_version": tver,
                "assertion": assertion,
                "resolution_status": "resolved",
                "evidence_count": ev_count,
                "representative_evidence": rep_ev,
            }));
        }
    }

    let mut nodes_vec: Vec<(NodeRow, usize)> = nodes.into_values().collect();
    nodes_vec.sort_by(|a, b| a.1.cmp(&b.1).then_with(|| a.0.identity_id.cmp(&b.0.identity_id)));
    let nodes_json: Vec<Value> = nodes_vec
        .into_iter()
        .map(|(n, hop)| {
            json!({
                "identity_id": n.identity_id,
                "version_id": n.version_id,
                "type": n.node_type,
                "qualified_name": n.qualified_name,
                "hop": hop,
                "relative_path": n.relative_path,
                "byte_range": { "start": n.start_byte, "end": n.end_byte },
            })
        })
        .collect();
    frontier.sort();
    frontier.dedup();
    Ok(envelope(
        request_id,
        &auth.workspace_id,
        &snap,
        truncated_reason.is_some(),
        None,
        json!({
            "root_identity": root_id,
            "nodes": nodes_json,
            "edges": edges_out,
            "frontier": frontier,
            "truncated_reason": truncated_reason,
        }),
    ))
}

fn load_representative_evidence(
    db: &StorageDb,
    ws: &str,
    snap: &ResolvedSnap,
    edge_key: &str,
) -> Result<(i64, Value), DomainError> {
    let map_ev = |r: &rusqlite::Row<'_>| -> rusqlite::Result<Value> {
        Ok(json!({
            "relative_path": r.get::<_, String>(0)?,
            "file_version_id": r.get::<_, String>(1)?,
            "content_hash": r.get::<_, String>(2)?,
            "byte_range": { "start": r.get::<_, i64>(3)?, "end": r.get::<_, i64>(4)? }
        }))
    };
    if let Some(base) = snap.base_snapshot_id.as_deref() {
        let delta_cnt: i64 = db
            .conn
            .query_row(
                "SELECT count(*) FROM snapshot_delta_edge_evidence WHERE workspace_id=?1 AND snapshot_id=?2 AND edge_key=?3",
                params![ws, &snap.snapshot_id, edge_key],
                |r| r.get(0),
            )
            .map_err(|e| DomainError::new(ErrorCode::StorageError, e.to_string()))?;
        if delta_cnt > 0 {
            let rep = db
                .conn
                .query_row(
                    "SELECT relative_path, file_version_id, file_hash, start_byte, end_byte
                     FROM snapshot_delta_edge_evidence WHERE workspace_id=?1 AND snapshot_id=?2 AND edge_key=?3
                     ORDER BY relative_path, start_byte, end_byte LIMIT 1",
                    params![ws, &snap.snapshot_id, edge_key],
                    map_ev,
                )
                .optional()
                .map_err(|e| DomainError::new(ErrorCode::StorageError, e.to_string()))?
                .unwrap_or(Value::Null);
            return Ok((delta_cnt, rep));
        }
        let count: i64 = db
            .conn
            .query_row(
                "SELECT count(*) FROM snapshot_edge_evidence WHERE workspace_id=?1 AND snapshot_id=?2 AND edge_key=?3",
                params![ws, base, edge_key],
                |r| r.get(0),
            )
            .map_err(|e| DomainError::new(ErrorCode::StorageError, e.to_string()))?;
        let rep = db
            .conn
            .query_row(
                "SELECT relative_path, file_version_id, file_hash, start_byte, end_byte
                 FROM snapshot_edge_evidence WHERE workspace_id=?1 AND snapshot_id=?2 AND edge_key=?3
                 ORDER BY relative_path, start_byte, end_byte LIMIT 1",
                params![ws, base, edge_key],
                map_ev,
            )
            .optional()
            .map_err(|e| DomainError::new(ErrorCode::StorageError, e.to_string()))?
            .unwrap_or(Value::Null);
        return Ok((count, rep));
    }
    let count: i64 = db
        .conn
        .query_row(
            "SELECT count(*) FROM snapshot_edge_evidence WHERE workspace_id=?1 AND snapshot_id=?2 AND edge_key=?3",
            params![ws, &snap.snapshot_id, edge_key],
            |r| r.get(0),
        )
        .map_err(|e| DomainError::new(ErrorCode::StorageError, e.to_string()))?;
    let rep = db
        .conn
        .query_row(
            "SELECT relative_path, file_version_id, file_hash, start_byte, end_byte
             FROM snapshot_edge_evidence WHERE workspace_id=?1 AND snapshot_id=?2 AND edge_key=?3
             ORDER BY relative_path, start_byte, end_byte LIMIT 1",
            params![ws, &snap.snapshot_id, edge_key],
            map_ev,
        )
        .optional()
        .map_err(|e| DomainError::new(ErrorCode::StorageError, e.to_string()))?
        .unwrap_or(Value::Null);
    Ok((count, rep))
}

fn validate_id(val: &str, label: &str) -> Result<(), DomainError> {
    if val.is_empty() || val.len() > 128 {
        return Err(DomainError::new(ErrorCode::InvalidArgument, format!("{label} must be 1..=128 bytes")));
    }
    Ok(())
}

fn file_language(rel: &str) -> &'static str {
    if rel.ends_with(".py") || rel.ends_with(".pyi") {
        "python"
    } else if crate::java::indexer::is_java_source(rel) {
        "java"
    } else if let Some(dialect) = crate::typescript::parser::TypeScriptDialect::detect(rel) {
        dialect.language_id()
    } else {
        "unknown"
    }
}

fn parse_string_list(val: Option<&Value>) -> Result<Vec<String>, DomainError> {
    let Some(v) = val else {
        return Ok(Vec::new());
    };
    let Some(arr) = v.as_array() else {
        return Err(DomainError::new(ErrorCode::InvalidArgument, "filter must be a string array"));
    };
    let mut out = Vec::with_capacity(arr.len());
    for item in arr {
        let Some(s) = item.as_str() else {
            return Err(DomainError::new(ErrorCode::InvalidArgument, "filter entries must be strings"));
        };
        out.push(s.to_string());
    }
    Ok(out)
}

fn handle_search_workspace_text(
    workspace_root: Option<&std::path::Path>,
    auth: &AuthContext,
    request_id: &str,
    args: &Value,
) -> Result<Value, DomainError> {
    let root = workspace_root.ok_or_else(|| {
        DomainError::new(ErrorCode::SourceUnavailable, "workspace root unavailable for full-text search")
    })?;
    let query = args
        .get("query")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let opts = crate::search::SearchOptions {
        query,
        case_sensitive: args.get("case_sensitive").and_then(Value::as_bool).unwrap_or(false),
        whole_word: args.get("whole_word").and_then(Value::as_bool).unwrap_or(false),
        use_regex: args.get("use_regex").and_then(Value::as_bool).unwrap_or(false),
        path_prefix: args.get("path_prefix").and_then(Value::as_str).map(ToString::to_string),
        max_matches: args
            .get("max_matches")
            .and_then(Value::as_u64)
            .map(|v| v as usize)
            .unwrap_or(200)
            .clamp(1, 200),
    };
    let res = crate::search::search_workspace(root, &opts)?;
    let mut payload = res.to_json();
    if let Some(obj) = payload.as_object_mut() {
        obj.insert("workspace_id".into(), json!(auth.workspace_id));
        obj.insert("request_id".into(), json!(request_id));
    }
    Ok(payload)
}

pub(super) fn handle_endpoint_chain(
    db: &StorageDb,
    workspace_root: Option<&std::path::Path>,
    auth: &AuthContext,
    request_id: &str,
    args: &Value,
) -> Result<Value, DomainError> {
    let root = workspace_root.ok_or_else(|| {
        DomainError::new(ErrorCode::SourceUnavailable, "workspace root unavailable for endpoint chain")
    })?;
    let query = args
        .get("endpoint_query")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim();
    if query.is_empty() {
        return Err(DomainError::new(ErrorCode::InvalidArgument, "endpoint_query is required"));
    }
    let max_depth = args
        .get("max_depth")
        .and_then(Value::as_u64)
        .map(|v| v as usize)
        .unwrap_or(6);
    let mut payload = crate::graph::impact::get_endpoint_chain_json(db, &auth.workspace_id, root, query, max_depth)?;
    if let Some(obj) = payload.as_object_mut() {
        obj.insert("workspace_id".into(), json!(auth.workspace_id));
        obj.insert("request_id".into(), json!(request_id));
    }
    Ok(payload)
}

pub(super) fn handle_model_endpoints(
    db: &StorageDb,
    auth: &AuthContext,
    request_id: &str,
    args: &Value,
) -> Result<Value, DomainError> {
    let model_identity = args.get("model_identity").and_then(Value::as_str).unwrap_or_default();
    validate_id(model_identity, "model_identity")?;
    let mut payload = crate::graph::model_endpoints::get_model_endpoints_json(db, &auth.workspace_id, model_identity)?;
    payload["workspace_id"] = json!(auth.workspace_id);
    payload["request_id"] = json!(request_id);
    Ok(payload)
}

pub(super) fn handle_impact_radius(
    db: &StorageDb,
    workspace_root: Option<&std::path::Path>,
    auth: &AuthContext,
    request_id: &str,
    args: &Value,
) -> Result<Value, DomainError> {
    let root = workspace_root.ok_or_else(|| {
        DomainError::new(ErrorCode::SourceUnavailable, "workspace root unavailable for impact radius")
    })?;
    let changed_files: Vec<String> = args
        .get("changed_files")
        .and_then(Value::as_array)
        .map(|a| a.iter().filter_map(Value::as_str).map(ToString::to_string).collect())
        .unwrap_or_default();
    let identity_ids: Vec<String> = args
        .get("identity_ids")
        .and_then(Value::as_array)
        .map(|a| a.iter().filter_map(Value::as_str).map(ToString::to_string).collect())
        .unwrap_or_default();
    let mut payload = crate::graph::impact::get_impact_radius_json(db, &auth.workspace_id, root, &changed_files, &identity_ids)?;
    if let Some(obj) = payload.as_object_mut() {
        obj.insert("workspace_id".into(), json!(auth.workspace_id));
        obj.insert("request_id".into(), json!(request_id));
    }
    Ok(payload)
}

fn handle_dependency_cycles(
    db: &StorageDb,
    auth: &AuthContext,
    request_id: &str,
    args: &Value,
) -> Result<Value, DomainError> {
    let level = args.get("level").and_then(Value::as_str).unwrap_or("file");
    let mut payload = crate::graph::compute_dependency_cycles_json(db, &auth.workspace_id, level)?;
    if let Some(obj) = payload.as_object_mut() {
        obj.insert("workspace_id".into(), json!(auth.workspace_id));
        obj.insert("request_id".into(), json!(request_id));
    }
    Ok(payload)
}
