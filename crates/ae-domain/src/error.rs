//! Canonical error codes and domain error envelope.

use std::fmt;

/// Stable machine-readable error codes shared across Core, Proxy, and Desktop.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ErrorCode {
    InvalidArgument,
    NotFound,
    PermissionDenied,
    Conflict,
    SnapshotExpired,
    SourceUnavailable,
    SourceStale,
    IndexNotReady,
    CoreUnavailable,
    ResourceExhausted,
    Cancelled,
    Timeout,
    StorageError,
    InternalError,
}

impl ErrorCode {
    /// Returns the wire-protocol uppercase error code string.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::InvalidArgument => "INVALID_ARGUMENT",
            Self::NotFound => "NOT_FOUND",
            Self::PermissionDenied => "PERMISSION_DENIED",
            Self::Conflict => "CONFLICT",
            Self::SnapshotExpired => "SNAPSHOT_EXPIRED",
            Self::SourceUnavailable => "SOURCE_UNAVAILABLE",
            Self::SourceStale => "SOURCE_STALE",
            Self::IndexNotReady => "INDEX_NOT_READY",
            Self::CoreUnavailable => "CORE_UNAVAILABLE",
            Self::ResourceExhausted => "RESOURCE_EXHAUSTED",
            Self::Cancelled => "CANCELLED",
            Self::Timeout => "TIMEOUT",
            Self::StorageError => "STORAGE_ERROR",
            Self::InternalError => "INTERNAL_ERROR",
        }
    }

    /// Returns whether the operation is safe to retry as-is by default.
    pub fn default_retryable(self) -> bool {
        matches!(self, Self::Timeout | Self::CoreUnavailable)
    }
}

/// Structured domain error carrying correlation ID and retryability.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DomainError {
    pub code: ErrorCode,
    pub message: String,
    pub request_id: Option<String>,
    pub retryable: bool,
}

impl DomainError {
    /// Creates a new domain error with default retryability for `code`.
    pub fn new(code: ErrorCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            request_id: None,
            retryable: code.default_retryable(),
        }
    }

    /// Attaches a correlation request identifier.
    pub fn with_request_id(mut self, request_id: impl Into<String>) -> Self {
        self.request_id = Some(request_id.into());
        self
    }

    /// Serializes the error into the canonical JSON envelope.
    pub fn to_envelope_json(&self) -> String {
        let req = match &self.request_id {
            Some(id) => format!("\"{}\"", escape_json(id)),
            None => "null".to_string(),
        };
        format!(
            "{{\"code\":\"{}\",\"message\":\"{}\",\"request_id\":{},\"retryable\":{}}}",
            self.code.as_str(),
            escape_json(&self.message),
            req,
            self.retryable
        )
    }
}

impl fmt::Display for DomainError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.code.as_str(), self.message)
    }
}

impl std::error::Error for DomainError {}

pub(crate) fn escape_json(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                out.push_str(&format!("\\u{:04x}", c as u32));
            }
            c => out.push(c),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn error_envelope_escapes_control_chars_and_quotes() {
        let err = DomainError::new(ErrorCode::Conflict, "hash \"mismatch\"\nline2")
            .with_request_id("req-1");
        assert!(!err.retryable);
        assert_eq!(
            err.to_envelope_json(),
            "{\"code\":\"CONFLICT\",\"message\":\"hash \\\"mismatch\\\"\\nline2\",\"request_id\":\"req-1\",\"retryable\":false}"
        );
    }
}
