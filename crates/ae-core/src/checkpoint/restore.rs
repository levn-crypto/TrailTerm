//! One plan drives both the confirmation UI and the guarded restore.
use super::*;
use rusqlite::OptionalExtension;
use std::io::Write;
use std::path::PathBuf;

fn stale() -> DomainError {
    DomainError::new(ErrorCode::Conflict, "checkpoint_changed")
}

fn target(root: &Path, rel: &str) -> PathBuf {
    root.join(rel.replace('/', std::path::MAIN_SEPARATOR_STR))
}

// Only a genuine NotFound is a deletion. Permission errors, symlinks and
// oversized content must never turn into a future request to trash a file.
pub(super) fn read_current(root: &Path, rel: &str) -> Result<Option<Vec<u8>>, &'static str> {
    if validate_relative_path(rel).ok().as_deref() != Some(rel) || has_sensitive_segment(rel)
        || rel.split('/').any(|s| s.eq_ignore_ascii_case(".git") || (cfg!(windows) && (s.contains(':') || s.ends_with([' ', '.']))))
    {
        return Err("unsafe");
    }
    let mut path = root.to_path_buf();
    let mut parts = rel.split('/').peekable();
    while let Some(name) = parts.next() {
        path.push(name);
        let meta = match fs::symlink_metadata(&path) {
            Ok(m) => m,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(_) => return Err("read"),
        };
        if meta.is_symlink() || !path.canonicalize().is_ok_and(|actual| actual == path) {
            return Err("unsafe");
        }
        if parts.peek().is_some() {
            if !meta.is_dir() { return Err("unsafe"); }
        } else if !meta.is_file() {
            return Err("unsafe");
        } else if meta.len() > MAX_CHECKPOINT_FILE_BYTES {
            return Err("large");
        }
    }
    let bytes = fs::read(path).map_err(|_| "read")?;
    if bytes.len() as u64 > MAX_CHECKPOINT_FILE_BYTES { return Err("large"); }
    Ok(Some(bytes))
}

fn current_hash(root: &Path, rel: &str) -> Result<Option<String>, &'static str> {
    Ok(read_current(root, rel)?.map(|bytes| sha256_prefixed(&bytes)))
}

struct Change {
    path: String,
    before: Option<String>,
    after: Option<String>,
}

struct Plan {
    root: PathBuf,
    changes: Vec<Change>,
    summary: Value,
}

fn issue(path: &str, reason: &str) -> Value {
    json!({"path":path, "reason":reason})
}

fn plan(db: &StorageDb, ws: &str, dir: &Path, id: &str, paths: Option<&[String]>) -> Result<Plan, DomainError> {
    let root = dir.canonicalize().map_err(|_| stale())?;
    let base: Option<String> = db.conn.query_row(
        "SELECT base_git_head FROM local_checkpoints WHERE workspace_id=?1 AND checkpoint_id=?2",
        params![ws, id], |row| row.get(0),
    ).optional().map_err(storage_err)?.ok_or_else(stale)?;
    let (head, mut outside) = gather_candidate_paths(dir, None)?;
    let mut stmt = db.conn.prepare(
        "SELECT f.relative_path, f.existed, f.content_hash, length(b.source_bytes)
         FROM local_checkpoint_files f LEFT JOIN source_blobs b ON b.content_hash=f.content_hash
         WHERE f.workspace_id=?1 AND f.checkpoint_id=?2 ORDER BY f.relative_path"
    ).map_err(storage_err)?;
    let mut rows = stmt.query(params![ws, id]).map_err(storage_err)?;
    let mut changes = Vec::new();
    let mut writes = Vec::new();
    let mut overwrites = Vec::new();
    let mut trash = Vec::new();
    let mut unchanged = Vec::new();
    let mut skipped = Vec::new();
    let mut evidence = Vec::new();
    while let Some(row) = rows.next().map_err(storage_err)? {
        let path: String = row.get(0).map_err(storage_err)?;
        if paths.is_some_and(|p| !p.contains(&path)) { continue; }
        outside.remove(&path);
        let existed: bool = row.get(1).map_err(storage_err)?;
        let after: Option<String> = row.get(2).map_err(storage_err)?;
        let size: Option<i64> = row.get(3).map_err(storage_err)?;
        if existed != after.is_some() || existed && size.is_none_or(|n| n > MAX_CHECKPOINT_FILE_BYTES as i64) {
            skipped.push(issue(&path, "blob"));
            continue;
        }
        let before = match current_hash(&root, &path) {
            Ok(h) => h,
            Err(reason) => { skipped.push(issue(&path, reason)); continue; }
        };
        if before == after {
            unchanged.push(path);
            continue;
        }
        if existed && before.is_some() { overwrites.push(path.clone()); }
        if existed { writes.push(path.clone()); } else { trash.push(path.clone()); }
        evidence.push(json!([path, before, after]));
        changes.push(Change { path, before, after });
    }
    let mut summary = json!({
        "baseHead":base, "currentHead":head, "writes":writes, "overwrites":overwrites, "trash":trash,
        "unchanged":unchanged, "outside":outside, "skipped":skipped,
    });
    summary["revision"] = json!(sha256_prefixed(json!([ws, id, summary, evidence]).to_string().as_bytes()));
    Ok(Plan { root, changes, summary })
}

pub fn checkpoint_preview(
    db: &StorageDb, ws: &str, dir: &Path, id: &str, paths: Option<&[String]>,
) -> Result<Value, DomainError> {
    Ok(plan(db, ws, dir, id, paths)?.summary)
}

pub struct CheckpointRestoreReport {
    pub restored_checkpoint_id: String,
    pub pre_restore_checkpoint_id: String,
    pub restored_files: Vec<String>,
    pub removed_files: Vec<String>,
    pub failed: Vec<Value>,
}

impl CheckpointRestoreReport {
    pub fn to_json(&self) -> Value {
        json!({
            "restoredCheckpointId":self.restored_checkpoint_id,
            "preRestoreCheckpointId":self.pre_restore_checkpoint_id,
            "restoredFiles":self.restored_files, "removedFiles":self.removed_files,
            "failed":self.failed,
        })
    }
}

fn apply_change(
    db: &StorageDb, ws: &str, root: &Path, backup: &str, change: &Change,
    recycle: &mut impl FnMut(&Path) -> Result<(), String>,
) -> Result<(), &'static str> {
    let rel = &change.path;
    let saved: Option<String> = db.conn.query_row(
        "SELECT content_hash FROM local_checkpoint_files WHERE workspace_id=?1 AND checkpoint_id=?2 AND relative_path=?3",
        params![ws, backup, rel], |row| row.get(0),
    ).map_err(|_| "backup")?;
    if saved != change.before || current_hash(root, rel)? != saved { return Err("changed"); }
    // Deduplicated blobs may predate this backup. Verify recoverability before replacing or recycling.
    if let Some(hash) = &saved {
        let bytes: Vec<u8> = db.conn.query_row(
            "SELECT source_bytes FROM source_blobs WHERE content_hash=?1 AND length(source_bytes)<=?2",
            params![hash, MAX_CHECKPOINT_FILE_BYTES as i64], |row| row.get(0),
        ).map_err(|_| "backup")?;
        if sha256_prefixed(&bytes) != *hash { return Err("backup"); }
    }
    let abs = target(root, rel);
    let Some(hash) = &change.after else {
        if current_hash(root, rel)? != saved { return Err("changed"); }
        return recycle(&abs).map_err(|_| "trash");
    };
    let bytes: Vec<u8> = db.conn.query_row(
        "SELECT source_bytes FROM source_blobs WHERE content_hash=?1",
        params![hash], |row| row.get(0),
    ).map_err(|_| "blob")?;
    if sha256_prefixed(&bytes) != *hash { return Err("blob"); }
    let parent = abs.parent().ok_or("unsafe")?;
    fs::create_dir_all(parent).map_err(|_| "write")?;
    let tmp = parent.join(format!(".ae-cp-{}.tmp", now_unix_nanos()));
    let mut output = fs::File::create_new(&tmp).map_err(|_| "write")?;
    let result = (|| {
        if saved.is_some() {
            let permissions = fs::metadata(&abs).map_err(|_| "read")?.permissions();
            if permissions.readonly() { return Err("write"); }
            output.set_permissions(permissions).map_err(|_| "write")?;
        }
        output.write_all(&bytes).map_err(|_| "write")?;
        drop(output);
        if current_hash(root, rel)? != saved { return Err("changed"); }
        fs::rename(&tmp, &abs).map_err(|_| "write")
    })();
    if result.is_err() && recycle(&tmp).is_err() { return Err("cleanup"); }
    result
}

pub fn checkpoint_restore(
    db: &mut StorageDb, ws: &str, dir: &Path, id: &str, paths: Option<&[String]>,
    revision: &str, mut recycle: impl FnMut(&Path) -> Result<(), String>,
) -> Result<CheckpointRestoreReport, DomainError> {
    let plan = plan(db, ws, dir, id, paths)?;
    if plan.summary["revision"] != revision || plan.changes.is_empty() { return Err(stale()); }
    let touch: Vec<_> = plan.changes.iter().map(|c| c.path.clone()).collect();
    let pre = checkpoint_create(db, ws, dir, Some(&format!("pre-restore before {id}")), "pre_restore", Some(&touch))?;
    let mut report = CheckpointRestoreReport {
        restored_checkpoint_id: id.to_string(),
        pre_restore_checkpoint_id: pre.checkpoint_id,
        restored_files: Vec::new(),
        removed_files: Vec::new(),
        failed: Vec::new(),
    };
    if pre.base_git_head != plan.summary["currentHead"].as_str().map(str::to_owned) {
        return Err(stale());
    }
    for change in plan.changes {
        match apply_change(db, ws, &plan.root, &report.pre_restore_checkpoint_id, &change, &mut recycle) {
            Ok(()) if change.after.is_some() => report.restored_files.push(change.path),
            Ok(()) => report.removed_files.push(change.path),
            Err(reason) => report.failed.push(issue(&change.path, reason)),
        }
    }
    Ok(report)
}
