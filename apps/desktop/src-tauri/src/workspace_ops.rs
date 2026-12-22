//! Slice 2 desktop workspace switcher, global symbol search, focused neighborhood subgraph,
//! and node relation inspector commands.

use crate::commands::{HostState, collect_workspace_files};
use crate::indexer::IndexSession;
use crate::session::WorkspaceEntry;
use ae_core::storage::StorageDb;
use ae_core::worktree::{self, compare::DiffScope};
use ae_domain::error::{DomainError, ErrorCode};
use ae_domain::sha256::sha256_prefixed;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

pub(crate) fn local_workspace_identity(state: &HostState, path: &Path) -> std::io::Result<(PathBuf, String)> {
    let canonical = path.canonicalize()?;
    let root = ae_core::worktree::display_path(&canonical);
    let id = if Path::new(&root) == state.scratch_root {
        state.workspace_id.clone()
    } else {
        let hash = sha256_prefixed(root.as_bytes());
        format!("local-{}", &hash[7..17])
    };
    Ok((PathBuf::from(root), id))
}

pub(crate) fn ensure_linked_workspace_registered(
    state: &HostState,
    dir: &Path,
) -> Result<(PathBuf, String), String> {
    let (root, ws_id) = local_workspace_identity(state, dir).map_err(|e| e.to_string())?;
    let label = root
        .file_name()
        .map(|s| s.to_string_lossy().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| ws_id.clone());
    let db_path = state.session_dir.join(format!("{ws_id}.sqlite"));
    let mut hub = state.session_hub.lock().map_err(|_| "Session hub lock unavailable")?;
    hub.workspaces.entry(ws_id.clone()).or_insert_with(|| WorkspaceEntry {
        workspace_id: ws_id.clone(),
        label,
        root_path: root.clone(),
        db_path,
    });
    Ok((root, ws_id))
}

fn open_active_db(state: &HostState) -> Result<(String, StorageDb), String> {
    let (ws_id, _, db_opt) = state.active_workspace();
    let db_path = db_opt.ok_or_else(|| {
        DomainError::new(
            ErrorCode::SourceUnavailable,
            "Active workspace has no native SQLite database",
        )
        .to_envelope_json()
    })?;
    let db = StorageDb::open_read_only(&db_path).map_err(|e| e.to_envelope_json())?;
    Ok((ws_id, db))
}

#[tauri::command]
pub fn get_active_workspace(state: tauri::State<'_, HostState>) -> Value {
    let (ws_id, root, _) = state.active_workspace();
    let label = root
        .file_name()
        .map(|s| s.to_string_lossy().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| ws_id.clone());
    json!({
        "workspaceId": ws_id,
        "label": label,
        "rootPath": root.display().to_string(),
        "isFixture": ws_id == "fixture-workspace",
    })
}

#[tauri::command]
pub async fn open_local_workspace(
    state: tauri::State<'_, HostState>,
    path: String,
) -> Result<Value, String> {
    let host = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || open_local_workspace_inner(&host, &path, true))
        .await
        .map_err(|e| e.to_string())?
}

pub(crate) fn open_local_workspace_sync(state: &HostState, raw_path: &str) -> Result<Value, String> {
    open_local_workspace_inner(state, raw_path, false)
}

fn open_local_workspace_inner(state: &HostState, raw_path: &str, defer_index: bool) -> Result<Value, String> {
    let _lease = state.workspace_transition.lock().map_err(|_| "Workspace switch lock unavailable")?;
    let trimmed = raw_path.trim().trim_matches('"');
    if trimmed.is_empty() {
        return Err("请输入本地项目目录路径".into());
    }
    let candidate = PathBuf::from(trimmed);
    if !candidate.is_dir() {
        return Err(format!("目录不存在或不可访问：{}", candidate.display()));
    }
    let (root, ws_id) = local_workspace_identity(state, &candidate).map_err(|e| e.to_string())?;
    activate_workspace(state, root, ws_id, defer_index)
}

pub(crate) fn restore_workspace_from_recent(state: &HostState, paths: &[String]) -> bool {
    paths.iter().any(|path| open_local_workspace_sync(state, path).is_ok())
}

pub(crate) fn restore_workspace_from_recent_fast(state: &HostState, paths: &[String]) -> bool {
    paths.iter().any(|path| open_local_workspace_inner(state, path, true).is_ok())
}

// Callers hold the transition lease from path validation through activation.
fn activate_workspace(state: &HostState, root: PathBuf, ws_id: String, defer_index: bool) -> Result<Value, String> {
    let root_str = root.display().to_string();
    let label = root
        .file_name()
        .map(|s| s.to_string_lossy().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| ws_id.clone());
    let registered = state.session_hub.lock().map_err(|_| "Session hub lock unavailable")?
        .workspaces.get(&ws_id).cloned();
    let db_path = registered.as_ref().map_or_else(|| state.session_dir.join(format!("{ws_id}.sqlite")), |entry| entry.db_path.clone());
    let runs_dir = state.session_dir.join(format!("test-runs-{ws_id}"));

    let no_bridge: Result<ae_core::snapshot::SnapshotStore, String> =
        Err("native local workspace".into());
    let index_source = if ws_id == state.workspace_id { &state.snapshot_store } else { &no_bridge };
    let (next_index, needs_bg_refresh) = if defer_index {
        IndexSession::open_fast(&ws_id, Some(db_path.clone()), &root, index_source)
    } else {
        let mut idx = IndexSession::open(&ws_id, Some(db_path.clone()), &root, index_source);
        if registered.is_some() && index_source.is_err() {
            let _ = idx.publish_paths(&root, &[]);
        }
        (idx, false)
    };
    let skip_paths = next_index.skip_paths();

    {
        let mut idx_guard = state.index.lock().map_err(|_| "Index lock unavailable")?;
        *idx_guard = next_index;
    }
    {
        let mut tr_guard = state.test_runner.lock().map_err(|_| "Test runner lock unavailable")?;
        let mut runner = ae_core::runner::service::ControlledTestRunner::new(root.clone(), runs_dir);
        let _ = runner.recover_unfinished_runs();
        *tr_guard = runner;
    }
    {
        let mut hub = state.session_hub.lock().map_err(|_| "Session hub lock unavailable")?;
        hub.workspaces.insert(
            ws_id.clone(),
            WorkspaceEntry {
                workspace_id: ws_id.clone(),
                label: label.clone(),
                root_path: root.clone(),
                db_path: db_path.clone(),
            },
        );
        // Existing MCP sessions stay strictly bound to their original workspace (PRD V-07).
        hub.active_workspace_id = ws_id.clone();
    }

    if defer_index {
        state.watcher.schedule_retarget(
            ws_id.clone(),
            root.clone(),
            Some(db_path),
            skip_paths,
            needs_bg_refresh,
        );
        return Ok(json!({
            "workspaceId": ws_id,
            "label": label,
            "rootPath": root_str,
            "isFixture": false,
            "fileCount": 0,
        }));
    }

    state.watcher.retarget(root.clone(), skip_paths);
    let mut files = Vec::new();
    let _ = collect_workspace_files(&root, &root, &mut files);
    Ok(json!({
        "workspaceId": ws_id,
        "label": label,
        "rootPath": root_str,
        "isFixture": false,
        "fileCount": files.len(),
    }))
}

pub fn activate_registered_workspace_fast(state: &HostState, workspace_id: &str) -> Result<(), String> {
    let _lease = state.workspace_transition.lock().map_err(|_| "Workspace switch lock unavailable")?;
    let entry = state.session_hub.lock().map_err(|_| "Session hub unavailable")?
        .workspaces.get(workspace_id).cloned().ok_or("Workspace is not registered")?;
    activate_workspace(state, entry.root_path, entry.workspace_id, true)?;
    Ok(())
}

fn bound_workspace(state: &HostState, expected_workspace_id: &str) -> Result<PathBuf, String> {
    let (id, root, _) = state.active_workspace();
    if id != expected_workspace_id {
        return Err(DomainError::new(ErrorCode::Conflict, "The active workspace changed").to_envelope_json());
    }
    Ok(root)
}

#[tauri::command]
pub async fn list_git_worktrees(state: tauri::State<'_, HostState>, workspace_id: String) -> Result<Value, String> {
    let host = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let root = bound_workspace(&host, &workspace_id)?;
        ae_core::worktree::worktree_overview(&root).map_err(|e| e.to_envelope_json())
    }).await.map_err(|e| e.to_string())?
}

fn worktree_cleanup_blocker(host: &HostState, path: &Path) -> Result<Option<&'static str>, String> {
    if host.pty.has_live_session_in(path)? {
        return Ok(Some("terminalActive"));
    }
    let hub = host.session_hub.lock().map_err(|_| "Session hub unavailable")?;
    let has_session = hub.sessions.list_sessions().iter().any(|session| {
        session.active && hub.workspaces.get(&session.workspace_id)
            .is_some_and(|entry| worktree::contains_workspace_path(path, &entry.root_path))
    });
    Ok(has_session.then_some("sessionActive"))
}

pub(crate) fn preview_worktree_cleanup(
    host: &HostState, workspace_id: &str, path: &Path, base_ref: &str,
) -> Result<Value, String> {
    let root = bound_workspace(host, workspace_id)?;
    let report = worktree::cleanup::preview(&root, path, base_ref).map_err(|error| error.to_envelope_json())?;
    let mut value = report.to_json();
    if report.state == "ready" && let Some(blocker) = worktree_cleanup_blocker(host, &report.path)? {
        value["state"] = json!(blocker);
        value["confirmation"] = Value::Null;
    }
    Ok(value)
}

#[tauri::command]
pub async fn preview_git_worktree_cleanup(
    state: tauri::State<'_, HostState>, workspace_id: String, path: String, base_ref: String,
) -> Result<Value, String> {
    let host = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        preview_worktree_cleanup(&host, &workspace_id, Path::new(&path), &base_ref)
    }).await.map_err(|error| error.to_string())?
}

pub(crate) fn cleanup_worktree(
    host: &HostState, workspace_id: &str, path: &Path, base_ref: &str, confirmation: &str,
    recycle: impl FnOnce(&Path) -> Result<(), DomainError>,
) -> Result<Value, String> {
    let _lease = host.workspace_transition.lock().map_err(|_| "Workspace write lease is unavailable")?;
    let root = bound_workspace(host, workspace_id)?;
    let target = worktree::open_worktree_path(&root, path).map_err(|error| error.to_envelope_json())?;
    if worktree_cleanup_blocker(host, &target)?.is_some() {
        return Err(DomainError::new(ErrorCode::Conflict, "The worktree has an active terminal or session").to_envelope_json());
    }
    let result = worktree::cleanup::remove(&root, path, base_ref, confirmation, recycle)
        .map_err(|error| error.to_envelope_json())?;
    let mut hub = host.session_hub.lock().map_err(|_| "Session hub unavailable")?;
    hub.workspaces.retain(|_, entry| !worktree::contains_workspace_path(&result.path, &entry.root_path));
    Ok(json!({ "registrationRemoved": result.registration_removed }))
}

#[tauri::command]
pub async fn cleanup_git_worktree(
    state: tauri::State<'_, HostState>, workspace_id: String, path: String, base_ref: String, confirmation: String,
) -> Result<Value, String> {
    let host = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        cleanup_worktree(&host, &workspace_id, Path::new(&path), &base_ref, &confirmation, crate::file_ops::move_to_os_trash)
    }).await.map_err(|error| error.to_string())?
}

#[tauri::command]
pub async fn create_git_worktree(
    state: tauri::State<'_, HostState>,
    workspace_id: String,
    branch: String,
    base: String,
    path: Option<String>,
) -> Result<String, String> {
    let host = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let _lease = host.workspace_transition.lock().map_err(|_| "Workspace switch lock unavailable")?;
        let root = bound_workspace(&host, &workspace_id)?;
        let path = path.as_deref().map(str::trim).filter(|s| !s.is_empty()).map(Path::new);
        let created = ae_core::worktree::create_worktree(&root, &branch, &base, path).map_err(|e| e.to_envelope_json())?;
        Ok(ae_core::worktree::display_path(&created))
    }).await.map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn activate_git_worktree(
    state: tauri::State<'_, HostState>,
    workspace_id: String,
    path: String,
) -> Result<Value, String> {
    let host = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let _lease = host.workspace_transition.lock().map_err(|_| "Workspace switch lock unavailable")?;
        let root = bound_workspace(&host, &workspace_id)?;
        let path = ae_core::worktree::open_worktree_path(&root, Path::new(&path)).map_err(|e| e.to_envelope_json())?;
        let (root, id) = local_workspace_identity(&host, &path).map_err(|e| e.to_string())?;
        activate_workspace(&host, root, id, true)
    }).await.map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn compare_git_worktree(
    state: tauri::State<'_, HostState>,
    workspace_id: String,
    path: String,
    target_ref: String,
) -> Result<Value, String> {
    let host = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let root = bound_workspace(&host, &workspace_id)?;
        let worktree = worktree::open_worktree_path(&root, Path::new(&path)).map_err(|e| e.to_envelope_json())?;
        worktree::compare::summarize(&worktree, &target_ref).map_err(|e| e.to_envelope_json())
    }).await.map_err(|e| e.to_string())?
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorktreeFileDiffInput {
    workspace_id: String,
    path: String,
    target_ref: String,
    head_commit: String,
    target_commit: String,
    scope: String,
    relative_path: String,
}

#[tauri::command]
pub async fn get_git_worktree_file_diff(
    state: tauri::State<'_, HostState>,
    input: WorktreeFileDiffInput,
) -> Result<Value, String> {
    let host = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let root = bound_workspace(&host, &input.workspace_id)?;
        let worktree = worktree::open_worktree_path(&root, Path::new(&input.path)).map_err(|e| e.to_envelope_json())?;
        let scope = DiffScope::parse(&input.scope).map_err(|e| e.to_envelope_json())?;
        worktree::compare::file_diff(
            &worktree, &input.target_ref, (&input.head_commit, &input.target_commit), scope, &input.relative_path,
        ).map_err(|e| e.to_envelope_json())
    }).await.map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn preview_git_worktree_merge(
    state: tauri::State<'_, HostState>,
    workspace_id: String,
    path: String,
    target_ref: String,
) -> Result<Value, String> {
    let host = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let root = bound_workspace(&host, &workspace_id)?;
        let mut preview = worktree::merge::preview(&root, Path::new(&path), &target_ref)
            .map_err(|e| e.to_envelope_json())?;
        let active = preview["targetPath"]
            .as_str()
            .is_some_and(|path| worktree::is_current_worktree(&root, Path::new(path)));
        preview["targetIsActive"] = json!(active);
        Ok(preview)
    }).await.map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn fast_forward_git_worktree(
    state: tauri::State<'_, HostState>,
    workspace_id: String,
    path: String,
    target_ref: String,
    confirmation: String,
) -> Result<Value, String> {
    let host = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let _lease = host.workspace_transition.lock().map_err(|_| "Workspace write lease is unavailable")?;
        let root = bound_workspace(&host, &workspace_id)?;
        let merged = worktree::merge::fast_forward(&root, Path::new(&path), &target_ref, &confirmation)
            .map_err(|e| e.to_envelope_json())?;
        let active = worktree::is_current_worktree(&root, &merged.target_path);
        let published = active && host.index.lock().is_ok_and(|mut index| index.publish_paths(&root, &[]).is_ok());
        let graph = if published {
            crate::commands::load_snapshot_graph(&host).ok()
        } else {
            None
        };
        Ok(json!({
            "commit": merged.commit,
            "targetIsActive": active,
            "graph": graph,
        }))
    }).await.map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn start_git_worktree_merge(
    state: tauri::State<'_, HostState>,
    workspace_id: String,
    path: String,
    target_ref: String,
    confirmation: String,
) -> Result<Value, String> {
    let host = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let _lease = host.workspace_transition.lock().map_err(|_| "Workspace write lease is unavailable")?;
        let root = bound_workspace(&host, &workspace_id)?;
        let (target, progress) = worktree::merge::session::begin(&root, Path::new(&path), &target_ref, &confirmation)
            .map_err(|e| e.to_envelope_json())?;
        Ok(json!({
            "targetPath": worktree::display_path(&target),
            "conflicts": progress.conflicts,
        }))
    }).await.map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn get_worktree_merge_progress(
    state: tauri::State<'_, HostState>,
    workspace_id: String,
) -> Result<Option<Value>, String> {
    let host = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let root = bound_workspace(&host, &workspace_id)?;
        worktree::merge::session::status(&root).map(|state| state.map(|merge| merge.to_json())).map_err(|e| e.to_envelope_json())
    }).await.map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn stage_git_worktree_resolution(
    state: tauri::State<'_, HostState>,
    workspace_id: String,
    id: String,
    relative_path: String,
) -> Result<(), String> {
    let host = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let _lease = host.workspace_transition.lock().map_err(|_| "Workspace write lease is unavailable")?;
        let root = bound_workspace(&host, &workspace_id)?;
        worktree::merge::session::stage_resolution(&root, &id, &relative_path).map_err(|e| e.to_envelope_json())
    }).await.map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn complete_git_worktree_merge(
    state: tauri::State<'_, HostState>,
    workspace_id: String,
    id: String,
    action: String,
) -> Result<String, String> {
    let host = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let _lease = host.workspace_transition.lock().map_err(|_| "Workspace write lease is unavailable")?;
        let root = bound_workspace(&host, &workspace_id)?;
        use worktree::merge::session::Action;
        let action = match action.as_str() {
            "finish" => Action::Finish,
            "abort" => Action::Abort,
            _ => return Err("Invalid worktree merge action".into()),
        };
        let head = worktree::merge::session::complete(&root, &id, action)
            .map_err(|e| e.to_envelope_json())?;
        if let Ok(mut index) = host.index.lock() {
            let _ = index.publish_paths(&root, &[]);
        }
        Ok(head)
    }).await.map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn search_workspace_symbols(
    state: tauri::State<'_, HostState>,
    query: String,
    limit: Option<usize>,
) -> Result<Value, String> {
    let host = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let (ws_id, db) = open_active_db(&host)?;
        db.search_symbols_head_json(&ws_id, &query, limit.unwrap_or(40))
            .map_err(|e| e.to_envelope_json())
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn get_node_neighborhood(
    state: tauri::State<'_, HostState>,
    identity_id: String,
    hops: Option<u8>,
) -> Result<Value, String> {
    let host = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let (ws_id, db) = open_active_db(&host)?;
        let raw = db
            .query_node_neighborhood_json(&ws_id, &identity_id, hops.unwrap_or(1))
            .map_err(|e| e.to_envelope_json())?;
        serde_json::from_str(&raw).map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn get_file_neighborhood(
    state: tauri::State<'_, HostState>,
    relative_path: String,
    hops: Option<u8>,
) -> Result<Value, String> {
    let host = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let (ws_id, db) = open_active_db(&host)?;
        let file_id = db
            .find_file_node_id(&ws_id, &relative_path)
            .map_err(|e| e.to_envelope_json())?
            .ok_or_else(|| {
                DomainError::new(
                    ErrorCode::NotFound,
                    format!("File '{relative_path}' is missing from the current semantic snapshot"),
                )
                .to_envelope_json()
            })?;
        let raw = db
            .query_node_neighborhood_json(&ws_id, &file_id, hops.unwrap_or(1))
            .map_err(|e| e.to_envelope_json())?;
        serde_json::from_str(&raw).map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn get_node_relations(
    state: tauri::State<'_, HostState>,
    identity_id: String,
) -> Result<Value, String> {
    let host = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let (ws_id, db) = open_active_db(&host)?;
        db.query_node_relations_json(&ws_id, &identity_id)
            .map_err(|e| e.to_envelope_json())
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn find_symbol_definition(
    state: tauri::State<'_, HostState>,
    relative_path: String,
    byte_offset: usize,
    source_text: String,
) -> Result<Value, String> {
    let host = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let (ws_id, db) = open_active_db(&host)?;
        db.find_definition_at_offset_json(&ws_id, &relative_path, byte_offset, &source_text)
            .map_err(|e| e.to_envelope_json())
    })
    .await
    .map_err(|e| e.to_string())?
}

fn list_quick_roots() -> Vec<Value> {
    let mut roots = Vec::new();
    if let Ok(home) = std::env::var("USERPROFILE").or_else(|_| std::env::var("HOME")) {
        let hp = PathBuf::from(&home);
        if hp.is_dir() {
            roots.push(json!({ "label": "用户目录", "path": hp.display().to_string() }));
            let desktop = hp.join("Desktop");
            if desktop.is_dir() {
                roots.push(json!({ "label": "桌面", "path": desktop.display().to_string() }));
            }
        }
    }
    #[cfg(windows)]
    {
        for letter in b'C'..=b'Z' {
            let drv = format!("{}:\\", letter as char);
            if PathBuf::from(&drv).is_dir() {
                roots.push(json!({ "label": format!("{} 盘", letter as char), "path": drv }));
            }
        }
    }
    #[cfg(not(windows))]
    {
        roots.push(json!({ "label": "/", "path": "/" }));
    }
    roots
}

fn dir_has_python_hint(dir: &std::path::Path) -> bool {
    let Ok(rd) = std::fs::read_dir(dir) else { return false };
    for entry in rd.take(40).flatten() {
        let name = entry.file_name();
        let s = name.to_string_lossy();
        if s.ends_with(".py")
            || matches!(s.as_ref(), "pyproject.toml" | "requirements.txt" | "setup.py" | "poetry.lock")
        {
            return true;
        }
    }
    false
}

#[tauri::command]
pub async fn browse_local_directories(
    state: tauri::State<'_, HostState>,
    path: Option<String>,
) -> Result<Value, String> {
    let host = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let (ws_id, cur_ws_root, _) = host.active_workspace();
        let target = match path.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            Some(p) => PathBuf::from(p.trim_matches('"')),
            None if ws_id != "fixture-workspace" && cur_ws_root.is_dir() => cur_ws_root,
            None => std::env::var("USERPROFILE")
                .or_else(|_| std::env::var("HOME"))
                .ok()
                .map(PathBuf::from)
                .filter(|p| p.is_dir())
                .unwrap_or_else(|| PathBuf::from(".")),
        };
        if !target.is_dir() {
            return Err(format!("目录不存在或不可访问：{}", target.display()));
        }
        let resolved = std::fs::canonicalize(&target).unwrap_or(target);
        // Strip Windows verbatim prefix `\\?\` for clean display & input editing.
        let clean = resolved.display().to_string();
        let current_display = clean.strip_prefix(r"\\?\").unwrap_or(&clean).to_string();
        let clean_path = PathBuf::from(&current_display);
        let parent_path = clean_path.parent().map(|p| p.display().to_string());

        let mut dirs: Vec<(String, String, bool)> = Vec::new();
        let rd = std::fs::read_dir(&clean_path)
            .map_err(|e| format!("无法读取目录 '{}': {e}", clean_path.display()))?;
        for entry in rd.flatten() {
            let p = entry.path();
            let Ok(meta) = std::fs::symlink_metadata(&p) else { continue };
            if meta.file_type().is_symlink() || !meta.is_dir() {
                continue;
            }
            let name = entry.file_name().to_string_lossy().to_string();
            if matches!(
                name.as_str(),
                "$RECYCLE.BIN" | "System Volume Information" | ".git" | "__pycache__" | "node_modules" | "target" | ".venv"
            ) {
                continue;
            }
            let hint = dir_has_python_hint(&p);
            dirs.push((name, p.display().to_string(), hint));
            if dirs.len() >= 300 {
                break;
            }
        }
        dirs.sort_by_key(|a| a.0.to_lowercase());
        let entries: Vec<Value> = dirs
            .into_iter()
            .map(|(name, p, hint)| json!({ "name": name, "path": p, "isPython": hint }))
            .collect();

        Ok(json!({
            "currentPath": current_display,
            "parentPath": parent_path,
            "roots": list_quick_roots(),
            "entries": entries,
        }))
    })
    .await
    .map_err(|e| e.to_string())?
}
