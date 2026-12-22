//! Single-line Git Blame (`DEV-19-18`).

use super::run_git;
use crate::fs::document_service::validate_relative_path;
use crate::search::has_sensitive_segment;
use ae_domain::error::{DomainError, ErrorCode};
use serde_json::{Value, json};
use std::path::Path;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BlameLineInfo {
    pub uncommitted: bool,
    pub commit_hash: String,
    pub short_hash: String,
    pub author: String,
    pub author_time: i64,
    pub summary: String,
}

impl BlameLineInfo {
    pub fn to_json(&self) -> Value {
        json!({
            "uncommitted": self.uncommitted,
            "commitHash": self.commit_hash,
            "shortHash": self.short_hash,
            "author": self.author,
            "authorTime": self.author_time,
            "summary": self.summary,
        })
    }
}

pub fn git_blame_line(root: &Path, relative_path: &str, line_1based: usize) -> Result<BlameLineInfo, DomainError> {
    let rel = validate_relative_path(relative_path)?;
    if has_sensitive_segment(&rel) {
        return Err(DomainError::new(ErrorCode::PermissionDenied, "sensitive file blocked"));
    }
    let line = line_1based.max(1);
    let range = format!("{line},{line}");
    let out = run_git(root, &["blame", "--porcelain", "-L", &range, "--", &rel], None)?;
    let text = String::from_utf8_lossy(&out);
    parse_blame_porcelain(&text)
}

pub fn parse_blame_porcelain(raw: &str) -> Result<BlameLineInfo, DomainError> {
    let mut lines = raw.lines();
    let header = lines
        .next()
        .ok_or_else(|| DomainError::new(ErrorCode::NotFound, "empty blame output"))?;
    let sha = header.split_whitespace().next().unwrap_or("").to_string();
    if sha.len() < 7 {
        return Err(DomainError::new(ErrorCode::StorageError, "malformed blame header"));
    }
    let uncommitted = sha.bytes().all(|b| b == b'0');
    let mut author = String::new();
    let mut author_time = 0i64;
    let mut summary = String::new();
    for line in lines {
        if let Some(v) = line.strip_prefix("author ") {
            author = v.trim().to_string();
        } else if let Some(v) = line.strip_prefix("author-time ") {
            author_time = v.trim().parse().unwrap_or(0);
        } else if let Some(v) = line.strip_prefix("summary ") {
            summary = v.trim().to_string();
        }
    }
    Ok(BlameLineInfo {
        uncommitted,
        short_hash: sha.chars().take(7).collect(),
        commit_hash: sha,
        author,
        author_time,
        summary,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_committed_and_uncommitted_porcelain_blame() {
        let committed = "0123456789abcdef0123456789abcdef01234567 1 1 1\nauthor Alice\nauthor-time 1730000000\nsummary feat: add helper\n\tdef foo():\n";
        let info = parse_blame_porcelain(committed).unwrap();
        assert!(!info.uncommitted);
        assert_eq!(info.short_hash, "0123456");
        assert_eq!(info.author, "Alice");
        assert_eq!(info.summary, "feat: add helper");

        let dirty = "0000000000000000000000000000000000000000 2 2 1\nauthor Not Committed Yet\nauthor-time 1730000001\nsummary Version of file\n\treturn 1\n";
        let dinfo = parse_blame_porcelain(dirty).unwrap();
        assert!(dinfo.uncommitted);
    }
}
