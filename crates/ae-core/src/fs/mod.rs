//! Core filesystem and document editing services.

pub mod document_service;
pub mod env_mask;
pub mod watcher;

use crate::search::{has_sensitive_segment, is_excluded_dir_name};
use ae_domain::error::{DomainError, ErrorCode};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

pub(crate) fn is_multilingual_source(path: &str) -> bool {
    crate::typescript::indexer::is_script_source(path) || crate::java::indexer::is_java_source(path)
}

/// Discover script and Java inputs using the same exclusions as the language indexers.
pub fn has_multilingual_sources(
    root: &Path,
    skip_paths: &BTreeSet<String>,
) -> Result<bool, DomainError> {
    let mut paths = Vec::new();
    crate::python::indexer::discover_source_files(
        root,
        root,
        skip_paths,
        is_multilingual_source,
        &mut paths,
    )?;
    Ok(!paths.is_empty())
}

/// Resolve an indexed input against its canonical workspace root before reading it.
pub(crate) fn confined_index_source(root: &Path, relative: &str) -> Result<PathBuf, DomainError> {
    let relative = document_service::validate_relative_path(relative)?;
    let allowed = |path: &str| {
        !has_sensitive_segment(path)
            && !path.split('/').any(is_excluded_dir_name)
            && !path.contains(':')
            && !path.chars().any(char::is_control)
    };
    let denied = || {
        DomainError::new(
            ErrorCode::PermissionDenied,
            "Source is outside the workspace or excluded from indexing",
        )
    };
    if !allowed(&relative) {
        return Err(denied());
    }
    let target = root.join(&relative).canonicalize().map_err(|err| {
        DomainError::new(
            ErrorCode::StorageError,
            format!("Cannot resolve source '{relative}': {err}"),
        )
    })?;
    let bounded = target
        .strip_prefix(root)
        .ok()
        .and_then(Path::to_str)
        .ok_or_else(denied)?;
    if !allowed(&bounded.replace('\\', "/")) {
        return Err(denied());
    }
    Ok(target)
}
