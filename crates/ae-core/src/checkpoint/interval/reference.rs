//! Explicit references for messages without a contemporaneous disk baseline.
use super::*;
use crate::checkpoint::{MAX_CHECKPOINT_FILE_BYTES, checkpoint_list};
use crate::storage::StorageDb;
use ae_domain::sha256::sha256_prefixed;

fn text(bytes: Vec<u8>, budget: &mut usize) -> Content {
    if bytes.len() <= *budget
        && !bytes.contains(&0)
        && let Ok(value) = String::from_utf8(bytes)
    {
        *budget -= value.len();
        Content::Text(value)
    } else {
        Content::Unknown
    }
}

fn empty(root: &Path) -> Interval {
    Interval {
        root: root.to_owned(),
        branch: String::new(),
        head: String::new(),
        files: BTreeMap::new(),
        dirty: BTreeSet::new(),
        bytes: 0,
    }
}

pub fn checkpoint_reference(
    db: &StorageDb,
    ws: &str,
    root: &Path,
    before: Option<i64>,
) -> Option<Value> {
    let root = root.canonicalize().ok()?;
    // Checkpoint clocks are second-resolution. Never assume ordering within one second.
    let Some(cp) = checkpoint_list(db, ws, 30)
        .ok()?
        .into_iter()
        .find(|cp| cp.file_count > 0 && before.is_none_or(|time| cp.created_at < time))
    else {
        return Some(Value::Null);
    };
    let mut old = empty(&root);
    let mut now = empty(&root);
    let mut budget = LIMIT;
    let mut stmt = db
        .conn
        .prepare(
            "SELECT f.relative_path, f.existed, f.content_hash,
            CASE WHEN length(b.source_bytes)<=?3 THEN b.source_bytes END
         FROM local_checkpoint_files f LEFT JOIN source_blobs b ON b.content_hash=f.content_hash
         WHERE f.workspace_id=?1 AND f.checkpoint_id=?2 ORDER BY f.relative_path",
        )
        .ok()?;
    let mut rows = stmt
        .query(rusqlite::params![
            ws,
            cp.checkpoint_id,
            MAX_CHECKPOINT_FILE_BYTES as i64
        ])
        .ok()?;
    while let Some(row) = rows.next().ok()? {
        let path: String = row.get(0).ok()?;
        if has_sensitive_segment(&path) {
            continue;
        }
        if now.files.len() >= FILES {
            return None;
        }
        let hash: Option<String> = row.get(2).ok()?;
        let original = match (
            row.get::<_, bool>(1).ok()?,
            hash,
            row.get::<_, Option<Vec<u8>>>(3).ok()?,
        ) {
            (false, None, None) => Content::Missing,
            (true, Some(hash), Some(bytes)) if sha256_prefixed(&bytes) == hash => {
                text(bytes, &mut budget)
            }
            _ => Content::Unknown,
        };
        let current = match read_current(&root, &path) {
            Ok(Some(bytes)) => text(bytes, &mut budget),
            Ok(None) => Content::Missing,
            Err(_) => Content::Unknown,
        };
        old.files.insert(path.clone(), original);
        now.files.insert(path, current);
    }
    if now.files.is_empty() {
        return None;
    }
    Some(
        json!({"createdAt":cp.created_at,"count":now.files.len(),"head":cp.base_git_head,
        "report":old.report(&now)?}),
    )
}

pub fn head_reference(root: &Path) -> Option<Value> {
    let mut now = Interval::capture(root)?;
    now.files.retain(|path, _| now.dirty.contains(path));
    let mut old = empty(&now.root);
    let tree = run_git(&now.root, &["ls-tree", "-rlz", &now.head], None).ok()?;
    let mut budget = LIMIT;
    let mut reads = 0;
    for item in std::str::from_utf8(&tree).ok()?.split_terminator('\0') {
        let (meta, path) = item.split_once('\t')?;
        if !now.files.contains_key(path) || has_sensitive_segment(path) {
            continue;
        }
        let mut parts = meta.split_ascii_whitespace();
        let mode = parts.next()?;
        let kind = parts.next()?;
        let oid = parts.next()?;
        let size = parts.next()?.parse::<usize>().ok();
        let original = if matches!(mode, "100644" | "100755")
            && kind == "blob"
            && size.is_some_and(|n| n <= budget && n <= MAX_CHECKPOINT_FILE_BYTES as usize)
            && reads < 100
        {
            reads += 1;
            run_git(
                &now.root,
                &["-c", "protocol.allow=never", "cat-file", "blob", oid],
                None,
            )
            .map_or(Content::Unknown, |data| text(data, &mut budget))
        } else {
            Content::Unknown
        };
        old.files.insert(path.to_owned(), original);
    }
    Some(json!({"head":now.head, "count":now.files.len(), "report":old.report(&now)?}))
}
