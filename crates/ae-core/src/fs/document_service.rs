//! Optimistic save-conflict and workspace-bounded document service (`DEV-14`).

use crate::ports::FileAccess;
use ae_domain::app::{DocumentSnapshot, SaveDocumentRequest, SaveDocumentResult};
use ae_domain::error::{DomainError, ErrorCode};
use ae_domain::identity::file_version;
use ae_domain::sha256::sha256_prefixed;
use ae_domain::text::detect_newline;

/// Validates and normalizes a workspace-relative POSIX path, rejecting traversal or roots.
pub fn validate_relative_path(relative_path: &str) -> Result<String, DomainError> {
    if relative_path.is_empty() || relative_path.contains('\0') {
        return Err(DomainError::new(
            ErrorCode::InvalidArgument,
            "relative path must be non-empty and free of NUL bytes",
        ));
    }
    if relative_path.starts_with('/') || relative_path.starts_with('\\') {
        return Err(DomainError::new(
            ErrorCode::PermissionDenied,
            "absolute or UNC paths are forbidden outside workspace",
        ));
    }
    let normalized = relative_path.replace('\\', "/");
    if normalized.len() >= 2 && normalized.as_bytes()[1] == b':' {
        return Err(DomainError::new(
            ErrorCode::PermissionDenied,
            "drive-qualified paths are forbidden outside workspace",
        ));
    }
    for segment in normalized.split('/') {
        if segment.is_empty() || segment == "." || segment == ".." {
            return Err(DomainError::new(
                ErrorCode::PermissionDenied,
                format!("unsafe path segment in '{relative_path}'"),
            ));
        }
    }
    Ok(normalized)
}

/// Core document service mediating disk reads and optimistic hash-checked writes.
pub struct DocumentService<'a, F: FileAccess> {
    files: &'a F,
}

impl<'a, F: FileAccess> DocumentService<'a, F> {
    /// Creates a new service backed by `files`.
    pub fn new(files: &'a F) -> Self {
        Self { files }
    }

    /// Reads a UTF-8 file from disk and returns its content, base hash, and newline style.
    pub fn open_document(
        &self,
        workspace_id: &str,
        relative_path: &str,
    ) -> Result<DocumentSnapshot, DomainError> {
        let rel = validate_relative_path(relative_path)?;
        let raw = self.files.read_file(workspace_id, &rel)?;
        let text = String::from_utf8(raw).map_err(|_| {
            DomainError::new(
                ErrorCode::InvalidArgument,
                format!("document '{rel}' is not valid UTF-8"),
            )
        })?;
        let base_hash = sha256_prefixed(text.as_bytes());
        let fv = file_version(workspace_id, &rel, &base_hash);
        let newline = detect_newline(&text);
        Ok(DocumentSnapshot {
            workspace_id: workspace_id.to_string(),
            relative_path: rel,
            file_version_id: fv,
            base_hash,
            document_revision: 1,
            newline,
            text,
            read_only_reason: None,
        })
    }

    /// Saves UTF-8 text atomically only if disk content still matches `req.expected_hash`.
    pub fn save_document(
        &self,
        req: &SaveDocumentRequest,
    ) -> Result<SaveDocumentResult, DomainError> {
        if req.document_revision == 0 || req.expected_hash.is_empty() {
            return Err(DomainError::new(
                ErrorCode::InvalidArgument,
                "document_revision and expected_hash must be non-empty",
            ));
        }
        let rel = validate_relative_path(&req.relative_path)?;
        let current_bytes = self.files.read_file(&req.workspace_id, &rel)?;
        let current_hash = sha256_prefixed(&current_bytes);
        if current_hash != req.expected_hash {
            return Err(DomainError::new(
                ErrorCode::Conflict,
                format!(
                    "external modification detected on '{rel}': expected {}, found {current_hash}",
                    req.expected_hash
                ),
            ));
        }

        let next_bytes = req.text.as_bytes();
        self.files
            .write_file_atomic(&req.workspace_id, &rel, next_bytes)?;
        let new_hash = sha256_prefixed(next_bytes);
        let fv = file_version(&req.workspace_id, &rel, &new_hash);
        let newline = detect_newline(&req.text);
        Ok(SaveDocumentResult {
            workspace_id: req.workspace_id.clone(),
            relative_path: rel,
            file_version_id: fv,
            new_hash,
            document_revision: req.document_revision + 1,
            newline,
            bytes_written: next_bytes.len(),
        })
    }
}
