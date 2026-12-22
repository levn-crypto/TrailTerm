//! Deterministic workspace input manifest, executable SHA-256 check, and cwd containment.

use ae_domain::error::{DomainError, ErrorCode};
use ae_domain::sha256::{hex_lower, sha256_bytes, sha256_prefixed};
use std::fs;
use std::path::{Path, PathBuf};

use crate::runner::TestSpec;

pub const DEFAULT_ISOLATION_NOTE: &str =
    "No OS filesystem snapshot isolation; post-run manifest hash detects drift but cannot prove every byte read matched start time under concurrent writes.";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InputManifest {
    pub manifest_hash: String,
    pub file_count: usize,
    pub entries: Vec<(String, String)>,
}

fn should_skip_dir(name: &str) -> bool {
    matches!(
        name,
        "__pycache__" | ".pytest_cache" | ".git" | "node_modules" | "target"
    ) || name.starts_with(".aeditor-")
}

fn collect_manifest_files(
    root: &Path,
    cur: &Path,
    out: &mut Vec<(String, PathBuf)>,
) -> Result<(), DomainError> {
    let entries = fs::read_dir(cur).map_err(|e| {
        DomainError::new(ErrorCode::StorageError, format!("manifest scan failed: {e}"))
    })?;
    for entry in entries {
        let entry = entry.map_err(|e| {
            DomainError::new(ErrorCode::StorageError, format!("manifest entry failed: {e}"))
        })?;
        let meta = entry.file_type().map_err(|e| {
            DomainError::new(ErrorCode::StorageError, format!("file_type failed: {e}"))
        })?;
        if meta.is_symlink() {
            continue;
        }
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        let path = entry.path();
        if meta.is_dir() {
            if !should_skip_dir(&name_str) {
                collect_manifest_files(root, &path, out)?;
            }
        } else if meta.is_file() {
            let rel = path
                .strip_prefix(root)
                .map_err(|_| DomainError::new(ErrorCode::PermissionDenied, "path outside root"))?;
            out.push((rel.to_string_lossy().replace('\\', "/"), path));
        }
    }
    Ok(())
}

/// Computes a deterministic SHA-256 manifest over all regular workspace files.
pub fn compute_input_manifest(workspace_root: &Path) -> Result<InputManifest, DomainError> {
    let canonical_root = workspace_root.canonicalize().map_err(|e| {
        DomainError::new(ErrorCode::NotFound, format!("workspace root unavailable: {e}"))
    })?;
    let mut files = Vec::new();
    collect_manifest_files(&canonical_root, &canonical_root, &mut files)?;
    files.sort_by(|a, b| a.0.cmp(&b.0));

    let mut entries = Vec::with_capacity(files.len());
    let mut buf = Vec::new();
    for (rel, path) in files {
        let bytes = fs::read(&path).map_err(|e| {
            DomainError::new(ErrorCode::StorageError, format!("read '{rel}' failed: {e}"))
        })?;
        let hash = sha256_prefixed(&bytes);
        buf.extend_from_slice(rel.as_bytes());
        buf.push(0);
        buf.extend_from_slice(hash.as_bytes());
        buf.push(b'\n');
        entries.push((rel, hash));
    }
    Ok(InputManifest {
        manifest_hash: sha256_prefixed(&buf),
        file_count: entries.len(),
        entries,
    })
}

/// Verifies that `cwd` exists and is strictly contained inside `workspace_root`.
pub fn validate_contained_cwd(workspace_root: &Path, cwd: &Path) -> Result<PathBuf, DomainError> {
    let root = workspace_root.canonicalize().map_err(|e| {
        DomainError::new(ErrorCode::NotFound, format!("workspace root unavailable: {e}"))
    })?;
    let target = cwd.canonicalize().map_err(|e| {
        DomainError::new(ErrorCode::InvalidArgument, format!("test cwd unavailable: {e}"))
    })?;
    if !target.is_dir() || !target.starts_with(&root) {
        return Err(DomainError::new(
            ErrorCode::PermissionDenied,
            "test cwd must stay within the authorized workspace root",
        ));
    }
    Ok(target)
}

/// Verifies that `executable` is an absolute regular file matching `expected_sha256`.
pub fn verify_executable(executable: &Path, expected_sha256: &str) -> Result<PathBuf, DomainError> {
    if !executable.is_absolute() || expected_sha256.len() != 64 {
        return Err(DomainError::new(
            ErrorCode::PermissionDenied,
            "test executable requires an absolute path and 64-hex SHA-256",
        ));
    }
    let canon = executable.canonicalize().map_err(|e| {
        DomainError::new(ErrorCode::SourceUnavailable, format!("executable missing: {e}"))
    })?;
    if !canon.is_file() {
        return Err(DomainError::new(ErrorCode::PermissionDenied, "executable must be a file"));
    }
    let bytes = fs::read(&canon).map_err(|e| {
        DomainError::new(ErrorCode::SourceUnavailable, format!("executable unreadable: {e}"))
    })?;
    let actual = hex_lower(&sha256_bytes(&bytes));
    if !actual.eq_ignore_ascii_case(expected_sha256) {
        return Err(DomainError::new(
            ErrorCode::PermissionDenied,
            "test executable SHA-256 mismatch",
        ));
    }
    Ok(canon)
}

/// Computes the canonical OperationSpec fingerprint binding executable, argv, cwd, manifest, and epoch.
pub fn compute_spec_fingerprint(spec: &TestSpec, input_manifest_hash: &str) -> String {
    let mut buf = Vec::new();
    let mut push = |k: &str, v: &str| {
        buf.extend_from_slice(k.as_bytes());
        buf.push(b'=');
        buf.extend_from_slice(v.as_bytes());
        buf.push(0);
    };
    push("workspace_id", &spec.workspace_id);
    push("workspace_epoch", &spec.workspace_epoch.to_string());
    push("snapshot_id", spec.snapshot_id.as_deref().unwrap_or(""));
    push("input_manifest_hash", input_manifest_hash);
    push("executable", &spec.executable.to_string_lossy());
    push("executable_sha256", &spec.executable_sha256.to_ascii_lowercase());
    push("cwd", &spec.cwd.to_string_lossy());
    push("timeout_ms", &spec.timeout_ms.to_string());
    push("junit_xml", if spec.junit_xml { "1" } else { "0" });
    push("argc", &spec.argv.len().to_string());
    for (i, arg) in spec.argv.iter().enumerate() {
        push(&format!("argv[{i}]"), arg);
    }
    sha256_prefixed(&buf)
}
