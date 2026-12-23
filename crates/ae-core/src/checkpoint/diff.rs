//! Incremental diff between current workspace and a saved Checkpoint (`DEV-29-02`).
//! Outputs the exact same `GitDiffReport` shape so the Side-by-Side Diff Viewer renders it seamlessly.

use crate::git_diff::{DiffFile, DiffHunk, DiffLine, GitDiffReport};
use crate::git_ops::get_git_status_summary;
use crate::search::has_sensitive_segment;
use crate::storage::{StorageDb, storage_err};
use ae_domain::error::DomainError;
use rusqlite::params;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;

const MAX_LCS_LINES: usize = 2500;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Op {
    Eq(usize, usize),
    Del(usize),
    Add(usize),
}

fn diff_lines_ops(old: &[&str], new: &[&str]) -> Vec<Op> {
    // Trim common prefix & suffix first for speed
    let mut pre = 0usize;
    let min_len = old.len().min(new.len());
    while pre < min_len && old[pre] == new[pre] {
        pre += 1;
    }
    let mut suf = 0usize;
    while suf < min_len - pre && old[old.len() - 1 - suf] == new[new.len() - 1 - suf] {
        suf += 1;
    }

    let mut ops = Vec::with_capacity(old.len().max(new.len()));
    for i in 0..pre {
        ops.push(Op::Eq(i, i));
    }

    let mid_old = &old[pre..old.len() - suf];
    let mid_new = &new[pre..new.len() - suf];

    if mid_old.is_empty() {
        for j in 0..mid_new.len() {
            ops.push(Op::Add(pre + j));
        }
    } else if mid_new.is_empty() {
        for i in 0..mid_old.len() {
            ops.push(Op::Del(pre + i));
        }
    } else if mid_old.len() * mid_new.len() > MAX_LCS_LINES * MAX_LCS_LINES {
        for i in 0..mid_old.len() {
            ops.push(Op::Del(pre + i));
        }
        for j in 0..mid_new.len() {
            ops.push(Op::Add(pre + j));
        }
    } else {
        let m = mid_old.len();
        let n = mid_new.len();
        let mut dp = vec![vec![0u32; n + 1]; m + 1];
        for i in (0..m).rev() {
            for j in (0..n).rev() {
                dp[i][j] = if mid_old[i] == mid_new[j] {
                    dp[i + 1][j + 1] + 1
                } else {
                    dp[i + 1][j].max(dp[i][j + 1])
                };
            }
        }
        let (mut i, mut j) = (0usize, 0usize);
        while i < m && j < n {
            if mid_old[i] == mid_new[j] {
                ops.push(Op::Eq(pre + i, pre + j));
                i += 1;
                j += 1;
            } else if dp[i + 1][j] >= dp[i][j + 1] {
                ops.push(Op::Del(pre + i));
                i += 1;
            } else {
                ops.push(Op::Add(pre + j));
                j += 1;
            }
        }
        while i < m {
            ops.push(Op::Del(pre + i));
            i += 1;
        }
        while j < n {
            ops.push(Op::Add(pre + j));
            j += 1;
        }
    }

    for k in 0..suf {
        ops.push(Op::Eq(old.len() - suf + k, new.len() - suf + k));
    }
    ops
}

pub(super) fn build_diff_file(rel: &str, old_opt: Option<&str>, new_opt: Option<&str>) -> Option<DiffFile> {
    let old_text = old_opt.unwrap_or("");
    let new_text = new_opt.unwrap_or("");
    if old_opt.is_some() && new_opt.is_some() && old_text == new_text {
        return None;
    }
    let old_lines: Vec<&str> = if old_opt.is_some() { old_text.lines().collect() } else { Vec::new() };
    let new_lines: Vec<&str> = if new_opt.is_some() { new_text.lines().collect() } else { Vec::new() };
    let ops = diff_lines_ops(&old_lines, &new_lines);

    let mut change_indices = Vec::new();
    for (idx, op) in ops.iter().enumerate() {
        if !matches!(op, Op::Eq(_, _)) {
            change_indices.push(idx);
        }
    }
    if change_indices.is_empty() {
        return None;
    }

    let ctx = 3usize;
    let mut ranges: Vec<(usize, usize)> = Vec::new();
    for idx in change_indices {
        let start = idx.saturating_sub(ctx);
        let end = (idx + ctx + 1).min(ops.len());
        if let Some(last) = ranges.last_mut()
            && start <= last.1
        {
            last.1 = last.1.max(end);
        } else {
            ranges.push((start, end));
        }
    }

    let mut added_lines = 0usize;
    let mut removed_lines = 0usize;
    let mut hunks = Vec::new();
    for (s, e) in ranges {
        let mut lines = Vec::new();
        let mut old_start: Option<usize> = None;
        let mut new_start: Option<usize> = None;
        let mut old_count = 0usize;
        let mut new_count = 0usize;
        for &op in &ops[s..e] {
            match op {
                Op::Eq(oi, ni) => {
                    old_start.get_or_insert(oi + 1);
                    new_start.get_or_insert(ni + 1);
                    old_count += 1;
                    new_count += 1;
                    lines.push(DiffLine {
                        kind: "context",
                        old_line: Some(oi + 1),
                        new_line: Some(ni + 1),
                        text: old_lines[oi].to_string(),
                    });
                }
                Op::Del(oi) => {
                    old_start.get_or_insert(oi + 1);
                    old_count += 1;
                    removed_lines += 1;
                    lines.push(DiffLine {
                        kind: "del",
                        old_line: Some(oi + 1),
                        new_line: None,
                        text: old_lines[oi].to_string(),
                    });
                }
                Op::Add(ni) => {
                    new_start.get_or_insert(ni + 1);
                    new_count += 1;
                    added_lines += 1;
                    lines.push(DiffLine {
                        kind: "add",
                        old_line: None,
                        new_line: Some(ni + 1),
                        text: new_lines[ni].to_string(),
                    });
                }
            }
        }
        let os = old_start.unwrap_or(0);
        let ns = new_start.unwrap_or(0);
        hunks.push(DiffHunk {
            header: format!("@@ -{os},{old_count} +{ns},{new_count} @@"),
            old_start: os,
            old_count,
            new_start: ns,
            new_count,
            lines,
        });
    }

    let status = match (old_opt.is_some(), new_opt.is_some()) {
        (false, true) => "A",
        (true, false) => "D",
        _ => "M",
    };

    Some(DiffFile {
        relative_path: rel.to_string(),
        status: status.to_string(),
        added_lines,
        removed_lines,
        hunks,
    })
}

pub fn compute_checkpoint_diff(
    db: &StorageDb,
    workspace_id: &str,
    workspace_root: &Path,
    checkpoint_id: &str,
) -> Result<GitDiffReport, DomainError> {
    let mut stmt = db
        .conn
        .prepare(
            "SELECT f.relative_path, f.existed, b.source_bytes
             FROM local_checkpoint_files f
             LEFT JOIN source_blobs b ON b.content_hash = f.content_hash
             WHERE f.workspace_id = ?1 AND f.checkpoint_id = ?2",
        )
        .map_err(storage_err)?;
    let mut cp_map: BTreeMap<String, Option<String>> = BTreeMap::new();
    let rows = stmt
        .query_map(params![workspace_id, checkpoint_id], |r| {
            let rel: String = r.get(0)?;
            let existed: i64 = r.get(1)?;
            let blob: Option<Vec<u8>> = r.get(2)?;
            Ok((rel, existed, blob))
        })
        .map_err(storage_err)?;
    for row in rows {
        let (rel, existed, blob) = row.map_err(storage_err)?;
        if existed == 1 {
            let text = blob
                .map(|b| String::from_utf8_lossy(&b).into_owned())
                .unwrap_or_default();
            cp_map.insert(rel, Some(text));
        } else {
            cp_map.insert(rel, None);
        }
    }

    let mut all_paths: BTreeSet<String> = cp_map.keys().cloned().collect();
    let mut is_git = false;
    if let Ok(st) = get_git_status_summary(workspace_root) {
        is_git = st.is_git_repo;
        for f in st.staged.into_iter().chain(st.unstaged) {
            if !has_sensitive_segment(&f.relative_path) {
                all_paths.insert(f.relative_path);
            }
        }
    }

    let mut files = Vec::new();
    for rel in all_paths {
        let abs = workspace_root.join(&rel);
        let cur_text = fs::read(&abs)
            .ok()
            .map(|b| String::from_utf8_lossy(&b).into_owned());
        let old_text = if let Some(stored) = cp_map.get(&rel) {
            stored.clone()
        } else if is_git {
            // File was untouched at checkpoint time -> fall back to HEAD blob via git show
            crate::git_ops::run_git(workspace_root, &["show", &format!("HEAD:{rel}")], None)
                .ok()
                .map(|b| String::from_utf8_lossy(&b).into_owned())
        } else {
            None
        };
        if let Some(df) = build_diff_file(&rel, old_text.as_deref(), cur_text.as_deref()) {
            files.push(df);
        }
    }

    Ok(GitDiffReport {
        workspace_id: workspace_id.to_string(),
        is_git_repo: is_git,
        head_commit: Some(checkpoint_id.to_string()),
        files,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::checkpoint::{checkpoint_create, checkpoint_list, checkpoint_restore};
    use std::time::{SystemTime, UNIX_EPOCH};

    fn make_temp_dir(tag: &str) -> std::path::PathBuf {
        let nonce = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
        let dir = crate::test_temp_dir().join(format!("ae-cp-{tag}-{nonce}"));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn preview_limits_restore_to_recorded_changes_and_reports_partial_failure() {
        use crate::checkpoint::checkpoint_preview;
        use serde_json::json;
        use crate::git_ops::run_git;
        let dir = make_temp_dir("coverage");
        let ws = dir.join("project");
        fs::create_dir(&ws).unwrap();
        let git = |args: &[&str]| run_git(&ws, args, None).unwrap();
        git(&["init", "-q"]);
        git(&["config", "user.name", "Test"]);
        git(&["config", "user.email", "test@example.invalid"]);
        fs::write(ws.join("a.txt"), "old").unwrap();
        fs::write(ws.join("b.txt"), "old").unwrap();
        git(&["add", "a.txt", "b.txt"]);
        git(&["commit", "-qm", "initial"]);
        let mut db = StorageDb::open_read_write(&dir.join("cp.sqlite")).unwrap();
        db.conn.execute("INSERT INTO workspaces (workspace_id, epoch, last_event_seq) VALUES ('ws',0,0)", []).unwrap();
        let empty = checkpoint_create(&mut db, "ws", &ws, None, "manual", None).unwrap();
        assert_eq!(empty.file_count, 0);
        assert!(checkpoint_restore(&mut db,"ws",&ws,&empty.checkpoint_id,None,"", |_| panic!()).is_err());
        assert_eq!(checkpoint_list(&db, "ws", 10).unwrap().len(), 1);
        fs::rename(ws.join("a.txt"), dir.join("a.txt")).unwrap();
        fs::write(ws.join("b.txt"), "saved").unwrap();
        let cp = checkpoint_create(&mut db, "ws", &ws, None, "manual", None).unwrap();
        git(&["add", "-A"]);
        git(&["commit", "-qm", "new head"]);
        fs::write(ws.join("a.txt"), "recreated").unwrap();
        fs::write(ws.join("b.txt"), "external").unwrap();
        fs::write(ws.join("extra.txt"), "untouched").unwrap();
        let p = checkpoint_preview(&db, "ws", &ws, &cp.checkpoint_id, None).unwrap();
        assert_ne!(p["baseHead"], p["currentHead"]);
        assert_eq!(p["writes"], json!(["b.txt"]));
        assert_eq!(p["overwrites"], json!(["b.txt"]));
        assert_eq!(p["trash"], json!(["a.txt"]));
        assert_eq!(p["outside"], json!(["extra.txt"]));
        let revision = p["revision"].as_str().unwrap();
        fs::write(ws.join("b.txt"), "changed after preview").unwrap();
        assert!(checkpoint_restore(&mut db, "ws", &ws, &cp.checkpoint_id, None, revision, |_| panic!()).is_err());
        assert_eq!(checkpoint_list(&db, "ws", 10).unwrap().len(), 2);
        fs::write(ws.join("b.txt"), "external").unwrap();
        // Simulate an editor saving the next file after backup, while the first is being processed.
        let raced = checkpoint_restore(&mut db, "ws", &ws, &cp.checkpoint_id, None, revision, |_| {
            fs::write(ws.join("b.txt"), "saved during restore").unwrap();
            Err("trash unavailable".into())
        }).unwrap();
        assert!(raced.failed.contains(&json!({"path":"b.txt","reason":"changed"})));
        assert_eq!(fs::read(ws.join("b.txt")).unwrap(), b"saved during restore");
        fs::write(ws.join("b.txt"), "external").unwrap();
        // A matching hash in checkpoint metadata is insufficient if the stored bytes are corrupt.
        let hash = ae_domain::sha256::sha256_prefixed(b"external");
        db.conn.execute("UPDATE source_blobs SET source_bytes=?1 WHERE content_hash=?2",
            params![b"broken".as_slice(), hash]).unwrap();
        let blocked = checkpoint_restore(&mut db, "ws", &ws, &cp.checkpoint_id, None, revision,
            |_| Err("trash unavailable".into())).unwrap();
        assert!(blocked.failed.contains(&json!({"path":"b.txt","reason":"backup"})));
        assert_eq!(fs::read(ws.join("b.txt")).unwrap(), b"external");
        db.conn.execute("UPDATE source_blobs SET source_bytes=?1 WHERE content_hash=?2",
            params![b"external".as_slice(), hash]).unwrap();
        let rep = checkpoint_restore(&mut db, "ws", &ws, &cp.checkpoint_id, None, revision,
            |_| Err("trash unavailable".into())).unwrap();
        assert_eq!(rep.failed, vec![json!({"path":"a.txt","reason":"trash"})]);
        assert_eq!(rep.restored_files, ["b.txt"]);
        assert_eq!(fs::read(ws.join("b.txt")).unwrap(), b"saved");
        assert_eq!(fs::read(ws.join("a.txt")).unwrap(), b"recreated");
        let backup = checkpoint_list(&db,"ws",10).unwrap().into_iter().find(|c| c.checkpoint_id == rep.pre_restore_checkpoint_id).unwrap();
        assert_eq!(backup.files, ["a.txt","b.txt"]);
        drop(db);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn checkpoint_create_diff_and_pre_restore_safety_work_end_to_end() {
        let dir = make_temp_dir("e2e");
        let db_path = dir.join(".ae-cp-test.sqlite");
        let ws = dir.join("ws");
        fs::create_dir_all(&ws).unwrap();
        fs::write(ws.join("app.py"), "def greet():\n    return 'v1'\n").unwrap();
        fs::write(ws.join(".env"), "TOKEN=DO_NOT_CAPTURE\n").unwrap();
        let read = crate::checkpoint::review_note_source;
        assert!(read(&ws, ".env").is_none());
        assert!(read(&ws, "../app.py").is_none());
        assert!(read(&ws, "missing.py").is_none());
        assert!(read(&ws, "app.py").unwrap().contains("greet"));

        let mut db = StorageDb::open_read_write(&db_path).unwrap();
        db.conn
            .execute(
                "INSERT OR IGNORE INTO workspaces (workspace_id, epoch, last_event_seq) VALUES ('ws-cp', 0, 0)",
                [],
            )
            .unwrap();

        let cp1 = checkpoint_create(&mut db, "ws-cp", &ws, Some("before AI edit"), "manual", None).unwrap();
        assert_eq!(cp1.files, vec!["app.py"]); // .env strictly excluded

        // Simulate AI editing app.py
        fs::write(ws.join("app.py"), "def greet():\n    return 'v2_broken'\n").unwrap();
        let diff = compute_checkpoint_diff(&db, "ws-cp", &ws, &cp1.checkpoint_id).unwrap();
        assert_eq!(diff.files.len(), 1);
        assert_eq!(diff.files[0].relative_path, "app.py");
        assert_eq!(diff.files[0].added_lines, 1);
        assert_eq!(diff.files[0].removed_lines, 1);

        let reference = crate::checkpoint::interval::checkpoint_reference;
        assert!(reference(&db, "ws-cp", &ws, Some(cp1.created_at)).unwrap().is_null());
        assert!(reference(&db, "other", &ws, None).unwrap().is_null());
        let prior = reference(&db, "ws-cp", &ws, Some(cp1.created_at + 1)).unwrap();
        assert_eq!(prior["count"], 1);
        assert_eq!(prior["report"]["changes"][0]["path"], "app.py");
        assert!(!prior.to_string().contains("DO_NOT_CAPTURE"));

        // Restore cp1 -> MUST auto-create pre_restore checkpoint first!
        let preview = crate::checkpoint::checkpoint_preview(&db, "ws-cp", &ws, &cp1.checkpoint_id, None).unwrap();
        let rep = checkpoint_restore(&mut db, "ws-cp", &ws, &cp1.checkpoint_id, None, preview["revision"].as_str().unwrap(), |p| {
            fs::remove_file(p).map_err(|e| e.to_string())
        })
        .unwrap();
        assert_eq!(rep.restored_files, vec!["app.py"]);
        assert_ne!(rep.pre_restore_checkpoint_id, cp1.checkpoint_id);
        assert_eq!(fs::read_to_string(ws.join("app.py")).unwrap(), "def greet():\n    return 'v1'\n");

        // Verify pre_restore checkpoint exists and contains the v2_broken bytes
        let list = checkpoint_list(&db, "ws-cp", 10).unwrap();
        assert_eq!(list.len(), 2);
        assert_eq!(list[0].trigger_kind, "pre_restore");
        assert_eq!(list[0].checkpoint_id, rep.pre_restore_checkpoint_id);

        // And we can undo the restore by restoring pre_restore!
        let preview = crate::checkpoint::checkpoint_preview(&db, "ws-cp", &ws, &rep.pre_restore_checkpoint_id, None).unwrap();
        let _ = checkpoint_restore(&mut db, "ws-cp", &ws, &rep.pre_restore_checkpoint_id, None, preview["revision"].as_str().unwrap(), |p| {
            fs::remove_file(p).map_err(|e| e.to_string())
        })
        .unwrap();
        assert_eq!(fs::read_to_string(ws.join("app.py")).unwrap(), "def greet():\n    return 'v2_broken'\n");

        // Verify delete & clear-all clean up checkpoints cleanly
        assert!(crate::checkpoint::checkpoint_delete(&mut db, "ws-cp", &cp1.checkpoint_id).unwrap());
        assert!(!crate::checkpoint::checkpoint_delete(&mut db, "ws-cp", &cp1.checkpoint_id).unwrap());
        assert!(crate::checkpoint::checkpoint_clear_all(&mut db, "ws-cp").unwrap() >= 1);
        assert!(checkpoint_list(&db, "ws-cp", 10).unwrap().is_empty());

        drop(db);
        let _ = fs::remove_dir_all(&dir);
    }
}
