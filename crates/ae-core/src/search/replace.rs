//! Hash-checked safe batch replace preserving encoding & CRLF/LF newlines (`DEV-28-05`).

use super::{has_sensitive_segment, is_binary_prefix};
use crate::fs::document_service::validate_relative_path;
use ae_domain::sha256::sha256_prefixed;
use serde_json::{Value, json};
use std::fs;
use std::io::Write;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};

#[derive(Debug, Clone)]
pub struct ReplaceSpan {
    pub byte_start: usize,
    pub byte_end: usize,
    pub expected_slice: String,
    pub new_text: String,
}

#[derive(Debug, Clone)]
pub struct FileReplaceItem {
    pub relative_path: String,
    pub expected_file_hash: String,
    pub replacements: Vec<ReplaceSpan>,
}

#[derive(Debug, Clone)]
pub struct ReplaceErrorEntry {
    pub relative_path: String,
    pub reason: String,
}

#[derive(Debug, Clone)]
pub struct ReplaceReport {
    pub replaced_files: Vec<String>,
    pub total_replacements: usize,
    pub skipped_conflicts: Vec<ReplaceErrorEntry>,
    pub failed: Vec<ReplaceErrorEntry>,
}

impl ReplaceReport {
    pub fn to_json(&self) -> Value {
        json!({
            "replacedFiles": self.replaced_files,
            "totalReplacements": self.total_replacements,
            "skippedConflicts": self.skipped_conflicts.iter().map(|e| json!({
                "relativePath": e.relative_path,
                "reason": e.reason,
            })).collect::<Vec<_>>(),
            "failed": self.failed.iter().map(|e| json!({
                "relativePath": e.relative_path,
                "reason": e.reason,
            })).collect::<Vec<_>>(),
        })
    }
}

pub fn apply_workspace_replace(
    root: &Path,
    items: &[FileReplaceItem],
    recycle_temp: impl Fn(&Path) -> Result<(), ae_domain::error::DomainError>,
) -> ReplaceReport {
    let mut report = ReplaceReport {
        replaced_files: Vec::new(),
        total_replacements: 0,
        skipped_conflicts: Vec::new(),
        failed: Vec::new(),
    };
    let Ok(canon_root) = fs::canonicalize(root) else {
        report.failed.push(ReplaceErrorEntry {
            relative_path: String::new(),
            reason: "workspace root invalid".into(),
        });
        return report;
    };

    for item in items {
        if item.replacements.is_empty() {
            continue;
        }
        let rel = match validate_relative_path(&item.relative_path) {
            Ok(r) => r,
            Err(e) => {
                report.failed.push(ReplaceErrorEntry {
                    relative_path: item.relative_path.clone(),
                    reason: e.message,
                });
                continue;
            }
        };
        if has_sensitive_segment(&rel) {
            report.failed.push(ReplaceErrorEntry {
                relative_path: rel,
                reason: "sensitive file blocked by security policy".into(),
            });
            continue;
        }
        // A canonical Windows root can be a verbatim path. Use native separators
        // without interpreting each nested segment as a new drive-qualified path.
        if cfg!(windows) && rel.contains(':') {
            report.failed.push(ReplaceErrorEntry {
                relative_path: rel,
                reason: "path outside workspace".into(),
            });
            continue;
        }
        let target = canon_root.join(rel.replace('/', std::path::MAIN_SEPARATOR_STR));
        let Ok(canon_target) = fs::canonicalize(&target) else {
            report.failed.push(ReplaceErrorEntry {
                relative_path: rel,
                reason: "file not found".into(),
            });
            continue;
        };
        if !canon_target.starts_with(&canon_root) || canon_target != target || !canon_target.is_file() {
            report.failed.push(ReplaceErrorEntry {
                relative_path: rel,
                reason: "path outside workspace".into(),
            });
            continue;
        }
        let Ok(bytes) = fs::read(&canon_target) else {
            report.failed.push(ReplaceErrorEntry {
                relative_path: rel,
                reason: "failed to read file".into(),
            });
            continue;
        };
        if is_binary_prefix(&bytes) {
            report.failed.push(ReplaceErrorEntry {
                relative_path: rel,
                reason: "binary file rejected".into(),
            });
            continue;
        }
        let cur_hash = sha256_prefixed(&bytes);
        if cur_hash != item.expected_file_hash {
            report.skipped_conflicts.push(ReplaceErrorEntry {
                relative_path: rel,
                reason: "file changed on disk since search preview".into(),
            });
            continue;
        }
        let Ok(original) = std::str::from_utf8(&bytes) else {
            report.failed.push(ReplaceErrorEntry {
                relative_path: rel,
                reason: "file is not valid UTF-8".into(),
            });
            continue;
        };

        let mut text = original.to_owned();
        let mut spans = item.replacements.clone();
        spans.sort_by_key(|b| std::cmp::Reverse(b.byte_start));
        let mut prev_start = usize::MAX;
        let mut conflict = false;
        for sp in &spans {
            if sp.byte_start > sp.byte_end
                || sp.byte_end > text.len()
                || sp.byte_end > prev_start
                || !text.is_char_boundary(sp.byte_start)
                || !text.is_char_boundary(sp.byte_end)
                || text[sp.byte_start..sp.byte_end] != sp.expected_slice
            {
                conflict = true;
                break;
            }
            prev_start = sp.byte_start;
        }
        if conflict {
            report.skipped_conflicts.push(ReplaceErrorEntry {
                relative_path: rel,
                reason: "replacement span mismatch or overlap".into(),
            });
            continue;
        }
        for sp in &spans {
            text.replace_range(sp.byte_start..sp.byte_end, &sp.new_text);
        }

        // Never truncate a pre-existing sibling. Only recycle a temporary file
        // that this operation actually created, never a colliding path.
        static TEMP_ID: AtomicU64 = AtomicU64::new(0);
        let tmp = canon_target.with_file_name(format!(
            ".replace-{}-{}.tmp.aeditor", std::process::id(), TEMP_ID.fetch_add(1, Ordering::Relaxed)
        ));
        let mut created = false;
        let write = (|| -> std::io::Result<bool> {
            let permissions = fs::metadata(&canon_target)?.permissions();
            if permissions.readonly() {
                return Err(std::io::ErrorKind::PermissionDenied.into());
            }
            let mut out = fs::File::create_new(&tmp)?;
            created = true;
            out.set_permissions(permissions)?;
            out.write_all(text.as_bytes())?;
            drop(out);
            if fs::canonicalize(&target)? != canon_target || fs::read(&canon_target)? != bytes {
                return Ok(false);
            }
            fs::rename(&tmp, &canon_target)?;
            Ok(true)
        })();
        if !matches!(write, Ok(true)) {
            let cleanup_failed = created && recycle_temp(&tmp).is_err();
            let reason = match &write {
                _ if cleanup_failed => "temporary file cleanup failed".into(),
                Ok(_) => "file changed on disk since search preview".into(),
                Err(e) => format!("atomic write failed: {e}"),
            };
            let entry = ReplaceErrorEntry { relative_path: rel, reason };
            if !cleanup_failed && matches!(write, Ok(false)) {
                report.skipped_conflicts.push(entry);
            } else {
                report.failed.push(entry);
            }
            continue;
        }
        report.total_replacements += spans.len();
        report.replaced_files.push(rel);
    }
    report
}
