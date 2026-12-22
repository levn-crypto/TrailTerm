//! Read-only comparisons of a linked worktree with a local or remote-tracking branch.

use super::{commit_id, invalid, local_git as git};
use crate::fs::document_service::validate_relative_path;
use crate::git_diff::{DiffFile, DiffHunk, DiffLine, parse_unified_diff};
use crate::git_ops::disabled_git_filters;
use crate::search::{has_sensitive_segment, is_binary_prefix};
use ae_domain::error::{DomainError, ErrorCode};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::fs;
use std::io::Read;
use std::path::Path;

const MAX_PREVIEW_BYTES: usize = 512 * 1024;
const MAX_PREVIEW_LINES: usize = 4_000;

fn branch_label(reference: &str) -> Option<&str> {
    reference
        .strip_prefix("refs/heads/")
        .or_else(|| reference.strip_prefix("refs/remotes/"))
        .filter(|name| !name.is_empty())
}

pub(super) fn comparison_targets(root: &Path, primary: Option<&str>) -> Result<Value, DomainError> {
    let output = git(
        root,
        &[
            "for-each-ref",
            "--format=%(refname)%00%(symref)",
            "refs/heads",
            "refs/remotes",
        ],
    )?;
    let primary_ref = primary.map(|name| format!("refs/heads/{name}"));
    let mut refs = Vec::new();
    for entry in output.split(|&b| b == b'\n') {
        let Ok(row) = std::str::from_utf8(entry) else {
            continue;
        };
        let Some((reference, symbolic)) = row.trim_end_matches('\r').split_once('\0') else {
            continue;
        };
        if symbolic.is_empty()
            && let Some(label) = branch_label(reference)
        {
            refs.push((reference, label));
        }
    }
    refs.sort_by_key(|&(reference, label)| {
        let rank = match reference {
            "refs/heads/main" => 0,
            "refs/heads/master" => 1,
            "refs/remotes/origin/main" => 2,
            "refs/remotes/origin/master" => 3,
            _ if Some(reference) == primary_ref.as_deref() => 4,
            _ if reference.starts_with("refs/heads/") => 5,
            _ => 6,
        };
        (rank, label, reference)
    });
    Ok(json!(
        refs.into_iter()
            .map(|(reference, label)| json!({
                "reference": reference, "label": label
            }))
            .collect::<Vec<_>>()
    ))
}

struct Comparison {
    target: String,
    head: String,
    base: String,
}

fn resolve_head_and_target(root: &Path, target_ref: &str) -> Result<(String, String), DomainError> {
    if branch_label(target_ref).is_none() || target_ref.len() > 1024 {
        return Err(invalid("Select a local or remote-tracking branch"));
    }
    git(root, &["check-ref-format", target_ref])?;
    let target = git(root, &["show-ref", "--hash", "--verify", "--", target_ref])?;
    let head = git(root, &["rev-parse", "--verify", "HEAD^{commit}"])?;
    Ok((commit_id(&head)?, commit_id(&target)?))
}

fn resolve_comparison(
    root: &Path,
    target_ref: &str,
    expected: Option<(&str, &str)>,
) -> Result<Comparison, DomainError> {
    let (head, target) = resolve_head_and_target(root, target_ref)?;
    if expected.is_some_and(|(old_head, old_target)| old_head != head || old_target != target) {
        return Err(DomainError::new(
            ErrorCode::Conflict,
            "A branch changed. Refresh the comparison.",
        ));
    }
    let base = git(root, &["merge-base", &target, &head]).map_err(|_| {
        DomainError::new(
            ErrorCode::NotFound,
            "The selected branch and worktree have no available common ancestor",
        )
    })?;
    Ok(Comparison {
        base: commit_id(&base)?,
        head,
        target,
    })
}

#[derive(Clone, Copy)]
pub enum DiffScope {
    Committed,
    Staged,
    Unstaged,
}

impl DiffScope {
    pub fn parse(value: &str) -> Result<Self, DomainError> {
        match value {
            "committed" => Ok(Self::Committed),
            "staged" => Ok(Self::Staged),
            "unstaged" => Ok(Self::Unstaged),
            _ => Err(invalid("Unknown comparison scope")),
        }
    }
}

fn safe_path(value: &str) -> bool {
    !has_sensitive_segment(value)
        && !value.contains(['\\', ':'])
        && !value.chars().any(char::is_control)
        && validate_relative_path(value).is_ok()
}

fn scoped_diff(
    root: &Path,
    comparison: &Comparison,
    scope: DiffScope,
    format: &[&str],
    file: Option<&str>,
    filter_settings: &[String],
) -> Result<Vec<u8>, DomainError> {
    let mut args = vec!["-c", "core.bigFileThreshold=1048576"];
    if matches!(scope, DiffScope::Unstaged) {
        for entry in filter_settings {
            args.extend(["-c", entry]);
        }
    }
    args.extend([
        "diff",
        "--no-ext-diff",
        "--no-textconv",
        "--no-color",
        "--no-renames",
        "--no-relative",
        "--ignore-submodules=dirty",
        "--submodule=short",
        "--src-prefix=a/",
        "--dst-prefix=b/",
    ]);
    args.extend_from_slice(format);
    match scope {
        DiffScope::Committed => args.extend([comparison.base.as_str(), comparison.head.as_str()]),
        DiffScope::Staged => args.extend(["--cached", &comparison.head]),
        DiffScope::Unstaged => {}
    }
    args.push("--");
    let pathspec = file.map(|file| format!(":(top,literal){file}"));
    if let Some(path) = &pathspec {
        args.push(path);
    }
    git(root, &args)
}

fn paths(
    root: &Path,
    comparison: &Comparison,
    scope: DiffScope,
    file: Option<&str>,
    filters: &[String],
) -> Result<BTreeMap<String, String>, DomainError> {
    let output = scoped_diff(
        root,
        comparison,
        scope,
        &["--name-status", "-z"],
        file,
        filters,
    )?;
    let mut paths = BTreeMap::new();
    let mut records = output.split(|&b| b == 0);
    while let (Some(status), Some(path)) = (records.next(), records.next()) {
        let (Ok(status), Ok(path)) = (std::str::from_utf8(status), std::str::from_utf8(path))
        else {
            continue;
        };
        if !safe_path(path) || file.is_some_and(|wanted| wanted != path) {
            continue;
        }
        paths
            .entry(path.to_owned())
            .and_modify(|existing| {
                if status == "U" {
                    *existing = status.to_owned();
                }
            })
            .or_insert_with(|| status.to_owned());
    }
    if matches!(scope, DiffScope::Unstaged) {
        let mut command = vec!["ls-files", "--others", "--exclude-standard", "-z", "--"];
        let spec = file.map(|path| format!(":(top,literal){path}"));
        if let Some(spec) = &spec {
            command.push(spec);
        }
        let untracked = git(root, &command)?;
        for raw in untracked.split(|&b| b == 0) {
            if let Ok(path) = std::str::from_utf8(raw)
                && safe_path(path)
                && file.is_none_or(|wanted| wanted == path)
            {
                paths
                    .entry(path.to_owned())
                    .or_insert_with(|| "?".to_owned());
            }
        }
    }
    Ok(paths)
}

fn verify_refs(root: &Path, target_ref: &str, comparison: &Comparison) -> Result<(), DomainError> {
    let (head, target) = resolve_head_and_target(root, target_ref)?;
    if head != comparison.head || target != comparison.target {
        return Err(DomainError::new(
            ErrorCode::Conflict,
            "A branch changed. Refresh the comparison.",
        ));
    }
    Ok(())
}

pub fn summarize(root: &Path, target_ref: &str) -> Result<Value, DomainError> {
    let comparison = resolve_comparison(root, target_ref, None)?;
    let filters = disabled_git_filters(root)?;
    let list = |scope| -> Result<Vec<Value>, DomainError> {
        Ok(paths(root, &comparison, scope, None, &filters)?
            .into_iter()
            .map(|(path, status)| json!({ "relativePath": path, "status": status }))
            .collect())
    };
    let committed = list(DiffScope::Committed)?;
    let staged = list(DiffScope::Staged)?;
    let unstaged = list(DiffScope::Unstaged)?;
    verify_refs(root, target_ref, &comparison)?;
    Ok(json!({
        "headCommit": comparison.head,
        "targetCommit": comparison.target,
        "baseCommit": comparison.base,
        "committed": committed,
        "staged": staged,
        "unstaged": unstaged,
    }))
}

fn skipped(kind: &'static str) -> Value {
    json!({ "kind": kind })
}

fn untracked_preview(path: &Path, relative: &str) -> Result<Value, DomainError> {
    let file = fs::File::open(path).map_err(super::io_error)?;
    let mut bytes = Vec::new();
    file.take(MAX_PREVIEW_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(super::io_error)?;
    if bytes.len() > MAX_PREVIEW_BYTES {
        return Ok(skipped("tooLarge"));
    }
    let Ok(text) = std::str::from_utf8(&bytes) else {
        return Ok(skipped("noText"));
    };
    if is_binary_prefix(&bytes) {
        return Ok(skipped("noText"));
    }
    if text.lines().take(MAX_PREVIEW_LINES + 1).count() > MAX_PREVIEW_LINES {
        return Ok(skipped("tooLarge"));
    }
    let lines: Vec<_> = text
        .lines()
        .enumerate()
        .map(|(i, line)| DiffLine {
            kind: "add",
            old_line: None,
            new_line: Some(i + 1),
            text: line.to_owned(),
        })
        .collect();
    let added = lines.len();
    if added == 0 {
        return Ok(skipped("noText"));
    }
    let file = DiffFile {
        relative_path: relative.to_owned(),
        status: "?".to_owned(),
        added_lines: added,
        removed_lines: 0,
        hunks: vec![DiffHunk {
            header: format!("@@ -0,0 +1,{added} @@"),
            old_start: 0,
            old_count: 0,
            new_start: 1,
            new_count: added,
            lines,
        }],
    };
    Ok(json!({ "kind": "text", "file": file.to_json() }))
}

pub fn file_diff(
    root: &Path,
    target_ref: &str,
    expected: (&str, &str),
    scope: DiffScope,
    relative: &str,
) -> Result<Value, DomainError> {
    if !safe_path(relative) {
        return Err(DomainError::new(
            ErrorCode::PermissionDenied,
            "Path unavailable for diff review",
        ));
    }
    let comparison = resolve_comparison(root, target_ref, Some(expected))?;
    let filters = disabled_git_filters(root)?;
    let mut changes = paths(root, &comparison, scope, Some(relative), &filters)?;
    let Some(status) = changes.remove(relative) else {
        return Err(DomainError::new(
            ErrorCode::Conflict,
            "This file's changes moved. Refresh the comparison.",
        ));
    };
    if status == "U" {
        return Ok(skipped("unmerged"));
    }
    let working_file = if matches!(scope, DiffScope::Unstaged) {
        let canonical_root = root.canonicalize().map_err(super::io_error)?;
        let path = canonical_root.join(relative);
        match fs::symlink_metadata(&path) {
            Ok(meta) if meta.file_type().is_file() => {
                let path = path.canonicalize().map_err(super::io_error)?;
                let physical = path
                    .strip_prefix(&canonical_root)
                    .ok()
                    .and_then(Path::to_str);
                if !physical.is_some_and(|path| safe_path(&path.replace('\\', "/"))) {
                    return Err(DomainError::new(
                        ErrorCode::PermissionDenied,
                        "Path unavailable for diff review",
                    ));
                }
                Some(path)
            }
            Ok(_) => return Ok(skipped("noText")),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound && status == "D" => None,
            Err(err) => return Err(super::io_error(err)),
        }
    } else {
        None
    };
    let result = if status == "?" {
        untracked_preview(
            working_file
                .as_deref()
                .ok_or_else(|| invalid("Missing working file"))?,
            relative,
        )?
    } else {
        let raw = scoped_diff(
            root,
            &comparison,
            scope,
            &["--patch", "--unified=3", "--word-diff=none"],
            Some(relative),
            &filters,
        )?;
        if raw.len() > MAX_PREVIEW_BYTES {
            return Ok(skipped("tooLarge"));
        }
        let Ok(text) = std::str::from_utf8(&raw) else {
            return Ok(skipped("noText"));
        };
        if text
            .lines()
            .take_while(|line| !line.starts_with("@@ "))
            .any(|line| {
                line.ends_with(" 120000") && (line.starts_with("index ") || line.contains(" mode "))
            })
        {
            return Ok(skipped("noText"));
        }
        if text.lines().take(MAX_PREVIEW_LINES + 1).count() > MAX_PREVIEW_LINES {
            return Ok(skipped("tooLarge"));
        }
        let mut files = parse_unified_diff(text);
        if files.len() != 1 || files[0].hunks.is_empty() {
            return Ok(skipped("noText"));
        }
        let file = &mut files[0];
        file.relative_path = relative.to_owned();
        file.status = status;
        json!({ "kind": "text", "file": file.to_json() })
    };
    verify_refs(root, target_ref, &comparison)?;
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::worktree::create_worktree;
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn compares_diverged_branches_and_keeps_each_worktree_layer_separate() {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let sandbox =
            std::env::temp_dir().join(format!("ae-compare-{}-{nonce}", std::process::id()));
        let primary = sandbox.join("primary");
        fs::create_dir_all(primary.join("src/b section")).unwrap();
        git(&primary, &["init", "-q", "--initial-branch=main"]).unwrap();
        git(&primary, &["config", "core.autocrlf", "false"]).unwrap();
        let commit = |root: &Path, subject: &str| {
            git(
                root,
                &[
                    "-c",
                    "user.email=ae@example.invalid",
                    "-c",
                    "user.name=AEditor",
                    "-c",
                    "commit.gpgSign=false",
                    "commit",
                    "-qm",
                    subject,
                ],
            )
            .unwrap();
        };
        let file = "src/b section/example [1].txt";
        fs::write(primary.join(file), "common version\n").unwrap();
        fs::write(primary.join(".gitattributes"), "*.txt filter=fixture\n").unwrap();
        git(&primary, &["add", "--", "."]).unwrap();
        commit(&primary, "shared start");
        let common = commit_id(&git(&primary, &["rev-parse", "HEAD"]).unwrap()).unwrap();

        let first = create_worktree(&primary, "agent/one", "main", None).unwrap();
        let other = create_worktree(&primary, "agent/two", "main", None).unwrap();
        fs::write(primary.join(file), "change only on main\n").unwrap();
        git(&primary, &["add", "--", file]).unwrap();
        commit(&primary, "main advances");

        fs::write(first.join(file), "committed version\n").unwrap();
        fs::write(first.join(".env.fixture"), "committed secret marker\n").unwrap();
        git(&first, &["add", "--", file, ".env.fixture"]).unwrap();
        commit(&first, "agent work");
        fs::write(first.join(file), "staged version\n").unwrap();
        fs::write(first.join(".env.fixture"), "staged secret marker\n").unwrap();
        git(&first, &["add", "--", file, ".env.fixture"]).unwrap();
        fs::write(first.join(file), "disk version\n").unwrap();
        fs::write(first.join(".env.fixture"), "unstaged secret marker\n").unwrap();
        fs::write(first.join("auth.json"), "untracked secret marker\n").unwrap();
        fs::write(first.join("new [file].txt"), "new file\n").unwrap();
        fs::create_dir(first.join("dist")).unwrap();
        fs::write(first.join("dist/review.txt"), "output tracked by Git\n").unwrap();
        fs::write(first.join("image.bin"), [0, 1, 2]).unwrap();
        fs::write(first.join("large.bin"), vec![b'x'; MAX_PREVIEW_BYTES + 1]).unwrap();
        git(
            &first,
            &["config", "filter.fixture.clean", "echo should-not-run"],
        )
        .unwrap();
        git(&first, &["config", "filter.fixture.required", "true"]).unwrap();

        let target = "refs/heads/main";
        let summary = summarize(&first, target).unwrap();
        assert_eq!(summary["baseCommit"], common);
        for scope in ["committed", "staged", "unstaged"] {
            assert!(
                summary[scope]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|item| item["relativePath"] == file)
            );
        }
        let serialized = summary.to_string();
        for sensitive in [".env.fixture", "auth.json", "secret marker"] {
            assert!(!serialized.contains(sensitive));
        }
        let ids = (
            summary["headCommit"].as_str().unwrap(),
            summary["targetCommit"].as_str().unwrap(),
        );
        assert_eq!(
            file_diff(&first, target, ids, DiffScope::Unstaged, "dist/review.txt").unwrap()["kind"],
            "text"
        );
        for (scope, left, right) in [
            (DiffScope::Committed, "common version", "committed version"),
            (DiffScope::Staged, "committed version", "staged version"),
            (DiffScope::Unstaged, "staged version", "disk version"),
        ] {
            let patch = file_diff(&first, target, ids, scope, file).unwrap();
            assert_eq!(patch["file"]["relativePath"], file);
            let lines = patch["file"]["hunks"][0]["lines"].as_array().unwrap();
            assert_eq!(lines[0]["text"], left);
            assert_eq!(lines[1]["text"], right);
        }
        assert_eq!(
            file_diff(&first, target, ids, DiffScope::Unstaged, "new [file].txt").unwrap()["file"]
                ["status"],
            "?"
        );
        assert_eq!(
            file_diff(&first, target, ids, DiffScope::Unstaged, "image.bin").unwrap()["kind"],
            "noText"
        );
        assert_eq!(
            file_diff(&first, target, ids, DiffScope::Unstaged, "large.bin").unwrap()["kind"],
            "tooLarge"
        );
        assert_eq!(
            file_diff(&first, target, ids, DiffScope::Staged, ".env.fixture")
                .unwrap_err()
                .code,
            ErrorCode::PermissionDenied
        );
        assert_eq!(
            file_diff(&first, target, ids, DiffScope::Committed, "src")
                .unwrap_err()
                .code,
            ErrorCode::Conflict
        );
        assert_eq!(summarize(&other, target).unwrap()["unstaged"], json!([]));
        assert_eq!(
            fs::read_to_string(primary.join(file)).unwrap(),
            "change only on main\n"
        );
        assert_eq!(
            fs::read_to_string(other.join(file)).unwrap(),
            "common version\n"
        );
        assert_eq!(
            fs::read_to_string(first.join(file)).unwrap(),
            "disk version\n"
        );

        git(
            &primary,
            &[
                "-c",
                "user.email=ae@example.invalid",
                "-c",
                "user.name=AEditor",
                "-c",
                "commit.gpgSign=false",
                "-c",
                "filter.fixture.clean=",
                "-c",
                "filter.fixture.required=false",
                "commit",
                "-q",
                "--allow-empty",
                "-m",
                "target moved",
            ],
        )
        .unwrap();
        assert_eq!(
            file_diff(&first, target, ids, DiffScope::Committed, file)
                .unwrap_err()
                .code,
            ErrorCode::Conflict
        );
        fs::remove_dir_all(sandbox).unwrap();
    }
}
