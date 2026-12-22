//! Controlled Git operations, history, 10ms pre-commit audit, conflict parsing, and line blame (`DEV-19`).

pub mod audit;
pub mod blame;
pub mod branch_stash;
pub mod conflict;
pub mod history;
pub mod split;
pub mod staging;

use crate::fs::document_service::validate_relative_path;
use crate::search::has_sensitive_segment;
use ae_domain::error::{DomainError, ErrorCode};
use serde_json::{Value, json};
use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};

#[derive(Debug, Clone)]
pub struct GitFileStatus {
    pub relative_path: String,
    pub status: String,
    pub conflicted: bool,
}

#[derive(Debug, Clone)]
pub struct GitStatusSummary {
    pub is_git_repo: bool,
    pub branch: String,
    pub head_commit: Option<String>,
    pub ahead: usize,
    pub behind: usize,
    pub staged: Vec<GitFileStatus>,
    pub unstaged: Vec<GitFileStatus>,
}

impl GitStatusSummary {
    pub fn to_json(&self) -> Value {
        json!({
            "isGitRepo": self.is_git_repo,
            "branch": self.branch,
            "headCommit": self.head_commit,
            "ahead": self.ahead,
            "behind": self.behind,
            "staged": self.staged.iter().map(|f| json!({
                "relativePath": f.relative_path,
                "status": f.status,
                "conflicted": f.conflicted,
            })).collect::<Vec<_>>(),
            "unstaged": self.unstaged.iter().map(|f| json!({
                "relativePath": f.relative_path,
                "status": f.status,
                "conflicted": f.conflicted,
            })).collect::<Vec<_>>(),
        })
    }
}

pub(crate) fn run_git(cwd: &Path, args: &[&str], stdin_data: Option<&str>) -> Result<Vec<u8>, DomainError> {
    run_git_with_config(cwd, args, stdin_data, None)
}

pub(crate) fn run_git_with_config(
    cwd: &Path,
    args: &[&str],
    stdin_data: Option<&str>,
    config: Option<(&str, &str)>,
) -> Result<Vec<u8>, DomainError> {
    run_git_env(cwd, args, stdin_data, config, None)
}

fn run_git_env(
    cwd: &Path,
    args: &[&str],
    stdin_data: Option<&str>,
    config: Option<(&str, &str)>,
    index: Option<&Path>,
) -> Result<Vec<u8>, DomainError> {
    let mut cmd = Command::new("git");
    cmd.current_dir(cwd)
        .args([
            "-c",
            "core.hooksPath=/dev/null",
            "-c",
            "core.fsmonitor=false",
            "-c",
            "diff.external=",
            "-c",
            "core.quotepath=false",
        ])
        .args(args)
        .env_clear()
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_PAGER", "cat")
        .stdin(if stdin_data.is_some() { Stdio::piped() } else { Stdio::null() })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    for key in ["PATH", "Path", "SystemRoot", "TEMP", "TMP", "USERPROFILE", "HOME", "SSH_AUTH_SOCK"] {
        if let Some(val) = std::env::var_os(key) {
            cmd.env(key, val);
        }
    }
    if let Some(path) = index {
        cmd.env("GIT_INDEX_FILE", path);
    }
    if let Some((key, value)) = config {
        cmd.env("GIT_CONFIG_COUNT", "1").env("GIT_CONFIG_KEY_0", key).env("GIT_CONFIG_VALUE_0", value);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }
    let mut child = cmd
        .spawn()
        .map_err(|e| DomainError::new(ErrorCode::StorageError, format!("git spawn failed: {e}")))?;
    if let Some(input) = stdin_data
        && let Some(mut stdin) = child.stdin.take()
    {
        let _ = stdin.write_all(input.as_bytes());
    }
    let out = child
        .wait_with_output()
        .map_err(|e| DomainError::new(ErrorCode::StorageError, format!("git wait failed: {e}")))?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
        return Err(DomainError::new(
            ErrorCode::StorageError,
            if stderr.is_empty() { format!("git exited with {}", out.status) } else { stderr },
        ));
    }
    Ok(out.stdout)
}

/// A checkout or working-tree diff can invoke configured file filters.
pub(crate) fn disabled_git_filters(root: &Path) -> Result<Vec<String>, DomainError> {
    let keys = run_git(root, &["config", "--null", "--name-only", "--list"], None)?;
    let keys = std::str::from_utf8(&keys).map_err(|_| {
        DomainError::new(ErrorCode::InvalidArgument, "Cannot inspect Git's file filter configuration")
    })?;
    Ok(keys.split('\0').filter_map(|key| {
        let (filter, field) = key.rsplit_once('.')?;
        if !filter.starts_with("filter.") {
            return None;
        }
        match field {
            "clean" | "smudge" | "process" => Some(format!("{key}=")),
            "required" => Some(format!("{key}=false")),
            _ => None,
        }
    }).collect())
}

pub(crate) fn local_git_safe(root: &Path, args: &[&str]) -> Result<Vec<u8>, DomainError> {
    local_git_index(root, args, None)
}

fn local_git_index(root: &Path, args: &[&str], index: Option<&Path>) -> Result<Vec<u8>, DomainError> {
    let filters = disabled_git_filters(root)?;
    let mut cmd = vec!["--no-optional-locks", "-c", "protocol.allow=never"];
    for setting in &filters {
        cmd.extend(["-c", setting.as_str()]);
    }
    cmd.extend_from_slice(args);
    run_git_env(root, &cmd, None, None, index)
}

pub fn get_git_status_summary(root: &Path) -> Result<GitStatusSummary, DomainError> {
    if !root.is_dir() {
        return Err(DomainError::new(ErrorCode::NotFound, "workspace root directory not found"));
    }
    let Ok(out) = run_git(
        root,
        &["status", "--porcelain=v2", "--branch", "--untracked-files=all", "-z"],
        None,
    ) else {
        return Ok(GitStatusSummary {
            is_git_repo: false,
            branch: String::new(),
            head_commit: None,
            ahead: 0,
            behind: 0,
            staged: Vec::new(),
            unstaged: Vec::new(),
        });
    };
    Ok(parse_porcelain_v2_z(&out))
}

pub fn parse_porcelain_v2_z(raw: &[u8]) -> GitStatusSummary {
    let mut branch = String::new();
    let mut head_commit: Option<String> = None;
    let mut ahead = 0usize;
    let mut behind = 0usize;
    let mut staged = Vec::new();
    let mut unstaged = Vec::new();

    let records: Vec<&[u8]> = raw.split(|&b| b == 0).collect();
    let mut i = 0;
    while i < records.len() {
        let rec = records[i];
        i += 1;
        if rec.is_empty() {
            continue;
        }
        let s = String::from_utf8_lossy(rec);
        if let Some(rest) = s.strip_prefix("# branch.oid ") {
            let v = rest.trim();
            if v != "(initial)" && !v.is_empty() {
                head_commit = Some(v.to_string());
            }
        } else if let Some(rest) = s.strip_prefix("# branch.head ") {
            branch = rest.trim().to_string();
        } else if let Some(rest) = s.strip_prefix("# branch.ab ") {
            for tok in rest.split_whitespace() {
                if let Some(a) = tok.strip_prefix('+') {
                    ahead = a.parse().unwrap_or(0);
                } else if let Some(b) = tok.strip_prefix('-') {
                    behind = b.parse().unwrap_or(0);
                }
            }
        } else if let Some(rest) = s.strip_prefix("1 ") {
            // Ordinary changed entry: `1 XY sub mH mI mW hH hI path`
            let mut parts = rest.splitn(8, ' ');
            let xy = parts.next().unwrap_or("..");
            let path = parts.nth(6).unwrap_or("").replace('\\', "/");
            if path.is_empty() || has_sensitive_segment(&path) {
                continue;
            }
            push_xy_status(xy, &path, false, &mut staged, &mut unstaged);
        } else if let Some(rest) = s.strip_prefix("2 ") {
            // Rename/copy entry consumes next NUL record for origPath
            let mut parts = rest.splitn(9, ' ');
            let xy = parts.next().unwrap_or("..");
            let path = parts.nth(7).unwrap_or("").replace('\\', "/");
            if i < records.len() {
                i += 1;
            }
            if path.is_empty() || has_sensitive_segment(&path) {
                continue;
            }
            push_xy_status(xy, &path, false, &mut staged, &mut unstaged);
        } else if let Some(rest) = s.strip_prefix("u ") {
            let mut parts = rest.splitn(10, ' ');
            let xy = parts.next().unwrap_or("UU");
            let path = parts.nth(8).unwrap_or("").replace('\\', "/");
            if path.is_empty() || has_sensitive_segment(&path) {
                continue;
            }
            unstaged.push(GitFileStatus {
                relative_path: path,
                status: xy.to_string(),
                conflicted: true,
            });
        } else if let Some(rest) = s.strip_prefix("? ") {
            let path = rest.replace('\\', "/").trim_end_matches('/').to_string();
            if !path.is_empty() && !has_sensitive_segment(&path) {
                unstaged.push(GitFileStatus {
                    relative_path: path,
                    status: "U".into(),
                    conflicted: false,
                });
            }
        }
    }

    staged.sort_by(|a, b| a.relative_path.cmp(&b.relative_path));
    unstaged.sort_by(|a, b| a.relative_path.cmp(&b.relative_path));
    GitStatusSummary {
        is_git_repo: true,
        branch,
        head_commit,
        ahead,
        behind,
        staged,
        unstaged,
    }
}

fn push_xy_status(
    xy: &str,
    path: &str,
    conflicted: bool,
    staged: &mut Vec<GitFileStatus>,
    unstaged: &mut Vec<GitFileStatus>,
) {
    let bytes = xy.as_bytes();
    let x = bytes.first().copied().unwrap_or(b'.') as char;
    let y = bytes.get(1).copied().unwrap_or(b'.') as char;
    if x != '.' {
        staged.push(GitFileStatus {
            relative_path: path.to_string(),
            status: x.to_string(),
            conflicted,
        });
    }
    if y != '.' {
        unstaged.push(GitFileStatus {
            relative_path: path.to_string(),
            status: y.to_string(),
            conflicted,
        });
    }
}

fn validate_paths(paths: &[String]) -> Result<Vec<String>, DomainError> {
    let mut clean = Vec::with_capacity(paths.len());
    for p in paths {
        let rel = validate_relative_path(p)?;
        if has_sensitive_segment(&rel) {
            return Err(DomainError::new(
                ErrorCode::PermissionDenied,
                format!("sensitive path blocked: {rel}"),
            ));
        }
        clean.push(rel);
    }
    Ok(clean)
}

pub fn stage_files(root: &Path, paths: &[String]) -> Result<(), DomainError> {
    if paths.is_empty() {
        run_git(root, &["add", "--all", "--", "."], None)?;
        return Ok(());
    }
    let clean = validate_paths(paths)?;
    let mut args = vec!["add", "--"];
    args.extend(clean.iter().map(String::as_str));
    run_git(root, &args, None)?;
    Ok(())
}

pub fn unstage_files(root: &Path, paths: &[String]) -> Result<(), DomainError> {
    if paths.is_empty() {
        // Works for both normal and unborn HEAD repositories
        if run_git(root, &["reset", "HEAD", "--"], None).is_err() {
            let _ = run_git(root, &["rm", "--cached", "-r", "--quiet", "."], None);
        }
        return Ok(());
    }
    let clean = validate_paths(paths)?;
    let mut args = vec!["reset", "HEAD", "--"];
    args.extend(clean.iter().map(String::as_str));
    if run_git(root, &args, None).is_err() {
        let mut rm_args = vec!["rm", "--cached", "--quiet", "--"];
        rm_args.extend(clean.iter().map(String::as_str));
        run_git(root, &rm_args, None)?;
    }
    Ok(())
}

pub fn discard_files(root: &Path, paths: &[String]) -> Result<(), DomainError> {
    let clean = validate_paths(paths)?;
    if clean.is_empty() {
        return Err(DomainError::new(ErrorCode::InvalidArgument, "no paths to discard"));
    }
    let status = get_git_status_summary(root)?;
    let mut tracked = Vec::new();
    for rel in clean {
        let is_untracked = status
            .unstaged
            .iter()
            .any(|f| f.relative_path == rel && f.status == "U");
        if is_untracked {
            let target = root.join(&rel);
            if target.is_file() {
                std::fs::remove_file(&target)
                    .map_err(|e| DomainError::new(ErrorCode::StorageError, format!("remove failed: {e}")))?;
            }
        } else {
            tracked.push(rel);
        }
    }
    if !tracked.is_empty() {
        let mut args = vec!["checkout", "--"];
        args.extend(tracked.iter().map(String::as_str));
        run_git(root, &args, None)?;
    }
    Ok(())
}

pub fn commit_staged(root: &Path, message: &str) -> Result<String, DomainError> {
    commit_staged_with_options(root, message, false)
}

pub fn commit_staged_with_options(root: &Path, message: &str, amend: bool) -> Result<String, DomainError> {
    let clean_msg = message.trim();
    if clean_msg.is_empty() {
        return Err(DomainError::new(ErrorCode::InvalidArgument, "commit message must not be empty"));
    }
    if crate::worktree::merge::session::is_active(root)? {
        return Err(DomainError::new(ErrorCode::Conflict, "Finish the worktree merge from its target Git panel"));
    }
    if !amend {
        let status = get_git_status_summary(root)?;
        if status.staged.is_empty() {
            return Err(DomainError::new(ErrorCode::Conflict, "no staged changes to commit"));
        }
        run_git(root, &["commit", "-F", "-"], Some(clean_msg))?;
    } else {
        run_git(root, &["commit", "--amend", "-F", "-"], Some(clean_msg))?;
    }
    let head = run_git(root, &["rev-parse", "--short", "HEAD"], None)
        .map(|b| String::from_utf8_lossy(&b).trim().to_string())
        .unwrap_or_default();
    Ok(head)
}

pub fn git_last_commit_message(root: &Path) -> Result<String, DomainError> {
    match run_git(root, &["log", "-1", "--format=%B"], None) {
        Ok(out) => Ok(String::from_utf8_lossy(&out).trim().to_string()),
        Err(err) if err.message.contains("does not have any commits") => Ok(String::new()),
        Err(err) => Err(err),
    }
}

pub fn git_fetch(root: &Path) -> Result<String, DomainError> {
    let out = run_git(root, &["fetch", "--all", "--prune"], None)?;
    Ok(String::from_utf8_lossy(&out).trim().to_string())
}

pub fn git_pull(root: &Path) -> Result<String, DomainError> {
    let out = run_git(root, &["pull", "--ff-only"], None)?;
    Ok(String::from_utf8_lossy(&out).trim().to_string())
}

pub fn git_push(root: &Path) -> Result<String, DomainError> {
    let out = run_git(root, &["push"], None)?;
    Ok(String::from_utf8_lossy(&out).trim().to_string())
}

pub fn get_scoped_raw_diff(root: &Path, staged_only: bool) -> Result<String, DomainError> {
    let args: &[&str] = if staged_only {
        &["diff", "--cached", "--no-color", "--no-ext-diff", "--unified=3", "--"]
    } else {
        &["diff", "--no-color", "--no-ext-diff", "--unified=3", "HEAD", "--"]
    };
    let out = match run_git(root, args, None) {
        Ok(b) => b,
        Err(_) => run_git(root, &["diff", "--cached", "--no-color", "--no-ext-diff", "--unified=3", "--"], None)
            .unwrap_or_default(),
    };
    Ok(String::from_utf8_lossy(&out).into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn git_stage_commit_history_and_blame_roundtrip() {
        let nonce = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
        let dir = std::env::temp_dir().join(format!("ae-git-ops-{nonce}"));
        fs::create_dir_all(&dir).unwrap();
        run_git(&dir, &["init", "-q"], None).unwrap();
        run_git(&dir, &["config", "user.name", "AE Test"], None).unwrap();
        run_git(&dir, &["config", "user.email", "ae@local.test"], None).unwrap();

        fs::write(dir.join("app.py"), "def hi():\n    return 1\n").unwrap();
        let st0 = get_git_status_summary(&dir).unwrap();
        assert!(st0.is_git_repo);
        assert_eq!(st0.unstaged.len(), 1);
        assert_eq!(st0.unstaged[0].status, "U");

        stage_files(&dir, &["app.py".into()]).unwrap();
        let st1 = get_git_status_summary(&dir).unwrap();
        assert_eq!(st1.staged.len(), 1);

        let sha = commit_staged(&dir, "feat: initial app").unwrap();
        assert!(!sha.is_empty());

        let log = history::git_log_history(&dir, 10, 0, None).unwrap();
        assert_eq!(log.len(), 1);
        assert_eq!(log[0].subject, "feat: initial app");
        assert_eq!(log[0].files[0].relative_path, "app.py");
        let file_log = history::git_file_history(&dir, "app.py", 10, 0).unwrap();
        assert_eq!(file_log[0].hash, log[0].hash);
        assert!(history::git_file_history(&dir, "*.py", 10, 0).unwrap().is_empty());
        assert!(history::git_file_history(&dir, ".env.local", 10, 0).is_err());
        assert!(history::git_file_history(&dir, "../app.py", 10, 0).is_err());

        let bl = blame::git_blame_line(&dir, "app.py", 1).unwrap();
        assert!(!bl.uncommitted);
        assert_eq!(bl.author, "AE Test");

        let _ = fs::remove_dir_all(&dir);
    }
}
