//! Bounded source evidence for workspace handoffs.

use super::redact_secrets;
use crate::fs::document_service::validate_relative_path;
use crate::git_diff::parse_unified_diff;
use crate::git_ops::local_git_safe;
use crate::search::has_sensitive_segment;
use std::collections::BTreeSet;
use std::fs::{self, File};
use std::io::Read;
use std::path::Path;

const MAX_FILES: usize = 8;
const MAX_FILE_BYTES: u64 = 64 * 1024;
const MAX_LINES: usize = 10;

fn usable_path(path: &str) -> bool {
    !path.chars().any(char::is_control)
        && validate_relative_path(path).is_ok()
        && !has_sensitive_segment(path)
        && matches!(
            Path::new(path)
                .extension()
                .and_then(|s| s.to_str())
                .map(str::to_ascii_lowercase)
                .as_deref(),
            Some(
                "py" | "sql"
                    | "rs"
                    | "ts"
                    | "tsx"
                    | "js"
                    | "jsx"
                    | "java"
                    | "kt"
                    | "go"
                    | "rb"
                    | "php"
                    | "vue"
                    | "cs"
                    | "c"
                    | "cpp"
                    | "h"
                    | "md"
                    | "css"
                    | "html"
            )
        )
}

// Use Git's tree metadata to reject large files, gitlinks and symlinks before diffing.
fn tree_file_ok(root: &Path, rev: &str, path: &str) -> bool {
    let Ok(raw) = local_git_safe(
        root,
        &[
            "--literal-pathspecs",
            "ls-tree",
            "-l",
            "-z",
            rev,
            "--",
            path,
        ],
    ) else {
        return false;
    };
    if raw.is_empty() {
        return true;
    }
    let text = String::from_utf8_lossy(&raw);
    let Some((meta, _)) = text.split_once('\t') else {
        return false;
    };
    let fields = meta.split_whitespace().collect::<Vec<_>>();
    matches!(fields.as_slice(), ["100644" | "100755", "blob", _, size]
        if size.parse::<u64>().is_ok_and(|n| n <= MAX_FILE_BYTES))
}

fn working_file_ok(root: &Path, path: &str) -> bool {
    let file = root.join(path);
    match fs::symlink_metadata(&file) {
        Ok(meta) => {
            meta.is_file()
                && meta.len() <= MAX_FILE_BYTES
                && file.canonicalize().is_ok_and(|resolved| resolved == file)
        }
        Err(error) => error.kind() == std::io::ErrorKind::NotFound,
    }
}

fn diff_lines(
    root: &Path,
    path: &str,
    rev: Option<&str>,
    committed: bool,
    cached: bool,
) -> Option<Vec<(String, String)>> {
    if let Some(rev) = rev {
        if !tree_file_ok(root, rev, path) {
            return None;
        }
        if committed {
            let parent = format!("{rev}^");
            if local_git_safe(root, &["rev-parse", "--verify", &parent]).is_ok()
                && !tree_file_ok(root, &parent, path)
            {
                return None;
            }
        }
    }
    let mut args = vec![
        "--literal-pathspecs",
        if committed { "show" } else { "diff" },
        "--no-color",
        "--no-ext-diff",
        "--no-textconv",
        "--no-renames",
        "--unified=0",
    ];
    if committed {
        args.push("--format=");
    } else if cached {
        args.push("--cached");
    }
    args.extend(rev);
    args.extend(["--", path]);
    let raw = local_git_safe(root, &args).ok()?;
    Some(
        parse_unified_diff(&String::from_utf8_lossy(&raw))
            .into_iter()
            .flat_map(|f| f.hunks)
            .flat_map(|h| h.lines)
            .filter_map(|l| {
                let anchor = match (l.new_line, l.old_line) {
                    (Some(n), None) => format!("+{n}"),
                    (None, Some(n)) => format!("-{n}"),
                    _ => return None,
                };
                Some((anchor, l.text))
            })
            .collect(),
    )
}

fn untracked_lines(root: &Path, path: &str) -> Option<Vec<(String, String)>> {
    let mut text = String::new();
    File::open(root.join(path))
        .ok()?
        .take(MAX_FILE_BYTES + 1)
        .read_to_string(&mut text)
        .ok()?;
    if text.len() as u64 > MAX_FILE_BYTES || text.contains('\0') {
        return None;
    }
    Some(
        text.lines()
            .enumerate()
            .map(|(i, line)| (format!("+{}", i + 1), line.to_owned()))
            .collect(),
    )
}

fn line_priority(line: &str) -> u8 {
    let lower = line.trim_start().to_ascii_lowercase();
    if [
        "def test_",
        "async def test_",
        "create ",
        "alter ",
        "grant ",
        "revoke ",
        "@test",
    ]
    .iter()
    .any(|prefix| lower.starts_with(prefix))
    {
        return 0;
    }
    if [
        "insert ",
        "update ",
        "select ",
        "constraint ",
        "def ",
        "class ",
        "assert ",
        "pytest",
        "fn ",
        "function ",
        "export ",
        "route",
    ]
    .iter()
    .any(|keyword| lower.contains(keyword))
    {
        return 1;
    }
    2
}

fn append_lines(out: &mut String, path: &str, lines: Vec<(String, String)>) {
    if lines
        .iter()
        .any(|(_, text)| text.contains("PRIVATE KEY-----"))
    {
        return;
    }
    let mut indices = lines
        .iter()
        .enumerate()
        .filter(|(_, (_, text))| !text.trim().is_empty())
        .map(|(i, (_, text))| (line_priority(text), i))
        .collect::<Vec<_>>();
    indices.sort_unstable();
    let mut chosen = indices
        .into_iter()
        .take(MAX_LINES)
        .map(|(_, i)| i)
        .collect::<Vec<_>>();
    if chosen.is_empty() {
        return;
    }
    chosen.sort_unstable();
    out.push_str(&format!("- `{path}`\n"));
    for i in chosen {
        let (anchor, text) = &lines[i];
        let safe = redact_secrets(text);
        let compact = safe
            .trim()
            .chars()
            .filter(|ch| !ch.is_control())
            .take(180)
            .collect::<String>();
        out.push_str(&format!("  - {anchor}  `{}`\n", compact.replace('`', "'")));
    }
}

/// Dirty workspaces describe the edits to resume. Clean ones use the latest non-merge commit.
pub(super) fn change_evidence(
    root: &Path,
    changed: &BTreeSet<String>,
    untracked: &BTreeSet<String>,
    head: Option<&str>,
    dirty: bool,
) -> (Option<String>, String) {
    let mut out = String::new();
    if dirty {
        for path in changed
            .iter()
            .filter(|p| usable_path(p) && working_file_ok(root, p))
            .take(MAX_FILES)
        {
            let lines = if untracked.contains(path) {
                untracked_lines(root, path)
            } else {
                let mut lines =
                    diff_lines(root, path, head, false, head.is_none()).unwrap_or_default();
                if head.is_none() {
                    lines.extend(diff_lines(root, path, None, false, false).unwrap_or_default());
                } else if lines.is_empty() {
                    lines = diff_lines(root, path, head, false, true).unwrap_or_default();
                }
                Some(lines)
            };
            if let Some(lines) = lines {
                append_lines(&mut out, path, lines);
            }
        }
        return (None, out);
    }
    if head.is_some()
        && let Ok(raw) = local_git_safe(
            root,
            &[
                "log",
                "-1",
                "--no-merges",
                "--no-show-signature",
                "--format=%H",
                "HEAD",
                "--",
            ],
        )
    {
        let rev = String::from_utf8_lossy(&raw);
        let rev = rev.trim();
        if !rev.is_empty()
            && let Ok(paths) = local_git_safe(
                root,
                &[
                    "diff-tree",
                    "--root",
                    "-r",
                    "--no-commit-id",
                    "--find-renames",
                    "--diff-filter=AMD",
                    "--name-only",
                    "-z",
                    rev,
                ],
            )
        {
            for path in String::from_utf8_lossy(&paths)
                .split('\0')
                .filter(|p| usable_path(p))
                .take(MAX_FILES)
            {
                if let Some(lines) = diff_lines(root, path, Some(rev), true, false) {
                    append_lines(&mut out, path, lines);
                }
            }
            return (Some(rev.chars().take(12).collect()), out);
        }
    }
    (None, out)
}
