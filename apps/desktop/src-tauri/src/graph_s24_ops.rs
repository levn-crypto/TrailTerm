//! Slice 2-4 Tauri commands: Python endpoints, endpoint chains, impact radius, and 3 graph filters.

use crate::commands::HostState;
use ae_core::graph::{
    arch_summary::{apply_agents_md_sync, preview_architecture_summary},
    compute_graph_analytics_json,
    endpoints::extract_workspace_endpoints,
    impact::{get_endpoint_chain_json, get_impact_radius_json},
    model_endpoints::get_model_endpoints_json,
    traceback::trace_error_stack_json,
};
use ae_core::storage::StorageDb;
use ae_domain::error::{DomainError, ErrorCode};
use serde_json::Value;

fn open_active_db(state: &HostState) -> Result<(String, std::path::PathBuf, StorageDb), String> {
    let (ws_id, root, db_opt) = state.active_workspace();
    let db_path = db_opt.ok_or_else(|| {
        DomainError::new(
            ErrorCode::SourceUnavailable,
            "Active workspace has no native SQLite database",
        )
        .to_envelope_json()
    })?;
    let db = StorageDb::open_read_only(&db_path).map_err(|e| e.to_envelope_json())?;
    Ok((ws_id, root, db))
}

#[tauri::command]
pub async fn list_workspace_endpoints(state: tauri::State<'_, HostState>) -> Result<Value, String> {
    let (_, root, _) = state.active_workspace();
    tauri::async_runtime::spawn_blocking(move || {
        let eps = extract_workspace_endpoints(&root);
        Ok(Value::Array(eps.into_iter().map(|e| e.to_json()).collect()))
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn get_endpoint_chain_cmd(
    state: tauri::State<'_, HostState>,
    endpoint_query: String,
    max_depth: Option<usize>,
) -> Result<Value, String> {
    let host = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let (ws_id, root, db) = open_active_db(&host)?;
        get_endpoint_chain_json(&db, &ws_id, &root, &endpoint_query, max_depth.unwrap_or(6))
            .map_err(|e| e.message)
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn get_impact_radius_cmd(
    state: tauri::State<'_, HostState>,
    workspace_id: Option<String>,
    changed_files: Vec<String>,
    identity_ids: Option<Vec<String>>,
) -> Result<Value, String> {
    let host = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let (ws_id, root, db) = open_active_db(&host)?;
        if workspace_id.as_ref().is_some_and(|expected| expected != &ws_id) {
            return Err("workspace_changed".to_string());
        }
        get_impact_radius_json(
            &db,
            &ws_id,
            &root,
            &changed_files,
            &identity_ids.unwrap_or_default(),
        )
        .map_err(|e| e.message)
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn get_graph_analytics(state: tauri::State<'_, HostState>) -> Result<Value, String> {
    let host = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let (ws_id, root, db) = open_active_db(&host)?;
        compute_graph_analytics_json(&db, &ws_id, &root).map_err(|e| e.message)
    })
    .await
    .map_err(|e| e.to_string())?
}

fn matches_trace_source(
    owner: &str,
    source: &std::path::Path,
    candidate_id: &str,
    candidate_root: &std::path::Path,
) -> bool {
    owner == candidate_id && candidate_root.canonicalize().is_ok_and(|root| root == source)
}

#[test]
fn trace_source_requires_both_workspace_id_and_canonical_root() {
    let root = std::env::current_dir().unwrap().canonicalize().unwrap();
    assert!(matches_trace_source("api", &root, "api", &root.join(".")));
    assert!(!matches_trace_source("api", &root, "web", &root));
    assert!(!matches_trace_source("api", &root, "api", &root.join("src")));
}

#[tauri::command]
pub async fn trace_error_stack_cmd(
    state: tauri::State<'_, HostState>,
    raw_stack: String,
    workspace_id: Option<String>,
    session_id: Option<String>,
) -> Result<Value, String> {
    if raw_stack.trim().is_empty() || raw_stack.len() > 128 * 1024 {
        return Err(DomainError::new(ErrorCode::InvalidArgument, "invalid stack trace size").to_envelope_json());
    }
    let host = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let (workspace_id, root, db_path, linked_path, label) = {
            let _lease = host.workspace_transition.lock().map_err(|_| "workspace_changed")?;
            let (active_id, root, db_path) = host.active_workspace();
            if let Some(session) = session_id {
                if workspace_id.as_ref() != Some(&active_id) {
                    return Err("workspace_changed".to_string());
                }
                let (owner, source) = host.pty.trace_binding(&session)?;
                let (label, peers) = active_label_and_linked(&host, &root);
                if matches_trace_source(&owner, &source, &active_id, &root) {
                    (active_id, root, db_path, None, Some(label))
                } else {
                    // Only accept a currently linked, registered PTY root. Never use shell cwd.
                    let peer = peers.into_iter().find(|p| {
                        matches_trace_source(&owner, &source, &p.workspace_id, &p.root_path)
                    }).ok_or("not_linked")?;
                    let path = ae_core::worktree::display_path(&peer.root_path);
                    (owner, peer.root_path, Some(peer.db_path), Some(path), Some(peer.label))
                }
            } else {
                (active_id, root, db_path, None, None)
            }
        };
        let db = db_path.and_then(|path| StorageDb::open_read_only(&path).ok());
        let mut result = trace_error_stack_json(db.as_ref(), &workspace_id, &root, &raw_stack);
        // The HUD needs frame locations only. Do not echo raw exception messages or paths.
        result["errorHeadline"] = Value::Null;
        if let Some(frames) = result["frames"].as_array_mut() {
            for frame in frames {
                frame["rawPath"] = Value::Null;
            }
        }
        result["linkedPath"] = serde_json::json!(linked_path);
        result["sourceLabel"] = serde_json::json!(label);
        Ok(result)
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn get_model_endpoints_cmd(
    state: tauri::State<'_, HostState>,
    model_identity: String,
) -> Result<Value, String> {
    let host = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let (workspace_id, _, db) = open_active_db(&host)?;
        get_model_endpoints_json(&db, &workspace_id, &model_identity).map_err(|e| e.to_envelope_json())
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn preview_architecture_summary_cmd(
    state: tauri::State<'_, HostState>,
    workspace_id: Option<String>,
) -> Result<Value, String> {
    let host = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let (active_ws, root, db_path) = host.active_workspace();
        if let Some(expected) = workspace_id.as_deref()
            && expected != active_ws
        {
            return Err(DomainError::new(ErrorCode::Conflict, "Active workspace changed").to_envelope_json());
        }
        let db = db_path.and_then(|path| StorageDb::open_read_only(&path).ok());
        preview_architecture_summary(db.as_ref(), &active_ws, &root).map_err(|e| e.to_envelope_json())
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn apply_agents_md_sync_cmd(
    state: tauri::State<'_, HostState>,
    workspace_id: String,
    expected_base_hash: String,
    expected_block_hash: String,
) -> Result<Value, String> {
    let host = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let _lease = host.workspace_transition.lock().map_err(|_| "Workspace write lease is unavailable")?;
        let (active_ws, root, db_path) = host.active_workspace();
        if active_ws != workspace_id {
            return Err(DomainError::new(ErrorCode::Conflict, "Active workspace changed").to_envelope_json());
        }
        let db = db_path.and_then(|path| StorageDb::open_read_only(&path).ok());
        apply_agents_md_sync(db.as_ref(), &active_ws, &root, &expected_base_hash, &expected_block_hash)
            .map_err(|e| e.to_envelope_json())
    })
    .await
    .map_err(|e| e.to_string())?
}

fn active_label_and_linked(
    host: &HostState,
    active_root: &std::path::Path,
) -> (String, Vec<ae_core::semantic::LinkedWorkspaceTarget>) {
    let registered = host
        .session_hub
        .lock()
        .map(|g| g.workspaces.clone())
        .unwrap_or_default();
    let targets = crate::linked_workspaces::linked_targets_for_session(
        &host.session_dir,
        active_root,
        &registered,
    );
    let mut all = vec![ae_core::worktree::display_path(active_root)];
    all.extend(targets.iter().map(|t| ae_core::worktree::display_path(&t.root_path)));
    let labels = crate::linked_workspaces::disambiguate_labels(&all);
    let active_label = labels
        .get(&crate::linked_workspaces::norm_key(active_root))
        .cloned()
        .unwrap_or_else(|| {
            active_root
                .file_name()
                .map(|s| s.to_string_lossy().to_string())
                .unwrap_or_default()
        });
    (active_label, targets)
}

#[tauri::command]
pub async fn list_linked_endpoints_cmd(
    state: tauri::State<'_, HostState>,
    workspace_id: Option<String>,
) -> Result<Value, String> {
    let host = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let (active_ws, root, _) = host.active_workspace();
        if let Some(expected) = workspace_id.as_deref()
            && expected != active_ws
        {
            return Err(DomainError::new(ErrorCode::Conflict, "Active workspace changed").to_envelope_json());
        }
        let (active_label, linked) = active_label_and_linked(&host, &root);
        Ok(ae_core::graph::linked_api::list_linked_endpoints_json(&active_label, &root, &linked))
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn get_linked_endpoint_chain_cmd(
    state: tauri::State<'_, HostState>,
    workspace_id: Option<String>,
    endpoint_query: String,
    owner_workspace_path: Option<String>,
    max_depth: Option<usize>,
) -> Result<Value, String> {
    let host = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let (active_ws, root, db_path) = host.active_workspace();
        if let Some(expected) = workspace_id.as_deref()
            && expected != active_ws
        {
            return Err(DomainError::new(ErrorCode::Conflict, "Active workspace changed").to_envelope_json());
        }
        let db = db_path.and_then(|p| StorageDb::open_read_only(&p).ok());
        let (active_label, linked) = active_label_and_linked(&host, &root);
        ae_core::graph::linked_api::get_linked_endpoint_chain_json(
            db.as_ref(),
            &active_ws,
            &active_label,
            &root,
            &linked,
            &endpoint_query,
            owner_workspace_path.as_deref(),
            max_depth.unwrap_or(6),
        )
        .map_err(|e| e.message)
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn get_linked_impact_radius_cmd(
    state: tauri::State<'_, HostState>,
    workspace_id: Option<String>,
    changed_files: Vec<String>,
    identity_ids: Option<Vec<String>>,
) -> Result<Value, String> {
    let host = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let (active_ws, root, db) = open_active_db(&host)?;
        if let Some(expected) = workspace_id.as_deref()
            && expected != active_ws
        {
            return Err(DomainError::new(ErrorCode::Conflict, "Active workspace changed").to_envelope_json());
        }
        let (active_label, linked) = active_label_and_linked(&host, &root);
        ae_core::graph::linked_api::get_linked_impact_radius_json(
            &db,
            &active_ws,
            &active_label,
            &root,
            &linked,
            &changed_files,
            &identity_ids.unwrap_or_default(),
        )
        .map_err(|e| e.message)
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn open_linked_document_cmd(
    state: tauri::State<'_, HostState>,
    workspace_id: String,
    target_workspace_path: String,
    relative_path: String,
) -> Result<Value, String> {
    let host = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let (active_ws, active_root, _) = host.active_workspace();
        if active_ws != workspace_id {
            return Err(DomainError::new(ErrorCode::Conflict, "Active workspace changed").to_envelope_json());
        }
        let rel = ae_core::fs::document_service::validate_relative_path(&relative_path)
            .map_err(|e| e.to_envelope_json())?;
        if ae_core::search::has_sensitive_segment(&rel) {
            return Err(DomainError::new(
                ErrorCode::PermissionDenied,
                "Sensitive files cannot be opened in cross-repo Peek",
            )
            .to_envelope_json());
        }
        let (_, linked) = active_label_and_linked(&host, &active_root);
        let req_key = crate::linked_workspaces::norm_key(std::path::Path::new(&target_workspace_path));
        let target = linked
            .into_iter()
            .find(|t| crate::linked_workspaces::norm_key(&t.root_path) == req_key)
            .ok_or_else(|| {
                DomainError::new(
                    ErrorCode::PermissionDenied,
                    "Target directory is not linked to the active workspace",
                )
                .to_envelope_json()
            })?;
        let canon_root = target.root_path.canonicalize().map_err(|e| e.to_string())?;
        let candidate = canon_root.join(rel.replace('/', std::path::MAIN_SEPARATOR_STR));
        let meta = std::fs::symlink_metadata(&candidate).map_err(|e| e.to_string())?;
        if meta.file_type().is_symlink() || !meta.is_file() {
            return Err(DomainError::new(ErrorCode::PermissionDenied, "Symlinks are forbidden").to_envelope_json());
        }
        let canon_file = candidate.canonicalize().map_err(|e| e.to_string())?;
        if !canon_file.starts_with(&canon_root)
            || crate::linked_workspaces::norm_key(&canon_file) != crate::linked_workspaces::norm_key(&candidate)
        {
            return Err(DomainError::new(ErrorCode::PermissionDenied, "Path escapes linked workspace").to_envelope_json());
        }
        let raw = std::fs::read(&canon_file).map_err(|e| e.to_string())?;
        let truncated = raw.len() > 2 * 1024 * 1024;
        let slice = if truncated { &raw[..2 * 1024 * 1024] } else { &raw };
        let text = String::from_utf8_lossy(slice).to_string();
        let base_hash = ae_domain::sha256::sha256_prefixed(slice);
        let newline = if text.contains("\r\n") { "CRLF" } else { "LF" };
        Ok(serde_json::json!({
            "workspaceId": target.workspace_id,
            "relativePath": format!("[{}] {}", target.label, rel),
            "fileVersionId": format!("linked:{base_hash}"),
            "baseHash": base_hash,
            "documentRevision": 1,
            "newline": newline,
            "text": text,
            "readOnly": true,
            "readOnlyReason": format!("[{}] Cross-repo read-only preview", target.label),
            "truncated": truncated,
        }))
    })
    .await
    .map_err(|e| e.to_string())?
}
