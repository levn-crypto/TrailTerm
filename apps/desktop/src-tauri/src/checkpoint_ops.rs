//! Slice 2.5-1 Tauri commands: AI Safety Checkpoints (create/list/restore/diff) and main-branch diff (`DEV-29.1`).

use crate::commands::HostState;
use crate::file_ops::move_to_os_trash;
use ae_core::checkpoint::{
    checkpoint_clear_all, checkpoint_create, checkpoint_delete, checkpoint_list, checkpoint_preview, checkpoint_restore,
    diff::compute_checkpoint_diff,
};
use ae_core::git_diff::collect_branch_base_git_diff;
use ae_core::storage::StorageDb;
use ae_domain::error::{DomainError, ErrorCode};
use serde_json::{Value, json};

#[tauri::command]
pub async fn review_note_source_cmd(
    state: tauri::State<'_, HostState>,
    workspace_id: String,
    relative_path: String,
) -> Result<Option<String>, String> {
    let host = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let (id, root, _) = host.active_workspace();
        if id != workspace_id { return None; }
        let text = ae_core::checkpoint::review_note_source(&root, &relative_path)?;
        (host.active_workspace().0 == id).then_some(text)
    }).await.map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn review_reference_cmd(
    state: tauri::State<'_, HostState>,
    workspace_id: String,
    source: String,
    before: Option<i64>,
) -> Result<Value, String> {
    use ae_core::checkpoint::interval::{checkpoint_reference, head_reference};
    let host = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let (id, root, path) = host.active_workspace();
        if id != workspace_id { return Err("workspace"); }
        let result = match source.as_str() {
            "checkpoint" => {
                let db = StorageDb::open_read_only(&path.ok_or("database")?).map_err(|_| "database")?;
                checkpoint_reference(&db, &id, &root, before)
            }
            "head" => head_reference(&root),
            _ => None,
        };
        if host.active_workspace().0 != id { return Err("workspace"); }
        result.ok_or("unavailable")
    }).await.map_err(|e| e.to_string())?.map_err(str::to_owned)
}

struct ReviewStart {
    workspace: String,
    started: u64,
    interval: ae_core::checkpoint::interval::Interval,
}

// Bounded process memory only. Never evict an active review behind the user's back.
static STARTS: std::sync::Mutex<Vec<ReviewStart>> = std::sync::Mutex::new(Vec::new());

#[tauri::command]
pub async fn review_interval_cmd(
    state: tauri::State<'_, HostState>,
    workspace_id: String,
    action: String,
    started: Option<u64>,
) -> Result<Value, String> {
    let host = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let (id, root, _) = host.active_workspace();
        if workspace_id != id { return Err("workspace"); }
        let mut starts = STARTS.lock().map_err(|_| "busy")?;
        let index = starts.iter().position(|s| s.workspace == id);
        if action == "start" && index.is_none() {
            if starts.len() >= 3 { return Err("limit"); }
            let interval = ae_core::checkpoint::interval::Interval::capture(&root).ok_or("capture")?;
            if host.active_workspace().0 != id { return Err("workspace"); }
            let started = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)
                .map_err(|_| "clock")?.as_millis() as u64;
            starts.push(ReviewStart { workspace: id, started, interval });
        }
        let Some(i) = index.or_else(|| starts.iter().position(|s| s.workspace == workspace_id)) else {
            return Ok(Value::Null);
        };
        let base = &starts[i];
        if matches!(action.as_str(), "end" | "compare") && started != Some(base.started) {
            return Err("expired");
        }
        if action == "end" {
            starts.swap_remove(i);
            return Ok(Value::Null);
        }
        let report = if action == "compare" {
            Some(base.interval.compare(&root).ok_or("compare")?)
        } else { None };
        if host.active_workspace().0 != workspace_id { return Err("workspace"); }
        Ok(json!({"started":base.started,"info":base.interval.info(),"report":report}))
    }).await.map_err(|e| e.to_string())?.map_err(str::to_owned)
}

fn open_rw_db(state: &HostState) -> Result<(String, std::path::PathBuf, StorageDb), String> {
    let (ws_id, root, db_opt) = state.active_workspace();
    let db_path = db_opt.ok_or_else(|| {
        DomainError::new(ErrorCode::SourceUnavailable, "Active workspace has no native SQLite database")
            .message
    })?;
    let db = StorageDb::open_read_write(&db_path).map_err(|e| e.message)?;
    Ok((ws_id, root, db))
}

#[tauri::command]
pub async fn checkpoint_create_cmd(
    state: tauri::State<'_, HostState>,
    workspace_id: String,
    label: Option<String>,
) -> Result<Value, String> {
    let host = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let _lease = host.workspace_transition.lock().map_err(|_| "checkpoint_changed")?;
        let (ws_id, root, mut db) = open_rw_db(&host)?;
        if ws_id != workspace_id { return Err("checkpoint_changed".into()); }
        checkpoint_create(&mut db, &ws_id, &root, label.as_deref(), "manual", None)
            .map(|cp| cp.to_json())
            .map_err(|e| e.message)
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn checkpoint_list_cmd(
    state: tauri::State<'_, HostState>,
    limit: Option<usize>,
) -> Result<Value, String> {
    let host = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let (ws_id, _, db) = open_rw_db(&host)?;
        let items = checkpoint_list(&db, &ws_id, limit.unwrap_or(30)).map_err(|e| e.message)?;
        Ok(Value::Array(items.into_iter().map(|c| c.to_json()).collect()))
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn checkpoint_preview_cmd(
    state: tauri::State<'_, HostState>,
    workspace_id: String,
    checkpoint_id: String,
    paths: Option<Vec<String>>,
) -> Result<Value, String> {
    let host = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let (ws, root, db) = open_rw_db(&host)?;
        if ws != workspace_id { return Err("checkpoint_changed".into()); }
        checkpoint_preview(&db, &ws, &root, &checkpoint_id, paths.as_deref()).map_err(|e| e.message)
    }).await.map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn checkpoint_restore_cmd(
    state: tauri::State<'_, HostState>,
    workspace_id: String,
    revision: String,
    checkpoint_id: String,
    paths: Option<Vec<String>>,
) -> Result<Value, String> {
    let host = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let _lease = host.workspace_transition.lock().map_err(|_| "Workspace write lease is unavailable")?;
        let (ws_id, root, mut db) = open_rw_db(&host)?;
        if ws_id != workspace_id {
            return Err("checkpoint_changed".into());
        }
        let report = checkpoint_restore(
            &mut db,
            &ws_id,
            &root,
            &checkpoint_id,
            paths.as_deref(),
            &revision,
            |p| move_to_os_trash(p).map_err(|e| e.message),
        )
        .map_err(|e| e.message)?;

        let mut touched: Vec<&str> = report.restored_files.iter().map(String::as_str).collect();
        touched.extend(report.removed_files.iter().map(String::as_str));
        if !touched.is_empty() {
            for rel in &touched {
                host.watcher.acknowledge_save(rel);
            }
            if let Ok(mut idx) = host.index.lock() {
                let _ = idx.publish_paths(&root, &touched);
            }
        }
        Ok(report.to_json())
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn checkpoint_diff_cmd(
    state: tauri::State<'_, HostState>,
    checkpoint_id: String,
) -> Result<Value, String> {
    let host = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let (ws_id, root, db) = open_rw_db(&host)?;
        compute_checkpoint_diff(&db, &ws_id, &root, &checkpoint_id)
            .map(|r| r.to_json())
            .map_err(|e| e.message)
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn checkpoint_delete_cmd(
    state: tauri::State<'_, HostState>,
    checkpoint_id: String,
) -> Result<Value, String> {
    let host = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let (ws_id, _, mut db) = open_rw_db(&host)?;
        let deleted = checkpoint_delete(&mut db, &ws_id, &checkpoint_id).map_err(|e| e.message)?;
        Ok(json!({ "deleted": deleted, "checkpointId": checkpoint_id }))
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn checkpoint_clear_all_cmd(state: tauri::State<'_, HostState>) -> Result<Value, String> {
    let host = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let (ws_id, _, mut db) = open_rw_db(&host)?;
        let count = checkpoint_clear_all(&mut db, &ws_id).map_err(|e| e.message)?;
        Ok(json!({ "deletedCount": count }))
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn git_diff_against_main_cmd(state: tauri::State<'_, HostState>) -> Result<Value, String> {
    let (ws_id, root, _) = state.active_workspace();
    tauri::async_runtime::spawn_blocking(move || {
        let (branch, report) = collect_branch_base_git_diff(&ws_id, &root).map_err(|e| e.message)?;
        Ok(json!({
            "baseBranch": branch,
            "report": report.to_json(),
        }))
    })
    .await
    .map_err(|e| e.to_string())?
}
