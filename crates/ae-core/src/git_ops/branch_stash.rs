//! Safe local Git branch switching (`DEV-19-09` / `DEV-30-08`) and Stash management.
//! Never auto-stashes or force-resets dirty working trees; disables untrusted hooks/filters/network.

use super::{local_git_safe, run_git};
use ae_domain::error::{DomainError, ErrorCode};
use serde_json::{Value, json};
use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

const MAX_STASH_LIST: usize = 50;
const MAX_BRANCH_LEN: usize = 128;
const MAX_STASH_MSG_LEN: usize = 160;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BranchEntry {
    pub name: String,
    pub current: bool,
    pub upstream: Option<String>,
    pub head_sha: String,
    pub checked_out_elsewhere: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StashEntry {
    pub stash_ref: String,
    pub commit_sha: String,
    pub timestamp: i64,
    pub message: String,
}

pub(super) fn validate_branch_name(root: &Path, raw: &str) -> Result<String, DomainError> {
    let branch = raw.trim();
    if branch.is_empty()
        || branch.len() > MAX_BRANCH_LEN
        || branch.starts_with('-')
        || branch == "HEAD"
        || branch.chars().any(char::is_control)
    {
        return Err(DomainError::new(
            ErrorCode::InvalidArgument,
            "Invalid Git branch name",
        ));
    }
    run_git(
        root,
        &["check-ref-format", &format!("refs/heads/{branch}")],
        None,
    )
    .map_err(|_| DomainError::new(ErrorCode::InvalidArgument, "Invalid Git branch name"))?;
    Ok(branch.to_string())
}

fn validate_stash_ref(raw: &str) -> Result<&str, DomainError> {
    let s = raw.trim();
    let Some(inner) = s.strip_prefix("stash@{").and_then(|rest| rest.strip_suffix('}')) else {
        return Err(DomainError::new(
            ErrorCode::InvalidArgument,
            "Invalid stash reference (expected stash@{N})",
        ));
    };
    if inner.is_empty() || inner.len() > 4 || !inner.bytes().all(|b| b.is_ascii_digit()) {
        return Err(DomainError::new(
            ErrorCode::InvalidArgument,
            "Invalid stash reference (expected stash@{N})",
        ));
    }
    Ok(s)
}

pub(super) fn has_git_operation_in_progress(root: &Path) -> Result<bool, DomainError> {
    let out = run_git(root, &["--no-optional-locks", "rev-parse", "--absolute-git-dir"], None)?;
    let git_dir = PathBuf::from(String::from_utf8_lossy(&out).trim());
    for marker in [
        "MERGE_HEAD",
        "CHERRY_PICK_HEAD",
        "REVERT_HEAD",
        "rebase-apply",
        "rebase-merge",
        "sequencer",
        "BISECT_START",
    ] {
        if fs::symlink_metadata(git_dir.join(marker)).is_ok() {
            return Ok(true);
        }
    }
    Ok(false)
}

pub(super) fn ensure_clean_tracked_tree(root: &Path, action: &str) -> Result<(), DomainError> {
    if has_git_operation_in_progress(root)? {
        return Err(DomainError::new(
            ErrorCode::Conflict,
            format!("Cannot {action} while a Git merge, rebase, or cherry-pick is in progress"),
        ));
    }
    let dirty_bytes = local_git_safe(
        root,
        &["status", "--porcelain=v1", "-z", "--untracked-files=no", "--"],
    )?;
    if !dirty_bytes.is_empty() {
        return Err(DomainError::new(
            ErrorCode::Conflict,
            format!("Working tree has uncommitted changes; commit or stash them before {action}"),
        ));
    }
    Ok(())
}

fn branches_checked_out_elsewhere(root: &Path) -> BTreeSet<String> {
    let mut set = BTreeSet::new();
    let Ok(top_bytes) = run_git(root, &["--no-optional-locks", "rev-parse", "--show-toplevel"], None) else {
        return set;
    };
    let current_top = String::from_utf8_lossy(&top_bytes)
        .trim()
        .replace('\\', "/")
        .to_ascii_lowercase();
    let Ok(raw) = run_git(root, &["--no-optional-locks", "worktree", "list", "--porcelain", "-z"], None) else {
        return set;
    };
    let mut active_wt = String::new();
    for entry in String::from_utf8_lossy(&raw).split('\0') {
        if let Some(p) = entry.strip_prefix("worktree ") {
            active_wt = p.replace('\\', "/").to_ascii_lowercase();
        } else if let Some(br) = entry.strip_prefix("branch refs/heads/")
            && !active_wt.is_empty()
            && active_wt != current_top
        {
            set.insert(br.to_string());
        }
    }
    set
}

pub fn git_list_branches(root: &Path) -> Result<Vec<BranchEntry>, DomainError> {
    let elsewhere = branches_checked_out_elsewhere(root);
    let out = run_git(
        root,
        &[
            "--no-optional-locks",
            "for-each-ref",
            "--format=%(HEAD)%00%(refname:short)%00%(upstream:short)%00%(objectname:short)",
            "refs/heads",
        ],
        None,
    )?;
    let mut items = Vec::new();
    for line in String::from_utf8_lossy(&out).lines() {
        let mut parts = line.split('\0');
        let Some(head_mark) = parts.next() else { continue };
        let Some(name) = parts.next().filter(|s| !s.is_empty()) else { continue };
        let upstream = parts.next().filter(|s| !s.is_empty()).map(str::to_string);
        let head_sha = parts.next().unwrap_or("").to_string();
        items.push(BranchEntry {
            name: name.to_string(),
            current: head_mark.trim() == "*",
            upstream,
            head_sha,
            checked_out_elsewhere: elsewhere.contains(name),
        });
    }
    items.sort_by(|a, b| b.current.cmp(&a.current).then_with(|| a.name.cmp(&b.name)));
    Ok(items)
}

pub fn git_list_branches_json(root: &Path) -> Result<Value, DomainError> {
    let items = git_list_branches(root)?;
    Ok(json!(
        items
            .into_iter()
            .map(|b| json!({
                "name": b.name,
                "current": b.current,
                "upstream": b.upstream,
                "headSha": b.head_sha,
                "checkedOutElsewhere": b.checked_out_elsewhere,
            }))
            .collect::<Vec<_>>()
    ))
}

pub fn git_switch_branch(root: &Path, branch: &str, create_new: bool) -> Result<String, DomainError> {
    let name = validate_branch_name(root, branch)?;
    if has_git_operation_in_progress(root)? {
        return Err(DomainError::new(
            ErrorCode::Conflict,
            "Cannot switch branch while a Git merge, rebase, or cherry-pick is in progress",
        ));
    }
    // DEV-19-09: strictly check dirty tracked working tree; never auto-stash or reset.
    let dirty_bytes = local_git_safe(
        root,
        &["status", "--porcelain=v1", "-z", "--untracked-files=no", "--"],
    )?;
    if !dirty_bytes.is_empty() {
        return Err(DomainError::new(
            ErrorCode::Conflict,
            "Working tree has uncommitted changes; commit or stash them before switching branches",
        ));
    }
    if !create_new && branches_checked_out_elsewhere(root).contains(&name) {
        return Err(DomainError::new(
            ErrorCode::Conflict,
            format!("Branch '{name}' is already checked out in another worktree"),
        ));
    }
    if create_new {
        local_git_safe(root, &["switch", "-c", &name])?;
    } else {
        local_git_safe(root, &["switch", "--", &name])?;
    }
    Ok(name)
}

pub fn git_list_remote_branches_json(root: &Path) -> Result<Value, DomainError> {
    let out = run_git(
        root,
        &[
            "--no-optional-locks",
            "for-each-ref",
            "--format=%(refname:short)%00%(objectname:short)",
            "refs/remotes",
        ],
        None,
    )?;
    let mut items = Vec::new();
    for line in String::from_utf8_lossy(&out).lines() {
        let mut parts = line.split('\0');
        let Some(name) = parts.next().filter(|s| !s.is_empty()) else { continue };
        if name.ends_with("/HEAD") || !name.contains('/') {
            continue;
        }
        let head_sha = parts.next().unwrap_or("").to_string();
        items.push(json!({ "name": name, "headSha": head_sha }));
    }
    Ok(Value::Array(items))
}

pub fn git_checkout_remote_branch(root: &Path, remote_branch: &str) -> Result<String, DomainError> {
    let remote = remote_branch.trim();
    if remote.is_empty() || remote.starts_with('-') || !remote.contains('/') || remote.ends_with("/HEAD") {
        return Err(DomainError::new(ErrorCode::InvalidArgument, "Invalid remote branch name"));
    }
    run_git(root, &["rev-parse", "--verify", &format!("refs/remotes/{remote}")], None)
        .map_err(|_| DomainError::new(ErrorCode::InvalidArgument, "Remote branch not found"))?;
    let local_part = remote.split_once('/').map(|(_, rest)| rest).unwrap_or("");
    let local = validate_branch_name(root, local_part)?;
    ensure_clean_tracked_tree(root, "checking out a branch")?;
    if branches_checked_out_elsewhere(root).contains(&local) {
        return Err(DomainError::new(
            ErrorCode::Conflict,
            format!("Branch '{local}' is already checked out in another worktree"),
        ));
    }
    let local_exists = run_git(root, &["rev-parse", "--verify", &format!("refs/heads/{local}")], None).is_ok();
    if local_exists {
        local_git_safe(root, &["switch", "--", &local])?;
    } else {
        local_git_safe(root, &["switch", "-c", &local, "--track", remote])?;
    }
    Ok(local)
}

pub fn git_merge_branch(root: &Path, branch: &str) -> Result<String, DomainError> {
    let target = branch.trim();
    if target.is_empty() || target.starts_with('-') || target.chars().any(char::is_control) {
        return Err(DomainError::new(ErrorCode::InvalidArgument, "Invalid branch reference"));
    }
    let is_local = run_git(root, &["rev-parse", "--verify", &format!("refs/heads/{target}")], None).is_ok();
    let is_remote = !is_local
        && run_git(root, &["rev-parse", "--verify", &format!("refs/remotes/{target}")], None).is_ok();
    if !is_local && !is_remote {
        return Err(DomainError::new(ErrorCode::InvalidArgument, "Target branch not found"));
    }
    ensure_clean_tracked_tree(root, "merging a branch")?;
    let out = run_git(root, &["merge", "--no-edit", target], None)?;
    Ok(String::from_utf8_lossy(&out).trim().to_string())
}

pub fn git_delete_branch(root: &Path, branch: &str, force: bool) -> Result<(), DomainError> {
    let name = validate_branch_name(root, branch)?;
    if branches_checked_out_elsewhere(root).contains(&name) {
        return Err(DomainError::new(
            ErrorCode::Conflict,
            format!("Branch '{name}' is checked out in another worktree"),
        ));
    }
    let current = git_list_branches(root)?
        .into_iter()
        .find(|b| b.current)
        .map(|b| b.name);
    if current.as_deref() == Some(name.as_str()) {
        return Err(DomainError::new(ErrorCode::Conflict, "Cannot delete the currently checked-out branch"));
    }
    let flag = if force { "-D" } else { "-d" };
    local_git_safe(root, &["branch", flag, "--", &name])?;
    Ok(())
}

pub fn git_list_stashes(root: &Path) -> Result<Vec<StashEntry>, DomainError> {
    let out = run_git(
        root,
        &[
            "--no-optional-locks",
            "stash",
            "list",
            "--format=%gd%x00%H%x00%ct%x00%s",
        ],
        None,
    )?;
    let mut items = Vec::new();
    for line in String::from_utf8_lossy(&out).lines().take(MAX_STASH_LIST) {
        let mut parts = line.split('\0');
        let Some(stash_ref) = parts.next().filter(|s| !s.is_empty()) else { continue };
        let commit_sha = parts.next().unwrap_or("").to_string();
        let timestamp = parts.next().and_then(|s| s.parse::<i64>().ok()).unwrap_or(0);
        let message = parts.next().unwrap_or("").to_string();
        items.push(StashEntry {
            stash_ref: stash_ref.to_string(),
            commit_sha,
            timestamp,
            message,
        });
    }
    Ok(items)
}

pub fn git_list_stashes_json(root: &Path) -> Result<Value, DomainError> {
    let items = git_list_stashes(root)?;
    Ok(json!(
        items
            .into_iter()
            .map(|s| json!({
                "stashRef": s.stash_ref,
                "commitSha": s.commit_sha,
                "timestamp": s.timestamp,
                "message": s.message,
            }))
            .collect::<Vec<_>>()
    ))
}

pub fn git_stash_push(
    root: &Path,
    message: Option<&str>,
    include_untracked: bool,
) -> Result<(), DomainError> {
    if has_git_operation_in_progress(root)? {
        return Err(DomainError::new(
            ErrorCode::Conflict,
            "Cannot create stash while a Git merge or rebase is in progress",
        ));
    }
    let untracked_flag = if include_untracked {
        "--untracked-files=all"
    } else {
        "--untracked-files=no"
    };
    let dirty = local_git_safe(root, &["status", "--porcelain=v1", "-z", untracked_flag, "--"])?;
    if dirty.is_empty() {
        return Err(DomainError::new(
            ErrorCode::InvalidArgument,
            "Working tree has no changes to stash",
        ));
    }
    let clean_msg: Option<String> = message
        .map(|m| m.replace(['\r', '\n'], " ").trim().chars().take(MAX_STASH_MSG_LEN).collect::<String>())
        .filter(|s| !s.is_empty());
    let mut args = vec!["stash", "push"];
    if include_untracked {
        args.push("--include-untracked");
    }
    if let Some(ref msg) = clean_msg {
        args.push("-m");
        args.push(msg.as_str());
    }
    local_git_safe(root, &args)?;
    Ok(())
}

pub fn git_stash_apply(root: &Path, stash_ref: &str, pop: bool) -> Result<(), DomainError> {
    let valid_ref = validate_stash_ref(stash_ref)?;
    if has_git_operation_in_progress(root)? {
        return Err(DomainError::new(
            ErrorCode::Conflict,
            "Cannot apply stash while a Git merge or rebase is in progress",
        ));
    }
    let sub = if pop { "pop" } else { "apply" };
    local_git_safe(root, &["stash", sub, "--", valid_ref]).map_err(|err| {
        if err.message.to_ascii_lowercase().contains("conflict")
            || err.message.to_ascii_lowercase().contains("overwritten")
        {
            DomainError::new(ErrorCode::Conflict, err.message)
        } else {
            err
        }
    })?;
    Ok(())
}

pub fn git_stash_drop(root: &Path, stash_ref: &str) -> Result<(), DomainError> {
    let valid_ref = validate_stash_ref(stash_ref)?;
    local_git_safe(root, &["stash", "drop", "--", valid_ref])?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn safe_branch_switch_rejects_dirty_tree_and_stash_roundtrips() {
        let nanos = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
        let root = std::env::temp_dir().join(format!("ae-branch-stash-{}-{nanos}", std::process::id()));
        fs::create_dir_all(&root).unwrap();
        run_git(&root, &["init", "-b", "main"], None).unwrap();
        run_git(&root, &["config", "user.name", "Test"], None).unwrap();
        run_git(&root, &["config", "user.email", "test@example.com"], None).unwrap();
        fs::write(root.join("app.py"), "x = 1\n").unwrap();
        run_git(&root, &["add", "app.py"], None).unwrap();
        run_git(&root, &["commit", "-m", "init"], None).unwrap();

        // Rejects invalid branch names & invalid stash refs.
        assert_eq!(git_switch_branch(&root, "--evil", true).unwrap_err().code, ErrorCode::InvalidArgument);
        assert_eq!(git_switch_branch(&root, "HEAD", true).unwrap_err().code, ErrorCode::InvalidArgument);
        assert_eq!(git_stash_drop(&root, "--all").unwrap_err().code, ErrorCode::InvalidArgument);

        // Dirty tree blocks switching (DEV-19-09).
        fs::write(root.join("app.py"), "x = 2\n").unwrap();
        fs::write(root.join("draft.py"), "y = 9\n").unwrap();
        assert_eq!(git_switch_branch(&root, "feat/demo", true).unwrap_err().code, ErrorCode::Conflict);

        // Stash push (including untracked) cleans tree -> switch succeeds!
        git_stash_push(&root, Some("wip demo"), true).unwrap();
        let stashes = git_list_stashes(&root).unwrap();
        assert_eq!(stashes.len(), 1);
        assert!(stashes[0].message.contains("wip demo"));
        assert!(!root.join("draft.py").exists());

        git_switch_branch(&root, "feat/demo", true).unwrap();
        let branches = git_list_branches(&root).unwrap();
        assert_eq!(branches.len(), 2);
        assert_eq!(branches[0].name, "feat/demo");
        assert!(branches[0].current);

        // Switch back to main and pop stash -> restores modified + untracked files.
        git_switch_branch(&root, "main", false).unwrap();
        git_stash_apply(&root, "stash@{0}", true).unwrap();
        assert!(git_list_stashes(&root).unwrap().is_empty());
        assert_eq!(fs::read_to_string(root.join("app.py")).unwrap().trim(), "x = 2");
        assert_eq!(fs::read_to_string(root.join("draft.py")).unwrap().trim(), "y = 9");

        let _ = fs::remove_dir_all(root);
    }
}
