//! Slice 2-2 Generic Native Multi-Terminal (ConPTY / POSIX PTY) Manager (DEV-16).
//! Strictly `#![forbid(unsafe_code)]`; delegates OS PTY allocation to `portable-pty`.

mod file_links;

use crate::commands::HostState;
use crate::session::SessionHub;
use ae_core::fs::document_service::validate_relative_path;
use ae_core::sessions_reader::terminal_turns::TerminalConversation;
use portable_pty::{CommandBuilder, MasterPty, PtySize, native_pty_system};
use serde::Serialize;
use std::collections::{HashMap, VecDeque};
use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tauri::{AppHandle, Emitter};

const RECENT_OUTPUT_CAP: usize = 16 * 1024;
const MAX_PREVIEW_BYTES: usize = 20 * 1024 * 1024;
const MAX_CLIPBOARD_TEXT_BYTES: usize = 10 * 1024 * 1024;
const CLIPBOARD_TTL_SECS: u64 = 7 * 24 * 3600;
const PASTE_TEXT_TTL_SECS: u64 = 24 * 3600;
const MAX_PASTE_TEXT_FILES: usize = 30;

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PtySessionDto {
    pub session_id: String,
    pub workspace_id: String,
    pub title: String,
    pub shell: String,
    pub cwd: String,
    pub state: String,
    pub exit_code: Option<u32>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct PtyDataPayload {
    session_id: String,
    data: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct PtyStatePayload {
    session_id: String,
    state: String,
    exit_code: Option<u32>,
    elapsed_ms: u64,
}

#[cfg(windows)]
fn find_in_path(exe: &str) -> Option<PathBuf> {
    let path_var = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path_var) {
        let candidate = dir.join(exe);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

pub fn detect_default_shell() -> (String, String, Vec<String>) {
    #[cfg(windows)]
    {
        if let Some(pwsh) = find_in_path("pwsh.exe") {
            return (
                pwsh.display().to_string(),
                "pwsh".into(),
                vec!["-NoLogo".into()],
            );
        }
        if let Some(ps) = find_in_path("powershell.exe") {
            return (
                ps.display().to_string(),
                "powershell".into(),
                vec!["-NoLogo".into()],
            );
        }
        let comspec = std::env::var("COMSPEC").unwrap_or_else(|_| "cmd.exe".into());
        (comspec, "cmd".into(), Vec::new())
    }
    #[cfg(not(windows))]
    {
        let shell = std::env::var("SHELL")
            .ok()
            .filter(|s| !s.trim().is_empty() && Path::new(s).is_file())
            .unwrap_or_else(|| {
                if Path::new("/bin/zsh").is_file() {
                    "/bin/zsh".into()
                } else {
                    "/bin/bash".into()
                }
            });
        let name = Path::new(&shell)
            .file_name()
            .map(|s| s.to_string_lossy().to_string())
            .unwrap_or_else(|| "sh".into());
        (shell, name, Vec::new())
    }
}

/// DEV-16-21: Strip CR/LF, ANSI escape sequences, and C0 control chars before injecting references.
pub fn sanitize_injection_text(raw: &str) -> String {
    let stripped = strip_ansi_codes(raw);
    let mut out = String::with_capacity(stripped.len());
    for ch in stripped.chars() {
        if ch == '\r' || ch == '\n' || ch == '\t' {
            out.push(' ');
        } else if !ch.is_control() {
            out.push(ch);
        }
    }
    out
}

/// Strip ANSI CSI (`\x1b[...X`) and OSC (`\x1b]...(\x07|\x1b\\)`) escape sequences.
pub fn strip_ansi_codes(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == 0x1b && i + 1 < bytes.len() {
            match bytes[i + 1] {
                b'[' => {
                    i += 2;
                    while i < bytes.len() && !(0x40..=0x7e).contains(&bytes[i]) {
                        i += 1;
                    }
                    if i < bytes.len() {
                        i += 1;
                    }
                    continue;
                }
                b']' => {
                    i += 2;
                    while i < bytes.len() {
                        if bytes[i] == 0x07 {
                            i += 1;
                            break;
                        }
                        if bytes[i] == 0x1b && i + 1 < bytes.len() && bytes[i + 1] == b'\\' {
                            i += 2;
                            break;
                        }
                        i += 1;
                    }
                    continue;
                }
                _ => {
                    i += 2;
                    continue;
                }
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

pub fn looks_like_attention_prompt(tail: &str) -> bool {
    let lower = tail.trim_end().to_ascii_lowercase();
    let last_line = lower.lines().rev().find(|l| !l.trim().is_empty()).unwrap_or("");
    const MARKERS: &[&str] = &[
        "[y/n]",
        "[n/y]",
        "(y/n)",
        "approve?",
        "confirm?",
        "continue?",
        "proceed?",
        "press enter",
        "press any key",
        "password:",
        "passphrase:",
    ];
    MARKERS.iter().any(|m| last_line.contains(m))
}

pub fn shell_quote_path(path: &str) -> String {
    if !path.chars().any(|c| c.is_whitespace() || matches!(c, '\'' | '"' | '(' | ')' | '&' | ';' | '$' | '`')) {
        return path.to_string();
    }
    #[cfg(windows)]
    {
        format!("'{}'", path.replace('\'', "''"))
    }
    #[cfg(not(windows))]
    {
        format!("'{}'", path.replace('\'', "'\\''"))
    }
}

pub fn decode_base64(input: &str) -> Result<Vec<u8>, String> {
    let mut vals = Vec::with_capacity(input.len());
    for b in input.bytes() {
        if b.is_ascii_whitespace() {
            continue;
        }
        let v = match b {
            b'A'..=b'Z' => b - b'A',
            b'a'..=b'z' => b - b'a' + 26,
            b'0'..=b'9' => b - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            b'=' => 64,
            _ => return Err("Invalid base64 character".into()),
        };
        vals.push(v);
    }
    if vals.len() % 4 != 0 {
        return Err("Invalid base64 length".into());
    }
    let mut out = Vec::with_capacity((vals.len() / 4) * 3);
    for chunk in vals.chunks_exact(4) {
        if chunk[0] == 64 || chunk[1] == 64 {
            return Err("Invalid base64 padding".into());
        }
        out.push((chunk[0] << 2) | (chunk[1] >> 4));
        if chunk[2] != 64 {
            out.push((chunk[1] << 4) | (chunk[2] >> 2));
            if chunk[3] != 64 {
                out.push((chunk[2] << 6) | chunk[3]);
            }
        }
    }
    Ok(out)
}

fn kill_process_tree(pid: Option<u32>) {
    let Some(pid) = pid else { return; };
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let _ = std::process::Command::new("taskkill.exe")
            .args(["/PID", &pid.to_string(), "/T", "/F"])
            .creation_flags(CREATE_NO_WINDOW)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status();
    }
    #[cfg(not(windows))]
    {
        let _ = std::process::Command::new("kill")
            .args(["-TERM", &pid.to_string()])
            .status();
    }
}

fn resolve_sibling_proxy_bin() -> Option<String> {
    let exe = std::env::current_exe().ok()?;
    let dir = exe.parent()?;
    let name = if cfg!(windows) { "ae-proxy.exe" } else { "ae-proxy" };
    let candidate = dir.join(name);
    candidate.is_file().then(|| candidate.display().to_string())
}

struct PtyActivity {
    state: String,
    exit_code: Option<u32>,
    burst_start: Option<Instant>,
    last_output: Option<Instant>,
}

struct PtySessionInner {
    session_id: String,
    workspace_id: String,
    workspace_root: PathBuf,
    mcp_lease: Mutex<Option<PtyMcpLease>>,
    title: Mutex<String>,
    shell: String,
    cwd: String,
    pid: Option<u32>,
    master: Mutex<Box<dyn MasterPty + Send>>,
    writer_tx: Mutex<Option<std::sync::mpsc::Sender<Vec<u8>>>>,
    child: Mutex<Box<dyn portable_pty::Child + Send + Sync>>,
    activity: Mutex<PtyActivity>,
    recent_output: Mutex<VecDeque<u8>>,
    terminal_conversation: Mutex<Option<TerminalConversation>>,
    pasted_images: Mutex<HashMap<PathBuf, [u8; 32]>>,
    closed: AtomicBool,
}

impl PtySessionInner {
    fn revoke_mcp(&self) {
        if let Ok(mut lease) = self.mcp_lease.lock() {
            lease.take();
        }
    }

    fn to_dto(&self) -> PtySessionDto {
        let title = self.title.lock().map(|t| t.clone()).unwrap_or_default();
        let (state, exit_code) = self
            .activity
            .lock()
            .map(|a| (a.state.clone(), a.exit_code))
            .unwrap_or_else(|_| ("idle".into(), None));
        PtySessionDto {
            session_id: self.session_id.clone(),
            workspace_id: self.workspace_id.clone(),
            title,
            shell: self.shell.clone(),
            cwd: self.cwd.clone(),
            state,
            exit_code,
        }
    }

    fn shutdown(&self) {
        self.revoke_mcp();
        if self.closed.swap(true, Ordering::SeqCst) {
            return;
        }
        if let Ok(mut tx) = self.writer_tx.lock() {
            tx.take();
        }
        if let Ok(mut child) = self.child.lock() {
            let _ = child.kill();
        }
        kill_process_tree(self.pid);
    }
}

struct PtyMcpLease {
    hub: Arc<Mutex<SessionHub>>,
    id: String,
}

impl Drop for PtyMcpLease {
    fn drop(&mut self) {
        if let Ok(mut hub) = self.hub.lock() {
            let _ = hub.sessions.revoke_session(&self.id);
        }
    }
}

struct PtyMcpBinding {
    lease: PtyMcpLease,
    endpoint: std::net::SocketAddr,
    token: String,
    root: PathBuf,
}

impl PtyMcpBinding {
    fn open(state: &HostState, workspace_id: &str) -> Result<Self, String> {
        let mut hub = state.session_hub.lock().map_err(|_| "Session hub unavailable")?;
        let root = hub.workspaces.get(workspace_id).ok_or("Workspace unavailable for terminal session")?.root_path.clone();
        let (session, token) = hub.sessions.create_session(workspace_id).map_err(|e| e.to_envelope_json())?;
        Ok(Self {
            lease: PtyMcpLease { hub: state.session_hub.clone(), id: session.session_id },
            endpoint: state.core_server.addr,
            token,
            root,
        })
    }
}

pub struct PtyManager {
    next_seq: AtomicU64,
    sessions: Arc<Mutex<HashMap<String, Arc<PtySessionInner>>>>,
    watchdog_started: AtomicBool,
}

impl Default for PtyManager {
    fn default() -> Self {
        Self::new()
    }
}

impl PtyManager {
    pub fn new() -> Self {
        Self {
            next_seq: AtomicU64::new(1),
            sessions: Arc::new(Mutex::new(HashMap::new())),
            watchdog_started: AtomicBool::new(false),
        }
    }

    fn ensure_shared_watchdog(&self, app: Option<AppHandle>) {
        if self
            .watchdog_started
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .is_err()
        {
            return;
        }
        let sessions = Arc::clone(&self.sessions);
        std::thread::spawn(move || loop {
            std::thread::sleep(Duration::from_millis(600));
            let snapshot: Vec<Arc<PtySessionInner>> = match sessions.lock() {
                Ok(guard) => guard.values().cloned().collect(),
                Err(_) => break,
            };
            for wd_sess in snapshot {
                if wd_sess.closed.load(Ordering::SeqCst) {
                    continue;
                }
                let transition = {
                    let mut act = match wd_sess.activity.lock() {
                        Ok(g) => g,
                        Err(_) => continue,
                    };
                    if act.state != "running" {
                        None
                    } else if let Some(last) = act.last_output
                        && last.elapsed() >= Duration::from_millis(1600)
                    {
                        let elapsed_ms = act
                            .burst_start
                            .map(|s| s.elapsed().as_millis() as u64)
                            .unwrap_or(0);
                        let tail = wd_sess
                            .recent_output
                            .lock()
                            .map(|buf| {
                                let bytes: Vec<u8> = buf.iter().rev().take(512).copied().collect();
                                let rev: Vec<u8> = bytes.into_iter().rev().collect();
                                strip_ansi_codes(&String::from_utf8_lossy(&rev))
                            })
                            .unwrap_or_default();
                        let next = quiet_state(&tail);
                        act.state = next.into();
                        act.burst_start = None;
                        Some((next, elapsed_ms))
                    } else {
                        None
                    }
                };
                if let Some((next_state, elapsed_ms)) = transition {
                    emit_state(&app, &wd_sess.session_id, next_state, None, elapsed_ms);
                }
            }
        });
    }

    #[allow(clippy::too_many_arguments)]
    fn create_session(
        &self,
        app: Option<AppHandle>,
        workspace_id: String,
        cwd: &Path,
        cols: u16,
        rows: u16,
        binding: PtyMcpBinding,
        fork: Option<AgentLaunch>,
    ) -> Result<PtySessionDto, String> {
        let seq = self.next_seq.fetch_add(1, Ordering::SeqCst);
        let session_id = format!("pty-{seq}");
        let (shell_exe, shell_name, shell_args, title) = if let Some(fork) = fork {
            (fork.exe.display().to_string(), fork.agent, fork.args, fork.title)
        } else {
            let (exe, name, args) = detect_default_shell();
            let title = format!("{name} #{seq}");
            (exe, name, args, title)
        };

        let pty_system = native_pty_system();
        let pair = pty_system
            .openpty(PtySize {
                rows: rows.clamp(5, 200),
                cols: cols.clamp(20, 400),
                pixel_width: 0,
                pixel_height: 0,
            })
            .map_err(|e| format!("Failed to allocate PTY: {e}"))?;

        let mut cmd = CommandBuilder::new(&shell_exe);
        #[cfg(unix)]
        cmd.env("PATH", crate::unix_cli::child_path());
        let workspace_root = binding.root.canonicalize().map_err(|e| e.to_string())?;
        for arg in &shell_args {
            cmd.arg(arg);
        }
        cmd.cwd(cwd);
        cmd.env("TERM", "xterm-256color");
        cmd.env("COLORTERM", "truecolor");
        cmd.env("AE_WORKSPACE_ID", &workspace_id);
        cmd.env("AE_WORKSPACE_ROOT", binding.root.display().to_string());
        cmd.env("AE_CORE_ENDPOINT", binding.endpoint.to_string());
        cmd.env("AE_SESSION_TOKEN", &binding.token);
        if let Some(proxy_bin) = resolve_sibling_proxy_bin() {
            cmd.env("AE_PROXY_BIN", proxy_bin);
        }

        let child = pair
            .slave
            .spawn_command(cmd)
            .map_err(|e| format!("Failed to spawn shell '{shell_exe}': {e}"))?;
        let pid = child.process_id();
        drop(pair.slave);

        let reader = pair
            .master
            .try_clone_reader()
            .map_err(|e| format!("Failed to clone PTY reader: {e}"))?;
        let mut writer = pair
            .master
            .take_writer()
            .map_err(|e| format!("Failed to acquire PTY writer: {e}"))?;
        let (writer_tx, writer_rx) = std::sync::mpsc::channel::<Vec<u8>>();
        std::thread::spawn(move || {
            while let Ok(bytes) = writer_rx.recv() {
                for chunk in bytes.chunks(4096) {
                    if writer.write_all(chunk).is_err() {
                        return;
                    }
                }
                if writer.flush().is_err() {
                    return;
                }
            }
        });

        let inner = Arc::new(PtySessionInner {
            session_id: session_id.clone(),
            workspace_id,
            workspace_root,
            mcp_lease: Mutex::new(Some(binding.lease)),
            title: Mutex::new(title),
            shell: shell_name,
            cwd: cwd.display().to_string(),
            pid,
            master: Mutex::new(pair.master),
            writer_tx: Mutex::new(Some(writer_tx)),
            child: Mutex::new(child),
            activity: Mutex::new(PtyActivity {
                state: "idle".into(),
                exit_code: None,
                burst_start: None,
                last_output: None,
            }),
            recent_output: Mutex::new(VecDeque::with_capacity(RECENT_OUTPUT_CAP)),
            closed: AtomicBool::new(false),
            terminal_conversation: Mutex::new(None),
            pasted_images: Mutex::default(),
        });
        let dto = inner.to_dto();
        {
            let mut guard = self.sessions.lock().map_err(|_| "PTY lock poisoned")?;
            guard.insert(session_id, Arc::clone(&inner));
        }
        self.ensure_shared_watchdog(app.clone());
        spawn_reader(inner, reader, app);
        Ok(dto)
    }

    fn get(&self, session_id: &str) -> Result<Arc<PtySessionInner>, String> {
        let guard = self.sessions.lock().map_err(|_| "PTY lock poisoned")?;
        guard
            .get(session_id)
            .cloned()
            .ok_or_else(|| format!("PTY session not found: {session_id}"))
    }

    pub(crate) fn trace_binding(&self, session_id: &str) -> Result<(String, PathBuf), String> {
        let session = self.get(session_id).map_err(|_| "session_missing")?;
        Ok((session.workspace_id.clone(), session.workspace_root.clone()))
    }

    pub fn write_raw(&self, session_id: &str, data: &str) -> Result<(), String> {
        if data.is_empty() {
            return Ok(());
        }
        let sess = self.get(session_id)?;
        let guard = sess.writer_tx.lock().map_err(|_| "PTY writer lock poisoned")?;
        match guard.as_ref() {
            Some(tx) => tx
                .send(data.as_bytes().to_vec())
                .map_err(|_| "PTY writer closed".to_string()),
            None => Err("PTY session closed".to_string()),
        }
    }

    pub fn inject_text(&self, session_id: &str, text: &str) -> Result<String, String> {
        let safe = sanitize_injection_text(text);
        if safe.is_empty() {
            return Ok(safe);
        }
        self.write_raw(session_id, &safe)?;
        Ok(safe)
    }

    pub fn resize(&self, session_id: &str, cols: u16, rows: u16) -> Result<(), String> {
        let sess = self.get(session_id)?;
        let master = sess.master.lock().map_err(|_| "PTY master lock poisoned")?;
        master
            .resize(PtySize {
                rows: rows.clamp(5, 200),
                cols: cols.clamp(20, 400),
                pixel_width: 0,
                pixel_height: 0,
            })
            .map_err(|e| format!("PTY resize failed: {e}"))
    }

    pub fn rename(&self, session_id: &str, title: &str) -> Result<(), String> {
        let clean = title.trim();
        if clean.is_empty() {
            return Err("终端名称不能为空".into());
        }
        let sess = self.get(session_id)?;
        if let Ok(mut guard) = sess.title.lock() {
            *guard = clean.chars().take(40).collect();
        }
        Ok(())
    }

    pub fn close_session(&self, session_id: &str) -> Result<(), String> {
        let removed = {
            let mut guard = self.sessions.lock().map_err(|_| "PTY lock poisoned")?;
            guard.remove(session_id)
        };
        if let Some(sess) = removed {
            sess.shutdown();
        }
        Ok(())
    }

    pub fn session_pid(&self, session_id: &str) -> Option<u32> {
        self.get(session_id).ok().and_then(|s| s.pid)
    }

    pub fn list_sessions(&self) -> Vec<PtySessionDto> {
        let guard = match self.sessions.lock() {
            Ok(g) => g,
            Err(_) => return Vec::new(),
        };
        let mut items: Vec<PtySessionDto> = guard.values().map(|s| s.to_dto()).collect();
        items.sort_by(|a, b| a.session_id.cmp(&b.session_id));
        items
    }

    pub(crate) fn terminal_conversation_context(
        &self,
        session_id: &str,
    ) -> Result<(PathBuf, Option<TerminalConversation>), String> {
        let session = self.get(session_id)?;
        let binding = session.terminal_conversation.lock().map_err(|_| "Terminal history unavailable")?.clone();
        Ok((PathBuf::from(&session.cwd), binding))
    }

    pub(crate) fn bind_terminal_conversation(
        &self,
        session_id: &str,
        conversation: TerminalConversation,
    ) -> Result<bool, String> {
        let sessions = self.sessions.lock().map_err(|_| "PTY lock poisoned")?;
        for (id, session) in sessions.iter() {
            if id != session_id
                && session.terminal_conversation.lock().map_err(|_| "Terminal history unavailable")?
                    .as_ref() == Some(&conversation)
            {
                return Ok(false);
            }
        }
        let session = sessions.get(session_id).ok_or("Terminal closed")?;
        *session.terminal_conversation.lock().map_err(|_| "Terminal history unavailable")? = Some(conversation);
        Ok(true)
    }

    pub(crate) fn has_live_session_in(&self, root: &Path) -> Result<bool, String> {
        let sessions = self.sessions.lock().map_err(|_| "PTY lock poisoned")?;
        Ok(sessions.values().any(|session| {
            ae_core::worktree::contains_workspace_path(root, Path::new(&session.cwd))
                && session.activity.lock().map_or(true, |activity| activity.exit_code.is_none())
        }))
    }

    pub fn get_recent_output(&self, session_id: &str) -> Result<String, String> {
        let sess = self.get(session_id)?;
        let raw = sess
            .recent_output
            .lock()
            .map(|buf| buf.iter().copied().collect::<Vec<u8>>())
            .unwrap_or_default();
        Ok(strip_ansi_codes(&String::from_utf8_lossy(&raw)))
    }

    pub fn kill_all(&self) {
        let drained: Vec<Arc<PtySessionInner>> = match self.sessions.lock() {
            Ok(mut guard) => guard.drain().map(|(_, v)| v).collect(),
            Err(_) => Vec::new(),
        };
        for sess in drained {
            sess.shutdown();
        }
    }
}

fn push_recent_bytes(buf: &mut VecDeque<u8>, bytes: &[u8]) {
    if bytes.len() >= RECENT_OUTPUT_CAP {
        buf.clear();
        buf.extend(&bytes[bytes.len() - RECENT_OUTPUT_CAP..]);
        return;
    }
    let excess = (buf.len() + bytes.len()).saturating_sub(RECENT_OUTPUT_CAP);
    for _ in 0..excess {
        buf.pop_front();
    }
    buf.extend(bytes);
}

fn decode_utf8_stream(pending: &mut Vec<u8>, chunk: &[u8]) -> String {
    pending.extend_from_slice(chunk);
    let mut out = String::new();
    loop {
        match std::str::from_utf8(pending) {
            Ok(valid) => {
                out.push_str(valid);
                pending.clear();
                break;
            }
            Err(err) => {
                let good = err.valid_up_to();
                if good > 0 {
                    out.push_str(&String::from_utf8_lossy(&pending[..good]));
                    pending.drain(..good);
                }
                match err.error_len() {
                    Some(bad_len) => {
                        out.push('\u{FFFD}');
                        pending.drain(..bad_len.min(pending.len()));
                    }
                    None => break, // incomplete trailing UTF-8 sequence: keep in `pending`
                }
            }
        }
    }
    out
}

fn emit_state(app: &Option<AppHandle>, session_id: &str, state: &str, exit_code: Option<u32>, elapsed_ms: u64) {
    if let Some(handle) = app {
        let _ = handle.emit(
            "ae://pty-state",
            PtyStatePayload {
                session_id: session_id.to_string(),
                state: state.to_string(),
                exit_code,
                elapsed_ms,
            },
        );
    }
}

fn spawn_reader(
    sess: Arc<PtySessionInner>,
    mut reader: Box<dyn Read + Send>,
    app: Option<AppHandle>,
) {
    std::thread::spawn(move || {
        let mut buf = [0u8; 16_384];
        let mut pending_utf8 = Vec::new();
        loop {
            match reader.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => {
                    if let Ok(mut recent) = sess.recent_output.lock() {
                        push_recent_bytes(&mut recent, &buf[..n]);
                    }
                    let text = decode_utf8_stream(&mut pending_utf8, &buf[..n]);
                    if !text.is_empty()
                        && let Some(handle) = &app
                    {
                        let _ = handle.emit(
                            "ae://pty-data",
                            PtyDataPayload {
                                session_id: sess.session_id.clone(),
                                data: text,
                            },
                        );
                    }
                    let became_running = if let Ok(mut act) = sess.activity.lock() {
                        let now = Instant::now();
                        act.last_output = Some(now);
                        if act.state != "running" {
                            act.state = "running".into();
                            act.burst_start = Some(now);
                            true
                        } else {
                            false
                        }
                    } else {
                        false
                    };
                    if became_running {
                        emit_state(&app, &sess.session_id, "running", None, 0);
                    }
                }
                Err(_) => break,
            }
        }

        let exit_code = sess
            .child
            .lock()
            .ok()
            .and_then(|mut c| c.wait().ok())
            .map(|st| st.exit_code());
        let elapsed_ms = if let Ok(mut act) = sess.activity.lock() {
            let ms = act
                .burst_start
                .map(|s| s.elapsed().as_millis() as u64)
                .unwrap_or(0);
            act.exit_code = exit_code;
            act.state = match exit_code {
                Some(0) => "exited".into(),
                Some(_) => "failed".into(),
                None => "exited".into(),
            };
            ms
        } else {
            0
        };
        sess.revoke_mcp();
        sess.closed.store(true, Ordering::SeqCst);
        let final_state = match exit_code {
            Some(0) | None => "exited",
            Some(_) => "failed",
        };
        emit_state(&app, &sess.session_id, final_state, exit_code, elapsed_ms);
    });
}

#[tauri::command]
pub fn pty_create(
    app: AppHandle,
    state: tauri::State<'_, HostState>,
    rel_cwd: Option<String>,
    cols: Option<u16>,
    rows: Option<u16>,
    workspace_id: Option<String>,
    target_root_path: Option<String>,
) -> Result<PtySessionDto, String> {
    create_bound_terminal_in_dir(&state, Some(app), rel_cwd, cols, rows, workspace_id, target_root_path, None)
}

pub(crate) fn create_bound_terminal(
    state: &HostState,
    app: Option<AppHandle>,
    rel_cwd: Option<String>,
    cols: Option<u16>,
    rows: Option<u16>,
    workspace_id: Option<String>,
) -> Result<PtySessionDto, String> {
    create_bound_terminal_in_dir(state, app, rel_cwd, cols, rows, workspace_id, None, None)
}

pub(crate) struct AgentLaunch {
    pub exe: PathBuf,
    pub agent: String,
    pub args: Vec<String>,
    pub title: String,
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn create_bound_terminal_in_dir(
    state: &HostState,
    app: Option<AppHandle>,
    rel_cwd: Option<String>,
    cols: Option<u16>,
    rows: Option<u16>,
    workspace_id: Option<String>,
    target_root_path: Option<String>,
    fork: Option<AgentLaunch>,
) -> Result<PtySessionDto, String> {
    let _lease = state.workspace_transition.lock().map_err(|_| "Workspace switch lock unavailable")?;
    let (active_ws_id, active_root, _) = state.active_workspace();
    if workspace_id.is_some_and(|expected| expected != active_ws_id) {
        return Err("The active workspace changed before opening the terminal".into());
    }
    let (ws_id, root) = match target_root_path.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        Some(raw) => {
            let requested = PathBuf::from(raw);
            let req_key = crate::linked_workspaces::norm_key(&requested);
            let active_key = crate::linked_workspaces::norm_key(&active_root);
            if req_key == active_key {
                (active_ws_id, active_root)
            } else {
                let allowed = crate::linked_workspaces::linked_dirs_for(state, &active_root);
                let matched = allowed
                    .into_iter()
                    .find(|p| crate::linked_workspaces::norm_key(p) == req_key)
                    .ok_or_else(|| "Target directory is not linked to the active workspace".to_string())?;
                let (linked_root, linked_ws_id) =
                    crate::workspace_ops::ensure_linked_workspace_registered(state, &matched)?;
                (linked_ws_id, linked_root)
            }
        }
        None => (active_ws_id, active_root),
    };
    let cwd = match rel_cwd.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        Some(rel) => {
            let safe = validate_relative_path(rel).map_err(|e| e.message)?;
            let real_root = root.canonicalize().map_err(|e| e.to_string())?;
            let candidate = real_root.join(&safe).canonicalize().map_err(|e| e.to_string())?;
            if !candidate.starts_with(&real_root) || !candidate.is_dir() {
                return Err(format!("终端子目录不存在：{safe}"));
            }
            candidate
        }
        None => root,
    };
    let binding = PtyMcpBinding::open(state, &ws_id)?;
    state
        .pty
        .create_session(app, ws_id, &cwd, cols.unwrap_or(100), rows.unwrap_or(28), binding, fork)
}

#[tauri::command]
pub fn pty_write(state: tauri::State<'_, HostState>, session_id: String, data: String) -> Result<(), String> {
    state.pty.write_raw(&session_id, &data)
}

#[tauri::command]
pub fn pty_inject_text(
    state: tauri::State<'_, HostState>,
    session_id: String,
    text: String,
) -> Result<String, String> {
    state.pty.inject_text(&session_id, &text)
}

#[tauri::command]
pub fn pty_resize(
    state: tauri::State<'_, HostState>,
    session_id: String,
    cols: u16,
    rows: u16,
) -> Result<(), String> {
    state.pty.resize(&session_id, cols, rows)
}

#[tauri::command]
pub fn pty_rename(
    state: tauri::State<'_, HostState>,
    session_id: String,
    title: String,
) -> Result<(), String> {
    state.pty.rename(&session_id, &title)
}

#[tauri::command]
pub fn pty_close(state: tauri::State<'_, HostState>, session_id: String) -> Result<(), String> {
    let _lease = state.workspace_transition.lock().map_err(|_| "Workspace write lease is unavailable")?;
    state.pty.close_session(&session_id)
}

#[tauri::command]
pub fn pty_list(state: tauri::State<'_, HostState>) -> Vec<PtySessionDto> {
    state.pty.list_sessions()
}

#[tauri::command]
pub fn pty_get_recent_output(
    state: tauri::State<'_, HostState>,
    session_id: String,
) -> Result<String, String> {
    state.pty.get_recent_output(&session_id)
}

/// Keep documents on the existing editor path. Raw preview data never enters
/// the workspace file list, drafts, recent files, or the save command.
#[tauri::command]
pub async fn resolve_file_link(
    state: tauri::State<'_, HostState>,
    workspace_id: String,
    session_id: Option<String>,
    raw_path: String,
    cwd_hint: Option<String>,
    window: tauri::WebviewWindow,
) -> Result<tauri::ipc::InvokeResponseBody, &'static str> {
    use tauri::ipc::{InvokeResponseBody::Raw, IpcResponse};
    if window.label() != "main" { return Err("outside"); }
    let host = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let _lease = host.workspace_transition.lock().map_err(|_| "workspace_changed")?;
        let (active_id, root, _) = host.active_workspace();
        if active_id != workspace_id {
            return Err("workspace_changed");
        }
        // Explorer drops belong to the active workspace, independently of the
        // focused pane. A terminal link always keeps its original PTY scope.
        let (source_root, launch_dir, peers) = if let Some(id) = session_id {
            let session = host.pty.get(&id).map_err(|_| "session_missing")?;
            let peers = if session.workspace_id == active_id {
                Vec::new()
            } else {
                crate::linked_workspaces::linked_dirs_for(&host, &root)
            };
            let saved = session.pasted_images.lock().map_err(|_| "image_unavailable")?
                .get_key_value(Path::new(&raw_path)).map(|(p, digest)| (p.clone(), *digest));
            if let Some((path, digest)) = saved {
                file_links::source_scope(&root, &peers, &session.workspace_root)?;
                let bytes = file_links::read_external(&path).map_err(|_| "image_unavailable")?;
                if ae_domain::sha256::sha256_bytes(&bytes) != digest { return Err("image_unavailable"); }
                return Ok(Raw(bytes));
            }
            (session.workspace_root.clone(), session.cwd.clone(), peers)
        } else {
            file_links::validate_drop_path(&raw_path)?;
            if cwd_hint.is_some() { return Err("outside"); }
            (root.canonicalize().map_err(|_| "workspace_changed")?, String::new(), Vec::new())
        };
        match file_links::resolve(
            &root, &peers, &source_root, &launch_dir, cwd_hint.as_deref(), &raw_path,
        ) {
            Ok(target) => {
                let path = Path::new(&target.relative_path);
                let ext = path.extension().and_then(|e| e.to_str()).unwrap_or_default().to_ascii_lowercase();
                if matches!(ext.as_str(), "png" | "jpg" | "jpeg" | "gif" | "webp" | "bmp" | "ico") {
                    return file_links::read_preview(&source_root.join(path)).map(Raw);
                }
                target.body().map_err(|_| "missing")
            }
            Err("outside") => {
                let path = file_links::external_path(
                    &source_root, &launch_dir, cwd_hint.as_deref(), &raw_path,
                )?;
                #[cfg(windows)]
                file_links::require_local_volume(&path)?;
                file_links::read_external(&path).map(Raw)
            }
            Err(reason) => Err(reason),
        }
    }).await.map_err(|_| "missing")?
}

/// DEV-16-20: Persist pasted clipboard PNG screenshot into private temp dir with 7-day TTL cleanup.
#[tauri::command]
pub fn save_clipboard_image_temp(
    state: tauri::State<'_, HostState>,
    session_id: String,
    png_base64: String,
) -> Result<String, String> {
    let session = state.pty.get(&session_id)?;
    let ws_id = &session.workspace_id;
    let clean_b64 = png_base64
        .split_once("base64,")
        .map(|(_, rest)| rest)
        .unwrap_or(&png_base64);
    let bytes = decode_base64(clean_b64)?;
    if bytes.is_empty() || bytes.len() > MAX_PREVIEW_BYTES {
        return Err("剪贴板图片为空或超过 20 MiB 上限".into());
    }
    if bytes.len() < 8 || &bytes[..8] != b"\x89PNG\r\n\x1a\n" {
        return Err("仅支持 PNG 格式剪贴板截图".into());
    }
    let safe_ws: String = ws_id
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '_' })
        .collect();
    let dir = state.session_dir.join("tmp").join("pasted-images").join(safe_ws);
    fs::create_dir_all(&dir).map_err(|e| format!("无法创建截图临时目录：{e}"))?;
    sweep_expired_images(&dir);
    let ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis();
    let target = dir.join(format!("clip-{ts}.png"));
    fs::File::create_new(&target)
        .and_then(|mut file| file.write_all(&bytes))
        .map_err(|e| format!("保存截图失败：{e}"))?;
    let digest = ae_domain::sha256::sha256_bytes(&bytes);
    session.pasted_images.lock().map_err(|_| "PTY lock poisoned")?.insert(target.clone(), digest);
    Ok(shell_quote_path(&target.display().to_string()))
}

/// Persist large pasted text into session-scoped temp dir (cleaned on app exit + 24h / 30-file cap)
/// to bypass Windows ConPTY's slow byte-by-byte Win32 KEY_EVENT input pipeline.
#[tauri::command]
pub fn save_clipboard_text_temp(
    state: tauri::State<'_, HostState>,
    text: String,
) -> Result<String, String> {
    let bytes = text.as_bytes();
    if bytes.is_empty() || bytes.len() > MAX_CLIPBOARD_TEXT_BYTES {
        return Err("粘贴文本为空或超过 10 MiB 上限".into());
    }
    let dir = state.session_dir.join("tmp").join("pasted-text");
    fs::create_dir_all(&dir).map_err(|e| format!("无法创建临时文本目录：{e}"))?;
    sweep_expired_text_files(&dir);
    let ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis();
    let target = dir.join(format!("paste-{ts}.txt"));
    fs::write(&target, bytes).map_err(|e| format!("保存临时文本失败：{e}"))?;
    Ok(shell_quote_path(&target.display().to_string()))
}

fn sweep_expired_text_files(dir: &Path) {
    let Ok(entries) = fs::read_dir(dir) else { return; };
    let now = SystemTime::now();
    let mut kept: Vec<(SystemTime, PathBuf)> = Vec::new();
    for entry in entries.flatten() {
        let p = entry.path();
        if let Ok(meta) = entry.metadata()
            && meta.is_file()
            && let Ok(modified) = meta.modified()
        {
            if now.duration_since(modified).map(|d| d.as_secs()).unwrap_or(0) > PASTE_TEXT_TTL_SECS {
                let _ = fs::remove_file(p);
            } else {
                kept.push((modified, p));
            }
        }
    }
    if kept.len() >= MAX_PASTE_TEXT_FILES {
        kept.sort_by_key(|(m, _)| std::cmp::Reverse(*m));
        for (_, old) in kept.into_iter().skip(MAX_PASTE_TEXT_FILES - 1) {
            let _ = fs::remove_file(old);
        }
    }
}

fn sweep_expired_images(dir: &Path) {
    let Ok(entries) = fs::read_dir(dir) else { return; };
    let now = SystemTime::now();
    for entry in entries.flatten() {
        let p = entry.path();
        if let Ok(meta) = entry.metadata()
            && let Ok(modified) = meta.modified()
            && let Ok(age) = now.duration_since(modified)
            && age.as_secs() > CLIPBOARD_TTL_SECS
        {
            let _ = fs::remove_file(p);
        }
    }
}

// A quiet shell may still be waiting for a model or network response.
fn quiet_state(tail: &str) -> &'static str {
    if looks_like_attention_prompt(tail) { "needs_attention" } else { "quiet" }
}

/// Exercise two real shells, including output isolation and closing just one pane.
pub fn pty_smoke(state: &HostState) -> Result<serde_json::Value, String> {
    let create = |name: &str| {
        let dir = state.session_dir.join(name);
        std::fs::create_dir_all(dir.join("src")).map_err(|e| e.to_string())?;
        std::fs::write(dir.join("src/index.ts"), name).map_err(|e| e.to_string())?;
        let (root, id) = crate::workspace_ops::ensure_linked_workspace_registered(state, &dir)?;
        let binding = PtyMcpBinding::open(state, &id)?;
        state.pty.create_session(None, id, &root, 90, 24, binding, None)
    };
    let send = |session: &PtySessionDto, prefix: &str| {
        // Generate the markers in the shell so command echo alone cannot pass.
        let cmd = match session.shell.as_str() {
            "pwsh" | "powershell" => format!("1..6 | ForEach-Object {{ '{prefix}' + $_ }}"),
            "cmd" => format!("for %i in (1 2 3 4 5 6) do @echo {prefix}%i"),
            "fish" => format!("for i in 1 2 3 4 5 6; echo {prefix}$i; end"),
            _ => format!("for i in 1 2 3 4 5 6; do echo {prefix}$i; done"),
        };
        state.pty.write_raw(&session.session_id, &format!("\r\n{cmd}\r\n"))
    };
    let wait_for = |id: &str, prefix: &str| {
        let deadline = Instant::now() + Duration::from_secs(12);
        loop {
            let out = state.pty.get_recent_output(id)?;
            if (1..=6).all(|i| out.contains(&format!("{prefix}{i}"))) {
                return Ok(out);
            }
            if Instant::now() >= deadline {
                return Err(format!("Missing {prefix} output from {id} ({} bytes)", out.len()));
            }
            std::thread::sleep(Duration::from_millis(120));
        }
    };
    let left = create("api")?;
    let check_pair = |right: &PtySessionDto| {
        for id in [&left.session_id, &right.session_id] {
            state.pty.resize(id, 110, 30)?;
            // Answer ConPTY's cursor position query without a WebView.
            #[cfg(windows)]
            state.pty.write_raw(id, "\x1b[1;1R")?;
        }
        std::thread::sleep(Duration::from_millis(500));
        let sanitized = state.pty.inject_text(&left.session_id, "# AE_PTY_SAFE\r\n\x1b[31mMARKER")?;
        if sanitized.contains(['\r', '\n', '\x1b']) {
            return Err("Injection sanitizer failed".to_string());
        }
        send(&left, "AE_LEFT_")?;
        send(right, "AE_RIGHT_")?;
        let a = wait_for(&left.session_id, "AE_LEFT_")?;
        let b = wait_for(&right.session_id, "AE_RIGHT_")?;
        if a.contains("AE_RIGHT_") || b.contains("AE_LEFT_") {
            return Err("Output crossed PTY sessions".to_string());
        }
        // Isolated peers, without modifying the user's linked workspace store.
        let active = state.pty.get(&left.session_id)?.workspace_root.clone();
        let peer = state.pty.get(&right.session_id)?.workspace_root.clone();
        for (dto, expected, linked) in [(&left, "api", false), (right, "前端 web", true)] {
            let source = state.pty.get(&dto.session_id)?;
            let target = file_links::resolve(
                &active, std::slice::from_ref(&peer), &source.workspace_root,
                &source.cwd, None, "src/index.ts",
            )?;
            let path = Path::new(&target.workspace_path).join(&target.relative_path);
            if target.linked != linked || fs::read_to_string(path).map_err(|e| e.to_string())? != expected {
                return Err("Terminal link resolved in the wrong workspace".to_string());
            }
        }
        Ok(sanitized)
    };
    // Tear down both shells even when output verification fails.
    let result = create("前端 web").and_then(|right| {
        let check = check_pair(&right);
        state.pty.close_session(&right.session_id)?;
        let sanitized = check?;
        send(&left, "AE_AFTER_CLOSE_")?;
        let out = wait_for(&left.session_id, "AE_AFTER_CLOSE_")?;
        Ok((sanitized, out.len()))
    });
    state.pty.close_session(&left.session_id)?;
    let (sanitized, observed) = result?;
    let remaining = state.pty.list_sessions().len();
    Ok(serde_json::json!({
        "ptySmoke": true,
        "shell": left.shell,
        "sanitizedPreview": sanitized,
        "observedChars": observed,
        "remainingSessions": remaining,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn silence_never_reports_success() {
        assert_eq!(quiet_state("Thinking..."), "quiet");
        assert_eq!(quiet_state("Proceed? [y/n]"), "needs_attention");
        assert_eq!(quiet_state("Proceed? [y/n]\nStill working"), "quiet");
    }

    #[test]
    fn sanitize_injection_strips_crlf_and_ansi() {
        let dirty = "hello\r\nworld\x1b[31m!\x1b]0;title\x07\x03";
        let clean = sanitize_injection_text(dirty);
        assert_eq!(clean, "hello  world!");
        assert!(!clean.contains('\r'));
        assert!(!clean.contains('\n'));
        assert!(!clean.contains('\x1b'));
    }

    #[test]
    fn attention_prompt_detector_catches_common_prompts() {
        assert!(looks_like_attention_prompt("Apply patch? [y/N] "));
        assert!(looks_like_attention_prompt("Tool call waiting\nApprove?"));
        assert!(!looks_like_attention_prompt("Tests passed in 1.2s"));
    }

    #[test]
    fn base64_decoder_roundtrips_png_header() {
        let b64 = "iVBORw0KGgo=";
        let decoded = decode_base64(b64).expect("valid base64");
        assert_eq!(&decoded, b"\x89PNG\r\n\x1a\n");
    }

    #[test]
    fn utf8_stream_decoder_handles_split_multibyte_chars() {
        let s = "中文🚀OK";
        let bytes = s.as_bytes();
        let mut pending = Vec::new();
        let mut rebuilt = String::new();
        for b in bytes {
            rebuilt.push_str(&decode_utf8_stream(&mut pending, &[*b]));
        }
        assert!(pending.is_empty());
        assert_eq!(rebuilt, s);
    }
}
