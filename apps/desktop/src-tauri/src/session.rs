//! Multi-workspace registry, Core loopback session server for `ae-proxy`, event replay,
//! process-tree cleanup, and Git Diff IPC commands (`S1-03`).

use crate::commands::HostState;
use ae_core::git_diff::collect_workspace_git_diff;
use ae_core::semantic::{AuditLogger, SemanticEngine, SessionInfo, SessionManager, tool_schemas_json};
use ae_core::storage::StorageDb;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

const MAX_IPC_LINE: u64 = 1_048_576;

/// One isolated workspace registered with the desktop host.
#[derive(Debug, Clone)]
pub struct WorkspaceEntry {
    pub workspace_id: String,
    pub label: String,
    pub root_path: PathBuf,
    pub db_path: PathBuf,
}

/// Shared runtime state across all workspaces and active sessions.
pub struct SessionHub {
    pub active_workspace_id: String,
    pub session_dir: PathBuf,
    pub workspaces: HashMap<String, WorkspaceEntry>,
    pub sessions: SessionManager,
    pub audit: AuditLogger,
}

impl SessionHub {
    pub fn new(initial: WorkspaceEntry, audit_path: PathBuf) -> Self {
        let active_workspace_id = initial.workspace_id.clone();
        let session_dir = audit_path
            .parent()
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("."));
        let mut workspaces = HashMap::new();
        workspaces.insert(initial.workspace_id.clone(), initial);
        Self {
            active_workspace_id,
            session_dir,
            workspaces,
            sessions: SessionManager::new(),
            audit: AuditLogger::new(audit_path),
        }
    }

    pub fn active_entry(&self) -> Option<WorkspaceEntry> {
        self.workspaces.get(&self.active_workspace_id).cloned()
    }
}

/// Loopback TCP server accepting authenticated tool calls from per-session `ae-proxy --stdio` instances.
pub struct CoreLoopbackServer {
    pub addr: SocketAddr,
    stop: Arc<AtomicBool>,
}

impl Drop for CoreLoopbackServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        // Wake the blocking accept loop on loopback so thread exits immediately.
        let _ = TcpStream::connect_timeout(&self.addr, Duration::from_millis(100));
    }
}

impl CoreLoopbackServer {
    pub fn start(hub: Arc<Mutex<SessionHub>>) -> Result<Self, String> {
        let listener = TcpListener::bind("127.0.0.1:0").map_err(|e| format!("bind loopback failed: {e}"))?;
        let addr = listener.local_addr().map_err(|e| e.to_string())?;
        let stop = Arc::new(AtomicBool::new(false));
        let stop_bg = stop.clone();

        std::thread::spawn(move || {
            for incoming in listener.incoming() {
                if stop_bg.load(Ordering::SeqCst) {
                    break;
                }
                let Ok(stream) = incoming else { continue };
                if stop_bg.load(Ordering::SeqCst) {
                    break;
                }
                let hub_ref = hub.clone();
                handle_proxy_connection(stream, &hub_ref);
            }
        });

        Ok(Self { addr, stop })
    }
}

fn handle_proxy_connection(mut stream: TcpStream, hub: &Arc<Mutex<SessionHub>>) {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(10)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));
    let mut reader = BufReader::new(match stream.try_clone() {
        Ok(s) => s,
        Err(_) => return,
    });
    let mut line = Vec::new();
    if reader.by_ref().take(MAX_IPC_LINE + 1).read_until(b'\n', &mut line).is_err()
        || line.is_empty()
        || line.len() as u64 > MAX_IPC_LINE
    {
        return;
    }
    let reply = match serde_json::from_slice::<Value>(&line) {
        Ok(req) => dispatch_proxy_request(hub, &req),
        Err(_) => json!({ "ok": false, "error": { "code": "INVALID_ARGUMENT", "message": "invalid JSON", "request_id": null, "retryable": false } }),
    };
    if let Ok(mut bytes) = serde_json::to_vec(&reply) {
        bytes.push(b'\n');
        let _ = stream.write_all(&bytes);
        let _ = stream.flush();
    }
}

fn dispatch_proxy_request(hub: &Arc<Mutex<SessionHub>>, req: &Value) -> Value {
    let op = req.get("op").and_then(Value::as_str).unwrap_or("");
    let token = req.get("token").and_then(Value::as_str).unwrap_or("");
    let req_id = req.get("request_id").and_then(Value::as_str).unwrap_or("req-0");

    let Ok(mut guard) = hub.lock() else {
        return json!({ "ok": false, "error": { "code": "CORE_UNAVAILABLE", "message": "session hub lock poisoned", "request_id": req_id, "retryable": true } });
    };
    let req_ws = req
        .get("arguments")
        .and_then(|a| a.get("workspace_id"))
        .and_then(Value::as_str);

    let auth = match guard.sessions.authenticate(token, req_ws) {
        Ok(a) => a,
        Err(err) => {
            return json!({ "ok": false, "error": { "code": err.code.as_str(), "message": err.message, "request_id": req_id, "retryable": err.retryable } });
        }
    };

    if op == "tools_list" {
        return json!({ "ok": true, "tools": tool_schemas_json() });
    }
    if op != "tool_call" {
        return json!({ "ok": false, "error": { "code": "INVALID_ARGUMENT", "message": "unsupported op", "request_id": req_id, "retryable": false } });
    }

    // Strictly bind lookup to the session's workspace_id (NEVER the UI's active workspace!).
    let Some(ws) = guard.workspaces.get(&auth.workspace_id).cloned() else {
        return json!({ "ok": false, "error": { "code": "PERMISSION_DENIED", "message": "bound workspace is not registered", "request_id": req_id, "retryable": false } });
    };
    let db_opt = StorageDb::open_read_only(&ws.db_path).ok();
    let tool = req.get("tool").and_then(Value::as_str).unwrap_or("");
    let args = req.get("arguments").cloned().unwrap_or_else(|| json!({}));
    let linked_targets = if args.get("scope").and_then(Value::as_str) == Some("linked") {
        crate::linked_workspaces::linked_targets_for_session(
            &guard.session_dir,
            &ws.root_path,
            &guard.workspaces,
        )
    } else {
        Vec::new()
    };
    let audit = guard.audit.clone();
    match SemanticEngine::call_tool_with_linked(
        db_opt.as_ref(),
        &mut guard.sessions,
        Some(&audit),
        Some(&ws.root_path),
        &linked_targets,
        token,
        req_id,
        tool,
        &args,
    ) {
        Ok(result) => json!({ "ok": true, "result": result }),
        Err(error) => json!({ "ok": false, "error": error }),
    }
}

/// Safely terminates a child process tree on Windows without `unsafe` code.
#[allow(dead_code)]
pub fn terminate_process_tree(pid: u32) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let _ = std::process::Command::new("taskkill")
            .args(["/F", "/T", "/PID", &pid.to_string()])
            .creation_flags(0x0800_0000)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status();
    }
    #[cfg(not(windows))]
    {
        let _ = pid;
    }
}

fn session_info_json(s: &SessionInfo) -> Value {
    json!({
        "sessionId": s.session_id,
        "workspaceId": s.workspace_id,
        "authRevision": s.auth_revision,
        "active": s.active,
        "createdAtMs": s.created_at_ms,
        "revokedAtMs": s.revoked_at_ms,
        "activeCursors": s.active_cursors,
    })
}

#[tauri::command]
pub fn list_workspaces(state: tauri::State<'_, HostState>) -> Result<Value, String> {
    let hub = state.session_hub.lock().map_err(|_| "Session hub unavailable".to_string())?;
    let mut items: Vec<Value> = hub
        .workspaces
        .values()
        .map(|w| {
            json!({
                "workspaceId": w.workspace_id,
                "label": w.label,
                "rootPath": w.root_path.display().to_string(),
            })
        })
        .collect();
    items.sort_by(|a, b| a["workspaceId"].as_str().cmp(&b["workspaceId"].as_str()));
    Ok(json!({
        "activeWorkspaceId": hub.active_workspace_id,
        "workspaces": items,
    }))
}

#[tauri::command]
pub async fn switch_workspace(state: tauri::State<'_, HostState>, workspace_id: String) -> Result<Value, String> {
    let host = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        crate::workspace_ops::activate_registered_workspace_fast(&host, &workspace_id)?;
        Ok(json!({ "activeWorkspaceId": workspace_id }))
    }).await.map_err(|e| e.to_string())?
}

#[tauri::command]
pub fn create_workspace_session(state: tauri::State<'_, HostState>, workspace_id: Option<String>) -> Result<Value, String> {
    let _lease = state.workspace_transition.lock().map_err(|_| "Workspace write lease is unavailable")?;
    let mut hub = state.session_hub.lock().map_err(|_| "Session hub unavailable".to_string())?;
    let ws = workspace_id.unwrap_or_else(|| hub.active_workspace_id.clone());
    if !hub.workspaces.contains_key(&ws) {
        return Err(format!("Unknown workspace '{ws}'"));
    }
    let (info, _token) = hub.sessions.create_session(&ws).map_err(|e| e.to_envelope_json())?;
    Ok(session_info_json(&info))
}

#[tauri::command]
pub fn list_sessions(state: tauri::State<'_, HostState>) -> Result<Value, String> {
    let hub = state.session_hub.lock().map_err(|_| "Session hub unavailable".to_string())?;
    let items: Vec<Value> = hub.sessions.list_sessions().iter().map(session_info_json).collect();
    Ok(json!({ "sessions": items }))
}

#[tauri::command]
pub fn revoke_session(state: tauri::State<'_, HostState>, session_id: String) -> Result<Value, String> {
    let mut hub = state.session_hub.lock().map_err(|_| "Session hub unavailable".to_string())?;
    let info = hub.sessions.revoke_session(&session_id).map_err(|e| e.to_envelope_json())?;
    Ok(session_info_json(&info))
}

#[tauri::command]
pub async fn poll_workspace_events(
    state: tauri::State<'_, HostState>,
    after_seq: String,
    scan_limit: Option<i64>,
) -> Result<Value, String> {
    let host = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let active = {
            let hub = host.session_hub.lock().map_err(|_| "Session hub unavailable".to_string())?;
            hub.active_entry()
        };
        let Some(ws) = active else {
            return Err("No active workspace".to_string());
        };
        let after: i64 = after_seq.parse().map_err(|_| "Invalid after_seq decimal string".to_string())?;
        let db = StorageDb::open_read_only(&ws.db_path).map_err(|e| e.to_envelope_json())?;
        let limit = usize::try_from(scan_limit.unwrap_or(50).clamp(1, 500)).unwrap_or(50);
        let page = db
            .replay_events(&ws.workspace_id, after, limit, None, None)
            .map_err(|e| e.to_envelope_json())?;
        Ok(json!({
            "workspaceId": ws.workspace_id,
            "events": page.events.iter().map(|e| json!({
                "eventSeq": e.event_seq.to_string(),
                "snapshotId": e.snapshot_id,
                "eventType": e.event_type,
                "payload": serde_json::from_str::<Value>(&e.payload_json).unwrap_or(Value::Null),
            })).collect::<Vec<_>>(),
            "subscriptionWatermark": page.subscription_watermark.to_string(),
            "globalWatermark": page.global_watermark.to_string(),
            "replayUntil": page.replay_until.to_string(),
            "hasMore": page.has_more,
            "retentionFloor": page.retention_floor.to_string(),
        }))
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn get_workspace_git_diff(state: tauri::State<'_, HostState>) -> Result<Value, String> {
    let host = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let (ws_id, root) = {
            let hub = host.session_hub.lock().map_err(|_| "Session hub unavailable".to_string())?;
            match hub.active_entry() {
                Some(w) => (w.workspace_id, w.root_path),
                None => (host.workspace_id.clone(), host.scratch_root.clone()),
            }
        };
        let report = collect_workspace_git_diff(&ws_id, &root).map_err(|e| e.to_envelope_json())?;
        Ok(report.to_json())
    })
    .await
    .map_err(|e| e.to_string())?
}
