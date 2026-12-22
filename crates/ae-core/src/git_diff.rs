//! Workspace-confined Git Diff review generator with exact file/line jump anchors (`S1-03`).

use ae_domain::error::{DomainError, ErrorCode};
use serde_json::{Value, json};
use std::path::Path;
use std::process::{Command, Stdio};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiffLine {
    pub kind: &'static str, // "context" | "add" | "del"
    pub old_line: Option<usize>,
    pub new_line: Option<usize>,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiffHunk {
    pub header: String,
    pub old_start: usize,
    pub old_count: usize,
    pub new_start: usize,
    pub new_count: usize,
    pub lines: Vec<DiffLine>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiffFile {
    pub relative_path: String,
    pub status: String,
    pub added_lines: usize,
    pub removed_lines: usize,
    pub hunks: Vec<DiffHunk>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GitDiffReport {
    pub workspace_id: String,
    pub is_git_repo: bool,
    pub head_commit: Option<String>,
    pub files: Vec<DiffFile>,
}

impl GitDiffReport {
    pub fn to_json(&self) -> Value {
        json!({
            "workspaceId": self.workspace_id,
            "isGitRepo": self.is_git_repo,
            "headCommit": self.head_commit,
            "files": self.files.iter().map(DiffFile::to_json).collect::<Vec<_>>(),
        })
    }
}

impl DiffFile {
    pub(crate) fn to_json(&self) -> Value {
        json!({
                "relativePath": self.relative_path,
                "status": self.status,
                "addedLines": self.added_lines,
                "removedLines": self.removed_lines,
                "hunks": self.hunks.iter().map(|h| json!({
                    "header": h.header,
                    "oldStart": h.old_start,
                    "oldCount": h.old_count,
                    "newStart": h.new_start,
                    "newCount": h.new_count,
                    "lines": h.lines.iter().map(|l| json!({
                        "kind": l.kind,
                        "oldLine": l.old_line,
                        "newLine": l.new_line,
                        "text": l.text,
                    })).collect::<Vec<_>>(),
                })).collect::<Vec<_>>(),
        })
    }
}

/// Computes a structured workspace-confined Git diff against `HEAD` (or working tree vs index if unborn).
pub fn collect_workspace_git_diff(
    workspace_id: &str,
    workspace_root: &Path,
) -> Result<GitDiffReport, DomainError> {
    if !workspace_root.is_dir() {
        return Err(DomainError::new(ErrorCode::NotFound, "workspace root directory not found"));
    }
    let inside = run_git(workspace_root, &["rev-parse", "--is-inside-work-tree"]);
    let Ok(out) = inside else {
        return Ok(GitDiffReport {
            workspace_id: workspace_id.to_string(),
            is_git_repo: false,
            head_commit: None,
            files: Vec::new(),
        });
    };
    if out.trim() != "true" {
        return Ok(GitDiffReport {
            workspace_id: workspace_id.to_string(),
            is_git_repo: false,
            head_commit: None,
            files: Vec::new(),
        });
    }

    let head_commit = run_git(workspace_root, &["rev-parse", "HEAD"])
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());

    let diff_args: &[&str] = if head_commit.is_some() {
        &["diff", "--no-color", "--no-ext-diff", "--unified=3", "HEAD", "--"]
    } else {
        &["diff", "--no-color", "--no-ext-diff", "--unified=3", "--"]
    };
    let raw_diff = run_git(workspace_root, diff_args).unwrap_or_default();
    let mut files = parse_unified_diff(&raw_diff);

    // Also capture untracked non-ignored files so newly created files appear in review.
    if let Ok(untracked) = run_git(workspace_root, &["ls-files", "--others", "--exclude-standard"]) {
        for rel in untracked.lines().map(str::trim).filter(|s| !s.is_empty()) {
            let norm = rel.replace('\\', "/");
            if files.iter().any(|f| f.relative_path == norm) {
                continue;
            }
            if let Ok(text) = std::fs::read_to_string(workspace_root.join(&norm)) {
                let mut lines = Vec::new();
                for (i, line) in text.lines().enumerate() {
                    lines.push(DiffLine {
                        kind: "add",
                        old_line: None,
                        new_line: Some(i + 1),
                        text: line.to_string(),
                    });
                }
                let added = lines.len();
                files.push(DiffFile {
                    relative_path: norm,
                    status: "A".to_string(),
                    added_lines: added,
                    removed_lines: 0,
                    hunks: if added > 0 {
                        vec![DiffHunk {
                            header: format!("@@ -0,0 +1,{added} @@"),
                            old_start: 0,
                            old_count: 0,
                            new_start: 1,
                            new_count: added,
                            lines,
                        }]
                    } else {
                        Vec::new()
                    },
                });
            }
        }
    }
    files.sort_by(|a, b| a.relative_path.cmp(&b.relative_path));

    Ok(GitDiffReport {
        workspace_id: workspace_id.to_string(),
        is_git_repo: true,
        head_commit,
        files,
    })
}

/// Computes a structured diff of the current working tree against merge-base of the default branch
/// (`main` / `master` / `origin/main` / `origin/master`), falling back to `HEAD` (`DEV-29-02`).
pub fn collect_branch_base_git_diff(
    workspace_id: &str,
    workspace_root: &Path,
) -> Result<(Option<String>, GitDiffReport), DomainError> {
    if !workspace_root.is_dir() {
        return Err(DomainError::new(ErrorCode::NotFound, "workspace root directory not found"));
    }
    let Ok(out) = run_git(workspace_root, &["rev-parse", "--is-inside-work-tree"]) else {
        return Ok((
            None,
            GitDiffReport {
                workspace_id: workspace_id.to_string(),
                is_git_repo: false,
                head_commit: None,
                files: Vec::new(),
            },
        ));
    };
    if out.trim() != "true" {
        return Ok((
            None,
            GitDiffReport {
                workspace_id: workspace_id.to_string(),
                is_git_repo: false,
                head_commit: None,
                files: Vec::new(),
            },
        ));
    }

    let mut chosen_branch: Option<String> = None;
    let mut base_ref: Option<String> = None;
    for candidate in ["main", "master", "origin/main", "origin/master"] {
        if run_git(workspace_root, &["rev-parse", "--verify", candidate]).is_ok()
            && let Ok(mb) = run_git(workspace_root, &["merge-base", candidate, "HEAD"])
        {
            let sha = mb.trim().to_string();
            if !sha.is_empty() {
                chosen_branch = Some(candidate.to_string());
                base_ref = Some(sha);
                break;
            }
        }
    }
    let Some(base_sha) = base_ref else {
        let rep = collect_workspace_git_diff(workspace_id, workspace_root)?;
        return Ok((Some("HEAD".to_string()), rep));
    };

    let raw_diff = run_git(
        workspace_root,
        &["diff", "--no-color", "--no-ext-diff", "--unified=3", &base_sha, "--"],
    )
    .unwrap_or_default();
    let mut files = parse_unified_diff(&raw_diff);

    if let Ok(untracked) = run_git(workspace_root, &["ls-files", "--others", "--exclude-standard"]) {
        for rel in untracked.lines().map(str::trim).filter(|s| !s.is_empty()) {
            let norm = rel.replace('\\', "/");
            if files.iter().any(|f| f.relative_path == norm) {
                continue;
            }
            if let Ok(text) = std::fs::read_to_string(workspace_root.join(&norm)) {
                let lines: Vec<DiffLine> = text
                    .lines()
                    .enumerate()
                    .map(|(i, line)| DiffLine {
                        kind: "add",
                        old_line: None,
                        new_line: Some(i + 1),
                        text: line.to_string(),
                    })
                    .collect();
                let added = lines.len();
                files.push(DiffFile {
                    relative_path: norm,
                    status: "A".to_string(),
                    added_lines: added,
                    removed_lines: 0,
                    hunks: if added > 0 {
                        vec![DiffHunk {
                            header: format!("@@ -0,0 +1,{added} @@"),
                            old_start: 0,
                            old_count: 0,
                            new_start: 1,
                            new_count: added,
                            lines,
                        }]
                    } else {
                        Vec::new()
                    },
                });
            }
        }
    }
    files.sort_by(|a, b| a.relative_path.cmp(&b.relative_path));
    Ok((
        chosen_branch,
        GitDiffReport {
            workspace_id: workspace_id.to_string(),
            is_git_repo: true,
            head_commit: Some(base_sha),
            files,
        },
    ))
}

fn run_git(cwd: &Path, args: &[&str]) -> Result<String, DomainError> {
    let mut cmd = Command::new("git");
    cmd.current_dir(cwd)
        .args(args)
        .env_clear()
        .env("GIT_TERMINAL_PROMPT", "0")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    for key in ["PATH", "Path", "SystemRoot", "TEMP", "TMP", "USERPROFILE", "HOME"] {
        if let Some(val) = std::env::var_os(key) {
            cmd.env(key, val);
        }
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }
    let out = cmd.output().map_err(|e| DomainError::new(ErrorCode::StorageError, format!("git exec failed: {e}")))?;
    if !out.status.success() {
        return Err(DomainError::new(
            ErrorCode::StorageError,
            String::from_utf8_lossy(&out.stderr).trim().to_string(),
        ));
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

pub(crate) fn parse_unified_diff(raw: &str) -> Vec<DiffFile> {
    let mut files: Vec<DiffFile> = Vec::new();
    let mut cur_file: Option<DiffFile> = None;
    let mut cur_hunk: Option<DiffHunk> = None;
    let mut old_ln = 0usize;
    let mut new_ln = 0usize;

    let flush_hunk = |file: &mut Option<DiffFile>, hunk: &mut Option<DiffHunk>| {
        if let (Some(f), Some(h)) = (file.as_mut(), hunk.take()) {
            f.hunks.push(h);
        }
    };
    let flush_file = |files: &mut Vec<DiffFile>, file: &mut Option<DiffFile>, hunk: &mut Option<DiffHunk>| {
        flush_hunk(file, hunk);
        if let Some(f) = file.take() {
            files.push(f);
        }
    };

    for line in raw.lines() {
        if let Some(rest) = line.strip_prefix("diff --git ") {
            flush_file(&mut files, &mut cur_file, &mut cur_hunk);
            let rel = rest
                .split(" b/")
                .nth(1)
                .unwrap_or(rest)
                .trim_matches('"')
                .replace('\\', "/");
            cur_file = Some(DiffFile {
                relative_path: rel,
                status: "M".to_string(),
                added_lines: 0,
                removed_lines: 0,
                hunks: Vec::new(),
            });
            continue;
        }
        let Some(f) = cur_file.as_mut() else { continue };
        if line.starts_with("new file mode") {
            f.status = "A".to_string();
        } else if line.starts_with("deleted file mode") {
            f.status = "D".to_string();
        } else if line.starts_with("@@ ") && let Some((os, oc, ns, nc)) = parse_hunk_header(line) {
            flush_hunk(&mut cur_file, &mut cur_hunk);
            old_ln = os;
            new_ln = ns;
            cur_hunk = Some(DiffHunk {
                header: line.to_string(),
                old_start: os,
                old_count: oc,
                new_start: ns,
                new_count: nc,
                lines: Vec::new(),
            });
        } else if let Some(h) = cur_hunk.as_mut() {
            if let Some(body) = line.strip_prefix('+') {
                f.added_lines += 1;
                h.lines.push(DiffLine {
                    kind: "add",
                    old_line: None,
                    new_line: Some(new_ln),
                    text: body.to_string(),
                });
                new_ln += 1;
            } else if let Some(body) = line.strip_prefix('-') {
                f.removed_lines += 1;
                h.lines.push(DiffLine {
                    kind: "del",
                    old_line: Some(old_ln),
                    new_line: None,
                    text: body.to_string(),
                });
                old_ln += 1;
            } else if let Some(body) = line.strip_prefix(' ') {
                h.lines.push(DiffLine {
                    kind: "context",
                    old_line: Some(old_ln),
                    new_line: Some(new_ln),
                    text: body.to_string(),
                });
                old_ln += 1;
                new_ln += 1;
            }
        }
    }
    flush_file(&mut files, &mut cur_file, &mut cur_hunk);
    files
}

fn parse_hunk_header(line: &str) -> Option<(usize, usize, usize, usize)> {
    let inner = line.strip_prefix("@@ ")?.split(" @@").next()?;
    let mut parts = inner.split_whitespace();
    let old_part = parts.next()?.strip_prefix('-')?;
    let new_part = parts.next()?.strip_prefix('+')?;
    let (os, oc) = parse_range_pair(old_part)?;
    let (ns, nc) = parse_range_pair(new_part)?;
    Some((os, oc, ns, nc))
}

fn parse_range_pair(s: &str) -> Option<(usize, usize)> {
    match s.split_once(',') {
        Some((a, b)) => Some((a.parse().ok()?, b.parse().ok()?)),
        None => Some((s.parse().ok()?, 1)),
    }
}
