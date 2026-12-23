//! Review and recycle an inactive linked worktree while retaining its branch.

use super::{
    commit_id, display_path, git_text, invalid, io_error, local_git, merge, open_worktree_path,
    read_worktrees, same_path, within,
};
use crate::git_ops::disabled_git_filters;
use ae_domain::error::{DomainError, ErrorCode};
use ae_domain::sha256::sha256_prefixed;
use serde_json::{Value, json};
use std::fs;
use std::path::{Path, PathBuf};

pub struct CleanupPreview {
    pub path: PathBuf,
    pub state: &'static str,
    branch: Option<String>,
    base_branch: String,
    ignored_files: bool,
    confirmation: Option<String>,
}

impl CleanupPreview {
    pub fn to_json(&self) -> Value {
        json!({
            "path": display_path(&self.path),
            "state": self.state,
            "branch": self.branch,
            "baseBranch": self.base_branch,
            "hasIgnoredFiles": self.ignored_files,
            "confirmation": self.confirmation,
        })
    }

    fn block(mut self, state: &'static str) -> Self {
        self.state = state;
        self
    }
}

fn checkout_changes(path: &Path) -> Result<(bool, bool), DomainError> {
    let settings = disabled_git_filters(path)?;
    let mut args = Vec::new();
    for setting in &settings {
        args.extend(["-c", setting]);
    }
    args.extend([
        "status",
        "--porcelain=v1",
        "-z",
        "--untracked-files=all",
        "--ignored=matching",
        "--ignore-submodules=none",
        "--no-renames",
        "--",
    ]);
    let raw = local_git(path, &args)?;
    let mut dirty = false;
    let mut ignored = false;
    for entry in raw
        .split(|&byte| byte == 0)
        .filter(|entry| !entry.is_empty())
    {
        ignored |= entry.starts_with(b"!! ");
        dirty |= !entry.starts_with(b"!! ");
    }
    Ok((dirty, ignored))
}

pub fn preview(root: &Path, path: &Path, base_ref: &str) -> Result<CleanupPreview, DomainError> {
    let base_branch = base_ref
        .strip_prefix("refs/heads/")
        .filter(|branch| !branch.is_empty() && branch.len() <= 1024)
        .ok_or_else(|| invalid("Select a local integration branch"))?;
    local_git(root, &["check-ref-format", base_ref])?;
    let trees = read_worktrees(root)?;
    let (index, tree) = trees
        .iter()
        .enumerate()
        .find(|(_, tree)| same_path(&tree.path, path))
        .ok_or_else(|| invalid("The path is not a worktree of this repository"))?;
    let mut report = CleanupPreview {
        path: tree.path.clone(),
        state: "unavailable",
        branch: tree.branch.clone(),
        base_branch: base_branch.to_owned(),
        ignored_files: false,
        confirmation: None,
    };
    if index == 0 || tree.bare {
        return Ok(report.block("primary"));
    }
    if tree.prunable || !tree.path.is_dir() {
        return Ok(report);
    }
    let path = open_worktree_path(root, path)?;
    if !same_path(&path, &tree.path)
        || trees.iter().enumerate().any(|(other, tree)| {
            if other == index {
                return false;
            }
            let existing = tree
                .path
                .canonicalize()
                .unwrap_or_else(|_| tree.path.clone());
            within(&path, &existing) || within(&existing, &path)
        })
    {
        return Ok(report);
    }
    report.path = path;
    let path = &report.path;
    if within(&root.canonicalize().map_err(io_error)?, path) {
        return Ok(report.block("active"));
    }
    if tree.locked {
        return Ok(report.block("locked"));
    }
    let Some(branch) = report.branch.as_deref() else {
        return Ok(report.block("detached"));
    };
    let branch_ref = format!("refs/heads/{branch}");
    if branch_ref == base_ref {
        return Ok(report.block("sameBranch"));
    }
    let git_dir = merge::git_dir(path)?;
    if merge::has_operation_in_progress(path)?
        || git_dir.join("index.lock").try_exists().map_err(io_error)?
    {
        return Ok(report.block("operationInProgress"));
    }
    let indexed = local_git(path, &["ls-files", "-v", "--stage", "-z"])?;
    if indexed
        .split(|&byte| byte == 0)
        .any(|entry| entry.get(2..9) == Some(b"160000 "))
    {
        return Ok(report.block("submodules"));
    }
    if indexed
        .split(|&byte| byte == 0)
        .filter_map(|entry| entry.first())
        .any(|flag| *flag == b'S' || flag.is_ascii_lowercase())
    {
        return Ok(report.block("uncheckedFiles"));
    }
    let (dirty, ignored) = checkout_changes(path)?;
    report.ignored_files = ignored;
    if dirty {
        return Ok(report.block("dirty"));
    }
    let head = commit_id(&local_git(
        path,
        &["rev-parse", "--verify", "HEAD^{commit}"],
    )?)?;
    let base = commit_id(&local_git(
        root,
        &["show-ref", "--hash", "--verify", "--", base_ref],
    )?)?;
    let range = format!("{base}..{head}");
    let exclusive = local_git(
        root,
        &[
            "--no-replace-objects",
            "rev-list",
            "--max-count=1",
            &range,
            "--",
        ],
    )?;
    if !exclusive.is_empty() {
        return Ok(report.block("unmerged"));
    }
    let checked_out = local_git(path, &["symbolic-ref", "--quiet", "HEAD"])?;
    if git_text(&checked_out)?.trim() != branch_ref {
        return Ok(report.block("unavailable"));
    }
    let material = json!([
        display_path(path),
        display_path(&git_dir),
        branch_ref,
        head,
        base_ref,
        base,
        ignored
    ]);
    report.state = "ready";
    report.confirmation = Some(sha256_prefixed(material.to_string().as_bytes()));
    Ok(report)
}

pub struct CleanupResult {
    pub path: PathBuf,
    pub registration_removed: bool,
}

pub fn remove(
    root: &Path,
    path: &Path,
    base_ref: &str,
    confirmation: &str,
    recycle: impl FnOnce(&Path) -> Result<(), DomainError>,
) -> Result<CleanupResult, DomainError> {
    let plan = preview(root, path, base_ref)?;
    if plan.confirmation.as_deref() != Some(confirmation) {
        return Err(DomainError::new(
            ErrorCode::Conflict,
            "The worktree changed. Refresh the cleanup review.",
        ));
    }
    recycle(&plan.path)?;
    // Only clear Git's registration after the filesystem has confirmed the directory is absent.
    match fs::symlink_metadata(&plan.path) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(io_error(error)),
        Ok(_) => {
            return Err(DomainError::new(
                ErrorCode::Conflict,
                "The worktree directory is still present",
            ));
        }
    }
    let registration_removed = local_git(
        root,
        &["worktree", "remove", "--", &display_path(&plan.path)],
    )
    .is_ok();
    Ok(CleanupResult {
        path: plan.path,
        registration_removed,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn only_recycles_a_clean_integrated_worktree_and_retains_its_branch() {
        let id = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let sandbox = crate::test_temp_dir().join(format!("ae-cleanup-{}-{id}", std::process::id()));
        let main = sandbox.join("main");
        fs::create_dir_all(&main).unwrap();
        local_git(&main, &["init", "-q", "-b", "main"]).unwrap();
        local_git(&main, &["config", "--local", "user.name", "Test"]).unwrap();
        local_git(&main, &["config", "--local", "user.email", "test@example.invalid"]).unwrap();
        local_git(&main, &["config", "--local", "commit.gpgsign", "false"]).unwrap();
        fs::write(main.join("app.txt"), "base\n").unwrap();
        fs::write(main.join(".gitignore"), "local-cache.txt\n").unwrap();
        local_git(&main, &["add", "--", "app.txt", ".gitignore"]).unwrap();
        let commit = |root: &Path, subject: &str| {
            local_git(
                root,
                &[
                    "-c",
                    "user.name=Test",
                    "-c",
                    "user.email=test@example.invalid",
                    "-c",
                    "commit.gpgsign=false",
                    "commit",
                    "-qm",
                    subject,
                ],
            )
            .unwrap()
        };
        commit(&main, "base");
        let source =
            super::super::create_worktree(&main, "feature", "HEAD", Some(&sandbox.join("feature")))
                .unwrap();
        let base = "refs/heads/main";
        let review = || preview(&main, &source, base).unwrap();
        assert_eq!(preview(&main, &main, base).unwrap().state, "primary");
        assert_eq!(preview(&source, &source, base).unwrap().state, "active");
        assert_eq!(
            preview(&main, &source, "refs/heads/feature").unwrap().state,
            "sameBranch"
        );

        let source_arg = display_path(&source);
        local_git(&main, &["worktree", "lock", "--", &source_arg]).unwrap();
        assert_eq!(review().state, "locked");
        local_git(&main, &["worktree", "unlock", "--", &source_arg]).unwrap();
        fs::write(source.join("app.txt"), "incoming\n").unwrap();
        local_git(&source, &["add", "--", "app.txt"]).unwrap();
        commit(&source, "incoming");
        assert_eq!(review().state, "unmerged");
        local_git(&main, &["merge", "--ff-only", "--", "feature"]).unwrap();
        let before = review().confirmation.unwrap();
        fs::write(source.join("note.txt"), "local").unwrap();
        assert_eq!(review().state, "dirty");
        assert!(
            remove(&main, &source, base, &before, |_| panic!(
                "dirty worktree reached trash"
            ))
            .is_err()
        );
        fs::remove_file(source.join("note.txt")).unwrap();

        fs::write(source.join("local-cache.txt"), "keep in simulated trash").unwrap();
        let report = review();
        assert_eq!(report.state, "ready");
        assert!(report.ignored_files);
        let stamp = report.confirmation.as_deref().unwrap();
        assert_ne!(before, stamp);
        let blocked = remove(&main, &source, base, stamp, |_| {
            Err(DomainError::new(
                ErrorCode::StorageError,
                "Trash unavailable",
            ))
        });
        assert!(blocked.is_err());
        assert!(source.is_dir());
        assert!(remove(&main, &source, base, stamp, |_| Ok(())).is_err());
        assert!(source.is_dir());

        let trash = sandbox.join("recycled");
        let result = remove(&main, &source, base, stamp, |path| {
            fs::rename(path, &trash).map_err(io_error)
        })
        .unwrap();
        assert!(result.registration_removed);
        assert_eq!(read_worktrees(&main).unwrap().len(), 1);
        assert_eq!(
            fs::read_to_string(trash.join("local-cache.txt")).unwrap(),
            "keep in simulated trash"
        );
        assert!(local_git(&main, &["show-ref", "--verify", "refs/heads/feature"]).is_ok());
        assert!(main.join("app.txt").is_file());
        fs::remove_dir_all(sandbox).unwrap();
    }
}
