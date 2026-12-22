//! Production 7-tool semantic query engine, workspace-bound session auth,
//! snapshot-pinned cursor management, and desensitized NDJSON auditing (`S1-03`).

pub mod linked;
pub mod session;
pub mod tools;
#[cfg(test)]
mod tests;

use serde_json::{Value, json};

pub use linked::LinkedWorkspaceTarget;
pub use session::{
    AuditEntry, AuditLogger, AuthContext, CursorPayload, SessionInfo, SessionManager,
};
pub use tools::{SemanticEngine, TOOL_NAMES, tool_schemas_json};

/// Canonical error envelope matching `contracts/semantic-api.md`.
pub fn error_envelope(
    code: &str,
    message: &str,
    request_id: Option<&str>,
    retryable: bool,
) -> Value {
    json!({
        "code": code,
        "message": message,
        "request_id": request_id,
        "retryable": retryable,
    })
}
