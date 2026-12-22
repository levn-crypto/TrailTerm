//! Lifecycle of a regular merge started by the worktree dialog.

use super::*;
use std::collections::BTreeSet;
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::time::{SystemTime, UNIX_EPOCH};

const SESSION: &str = "aeditor-merge.json";

struct MergeSession {
    branch: String,
    head: String,
    source: String,
    generation: String,
    paths: String,
}

impl MergeSession {
    fn to_json(&self) -> Value {
        json!([
            self.branch,
            self.head,
            self.source,
            self.generation,
            self.paths
        ])
    }
}

pub struct MergeProgress {
    pub id: String,
    pub conflicts: usize,
    pub can_finish: bool,
}

impl MergeProgress {
    pub fn to_json(&self) -> Value {
        json!({ "id": self.id, "conflicts": self.conflicts, "canFinish": self.can_finish })
    }
}

fn matches_merge(target: &Path, dir: &Path, session: &MergeSession) -> Result<bool, DomainError> {
    let merge_head = match fs::read(dir.join("MERGE_HEAD")) {
        Ok(bytes) => bytes,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(err) => return Err(super::super::io_error(err)),
    };
    Ok(git_text(&merge_head)?.trim() == session.source
        && head_ref(target).as_deref() == Some(&session.branch)
        && head(target)? == session.head)
}

fn read_session(target: &Path, dir: &Path) -> Result<Option<MergeSession>, DomainError> {
    let marker = match fs::read(dir.join(SESSION)) {
        Ok(bytes) => bytes,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(err) => return Err(super::super::io_error(err)),
    };
    let [branch, head, source, generation, paths] =
        serde_json::from_slice(&marker).map_err(|_| invalid("Invalid worktree merge metadata"))?;
    let session = MergeSession {
        branch,
        head,
        source,
        generation,
        paths,
    };
    Ok(matches_merge(target, dir, &session)?.then_some(session))
}

fn progress(target: &Path, session: &MergeSession) -> Result<MergeProgress, DomainError> {
    let settings = local_settings(target)?;
    let mut args = git_options(&settings);
    args.extend([
        "status",
        "--porcelain=v1",
        "-z",
        "--no-renames",
        "--untracked-files=no",
        "--ignore-submodules=dirty",
        "--",
    ]);
    let bytes = local_git(target, &args)?;
    let mut conflicts = 0;
    let mut unstaged = false;
    for record in bytes
        .split(|&byte| byte == 0)
        .filter(|record| record.len() >= 3)
    {
        match &record[..2] {
            b"DD" | b"AU" | b"UD" | b"UA" | b"DU" | b"AA" | b"UU" => conflicts += 1,
            pair => unstaged |= pair[1] != b' ',
        }
    }
    let marker = session.to_json().to_string();
    Ok(MergeProgress {
        id: sha256_prefixed(marker.as_bytes()),
        conflicts,
        can_finish: conflicts == 0 && !unstaged,
    })
}

pub fn status(target: &Path) -> Result<Option<MergeProgress>, DomainError> {
    let dir = git_dir(target)?;
    read_session(target, &dir)?
        .map(|session| progress(target, &session))
        .transpose()
}

pub(crate) fn is_active(target: &Path) -> Result<bool, DomainError> {
    Ok(read_session(target, &git_dir(target)?)?.is_some())
}

fn clear_marker(dir: &Path) -> Result<(), DomainError> {
    match fs::remove_file(dir.join(SESSION)) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(super::super::io_error(err)),
    }
}

fn merge_paths(target: &Path, source: &str) -> Result<String, DomainError> {
    let settings = local_settings(target)?;
    let mut args = git_options(&settings);
    args.extend([
        "merge-tree",
        "--write-tree",
        "--stdin",
        "--name-only",
        "--no-messages",
    ]);
    // The in-memory merge identifies renames and conflict paths, including names absent from both tips.
    let result = crate::git_ops::run_git(target, &args, Some(&format!("HEAD {source}\n")))?;
    let mut fields = result.split(|&byte| byte == 0);
    if !matches!(fields.next(), Some(b"0" | b"1")) {
        return Err(invalid("Git did not return a merge tree"));
    }
    let tree = commit_id(
        fields
            .next()
            .ok_or_else(|| invalid("Git did not return a merge tree"))?,
    )?;
    let changed = local_git(
        target,
        &[
            "diff-tree",
            "--no-ext-diff",
            "--no-textconv",
            "--name-only",
            "--no-renames",
            "-r",
            "-z",
            "HEAD",
            &tree,
            "--",
        ],
    )?;
    let paths = changed
        .split(|&byte| byte == 0)
        .filter(|path| !path.is_empty())
        .chain(fields.take_while(|field| !field.is_empty()))
        .map(git_text)
        .collect::<Result<BTreeSet<_>, _>>()?;
    let ignored = local_git(
        target,
        &[
            "ls-files",
            "--others",
            "--ignored",
            "--exclude-standard",
            "--directory",
            "-z",
        ],
    )?;
    let ignored = bytes_paths(&ignored)?;
    for path in &paths {
        let path = storage_path(path.as_bytes())?;
        if ignored
            .iter()
            .any(|ignored| path.starts_with(ignored) || ignored.starts_with(&path))
        {
            return Err(DomainError::new(
                ErrorCode::PermissionDenied,
                "A local ignored file is in the merge path",
            ));
        }
    }
    Ok(paths.into_iter().collect::<Vec<_>>().join("\0"))
}

fn staged_outside_merge(target: &Path, session: &MergeSession) -> Result<bool, DomainError> {
    let staged = local_git(
        target,
        &[
            "diff",
            "--cached",
            "--name-only",
            "--no-ext-diff",
            "--no-textconv",
            "--no-renames",
            "-z",
            "--",
        ],
    )?;
    let paths = session.paths.split('\0').collect::<BTreeSet<_>>();
    for path in staged
        .split(|&byte| byte == 0)
        .filter(|field| !field.is_empty())
    {
        if !paths.contains(git_text(path)?) {
            return Ok(true);
        }
    }
    Ok(false)
}

fn storage_path(bytes: &[u8]) -> Result<PathBuf, DomainError> {
    let path = git_text(bytes)?;
    #[cfg(windows)]
    let path = path.to_lowercase();
    Ok(PathBuf::from(path))
}

fn bytes_paths(bytes: &[u8]) -> Result<Vec<PathBuf>, DomainError> {
    bytes
        .split(|&byte| byte == 0)
        .filter(|path| !path.is_empty())
        .map(storage_path)
        .collect()
}

pub fn begin(
    root: &Path,
    source: &Path,
    target_ref: &str,
    confirmation: &str,
) -> Result<(PathBuf, MergeProgress), DomainError> {
    let plan = plan(root, source, target_ref)?;
    validate_plan(&plan, confirmation, "diverged")?;
    let target = plan
        .target_path
        .as_deref()
        .ok_or_else(|| conflict("The target checkout is unavailable"))?;
    let paths = merge_paths(target, &plan.source_commit)?;
    let dir = git_dir(target)?;
    let session = MergeSession {
        branch: plan.target_ref.clone(),
        head: plan.target_commit.clone(),
        source: plan.source_commit.clone(),
        generation: SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(|_| invalid("Invalid system time"))?
            .as_nanos()
            .to_string(),
        paths,
    };
    clear_marker(&dir)?;
    let marker = session.to_json().to_string();
    File::create_new(dir.join(SESSION))
        .and_then(|mut file| file.write_all(marker.as_bytes()))
        .map_err(super::super::io_error)?;
    let result = execute_merge(&plan, target, &["--no-ff", "--no-commit", "-s", "ort"]);
    // A merge with conflicts exits nonzero and still leaves the expected MERGE_HEAD.
    if matches_merge(target, &dir, &session)? {
        return Ok((target.to_owned(), progress(target, &session)?));
    }
    clear_marker(&dir)?;
    result?;
    Err(conflict("Git did not leave a merge to review"))
}

#[derive(Clone, Copy)]
pub enum Action {
    Finish,
    Abort,
}

fn check_conflict_markers(target: &Path, path: &str) -> Result<(), DomainError> {
    let file = target.join(path);
    let resolved = match file.canonicalize() {
        Ok(path) => path,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(err) => return Err(super::super::io_error(err)),
    };
    // Git can stage a symlink or submodule without reading its target.
    let resolved_root = target.canonicalize().map_err(super::super::io_error)?;
    if !super::super::same_path(&resolved, &resolved_root.join(path)) || !resolved.is_file() {
        return Ok(());
    }
    let mut bytes = Vec::new();
    File::open(resolved)
        .and_then(|file| {
            file.take(crate::search::MAX_SEARCH_FILE_BYTES)
                .read_to_end(&mut bytes)
        })
        .map_err(super::super::io_error)?;
    if let Ok(text) = std::str::from_utf8(&bytes)
        && !crate::git_ops::conflict::parse_conflict_blocks(text).is_empty()
    {
        return Err(conflict("Resolve conflict markers before staging the file"));
    }
    Ok(())
}

pub fn stage_resolution(target: &Path, id: &str, relative_path: &str) -> Result<(), DomainError> {
    let dir = git_dir(target)?;
    let session = read_session(target, &dir)?
        .ok_or_else(|| conflict("The worktree merge ended or changed"))?;
    if progress(target, &session)?.id != id {
        return Err(conflict("The worktree merge changed"));
    }
    let path = crate::fs::document_service::validate_relative_path(relative_path)?;
    if crate::search::has_sensitive_segment(&path) {
        return Err(DomainError::new(
            ErrorCode::PermissionDenied,
            "Sensitive paths cannot be staged here",
        ));
    }
    if !session.paths.split('\0').any(|candidate| candidate == path) {
        return Err(conflict("Select a file changed by the merge"));
    }
    let tracked = local_git(
        target,
        &["--literal-pathspecs", "ls-files", "-z", "--", &path],
    )?;
    if !tracked
        .split(|&byte| byte == 0)
        .any(|entry| entry == path.as_bytes())
    {
        return Err(conflict("Select a tracked file in the merge"));
    }
    let unmerged = local_git(
        target,
        &[
            "--literal-pathspecs",
            "ls-files",
            "--unmerged",
            "-z",
            "--",
            &path,
        ],
    )?;
    if !unmerged.is_empty() {
        check_conflict_markers(target, &path)?;
    }
    let settings = local_settings(target)?;
    let mut args = git_options(&settings);
    args.extend(["--literal-pathspecs", "add", "--", &path]);
    local_git(target, &args)?;
    Ok(())
}

pub fn complete(target: &Path, id: &str, action: Action) -> Result<String, DomainError> {
    let dir = git_dir(target)?;
    let session = read_session(target, &dir)?
        .ok_or_else(|| conflict("The worktree merge ended or changed"))?;
    let state = progress(target, &session)?;
    if state.id != id
        || dir
            .join("MERGE_AUTOSTASH")
            .try_exists()
            .map_err(super::super::io_error)?
    {
        return Err(conflict("The worktree merge changed"));
    }
    if staged_outside_merge(target, &session)? {
        return Err(DomainError::new(
            ErrorCode::PermissionDenied,
            "Unrelated staged files must be preserved",
        ));
    }
    let settings = local_settings(target)?;
    let mut args = git_options(&settings);
    match action {
        Action::Finish => {
            if !state.can_finish || config_enabled(target, "commit.gpgSign")? {
                return Err(conflict(
                    "Resolve and stage the remaining changes, or use the configured signing workflow",
                ));
            }
            args.extend([
                "-c",
                "rerere.enabled=false",
                "commit",
                "--no-edit",
                "--cleanup=strip",
                "--no-gpg-sign",
            ]);
        }
        Action::Abort => {
            if commit_id(&local_git(target, &["rev-parse", "--verify", "ORIG_HEAD"])?)?
                != session.head
            {
                return Err(conflict("The original merge head changed"));
            }
            args.extend(["-c", "rerere.enabled=false", "merge", "--abort"]);
        }
    }
    if !matches_merge(target, &dir, &session)? {
        return Err(conflict("The worktree merge changed"));
    }
    local_git(target, &args)?;
    clear_marker(&dir)?;
    head(target)
}
