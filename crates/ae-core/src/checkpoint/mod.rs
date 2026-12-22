//! Local AI Safety Checkpoints (`DEV-29.1`): content-addressed snapshots reusing `source_blobs`,
//! mandatory `pre_restore` safety belt, and checkpoint incremental diff.

pub mod diff;
pub mod interval;

use crate::fs::document_service::validate_relative_path;
mod restore;
pub use restore::{checkpoint_preview, checkpoint_restore, CheckpointRestoreReport};
use crate::search::{has_sensitive_segment, is_excluded_dir_name, is_sensitive_file_name};
use crate::storage::{StorageDb, storage_err};
use ae_domain::error::{DomainError, ErrorCode};
use ae_domain::sha256::sha256_prefixed;
use rusqlite::params;
use serde_json::{Value, json};
use std::collections::BTreeSet;
use std::fs;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

pub const MAX_CHECKPOINTS_PER_WS: usize = 30;
pub const AUTO_BATCH_MIN_FILES: usize = 2;
pub const AUTO_BATCH_COOLDOWN_SECS: i64 = 60;
const MAX_CHECKPOINT_FILE_BYTES: u64 = 2 * 1024 * 1024;
const MAX_NON_GIT_FILES: usize = 400;

/// Re-read a note's target from disk without opening or modifying an editor session.
pub fn review_note_source(root: &Path, path: &str) -> Option<String> {
    let bytes = restore::read_current(&root.canonicalize().ok()?, path).ok()??;
    if bytes.contains(&0) {
        return None;
    }
    String::from_utf8(bytes).ok()
}

#[derive(Debug, Clone)]
pub struct CheckpointSummary {
    pub checkpoint_id: String,
    pub label: String,
    pub trigger_kind: String,
    pub base_git_head: Option<String>,
    pub snapshot_id: Option<String>,
    pub created_at: i64,
    pub file_count: usize,
    pub files: Vec<String>,
}

impl CheckpointSummary {
    pub fn to_json(&self) -> Value {
        json!({
            "checkpointId": self.checkpoint_id,
            "label": self.label,
            "triggerKind": self.trigger_kind,
            "baseGitHead": self.base_git_head,
            "snapshotId": self.snapshot_id,
            "createdAt": self.created_at,
            "fileCount": self.file_count,
            "files": self.files,
        })
    }
}



fn now_unix_secs() -> i64 {
    i64::try_from(
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs(),
    )
    .unwrap_or(0)
}

fn now_unix_nanos() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos()
}

fn collect_non_git_files(root: &Path, dir: &Path, out: &mut BTreeSet<String>) {
    if out.len() >= MAX_NON_GIT_FILES {
        return;
    }
    let Ok(entries) = fs::read_dir(dir) else { return };
    for entry in entries.flatten() {
        if out.len() >= MAX_NON_GIT_FILES {
            return;
        }
        let path = entry.path();
        let Ok(ft) = entry.file_type() else { continue };
        if ft.is_symlink() {
            continue;
        }
        let Some(name) = path.file_name().and_then(|s| s.to_str()) else { continue };
        if ft.is_dir() {
            if !is_excluded_dir_name(name) && !name.starts_with(".ae-") {
                collect_non_git_files(root, &path, out);
            }
        } else if ft.is_file()
            && !is_sensitive_file_name(name)
            && let Ok(rel) = path.strip_prefix(root)
        {
            let norm = rel.to_string_lossy().replace('\\', "/");
            if !has_sensitive_segment(&norm) {
                out.insert(norm);
            }
        }
    }
}

fn gather_candidate_paths(root: &Path, extra_paths: Option<&[String]>) -> Result<(Option<String>, BTreeSet<String>), DomainError> {
    let mut paths = BTreeSet::new();
    let mut base_head = None;
    let status = crate::git_ops::local_git_safe(root, &[
        "status", "--porcelain=v2", "--branch", "--no-renames", "--untracked-files=all", "-z",
    ]);
    if let Ok(raw) = status {
        let prefix = crate::git_ops::local_git_safe(root, &["rev-parse", "--show-prefix"])?;
        let prefix = std::str::from_utf8(&prefix)
            .map_err(|_| DomainError::new(ErrorCode::InvalidArgument, "invalid git prefix"))?
            .trim_end_matches(['\r', '\n']);
        let st = crate::git_ops::parse_porcelain_v2_z(&raw);
        base_head = st.head_commit;
        for f in st.staged.into_iter().chain(st.unstaged) {
            if let Some(rel) = f.relative_path.strip_prefix(prefix) && !has_sensitive_segment(&f.relative_path) {
                paths.insert(rel.to_owned());
            }
        }
    } else if !root.ancestors().any(|p| p.join(".git").exists()) {
        collect_non_git_files(root, root, &mut paths);
    } else {
        status?;
    }
    if let Some(extras) = extra_paths {
        for raw in extras {
            if let Ok(clean) = validate_relative_path(raw)
                && !has_sensitive_segment(&clean)
            {
                paths.insert(clean);
            }
        }
    }
    Ok((base_head, paths))
}

pub fn checkpoint_create(
    db: &mut StorageDb,
    workspace_id: &str,
    workspace_root: &Path,
    label: Option<&str>,
    trigger_kind: &str,
    extra_paths: Option<&[String]>,
) -> Result<CheckpointSummary, DomainError> {
    if !matches!(trigger_kind, "manual" | "auto_batch" | "pre_restore") {
        return Err(DomainError::new(
            ErrorCode::InvalidArgument,
            format!("invalid trigger_kind '{trigger_kind}'"),
        ));
    }
    let (base_git_head, mut paths) = gather_candidate_paths(workspace_root, extra_paths)?;
    // Undoing a restore must never roll back unrelated edits made afterwards.
    if trigger_kind == "pre_restore" && let Some(selected) = extra_paths {
        paths.retain(|p| selected.contains(p));
    }
    let root = workspace_root.canonicalize().map_err(|e| DomainError::new(ErrorCode::StorageError, e.to_string()))?;
    let snapshot_id = db.workspace_head_and_epoch(workspace_id).ok().and_then(|(h, _)| h);
    let created_at = now_unix_secs();
    let checkpoint_id = format!("cp-{}-{}", created_at, now_unix_nanos());
    let final_label = label
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .unwrap_or_else(|| format!("{trigger_kind}: {} files", paths.len()));

    let tx = db.conn.unchecked_transaction().map_err(storage_err)?;
    tx.execute(
        "INSERT INTO local_checkpoints (workspace_id, checkpoint_id, label, trigger_kind, base_git_head, snapshot_id, created_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        params![
            workspace_id,
            &checkpoint_id,
            &final_label,
            trigger_kind,
            base_git_head.as_deref(),
            snapshot_id.as_deref(),
            created_at,
        ],
    )
    .map_err(storage_err)?;

    let mut stored_files = Vec::new();
    for rel in &paths {
        let Ok(current) = restore::read_current(&root, rel) else { continue };
        if let Some(bytes) = current {
            let hash = sha256_prefixed(&bytes);
            tx.execute(
                "INSERT OR IGNORE INTO source_blobs (content_hash, source_bytes) VALUES (?1, ?2)",
                params![&hash, &bytes],
            )
            .map_err(storage_err)?;
            tx.execute(
                "INSERT INTO local_checkpoint_files (workspace_id, checkpoint_id, relative_path, existed, content_hash)
                 VALUES (?1, ?2, ?3, 1, ?4)",
                params![workspace_id, &checkpoint_id, rel, &hash],
            )
            .map_err(storage_err)?;
            stored_files.push(rel.clone());
        } else {
            tx.execute(
                "INSERT INTO local_checkpoint_files (workspace_id, checkpoint_id, relative_path, existed, content_hash)
                 VALUES (?1, ?2, ?3, 0, NULL)",
                params![workspace_id, &checkpoint_id, rel],
            )
            .map_err(storage_err)?;
            stored_files.push(rel.clone());
        }
    }

    let final_label = if stored_files.len() != paths.len() && label.is_none_or(|s| s.trim().is_empty()) {
        let actual = format!("{trigger_kind}: {} files", stored_files.len());
        tx.execute("UPDATE local_checkpoints SET label=?1 WHERE workspace_id=?2 AND checkpoint_id=?3",
            params![&actual, workspace_id, &checkpoint_id]).map_err(storage_err)?;
        actual
    } else {
        final_label
    };
    // FIFO retention: keep at most MAX_CHECKPOINTS_PER_WS per workspace
    tx.execute(
        "DELETE FROM local_checkpoints
         WHERE workspace_id = ?1
           AND checkpoint_id NOT IN (
             SELECT checkpoint_id FROM local_checkpoints
             WHERE workspace_id = ?1
             ORDER BY created_at DESC, rowid DESC
             LIMIT ?2
           )",
        params![workspace_id, MAX_CHECKPOINTS_PER_WS as i64],
    )
    .map_err(storage_err)?;
    tx.commit().map_err(storage_err)?;

    Ok(CheckpointSummary {
        checkpoint_id,
        label: final_label,
        trigger_kind: trigger_kind.to_string(),
        base_git_head,
        snapshot_id,
        created_at,
        file_count: stored_files.len(),
        files: stored_files,
    })
}

pub fn maybe_create_auto_checkpoint(
    db: &mut StorageDb,
    workspace_id: &str,
    workspace_root: &Path,
    changed_paths: &[String],
) -> Result<Option<CheckpointSummary>, DomainError> {
    let valid_count = changed_paths
        .iter()
        .filter(|p| !has_sensitive_segment(p))
        .count();
    if valid_count < AUTO_BATCH_MIN_FILES {
        return Ok(None);
    }
    let last_ts: Option<i64> = db
        .conn
        .query_row(
            "SELECT created_at FROM local_checkpoints WHERE workspace_id=?1 ORDER BY created_at DESC, rowid DESC LIMIT 1",
            params![workspace_id],
            |r| r.get(0),
        )
        .ok();
    let now = now_unix_secs();
    if let Some(ts) = last_ts
        && now - ts < AUTO_BATCH_COOLDOWN_SECS
    {
        return Ok(None);
    }
    let label = format!("auto: {valid_count} files changed");
    checkpoint_create(db, workspace_id, workspace_root, Some(&label), "auto_batch", Some(changed_paths))
        .map(Some)
}

pub fn checkpoint_list(
    db: &StorageDb,
    workspace_id: &str,
    limit: usize,
) -> Result<Vec<CheckpointSummary>, DomainError> {
    let cap = limit.clamp(1, MAX_CHECKPOINTS_PER_WS) as i64;
    let mut stmt = db
        .conn
        .prepare(
            "SELECT checkpoint_id, label, trigger_kind, base_git_head, snapshot_id, created_at
             FROM local_checkpoints
             WHERE workspace_id = ?1
             ORDER BY created_at DESC, rowid DESC
             LIMIT ?2",
        )
        .map_err(storage_err)?;
    let rows: Vec<CheckpointSummary> = stmt
        .query_map(params![workspace_id, cap], |r| {
            Ok(CheckpointSummary {
                checkpoint_id: r.get(0)?,
                label: r.get(1)?,
                trigger_kind: r.get(2)?,
                base_git_head: r.get(3)?,
                snapshot_id: r.get(4)?,
                created_at: r.get(5)?,
                file_count: 0,
                files: Vec::new(),
            })
        })
        .map_err(storage_err)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(storage_err)?;

    let mut out = Vec::with_capacity(rows.len());
    for mut item in rows {
        let mut fstmt = db
            .conn
            .prepare(
                "SELECT relative_path FROM local_checkpoint_files
                 WHERE workspace_id = ?1 AND checkpoint_id = ?2
                 ORDER BY relative_path ASC",
            )
            .map_err(storage_err)?;
        let files: Vec<String> = fstmt
            .query_map(params![workspace_id, &item.checkpoint_id], |r| r.get(0))
            .map_err(storage_err)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(storage_err)?;
        item.file_count = files.len();
        item.files = files;
        out.push(item);
    }
    Ok(out)
}



pub fn checkpoint_delete(
    db: &mut StorageDb,
    workspace_id: &str,
    checkpoint_id: &str,
) -> Result<bool, DomainError> {
    let deleted = db
        .conn
        .execute(
            "DELETE FROM local_checkpoints WHERE workspace_id = ?1 AND checkpoint_id = ?2",
            params![workspace_id, checkpoint_id],
        )
        .map_err(storage_err)?;
    Ok(deleted > 0)
}

pub fn checkpoint_clear_all(
    db: &mut StorageDb,
    workspace_id: &str,
) -> Result<usize, DomainError> {
    let deleted = db
        .conn
        .execute(
            "DELETE FROM local_checkpoints WHERE workspace_id = ?1",
            params![workspace_id],
        )
        .map_err(storage_err)?;
    Ok(deleted)
}
