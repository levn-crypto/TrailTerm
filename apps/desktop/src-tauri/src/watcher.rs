//! Desktop controlled File Watcher integration (`R-01`).
//!
//! Bridges `ae_core::fs::watcher::WorkspaceWatcher` into `IndexSession::publish_paths`,
//! maintains a bounded Activity ring buffer, records desensitized audit entries, and emits
//! Tauri `"ae://workspace-updated"` events so GraphView and DiffPanel refresh automatically
//! when Codex CLI or an external editor modifies files on disk.

use crate::commands::{HostState, load_snapshot_graph};
use ae_core::fs::watcher::{WatcherConfig, WorkspaceChange, WorkspaceWatcher};
use serde::Serialize;
use serde_json::{Value, json};
use std::collections::{BTreeSet, VecDeque};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Condvar, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tauri::Emitter;

const MAX_ACTIVITY_ENTRIES: usize = 100;
pub const EVENT_WORKSPACE_UPDATED: &str = "ae://workspace-updated";
pub const EVENT_WATCHER_ACTIVITY: &str = "ae://watcher-activity";
pub const EVENT_GIT_CHANGED: &str = "ae://git-changed";

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WatcherActivityEntry {
    pub id: u64,
    pub timestamp_ms: u64,
    pub workspace_id: String,
    pub paths: Vec<String>,
    pub kinds: Vec<String>,
    pub state: String,
    pub snapshot_id: Option<String>,
    pub reused_files: usize,
    pub elapsed_ms: u64,
    pub message: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceUpdatedEvent {
    pub workspace_id: String,
    pub snapshot_id: String,
    pub paths: Vec<String>,
    pub reused_files: usize,
    pub elapsed_ms: u64,
    pub graph: Value,
}

#[derive(Debug, Clone)]
pub enum BackgroundIndexStatus {
    Indexing,
    Ready,
    Failed(String),
}

struct PendingRetarget {
    workspace_id: String,
    root: PathBuf,
    db_path: Option<PathBuf>,
    skip_paths: BTreeSet<String>,
    needs_index_refresh: bool,
}

pub struct WatcherRuntime {
    inner: Mutex<Option<WorkspaceWatcher>>,
    pending: Mutex<Option<PendingRetarget>>,
    index_status: Mutex<Option<(String, BackgroundIndexStatus)>>,
    wake: Condvar,
    activity: Mutex<VecDeque<WatcherActivityEntry>>,
    stop: AtomicBool,
    next_id: AtomicU64,
}

impl WatcherRuntime {
    pub fn open(root: PathBuf, skip_paths: BTreeSet<String>) -> Self {
        let cfg = WatcherConfig {
            skip_paths,
            ..WatcherConfig::default()
        };
        let watcher = WorkspaceWatcher::new(root, cfg).ok();
        Self {
            inner: Mutex::new(watcher),
            pending: Mutex::new(None),
            index_status: Mutex::new(None),
            wake: Condvar::new(),
            activity: Mutex::new(VecDeque::with_capacity(MAX_ACTIVITY_ENTRIES)),
            stop: AtomicBool::new(false),
            next_id: AtomicU64::new(1),
        }
    }

    pub fn index_status_for(&self, workspace_id: &str) -> Option<BackgroundIndexStatus> {
        let guard = self.index_status.lock().ok()?;
        let (ws, status) = guard.as_ref()?;
        (ws == workspace_id).then(|| status.clone())
    }

    fn set_index_status(&self, workspace_id: String, status: BackgroundIndexStatus) {
        if let Ok(mut guard) = self.index_status.lock() {
            *guard = Some((workspace_id, status));
        }
    }

    pub fn stop(&self) {
        self.stop.store(true, Ordering::SeqCst);
        self.wake.notify_all();
    }

    pub fn retarget(&self, root: PathBuf, skip_paths: BTreeSet<String>) {
        if let Ok(mut pending) = self.pending.lock() {
            *pending = None;
        }
        let cfg = WatcherConfig {
            skip_paths,
            ..WatcherConfig::default()
        };
        let next = WorkspaceWatcher::new(root, cfg).ok();
        if let Ok(mut guard) = self.inner.lock() {
            *guard = next;
        }
    }

    /// Schedules watcher retargeting + optional background index refresh without blocking UI switching.
    pub fn schedule_retarget(
        &self,
        workspace_id: String,
        root: PathBuf,
        db_path: Option<PathBuf>,
        skip_paths: BTreeSet<String>,
        needs_index_refresh: bool,
    ) {
        if let Ok(mut guard) = self.inner.lock() {
            *guard = None;
        }
        if needs_index_refresh {
            self.set_index_status(workspace_id.clone(), BackgroundIndexStatus::Indexing);
        }
        if let Ok(mut pending) = self.pending.lock() {
            *pending = Some(PendingRetarget {
                workspace_id,
                root,
                db_path,
                skip_paths,
                needs_index_refresh,
            });
        }
        self.wake.notify_all();
    }

    pub fn acknowledge_save(&self, relative_path: &str) {
        if let Ok(mut guard) = self.inner.lock()
            && let Some(w) = guard.as_mut()
        {
            w.acknowledge_paths(&[relative_path]);
        }
    }

    pub fn recent_activity(&self) -> Vec<WatcherActivityEntry> {
        self.activity
            .lock()
            .map(|q| q.iter().cloned().collect())
            .unwrap_or_default()
    }

    fn push_activity(&self, entry: WatcherActivityEntry) {
        if let Ok(mut q) = self.activity.lock() {
            if q.len() >= MAX_ACTIVITY_ENTRIES {
                q.pop_front();
            }
            q.push_back(entry);
        }
    }
}

fn now_ms() -> u64 {
    u64::try_from(
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis(),
    )
    .unwrap_or(u64::MAX)
}

fn record_audit(
    state: &HostState,
    workspace_id: &str,
    ts_ms: u64,
    snapshot_id: Option<String>,
    status: &'static str,
    error_code: Option<String>,
    elapsed_ms: u64,
) {
    if let Ok(hub) = state.session_hub.lock() {
        hub.audit.record(&ae_core::semantic::AuditEntry {
            ts_ms,
            tool: "file_watcher.refresh".to_string(),
            request_id: None,
            workspace_id: Some(workspace_id.to_owned()),
            snapshot_id,
            status,
            error_code,
            truncated: false,
            elapsed_ms,
        });
    }
}

pub fn process_batch(
    state: &HostState,
    batch: Vec<WorkspaceChange>,
) -> (WatcherActivityEntry, Option<WorkspaceUpdatedEvent>) {
    let t0 = Instant::now();
    let ts_ms = now_ms();
    let paths: Vec<String> = batch.iter().map(|c| c.relative_path.clone()).collect();
    let kinds: Vec<String> = batch.iter().map(|c| c.kind.as_str().to_string()).collect();
    let path_refs: Vec<&str> = paths.iter().map(String::as_str).collect();
    let id = state.watcher.next_id.fetch_add(1, Ordering::Relaxed);

    let (ws_id, root, db_opt) = state.active_workspace();
    if paths.len() >= ae_core::checkpoint::AUTO_BATCH_MIN_FILES
        && let Some(db_path) = db_opt
        && let Ok(mut db) = ae_core::storage::StorageDb::open_read_write(&db_path)
    {
        let _ = ae_core::checkpoint::maybe_create_auto_checkpoint(&mut db, &ws_id, &root, &paths);
    }
    let outcome = {
        let mut idx = match state.index.lock() {
            Ok(g) => g,
            Err(_) => {
                let entry = WatcherActivityEntry {
                    id,
                    timestamp_ms: ts_ms,
                    workspace_id: ws_id.clone(),
                    paths,
                    kinds,
                    state: "failed".into(),
                    snapshot_id: None,
                    reused_files: 0,
                    elapsed_ms: u64::try_from(t0.elapsed().as_millis()).unwrap_or(u64::MAX),
                    message: "Index lock unavailable".into(),
                };
                state.watcher.push_activity(entry.clone());
                return (entry, None);
            }
        };
        idx.publish_paths(&root, &path_refs)
    };

    let elapsed_ms = u64::try_from(t0.elapsed().as_millis()).unwrap_or(u64::MAX);
    match outcome {
        Ok(out) if out.changed_snapshot => match load_snapshot_graph(state) {
            Ok(graph) => {
                let entry = WatcherActivityEntry {
                    id,
                    timestamp_ms: ts_ms,
                    workspace_id: ws_id.clone(),
                    paths: paths.clone(),
                    kinds,
                    state: "published".into(),
                    snapshot_id: Some(out.snapshot_id.clone()),
                    reused_files: out.reused_files,
                    elapsed_ms,
                    message: format!("Published {} (reused {} files)", &out.snapshot_id[..out.snapshot_id.len().min(19)], out.reused_files),
                };
                record_audit(state, &ws_id, ts_ms, Some(out.snapshot_id.clone()), "ok", None, elapsed_ms);
                state.watcher.push_activity(entry.clone());
                let event = WorkspaceUpdatedEvent {
                    workspace_id: ws_id.clone(),
                    snapshot_id: out.snapshot_id,
                    paths,
                    reused_files: out.reused_files,
                    elapsed_ms,
                    graph,
                };
                (entry, Some(event))
            }
            Err(err) => {
                let entry = WatcherActivityEntry {
                    id,
                    timestamp_ms: ts_ms,
                    workspace_id: ws_id.clone(),
                    paths,
                    kinds,
                    state: "failed".into(),
                    snapshot_id: Some(out.snapshot_id),
                    reused_files: out.reused_files,
                    elapsed_ms,
                    message: err,
                };
                record_audit(state, &ws_id, ts_ms, entry.snapshot_id.clone(), "error", Some("GRAPH_LOAD_FAILED".into()), elapsed_ms);
                state.watcher.push_activity(entry.clone());
                (entry, None)
            }
        },
        Ok(out) => {
            let entry = WatcherActivityEntry {
                id,
                timestamp_ms: ts_ms,
                workspace_id: ws_id.clone(),
                paths,
                kinds,
                state: "unchanged".into(),
                snapshot_id: Some(out.snapshot_id),
                reused_files: out.reused_files,
                elapsed_ms,
                message: "No semantic snapshot change".into(),
            };
            state.watcher.push_activity(entry.clone());
            (entry, None)
        }
        Err(err) => {
            let entry = WatcherActivityEntry {
                id,
                timestamp_ms: ts_ms,
                workspace_id: ws_id.clone(),
                paths,
                kinds,
                state: "failed".into(),
                snapshot_id: None,
                reused_files: 0,
                elapsed_ms,
                message: err,
            };
            record_audit(state, &ws_id, ts_ms, None, "error", Some("WATCHER_PUBLISH_FAILED".into()), elapsed_ms);
            state.watcher.push_activity(entry.clone());
            (entry, None)
        }
    }
}

/// Runs one immediate scan + flush cycle (used by manual trigger and `--watcher-smoke`).
pub fn scan_and_flush_now(state: &HostState, force_flush: bool) -> Option<(WatcherActivityEntry, Option<WorkspaceUpdatedEvent>)> {
    let _lease = state.workspace_transition.lock().ok()?;
    let now = Instant::now();
    let batch = {
        let mut guard = state.watcher.inner.lock().ok()?;
        let w = guard.as_mut()?;
        let _ = w.scan_now(now);
        if force_flush {
            w.take_ready_batch(now + Duration::from_secs(10))
        } else {
            w.take_ready_batch(now)
        }
    }?;
    Some(process_batch(state, batch))
}

type FileStat = (u64, Option<SystemTime>);

#[derive(Debug, Clone, PartialEq, Eq)]
struct GitMetaStamp {
    head: Option<FileStat>,
    index: Option<FileStat>,
    merge_head: Option<FileStat>,
    branch_ref: Option<(String, Option<FileStat>)>,
}

fn stat_pair(path: &std::path::Path) -> Option<FileStat> {
    let meta = std::fs::metadata(path).ok()?;
    meta.is_file().then(|| (meta.len(), meta.modified().ok()))
}

fn resolve_git_dir(root: &std::path::Path) -> Option<PathBuf> {
    let dot_git = root.join(".git");
    if dot_git.is_dir() {
        return Some(dot_git);
    }
    if dot_git.is_file() {
        let raw = std::fs::read_to_string(&dot_git).ok()?;
        let rest = raw.trim().strip_prefix("gitdir:")?.trim();
        let p = PathBuf::from(rest);
        return Some(if p.is_absolute() { p } else { root.join(p) });
    }
    None
}

fn git_meta_stamp(root: &std::path::Path) -> Option<GitMetaStamp> {
    let git_dir = resolve_git_dir(root)?;
    let head_path = git_dir.join("HEAD");
    let head = stat_pair(&head_path);
    let index = stat_pair(&git_dir.join("index"));
    let merge_head = stat_pair(&git_dir.join("MERGE_HEAD"));
    let branch_ref = std::fs::read_to_string(&head_path).ok().and_then(|txt| {
        let rel = txt.trim().strip_prefix("ref:")?.trim().to_string();
        if rel.is_empty() || rel.contains("..") {
            return None;
        }
        let direct = git_dir.join(&rel);
        let stamp = stat_pair(&direct).or_else(|| {
            let common = std::fs::read_to_string(git_dir.join("commondir")).ok()?;
            let cdir = git_dir.join(common.trim());
            stat_pair(&cdir.join(&rel))
        });
        Some((rel, stamp))
    });
    Some(GitMetaStamp { head, index, merge_head, branch_ref })
}

fn process_pending_retarget(
    app_handle: &tauri::AppHandle,
    state: &HostState,
    req: PendingRetarget,
) {
    if state.active_workspace().0 != req.workspace_id {
        return;
    }
    let cfg = WatcherConfig {
        skip_paths: req.skip_paths,
        ..WatcherConfig::default()
    };
    let next_watcher = WorkspaceWatcher::new(req.root.clone(), cfg).ok();
    if state.active_workspace().0 != req.workspace_id {
        return;
    }
    if let Ok(mut guard) = state.watcher.inner.lock() {
        *guard = next_watcher;
    }

    if !req.needs_index_refresh {
        return;
    }
    let Some(db_path) = req.db_path else { return };
    if state.active_workspace().0 != req.workspace_id {
        return;
    }

    let t0 = Instant::now();
    let (refreshed, outcome) =
        crate::indexer::IndexSession::refresh_workspace_offline(&req.workspace_id, db_path, &req.root);
    if state.active_workspace().0 != req.workspace_id {
        return;
    }
    if let Ok(mut idx_guard) = state.index.lock() {
        *idx_guard = refreshed;
    }
    let elapsed_ms = u64::try_from(t0.elapsed().as_millis()).unwrap_or(u64::MAX);
    match outcome {
        Ok(out) => {
            state.watcher.set_index_status(req.workspace_id.clone(), BackgroundIndexStatus::Ready);
            if out.changed_snapshot && let Ok(graph) = load_snapshot_graph(state) {
                let ts_ms = now_ms();
                let id = state.watcher.next_id.fetch_add(1, Ordering::Relaxed);
                let entry = WatcherActivityEntry {
                    id,
                    timestamp_ms: ts_ms,
                    workspace_id: req.workspace_id.clone(),
                    paths: Vec::new(),
                    kinds: Vec::new(),
                    state: "published".into(),
                    snapshot_id: Some(out.snapshot_id.clone()),
                    reused_files: out.reused_files,
                    elapsed_ms,
                    message: format!(
                        "Background indexed {} ({elapsed_ms}ms)",
                        &out.snapshot_id[..out.snapshot_id.len().min(19)]
                    ),
                };
                record_audit(state, &req.workspace_id, ts_ms, Some(out.snapshot_id.clone()), "ok", None, elapsed_ms);
                state.watcher.push_activity(entry.clone());
                let event = WorkspaceUpdatedEvent {
                    workspace_id: req.workspace_id,
                    snapshot_id: out.snapshot_id,
                    paths: Vec::new(),
                    reused_files: out.reused_files,
                    elapsed_ms,
                    graph,
                };
                let _ = app_handle.emit(EVENT_WATCHER_ACTIVITY, &entry);
                let _ = app_handle.emit(EVENT_WORKSPACE_UPDATED, &event);
            }
        }
        Err(err) => {
            state.watcher.set_index_status(req.workspace_id.clone(), BackgroundIndexStatus::Failed(err.clone()));
            let ts_ms = now_ms();
            let id = state.watcher.next_id.fetch_add(1, Ordering::Relaxed);
            let entry = WatcherActivityEntry {
                id,
                timestamp_ms: ts_ms,
                workspace_id: req.workspace_id.clone(),
                paths: Vec::new(),
                kinds: Vec::new(),
                state: "failed".into(),
                snapshot_id: None,
                reused_files: 0,
                elapsed_ms,
                message: err,
            };
            record_audit(state, &req.workspace_id, ts_ms, None, "error", Some("BG_INDEX_FAILED".into()), elapsed_ms);
            state.watcher.push_activity(entry.clone());
            let _ = app_handle.emit(EVENT_WATCHER_ACTIVITY, &entry);
        }
    }
}

/// Spawns the adaptive background watcher loop for interactive desktop GUI sessions.
pub fn spawn_background_watcher(app_handle: tauri::AppHandle, state: HostState) {
    std::thread::spawn(move || {
        // Brief startup defer so GUI cold-launch window-visible timing stays undisturbed.
        std::thread::sleep(Duration::from_millis(300));
        let mut last_git: Option<(String, Option<GitMetaStamp>)> = None;
        while !state.watcher.stop.load(Ordering::SeqCst) {
            let pending = state.watcher.pending.lock().ok().and_then(|mut g| g.take());
            if let Some(req) = pending {
                process_pending_retarget(&app_handle, &state, req);
                continue;
            }

            let scan_start = Instant::now();
            let (ws_id, root, _) = state.active_workspace();
            let cur_git = git_meta_stamp(&root);
            let git_changed = match &last_git {
                Some((prev_ws, prev_stamp)) if prev_ws == &ws_id => prev_stamp != &cur_git,
                _ => false,
            };
            last_git = Some((ws_id.clone(), cur_git));
            let (ready_batch, sleep_dur) = {
                let mut guard = match state.watcher.inner.lock() {
                    Ok(g) => g,
                    Err(_) => break,
                };
                match guard.as_mut() {
                    Some(w) => {
                        let now = Instant::now();
                        let _ = w.scan_now(now);
                        let batch = w.take_ready_batch(now);
                        let sleep = w.recommended_sleep(now, scan_start.elapsed());
                        (batch, sleep)
                    }
                    None => (None, Duration::from_millis(500)),
                }
            };
            // Drop stale scan result if workspace switched mid-scan.
            if state.active_workspace().0 != ws_id {
                continue;
            }
            let mut emitted_workspace_update = false;
            if let Some(batch) = ready_batch {
                let (entry, event) = process_batch(&state, batch);
                let _ = app_handle.emit(EVENT_WATCHER_ACTIVITY, &entry);
                if let Some(ev) = event {
                    let _ = app_handle.emit(EVENT_WORKSPACE_UPDATED, &ev);
                    emitted_workspace_update = true;
                } else if entry.state == "unchanged" {
                    let _ = app_handle.emit(EVENT_GIT_CHANGED, json!({ "workspaceId": ws_id }));
                    emitted_workspace_update = true;
                }
            }
            if git_changed && !emitted_workspace_update {
                let _ = app_handle.emit(EVENT_GIT_CHANGED, json!({ "workspaceId": ws_id }));
            }
            if let Ok(guard) = state.watcher.pending.lock()
                && guard.is_none()
                && !state.watcher.stop.load(Ordering::SeqCst)
            {
                let _ = state.watcher.wake.wait_timeout(guard, sleep_dur);
            }
        }
    });
}

#[tauri::command]
pub fn list_watcher_activity(state: tauri::State<'_, HostState>) -> Vec<WatcherActivityEntry> {
    state.watcher.recent_activity()
}

#[tauri::command]
pub async fn trigger_watcher_scan(
    app_handle: tauri::AppHandle,
    state: tauri::State<'_, HostState>,
) -> Result<Option<WatcherActivityEntry>, String> {
    let host = state.inner().clone();
    let res = tauri::async_runtime::spawn_blocking(move || scan_and_flush_now(&host, true))
        .await
        .map_err(|e| e.to_string())?;
    if let Some((entry, event)) = res {
        let _ = app_handle.emit(EVENT_WATCHER_ACTIVITY, &entry);
        if let Some(ev) = event {
            let _ = app_handle.emit(EVENT_WORKSPACE_UPDATED, &ev);
        }
        return Ok(Some(entry));
    }
    Ok(None)
}

/// Deterministic end-to-end smoke test verifying external disk edits, noise ignoring,
/// syntax-error preservation, self-save acknowledgement, and clean revert (`--watcher-smoke`).
pub fn watcher_smoke(state: &HostState) -> Result<Value, String> {
    let baseline = load_snapshot_graph(state)?;
    let baseline_id = baseline["snapshotId"].as_str().ok_or("Missing baseline snapshotId")?.to_string();
    let baseline_nodes = baseline["nodes"].as_array().map(Vec::len).unwrap_or(0);
    let baseline_files = baseline["nodes"]
        .as_array()
        .map(|ns| ns.iter().filter(|n| n["kind"] == "File").count())
        .unwrap_or(0);
    let target = state.scratch_root.join("pkg/math_ops.py");
    let orig_text = std::fs::read_to_string(&target).map_err(|e| e.to_string())?;

    // Warm the baseline once via save_and_refresh so subsequent external edit exercises `index_dirty`.
    let doc = crate::commands::open_document_for_smoke(state, "pkg/math_ops.py")?;
    let _ = crate::commands::save_and_refresh_for_faults(
        state,
        crate::commands::SaveInput {
            relative_path: "pkg/math_ops.py".into(),
            expected_hash: doc.base_hash,
            document_revision: doc.document_revision,
            text: format!("{orig_text}\n"),
        },
    )?;
    // Self-save was acknowledged, so immediate watcher scan must see 0 changes.
    if scan_and_flush_now(state, true).is_some() {
        return Err("Self-save was not acknowledged by watcher".into());
    }
    let after_self_save = load_snapshot_graph(state)?;
    let after_self_id = after_self_save["snapshotId"].as_str().ok_or("Missing self-save snapshot")?.to_string();

    // 1. Noise writes (.git / .tmp.aeditor / non-.py) must be ignored.
    let git_dir = state.scratch_root.join(".git");
    std::fs::create_dir_all(&git_dir).map_err(|e| e.to_string())?;
    std::fs::write(git_dir.join("ignored.py"), "x = 1\n").map_err(|e| e.to_string())?;
    std::fs::write(state.scratch_root.join("pkg/math_ops.py.tmp.aeditor"), "tmp\n").map_err(|e| e.to_string())?;
    if scan_and_flush_now(state, true).is_some() {
        return Err("Watcher failed to ignore .git or .tmp.aeditor noise".into());
    }

    // 2. External write (simulating Codex CLI) triggers index_dirty sparse/delta publish.
    let ext_text = format!("{orig_text}\ndef external_codex_fn(x: int) -> int:\n    return x * 3\n");
    std::fs::write(&target, &ext_text).map_err(|e| e.to_string())?;
    let (ext_entry, ext_event) = scan_and_flush_now(state, true).ok_or("Watcher missed external edit")?;
    let ext_ev = ext_event.ok_or("Watcher did not emit WorkspaceUpdatedEvent")?;
    if ext_entry.state != "published"
        || ext_entry.reused_files != baseline_files.saturating_sub(1)
        || ext_ev.snapshot_id == after_self_id
    {
        return Err(format!("Unexpected external watcher publish: {ext_entry:?}"));
    }
    if ext_ev.graph["nodes"].as_array().map(Vec::len) != Some(baseline_nodes + 1) {
        return Err("External watcher graph node count mismatch".into());
    }

    // 3. External broken syntax write is blocked and preserves previous head.
    std::fs::write(&target, "def broken_ext(\n    return 1\n").map_err(|e| e.to_string())?;
    let (bad_entry, bad_ev) = scan_and_flush_now(state, true).ok_or("Watcher missed broken syntax write")?;
    if bad_entry.state != "failed" || bad_ev.is_some() || load_snapshot_graph(state)?["snapshotId"] != ext_ev.snapshot_id {
        return Err("Broken syntax external edit did not preserve previous head".into());
    }

    // 4. External restore reverts snapshot back to baseline.
    std::fs::write(&target, &orig_text).map_err(|e| e.to_string())?;
    let (rev_entry, rev_ev) = scan_and_flush_now(state, true).ok_or("Watcher missed external restore")?;
    if rev_entry.state != "published" || rev_ev.as_ref().map(|e| e.snapshot_id.as_str()) != Some(baseline_id.as_str()) {
        return Err("External restore did not revert to baseline snapshot".into());
    }

    Ok(json!({
        "watcherSmoke": true,
        "selfSaveAcknowledged": true,
        "noiseIgnored": true,
        "externalReusedFiles": ext_entry.reused_files,
        "externalSnapshotId": ext_ev.snapshot_id,
        "externalNodeCount": ext_ev.graph["nodes"].as_array().map(Vec::len),
        "brokenSyntaxKeptHead": true,
        "restoredBaselineId": baseline_id,
        "activityEntries": state.watcher.recent_activity().len(),
    }))
}

#[cfg(test)]
mod tests {
    use super::git_meta_stamp;

    #[test]
    fn git_meta_stamp_detects_index_and_branch_ref_changes() {
        let dir = std::env::temp_dir().join(format!(
            "trailterm-git-stamp-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        let git = dir.join(".git");
        std::fs::create_dir_all(git.join("refs/heads")).unwrap();
        std::fs::write(git.join("HEAD"), "ref: refs/heads/main\n").unwrap();
        std::fs::write(git.join("index"), b"v1").unwrap();
        std::fs::write(git.join("refs/heads/main"), "1111\n").unwrap();

        let s1 = git_meta_stamp(&dir).expect("stamp 1");
        std::fs::write(git.join("index"), b"v2-longer").unwrap();
        let s2 = git_meta_stamp(&dir).expect("stamp 2");
        assert_ne!(s1, s2);

        std::fs::write(git.join("refs/heads/main"), "22222222\n").unwrap();
        let s3 = git_meta_stamp(&dir).expect("stamp 3");
        assert_ne!(s2, s3);

        let _ = std::fs::remove_dir_all(&dir);
    }
}
