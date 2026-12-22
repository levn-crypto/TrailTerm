//! Application metadata, health status, and document editing DTOs.

use crate::text::NewlineKind;

/// Workspace trust level (`Restricted` by default per PRD / D-08).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorkspaceTrust {
    Restricted,
    Trusted,
}

impl WorkspaceTrust {
    /// Wire representation string.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Restricted => "restricted",
            Self::Trusted => "trusted",
        }
    }
}

/// Top-level desktop application lifecycle phase (`DEV-13-01`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AppPhase {
    Booting,
    NoProject,
    Opening,
    Ready,
    Degraded,
    Failed,
}

/// Sanitized application metadata returned by `get_app_info` (`DEV-01-07`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppInfo {
    pub name: &'static str,
    pub version: &'static str,
    pub schema_version: u16,
    pub identity_scheme_version: u16,
    pub capabilities: Vec<&'static str>,
}

/// Sanitized health check response (`DEV-01-07`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HealthCheck {
    pub ok: bool,
    pub component: &'static str,
    pub version: &'static str,
    pub schema_version: u16,
}

/// Snapshot of a disk document returned by `DocumentService::open_document`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DocumentSnapshot {
    pub workspace_id: String,
    pub relative_path: String,
    pub file_version_id: String,
    pub base_hash: String,
    pub document_revision: u64,
    pub newline: NewlineKind,
    pub text: String,
    pub read_only_reason: Option<String>,
}

/// Optimistic save request guarded by `expected_hash` and `document_revision`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SaveDocumentRequest {
    pub workspace_id: String,
    pub relative_path: String,
    pub expected_hash: String,
    pub document_revision: u64,
    pub text: String,
}

/// Result of an accepted document save.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SaveDocumentResult {
    pub workspace_id: String,
    pub relative_path: String,
    pub file_version_id: String,
    pub new_hash: String,
    pub document_revision: u64,
    pub newline: NewlineKind,
    pub bytes_written: usize,
}
