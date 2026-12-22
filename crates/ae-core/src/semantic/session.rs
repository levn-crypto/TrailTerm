//! Workspace-bound session credentials, revocation, cursor ring buffer, and desensitized audit.

use ae_domain::error::{DomainError, ErrorCode};
use ae_domain::sha256::sha256_prefixed;
use serde_json::json;
use std::collections::{HashMap, VecDeque};
use std::fs::OpenOptions;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

const MAX_CURSORS_PER_SESSION: usize = 8;

/// Immutable authenticated caller identity bound to one workspace and auth revision.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuthContext {
    pub session_id: String,
    pub workspace_id: String,
    pub auth_revision: i64,
}

/// Public session summary (never exposes raw credentials).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionInfo {
    pub session_id: String,
    pub workspace_id: String,
    pub auth_revision: i64,
    pub active: bool,
    pub created_at_ms: u64,
    pub revoked_at_ms: Option<u64>,
    pub active_cursors: usize,
}

/// Snapshot-pinned pagination cursor bound to a session, workspace, snapshot, and query params.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CursorPayload {
    pub cursor_id: String,
    pub session_id: String,
    pub auth_revision: i64,
    pub workspace_id: String,
    pub snapshot_id: String,
    pub query: String,
    pub filter_fingerprint: String,
    pub limit: usize,
    pub offset: usize,
}

struct SessionRecord {
    session_id: String,
    workspace_id: String,
    auth_revision: i64,
    token_hash: String,
    active: bool,
    created_at_ms: u64,
    revoked_at_ms: Option<u64>,
    cursors: VecDeque<CursorPayload>,
}

/// Manages workspace-bound sessions with strict cross-workspace isolation and immediate revocation.
pub struct SessionManager {
    sessions: HashMap<String, SessionRecord>,
    token_index: HashMap<String, String>,
    seq: AtomicU64,
}

impl Default for SessionManager {
    fn default() -> Self {
        Self::new()
    }
}

impl SessionManager {
    pub fn new() -> Self {
        Self {
            sessions: HashMap::new(),
            token_index: HashMap::new(),
            seq: AtomicU64::new(1),
        }
    }

    /// Creates a new active session bound exclusively to `workspace_id`.
    /// Returns `(SessionInfo, raw_bearer_token)`. The raw token is never persisted or logged.
    pub fn create_session(&mut self, workspace_id: &str) -> Result<(SessionInfo, String), DomainError> {
        if workspace_id.trim().is_empty() {
            return Err(DomainError::new(ErrorCode::InvalidArgument, "workspace_id must not be empty"));
        }
        let n = self.seq.fetch_add(1, Ordering::Relaxed);
        let now = now_ms();
        let session_id = format!("sess-{now}-{n}");
        // SQLite's bundled PRNG is seeded by the platform VFS. Keep token material
        // independent of the public session ID and out of SQLite files.
        let entropy: String = rusqlite::Connection::open_in_memory()
            .and_then(|db| db.query_row("SELECT lower(hex(randomblob(32)))", [], |row| row.get(0)))
            .map_err(|_| DomainError::new(ErrorCode::InternalError, "Session credential generation failed"))?;
        let raw_token = format!("aetok_{entropy}");
        let token_hash = sha256_prefixed(raw_token.as_bytes());
        let rec = SessionRecord {
            session_id: session_id.clone(),
            workspace_id: workspace_id.to_string(),
            auth_revision: 1,
            token_hash: token_hash.clone(),
            active: true,
            created_at_ms: now,
            revoked_at_ms: None,
            cursors: VecDeque::with_capacity(MAX_CURSORS_PER_SESSION),
        };
        let info = to_info(&rec);
        self.token_index.insert(token_hash, session_id.clone());
        self.sessions.insert(session_id, rec);
        Ok((info, raw_token))
    }

    /// Authenticates a bearer token and verifies workspace binding if `requested_workspace` is given.
    pub fn authenticate(
        &self,
        raw_token: &str,
        requested_workspace: Option<&str>,
    ) -> Result<AuthContext, DomainError> {
        let hash = sha256_prefixed(raw_token.as_bytes());
        let Some(session_id) = self.token_index.get(&hash) else {
            return Err(DomainError::new(ErrorCode::PermissionDenied, "invalid session credential"));
        };
        let Some(rec) = self.sessions.get(session_id) else {
            return Err(DomainError::new(ErrorCode::PermissionDenied, "unknown session"));
        };
        if !rec.active || rec.token_hash != hash {
            return Err(DomainError::new(ErrorCode::PermissionDenied, "session has been revoked"));
        }
        if let Some(req_ws) = requested_workspace
            && req_ws != rec.workspace_id
        {
            return Err(DomainError::new(
                ErrorCode::PermissionDenied,
                format!("cross-workspace request rejected: session is bound to '{}'", rec.workspace_id),
            ));
        }
        Ok(AuthContext {
            session_id: rec.session_id.clone(),
            workspace_id: rec.workspace_id.clone(),
            auth_revision: rec.auth_revision,
        })
    }

    /// Re-verifies an in-flight `AuthContext` before returning a response (in-flight revocation guard).
    pub fn verify_active(&self, auth: &AuthContext) -> Result<(), DomainError> {
        let Some(rec) = self.sessions.get(&auth.session_id) else {
            return Err(DomainError::new(ErrorCode::PermissionDenied, "session not found"));
        };
        if !rec.active || rec.workspace_id != auth.workspace_id || rec.auth_revision != auth.auth_revision {
            return Err(DomainError::new(
                ErrorCode::PermissionDenied,
                "session was revoked or superseded during request",
            ));
        }
        Ok(())
    }

    /// Immediately revokes a single session and discards all its cursors.
    /// Sessions bound to other workspaces remain unaffected.
    pub fn revoke_session(&mut self, session_id: &str) -> Result<SessionInfo, DomainError> {
        let Some(rec) = self.sessions.get_mut(session_id) else {
            return Err(DomainError::new(ErrorCode::NotFound, "session not found"));
        };
        rec.active = false;
        rec.auth_revision += 1;
        rec.revoked_at_ms = Some(now_ms());
        rec.cursors.clear();
        Ok(to_info(rec))
    }

    /// Revokes all sessions bound to `workspace_id` (e.g. on workspace unload).
    pub fn revoke_workspace_sessions(&mut self, workspace_id: &str) -> usize {
        let mut count = 0usize;
        let now = now_ms();
        for rec in self.sessions.values_mut() {
            if rec.workspace_id == workspace_id && rec.active {
                rec.active = false;
                rec.auth_revision += 1;
                rec.revoked_at_ms = Some(now);
                rec.cursors.clear();
                count += 1;
            }
        }
        count
    }

    pub fn list_sessions(&self) -> Vec<SessionInfo> {
        let mut list: Vec<SessionInfo> = self.sessions.values().map(to_info).collect();
        list.sort_by(|a, b| a.session_id.cmp(&b.session_id));
        list
    }

    /// Stores a new pagination cursor in the session's 8-entry ring buffer and returns its ID.
    pub fn issue_cursor(&mut self, auth: &AuthContext, mut payload: CursorPayload) -> Result<String, DomainError> {
        self.verify_active(auth)?;
        let n = self.seq.fetch_add(1, Ordering::Relaxed);
        let cursor_id = format!(
            "cur_{}_{}",
            n,
            &sha256_prefixed(
                format!("{}:{}:{}:{}", auth.session_id, payload.snapshot_id, payload.offset, n).as_bytes()
            )[7..23]
        );
        payload.cursor_id = cursor_id.clone();
        payload.session_id = auth.session_id.clone();
        payload.auth_revision = auth.auth_revision;
        payload.workspace_id = auth.workspace_id.clone();
        let rec = self.sessions.get_mut(&auth.session_id).ok_or_else(|| {
            DomainError::new(ErrorCode::PermissionDenied, "session not found")
        })?;
        if rec.cursors.len() >= MAX_CURSORS_PER_SESSION {
            rec.cursors.pop_front();
        }
        rec.cursors.push_back(payload);
        Ok(cursor_id)
    }

    /// Validates a cursor against the authenticated session, workspace, query, filters, and limit.
    pub fn resolve_cursor(
        &self,
        auth: &AuthContext,
        cursor_id: &str,
        requested_snapshot: Option<&str>,
        query: &str,
        filter_fingerprint: &str,
        limit: usize,
    ) -> Result<CursorPayload, DomainError> {
        self.verify_active(auth)?;
        // Reject cross-session / cross-workspace cursor reuse explicitly with PERMISSION_DENIED.
        for rec in self.sessions.values() {
            if let Some(found) = rec.cursors.iter().find(|c| c.cursor_id == cursor_id) {
                if found.session_id != auth.session_id || found.workspace_id != auth.workspace_id {
                    return Err(DomainError::new(
                        ErrorCode::PermissionDenied,
                        "cursor belongs to another session or workspace",
                    ));
                }
                if found.auth_revision != auth.auth_revision {
                    return Err(DomainError::new(ErrorCode::PermissionDenied, "cursor auth revision expired"));
                }
                if let Some(req_snap) = requested_snapshot
                    && req_snap != found.snapshot_id
                {
                    return Err(DomainError::new(
                        ErrorCode::InvalidArgument,
                        "cursor snapshot_id mismatch",
                    ));
                }
                if found.query != query || found.filter_fingerprint != filter_fingerprint || found.limit != limit {
                    return Err(DomainError::new(
                        ErrorCode::InvalidArgument,
                        "cursor parameters do not match original search",
                    ));
                }
                return Ok(found.clone());
            }
        }
        Err(DomainError::new(ErrorCode::InvalidArgument, "cursor is invalid or expired"))
    }
}

/// Desensitized NDJSON audit record per `contracts/semantic-api.md`.
/// Never records credentials, pipe/endpoint addresses, raw query strings, or source text.
#[derive(Debug, Clone)]
pub struct AuditEntry {
    pub ts_ms: u64,
    pub tool: String,
    pub request_id: Option<String>,
    pub workspace_id: Option<String>,
    pub snapshot_id: Option<String>,
    pub status: &'static str,
    pub error_code: Option<String>,
    pub truncated: bool,
    pub elapsed_ms: u64,
}

/// Line-buffered NDJSON audit log writer (writes only to a dedicated file, never stdout).
#[derive(Debug, Clone)]
pub struct AuditLogger {
    path: PathBuf,
}

impl AuditLogger {
    pub fn new(path: PathBuf) -> Self {
        Self { path }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn record(&self, entry: &AuditEntry) {
        if let Some(parent) = self.path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let line = json!({
            "ts": entry.ts_ms,
            "tool": entry.tool,
            "request_id": entry.request_id,
            "workspace_id": entry.workspace_id,
            "snapshot_id": entry.snapshot_id,
            "status": entry.status,
            "error_code": entry.error_code,
            "truncated": entry.truncated,
            "elapsed_ms": entry.elapsed_ms,
        });
        if let Ok(mut file) = OpenOptions::new().create(true).append(true).open(&self.path) {
            let _ = writeln!(file, "{line}");
            let _ = file.flush();
        }
    }
}

fn to_info(rec: &SessionRecord) -> SessionInfo {
    SessionInfo {
        session_id: rec.session_id.clone(),
        workspace_id: rec.workspace_id.clone(),
        auth_revision: rec.auth_revision,
        active: rec.active,
        created_at_ms: rec.created_at_ms,
        revoked_at_ms: rec.revoked_at_ms,
        active_cursors: rec.cursors.len(),
    }
}

pub fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
        .unwrap_or(0)
}
