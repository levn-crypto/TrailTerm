//! Slice 2-3 Tauri commands: full-text search, safe replace, Git status/stage/commit/history/audit/blame.

use crate::commands::HostState;
use ae_core::git_ops::{
    self, audit::run_pre_commit_audit, blame::git_blame_line, conflict::parse_conflict_blocks,
    history::{git_commit_detail, git_function_history, git_indexed_function_history, git_log_history_scoped, git_python_function_history},
};
use ae_core::search::{
    FileReplaceItem, ReplaceSpan, SearchOptions, apply_workspace_replace, quick_open_query,
    scanner::search_workspace_filtered,
};
use ae_core::storage::StorageDb;
use serde::Deserialize;
use serde_json::{Value, json};

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SearchTextArgs {
    pub query: String,
    #[serde(default)]
    pub case_sensitive: bool,
    #[serde(default)]
    pub whole_word: bool,
    #[serde(default)]
    pub use_regex: bool,
    pub path_prefix: Option<String>,
    pub max_matches: Option<usize>,
    pub only_paths: Option<std::collections::HashSet<String>>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReplaceSpanInput {
    pub byte_start: usize,
    pub byte_end: usize,
    pub expected_slice: String,
    pub new_text: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FileReplaceInput {
    pub relative_path: String,
    pub expected_file_hash: String,
    pub replacements: Vec<ReplaceSpanInput>,
}

#[tauri::command]
pub async fn search_workspace_text(
    state: tauri::State<'_, HostState>,
    expected_workspace_id: String,
    input: SearchTextArgs,
) -> Result<Value, String> {
    let (workspace, root, _) = state.active_workspace();
    check_search_workspace(&workspace, &expected_workspace_id)?;
    tauri::async_runtime::spawn_blocking(move || {
        let opts = SearchOptions {
            query: input.query,
            case_sensitive: input.case_sensitive,
            whole_word: input.whole_word,
            use_regex: input.use_regex,
            path_prefix: input.path_prefix,
            max_matches: input.max_matches.unwrap_or(1000),
        };
        search_workspace_filtered(&root, &opts, input.only_paths.as_ref())
            .map(|r| r.to_json())
            .map_err(|e| e.message)
    })
    .await
    .map_err(|e| e.to_string())?
}

fn check_search_workspace(active: &str, expected: &str) -> Result<(), String> {
    if expected.is_empty() || active != expected {
        return Err("search_workspace_changed".into());
    }
    Ok(())
}

#[test]
fn replacement_requires_the_workspace_that_produced_the_preview() {
    assert!(check_search_workspace("one", "one").is_ok());
    assert!(check_search_workspace("two", "one").is_err());
    assert!(check_search_workspace("", "").is_err());
}

#[tauri::command]
pub async fn apply_workspace_replace_cmd(
    state: tauri::State<'_, HostState>,
    expected_workspace_id: String,
    items: Vec<FileReplaceInput>,
) -> Result<Value, String> {
    let host = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let _lease = host.workspace_transition.lock().map_err(|_| "Workspace write lease is unavailable")?;
        let (active, root, _) = host.active_workspace();
        check_search_workspace(&active, &expected_workspace_id)?;
        let mapped: Vec<FileReplaceItem> = items
            .into_iter()
            .map(|f| FileReplaceItem {
                relative_path: f.relative_path,
                expected_file_hash: f.expected_file_hash,
                replacements: f
                    .replacements
                    .into_iter()
                    .map(|r| ReplaceSpan {
                        byte_start: r.byte_start,
                        byte_end: r.byte_end,
                        expected_slice: r.expected_slice,
                        new_text: r.new_text,
                    })
                    .collect(),
            })
            .collect();
        let report = apply_workspace_replace(&root, &mapped, crate::file_ops::move_to_os_trash);
        if !report.replaced_files.is_empty()
            && let Ok(mut idx) = host.index.lock()
        {
            let refs: Vec<&str> = report.replaced_files.iter().map(String::as_str).collect();
            let _ = idx.publish_paths(&root, &refs);
        }
        Ok(report.to_json())
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn git_status_summary(state: tauri::State<'_, HostState>) -> Result<Value, String> {
    let (_, root, _) = state.active_workspace();
    tauri::async_runtime::spawn_blocking(move || {
        git_ops::get_git_status_summary(&root)
            .map(|s| s.to_json())
            .map_err(|e| e.message)
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn git_stage_files(state: tauri::State<'_, HostState>, paths: Vec<String>) -> Result<Value, String> {
    let (_, root, _) = state.active_workspace();
    tauri::async_runtime::spawn_blocking(move || {
        git_ops::stage_files(&root, &paths).map_err(|e| e.message)?;
        git_ops::get_git_status_summary(&root)
            .map(|s| s.to_json())
            .map_err(|e| e.message)
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn git_unstage_files(state: tauri::State<'_, HostState>, paths: Vec<String>) -> Result<Value, String> {
    let (_, root, _) = state.active_workspace();
    tauri::async_runtime::spawn_blocking(move || {
        git_ops::unstage_files(&root, &paths).map_err(|e| e.message)?;
        git_ops::get_git_status_summary(&root)
            .map(|s| s.to_json())
            .map_err(|e| e.message)
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn git_discard_files(state: tauri::State<'_, HostState>, paths: Vec<String>) -> Result<Value, String> {
    let host = state.inner().clone();
    let (expected_ws, root, _) = host.active_workspace();
    tauri::async_runtime::spawn_blocking(move || {
        let _lease = host.workspace_transition.lock().map_err(|_| "Workspace write lease is unavailable")?;
        if host.active_workspace().0 != expected_ws {
            return Err("The active workspace changed before Git discarded the changes".into());
        }
        git_ops::discard_files(&root, &paths).map_err(|e| e.message)?;
        if let Ok(mut idx) = host.index.lock() {
            let refs: Vec<&str> = paths.iter().map(String::as_str).collect();
            let _ = idx.publish_paths(&root, &refs);
        }
        git_ops::get_git_status_summary(&root)
            .map(|s| s.to_json())
            .map_err(|e| e.message)
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn git_commit_staged(
    state: tauri::State<'_, HostState>,
    message: String,
    amend: Option<bool>,
) -> Result<Value, String> {
    let (_, root, _) = state.active_workspace();
    tauri::async_runtime::spawn_blocking(move || {
        let short_hash = git_ops::commit_staged_with_options(&root, &message, amend.unwrap_or(false))
            .map_err(|e| e.message)?;
        let status = git_ops::get_git_status_summary(&root).map_err(|e| e.message)?;
        Ok(json!({ "shortHash": short_hash, "status": status.to_json() }))
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn git_last_commit_message_cmd(state: tauri::State<'_, HostState>) -> Result<String, String> {
    let (_, root, _) = state.active_workspace();
    tauri::async_runtime::spawn_blocking(move || git_ops::git_last_commit_message(&root).map_err(|e| e.message))
        .await
        .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn git_fetch_repo_cmd(state: tauri::State<'_, HostState>) -> Result<String, String> {
    let (_, root, _) = state.active_workspace();
    tauri::async_runtime::spawn_blocking(move || git_ops::git_fetch(&root).map_err(|e| e.message))
        .await
        .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn git_pull_repo(state: tauri::State<'_, HostState>) -> Result<String, String> {
    let (_, root, _) = state.active_workspace();
    tauri::async_runtime::spawn_blocking(move || git_ops::git_pull(&root).map_err(|e| e.message))
        .await
        .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn git_push_repo(state: tauri::State<'_, HostState>) -> Result<String, String> {
    let (_, root, _) = state.active_workspace();
    tauri::async_runtime::spawn_blocking(move || git_ops::git_push(&root).map_err(|e| e.message))
        .await
        .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn git_log_history_cmd(
    state: tauri::State<'_, HostState>,
    limit: Option<usize>,
    offset: Option<usize>,
    query: Option<String>,
    relative_path: Option<String>,
    all_branches: Option<bool>,
) -> Result<Value, String> {
    let (_, root, _) = state.active_workspace();
    tauri::async_runtime::spawn_blocking(move || {
        let (limit, offset) = (limit.unwrap_or(30), offset.unwrap_or(0));
        let entries = match relative_path {
            Some(path) => ae_core::git_ops::history::git_file_history(&root, &path, limit, offset),
            None => git_log_history_scoped(&root, limit, offset, query.as_deref(), all_branches.unwrap_or(false)),
        }.map_err(|e| e.message)?;
        Ok(Value::Array(entries.into_iter().map(|e| e.to_json()).collect()))
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn git_commit_detail_cmd(
    state: tauri::State<'_, HostState>,
    commit_hash: String,
) -> Result<Value, String> {
    let (_, root, _) = state.active_workspace();
    tauri::async_runtime::spawn_blocking(move || git_commit_detail(&root, &commit_hash).map_err(|e| e.message))
        .await
        .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn git_function_history_cmd(
    state: tauri::State<'_, HostState>,
    relative_path: String,
    start_line: usize,
    end_line: usize,
    limit: Option<usize>,
    function_name: Option<String>,
    location: Option<FunctionHistoryLocation>,
) -> Result<Value, String> {
    let (workspace_id, root, db_path) = state.active_workspace();
    tauri::async_runtime::spawn_blocking(move || {
        let limit = limit.unwrap_or(20);
        if let Some(location) = location {
            let (source, byte_offset) = match location {
                FunctionHistoryLocation::Editor { source_text, byte_offset } => (source_text, byte_offset),
                FunctionHistoryLocation::Snapshot { snapshot_id, node_id } => {
                    let db_path = db_path.ok_or_else(|| "Workspace graph is unavailable".to_string())?;
                    let db = StorageDb::open_read_only(&db_path).map_err(|e| e.to_envelope_json())?;
                    let snapshot = db.query_snapshot_source_json(&workspace_id, &snapshot_id, &node_id)
                        .map_err(|e| e.to_envelope_json())?;
                    let snapshot: Value = serde_json::from_str(&snapshot).map_err(|e| e.to_string())?;
                    if snapshot["relativePath"].as_str() != Some(relative_path.as_str()) {
                        return Err("Snapshot source belongs to another file".into());
                    }
                    let source = snapshot["text"].as_str().ok_or("Snapshot source is unavailable")?;
                    let offset = snapshot["byteStart"].as_u64().and_then(|value| usize::try_from(value).ok())
                        .ok_or("Snapshot offset is unavailable")?;
                    (source.to_string(), offset)
                }
            };
            return git_indexed_function_history(&root, &relative_path, &source, byte_offset, limit)
                .map_err(|e| e.to_envelope_json());
        }
        if let Some(name) = function_name {
            return git_python_function_history(&root, &relative_path, &name, limit)
                .map_err(|e| e.to_envelope_json());
        }
        let commits = git_function_history(&root, &relative_path, start_line, end_line, limit)
            .map_err(|e| e.to_envelope_json())?;
        Ok(serde_json::json!({ "startLine": start_line, "endLine": end_line, "commits": commits }))
    })
    .await
    .map_err(|e| e.to_string())?
}

#[derive(Debug, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum FunctionHistoryLocation {
    Editor { source_text: String, byte_offset: usize },
    Snapshot { snapshot_id: String, node_id: String },
}

#[tauri::command]
pub async fn git_pre_commit_audit(
    state: tauri::State<'_, HostState>,
    staged_only: Option<bool>,
) -> Result<Value, String> {
    let (_, root, _) = state.active_workspace();
    tauri::async_runtime::spawn_blocking(move || {
        run_pre_commit_audit(&root, staged_only.unwrap_or(true))
            .map(|r| r.to_json())
            .map_err(|e| e.message)
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub fn git_parse_conflicts(text: String) -> Value {
    Value::Array(parse_conflict_blocks(&text).into_iter().map(|b| b.to_json()).collect())
}

#[tauri::command]
pub async fn git_blame_line_cmd(
    state: tauri::State<'_, HostState>,
    relative_path: String,
    line: usize,
) -> Result<Value, String> {
    let (_, root, _) = state.active_workspace();
    tauri::async_runtime::spawn_blocking(move || {
        git_blame_line(&root, &relative_path, line)
            .map(|b| b.to_json())
            .map_err(|e| e.message)
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn quick_open_query_cmd(
    state: tauri::State<'_, HostState>,
    query: String,
    limit: Option<usize>,
) -> Result<Value, String> {
    let (ws_id, root, db_opt) = state.active_workspace();
    let cap = limit.unwrap_or(30);
    tauri::async_runtime::spawn_blocking(move || {
        let db = db_opt.as_ref().and_then(|p| StorageDb::open_read_only(p).ok());
        Ok(quick_open_query(db.as_ref(), &ws_id, &root, &query, cap))
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn git_stage_group_cmd(
    state: tauri::State<'_, HostState>,
    workspace_id: String,
    paths: Vec<String>,
    revision: String,
    replace: bool,
) -> Result<(), String> {
    let host = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let _lease = host.workspace_transition.lock().map_err(|_| "stage_index_failed")?;
        let (active, root, _) = host.active_workspace();
        if active != workspace_id {
            return Err("stage_preview_changed".to_owned());
        }
        git_ops::staging::stage_group(&root, &paths, &revision, replace, crate::file_ops::move_to_os_trash)
            .map_err(|e| e.message)
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn git_semantic_split_cmd(
    state: tauri::State<'_, HostState>,
    locale: String,
) -> Result<Value, String> {
    let (ws_id, root, db_opt) = state.active_workspace();
    tauri::async_runtime::spawn_blocking(move || {
        let db = db_opt.as_ref().and_then(|p| StorageDb::open_read_only(p).ok());
        git_ops::split::git_semantic_split(db.as_ref(), &ws_id, &root, &locale)
            .map_err(|e| e.message)
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn git_list_branches_cmd(state: tauri::State<'_, HostState>) -> Result<Value, String> {
    let (_, root, _) = state.active_workspace();
    tauri::async_runtime::spawn_blocking(move || {
        git_ops::branch_stash::git_list_branches_json(&root).map_err(|e| e.to_envelope_json())
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn git_switch_branch_cmd(
    state: tauri::State<'_, HostState>,
    workspace_id: Option<String>,
    branch: String,
    create_new: bool,
) -> Result<String, String> {
    let host = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let _lease = host.workspace_transition.lock().map_err(|_| "Workspace write lease is unavailable")?;
        let (active_ws, root, _) = host.active_workspace();
        if let Some(expected) = workspace_id.as_deref()
            && expected != active_ws
        {
            return Err("Active workspace changed".into());
        }
        let switched = git_ops::branch_stash::git_switch_branch(&root, &branch, create_new)
            .map_err(|e| e.to_envelope_json())?;
        if let Ok(mut idx) = host.index.lock() {
            let _ = idx.publish_paths(&root, &[]);
        }
        Ok(switched)
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn git_list_stashes_cmd(state: tauri::State<'_, HostState>) -> Result<Value, String> {
    let (_, root, _) = state.active_workspace();
    tauri::async_runtime::spawn_blocking(move || {
        git_ops::branch_stash::git_list_stashes_json(&root).map_err(|e| e.to_envelope_json())
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn git_stash_push_cmd(
    state: tauri::State<'_, HostState>,
    message: Option<String>,
    include_untracked: bool,
) -> Result<(), String> {
    let host = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let _lease = host.workspace_transition.lock().map_err(|_| "Workspace write lease is unavailable")?;
        let (_, root, _) = host.active_workspace();
        git_ops::branch_stash::git_stash_push(&root, message.as_deref(), include_untracked)
            .map_err(|e| e.to_envelope_json())?;
        if let Ok(mut idx) = host.index.lock() {
            let _ = idx.publish_paths(&root, &[]);
        }
        Ok(())
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn git_stash_apply_cmd(
    state: tauri::State<'_, HostState>,
    stash_ref: String,
    pop: bool,
) -> Result<(), String> {
    let host = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let _lease = host.workspace_transition.lock().map_err(|_| "Workspace write lease is unavailable")?;
        let (_, root, _) = host.active_workspace();
        git_ops::branch_stash::git_stash_apply(&root, &stash_ref, pop)
            .map_err(|e| e.to_envelope_json())?;
        if let Ok(mut idx) = host.index.lock() {
            let _ = idx.publish_paths(&root, &[]);
        }
        Ok(())
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn git_stash_drop_cmd(
    state: tauri::State<'_, HostState>,
    stash_ref: String,
) -> Result<(), String> {
    let host = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let _lease = host.workspace_transition.lock().map_err(|_| "Workspace write lease is unavailable")?;
        let (_, root, _) = host.active_workspace();
        git_ops::branch_stash::git_stash_drop(&root, &stash_ref).map_err(|e| e.to_envelope_json())
    })
    .await
    .map_err(|e| e.to_string())?
}


#[tauri::command]
pub async fn git_list_remote_branches_cmd(state: tauri::State<'_, HostState>) -> Result<Value, String> {
    let (_, root, _) = state.active_workspace();
    tauri::async_runtime::spawn_blocking(move || {
        git_ops::branch_stash::git_list_remote_branches_json(&root).map_err(|e| e.to_envelope_json())
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn git_checkout_remote_branch_cmd(
    state: tauri::State<'_, HostState>,
    remote_branch: String,
) -> Result<String, String> {
    let host = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let _lease = host.workspace_transition.lock().map_err(|_| "Workspace write lease is unavailable")?;
        let (_, root, _) = host.active_workspace();
        let local = git_ops::branch_stash::git_checkout_remote_branch(&root, &remote_branch)
            .map_err(|e| e.to_envelope_json())?;
        if let Ok(mut idx) = host.index.lock() {
            let _ = idx.publish_paths(&root, &[]);
        }
        Ok(local)
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn git_merge_branch_cmd(
    state: tauri::State<'_, HostState>,
    branch: String,
) -> Result<String, String> {
    let host = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let _lease = host.workspace_transition.lock().map_err(|_| "Workspace write lease is unavailable")?;
        let (_, root, _) = host.active_workspace();
        let out = git_ops::branch_stash::git_merge_branch(&root, &branch)
            .map_err(|e| e.to_envelope_json())?;
        if let Ok(mut idx) = host.index.lock() {
            let _ = idx.publish_paths(&root, &[]);
        }
        Ok(out)
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn git_delete_branch_cmd(
    state: tauri::State<'_, HostState>,
    branch: String,
    force: Option<bool>,
) -> Result<(), String> {
    let host = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let _lease = host.workspace_transition.lock().map_err(|_| "Workspace write lease is unavailable")?;
        let (_, root, _) = host.active_workspace();
        git_ops::branch_stash::git_delete_branch(&root, &branch, force.unwrap_or(false))
            .map_err(|e| e.to_envelope_json())
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn git_cherry_pick_cmd(
    state: tauri::State<'_, HostState>,
    commit_hash: String,
) -> Result<String, String> {
    let host = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let _lease = host.workspace_transition.lock().map_err(|_| "Workspace write lease is unavailable")?;
        let (_, root, _) = host.active_workspace();
        let out = git_ops::history::git_cherry_pick(&root, &commit_hash)
            .map_err(|e| e.to_envelope_json())?;
        if let Ok(mut idx) = host.index.lock() {
            let _ = idx.publish_paths(&root, &[]);
        }
        Ok(out)
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn git_revert_commit_cmd(
    state: tauri::State<'_, HostState>,
    commit_hash: String,
) -> Result<String, String> {
    let host = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let _lease = host.workspace_transition.lock().map_err(|_| "Workspace write lease is unavailable")?;
        let (_, root, _) = host.active_workspace();
        let out = git_ops::history::git_revert_commit(&root, &commit_hash)
            .map_err(|e| e.to_envelope_json())?;
        if let Ok(mut idx) = host.index.lock() {
            let _ = idx.publish_paths(&root, &[]);
        }
        Ok(out)
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn git_reset_to_commit_cmd(
    state: tauri::State<'_, HostState>,
    commit_hash: String,
    mode: String,
) -> Result<(), String> {
    let host = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let _lease = host.workspace_transition.lock().map_err(|_| "Workspace write lease is unavailable")?;
        let (_, root, _) = host.active_workspace();
        git_ops::history::git_reset_to_commit(&root, &commit_hash, &mode)
            .map_err(|e| e.to_envelope_json())
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn git_create_branch_at_cmd(
    state: tauri::State<'_, HostState>,
    branch: String,
    commit_hash: String,
) -> Result<String, String> {
    let host = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let _lease = host.workspace_transition.lock().map_err(|_| "Workspace write lease is unavailable")?;
        let (_, root, _) = host.active_workspace();
        let created = git_ops::history::git_create_branch_at(&root, &branch, &commit_hash)
            .map_err(|e| e.to_envelope_json())?;
        if let Ok(mut idx) = host.index.lock() {
            let _ = idx.publish_paths(&root, &[]);
        }
        Ok(created)
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn git_create_tag_cmd(
    state: tauri::State<'_, HostState>,
    tag: String,
    commit_hash: String,
    push_remote: Option<bool>,
) -> Result<String, String> {
    let host = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let _lease = host.workspace_transition.lock().map_err(|_| "Workspace write lease is unavailable")?;
        let (_, root, _) = host.active_workspace();
        git_ops::history::git_create_tag(&root, &tag, &commit_hash, push_remote.unwrap_or(false))
            .map_err(|e| e.to_envelope_json())
    })
    .await
    .map_err(|e| e.to_string())?
}
