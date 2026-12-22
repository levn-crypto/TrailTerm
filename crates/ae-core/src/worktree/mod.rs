//! Local linked working directories. Git owns branch and worktree metadata.

pub mod cleanup;
pub mod compare;
pub mod merge;

use crate::git_ops::{disabled_git_filters, run_git};
use ae_domain::error::{DomainError, ErrorCode};
use serde_json::{Value, json};
use std::fs;
use std::path::{Component, Path, PathBuf};

struct Worktree {
    path: PathBuf,
    branch: Option<String>,
    bare: bool,
    locked: bool,
    prunable: bool,
}

fn io_error(error: std::io::Error) -> DomainError {
    DomainError::new(ErrorCode::StorageError, error.to_string())
}

fn invalid(message: &str) -> DomainError {
    DomainError::new(ErrorCode::InvalidArgument, message)
}

fn local_git(root: &Path, args: &[&str]) -> Result<Vec<u8>, DomainError> {
    let mut command = vec!["--no-optional-locks", "-c", "protocol.allow=never"];
    command.extend_from_slice(args);
    run_git(root, &command, None)
}

fn git_text(bytes: &[u8]) -> Result<&str, DomainError> {
    std::str::from_utf8(bytes).map_err(|_| invalid("Git returned invalid UTF-8 metadata"))
}

fn commit_id(output: &[u8]) -> Result<String, DomainError> {
    let id = git_text(output)?.trim();
    if !matches!(id.len(), 40 | 64) || !id.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err(invalid("Git returned an invalid commit identity"));
    }
    Ok(id.to_owned())
}

fn read_worktrees(root: &Path) -> Result<Vec<Worktree>, DomainError> {
    let output = run_git(root, &["worktree", "list", "--porcelain", "-z"], None)?;
    let listing = std::str::from_utf8(&output)
        .map_err(|_| invalid("Git worktree paths must be valid UTF-8"))?;
    let mut trees: Vec<Worktree> = Vec::new();
    for entry in listing.split('\0') {
        if let Some(path) = entry.strip_prefix("worktree ") {
            trees.push(Worktree {
                path: PathBuf::from(path),
                branch: None,
                bare: false,
                locked: false,
                prunable: false,
            });
        } else if let Some(tree) = trees.last_mut() {
            if let Some(branch) = entry.strip_prefix("branch refs/heads/") {
                tree.branch = Some(branch.to_owned());
            } else if entry == "bare" {
                tree.bare = true;
            } else if entry == "locked" || entry.starts_with("locked ") {
                tree.locked = true;
            } else if entry == "prunable" || entry.starts_with("prunable ") {
                tree.prunable = true;
            }
        }
    }
    if trees.is_empty() {
        return Err(invalid("Git did not report a working tree"));
    }
    Ok(trees)
}

pub fn display_path(path: &Path) -> String {
    let raw = path.to_string_lossy();
    #[cfg(windows)]
    {
        if let Some(unc) = raw.strip_prefix(r"\\?\UNC\") {
            return format!(r"\\{unc}");
        }
        if let Some(normal) = raw.strip_prefix(r"\\?\") {
            return normal.to_owned();
        }
    }
    raw.into_owned()
}

#[cfg(windows)]
fn normalize_win_short_path(path: &Path) -> PathBuf {
    let raw = display_path(path);
    if raw.contains('~')
        && fs::symlink_metadata(path).is_ok_and(|meta| !meta.file_type().is_symlink())
        && let Ok(canon) = path.canonicalize()
    {
        return canon;
    }
    path.to_path_buf()
}

fn within(path: &Path, root: &Path) -> bool {
    #[cfg(windows)]
    {
        let a = display_path(path).replace('\\', "/").to_lowercase();
        let b = display_path(root).replace('\\', "/").to_lowercase();
        if Path::new(&a).starts_with(Path::new(&b)) {
            return true;
        }
        if a.contains('~') || b.contains('~') {
            let na = display_path(&normalize_win_short_path(path))
                .replace('\\', "/")
                .to_lowercase();
            let nb = display_path(&normalize_win_short_path(root))
                .replace('\\', "/")
                .to_lowercase();
            return Path::new(&na).starts_with(Path::new(&nb));
        }
        false
    }
    #[cfg(not(windows))]
    path.starts_with(root)
}

fn same_path(left: &Path, right: &Path) -> bool {
    within(left, right) && within(right, left)
}

pub fn contains_workspace_path(worktree: &Path, path: &Path) -> bool {
    within(path, worktree)
}

fn default_location(primary: &Path) -> Result<(PathBuf, &str), DomainError> {
    let parent = primary
        .parent()
        .ok_or_else(|| invalid("Repository has no parent directory"))?;
    let name = primary
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| invalid("Repository has no directory name"))?;
    Ok((parent.join(".ae-worktrees"), name))
}

fn checkout_root(root: &Path) -> Result<PathBuf, DomainError> {
    let checkout = local_git(root, &["rev-parse", "--show-toplevel"])?;
    Ok(PathBuf::from(
        git_text(&checkout)?.trim_end_matches(['\r', '\n']),
    ))
}

pub fn is_current_worktree(root: &Path, target: &Path) -> bool {
    checkout_root(root).is_ok_and(|checkout| same_path(&checkout, target))
}

pub fn worktree_overview(root: &Path) -> Result<Value, DomainError> {
    let trees = read_worktrees(root)?;
    let current = checkout_root(root)?;
    let (parent, prefix) = default_location(&trees[0].path)?;
    let items: Vec<_> = trees
        .iter()
        .enumerate()
        .map(|(i, tree)| {
            json!({
                "path": display_path(&tree.path),
                "branch": tree.branch,
                "primary": i == 0,
                "active": same_path(&current, &tree.path),
                "available": !tree.bare && !tree.prunable && tree.path.is_dir(),
            })
        })
        .collect();
    let targets = compare::comparison_targets(root, trees[0].branch.as_deref())?;
    Ok(json!({
        "items": items,
        "defaultParent": display_path(&parent),
        "defaultPrefix": prefix,
        "comparisonTargets": targets,
    }))
}

pub fn open_worktree_path(root: &Path, requested: &Path) -> Result<PathBuf, DomainError> {
    let tree = read_worktrees(root)?
        .into_iter()
        .find(|tree| same_path(&tree.path, requested) && !tree.bare && !tree.prunable)
        .ok_or_else(|| {
            invalid("The selected path is not an available worktree of this repository")
        })?;
    let path = tree.path.canonicalize().map_err(io_error)?;
    let git_dir = |cwd: &Path| -> Result<PathBuf, DomainError> {
        let dir = run_git(
            cwd,
            &["rev-parse", "--path-format=absolute", "--git-common-dir"],
            None,
        )?;
        let dir = std::str::from_utf8(&dir)
            .map_err(|_| invalid("Git metadata path must be valid UTF-8"))?;
        Path::new(dir.trim_end_matches(['\r', '\n']))
            .canonicalize()
            .map_err(io_error)
    };
    if !same_path(&path, &checkout_root(&path)?) || !same_path(&git_dir(root)?, &git_dir(&path)?) {
        return Err(invalid("The worktree no longer belongs to this repository"));
    }
    Ok(path)
}

fn canonical_new_path(path: &Path) -> Result<PathBuf, DomainError> {
    if !path.is_absolute()
        || path.components().any(|component| match component {
            Component::ParentDir | Component::CurDir => true,
            Component::Normal(part) => {
                let part = part.to_string_lossy();
                part.eq_ignore_ascii_case(".git")
                    || part.contains(':')
                    || part.chars().any(char::is_control)
                    || (cfg!(windows) && part.ends_with(['.', ' ']))
            }
            _ => false,
        })
    {
        return Err(invalid(
            "Choose an absolute worktree path without parent traversal or Git metadata directories",
        ));
    }
    let mut ancestor = path;
    let mut missing = Vec::new();
    loop {
        match fs::symlink_metadata(ancestor) {
            Ok(_) if missing.is_empty() => return Err(invalid("The destination already exists")),
            Ok(_) => {
                let mut destination = ancestor.canonicalize().map_err(io_error)?;
                if !destination.is_dir() {
                    return Err(invalid("The destination parent is not a directory"));
                }
                destination.extend(missing.into_iter().rev());
                return Ok(destination);
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                missing.push(
                    ancestor
                        .file_name()
                        .ok_or_else(|| invalid("The destination has no existing ancestor"))?,
                );
                ancestor = ancestor
                    .parent()
                    .ok_or_else(|| invalid("The destination has no parent"))?;
            }
            Err(error) => return Err(io_error(error)),
        }
    }
}

fn check_location(path: &Path, trees: &[Worktree]) -> Result<(), DomainError> {
    for tree in trees {
        let existing = tree
            .path
            .canonicalize()
            .unwrap_or_else(|_| tree.path.clone());
        if within(path, &existing) || within(&existing, path) {
            return Err(invalid("Choose a directory outside all existing worktrees"));
        }
    }
    Ok(())
}

pub fn create_worktree(
    root: &Path,
    branch: &str,
    base: &str,
    destination: Option<&Path>,
) -> Result<PathBuf, DomainError> {
    let branch = branch.trim();
    if branch.is_empty() || branch.len() > 128 || branch.starts_with('-') || branch == "HEAD" {
        return Err(invalid("Enter a valid new branch name"));
    }
    run_git(
        root,
        &["check-ref-format", &format!("refs/heads/{branch}")],
        None,
    )
    .map_err(|_| invalid("Enter a valid new branch name"))?;
    let base = base.trim();
    if base.is_empty()
        || base.len() > 256
        || base.starts_with('-')
        || base.chars().any(char::is_control)
    {
        return Err(invalid("Enter a valid base branch, tag or commit"));
    }
    let trees = read_worktrees(root)?;
    let (parent, repo) = default_location(&trees[0].path)?;
    let slug: String = branch
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_') {
                ch
            } else {
                '-'
            }
        })
        .collect();
    let default = parent.join(format!("{repo}-{slug}"));
    let path = canonical_new_path(destination.unwrap_or(&default))?;
    check_location(&path, &trees)?;

    let commit = run_git(
        root,
        &[
            "-c",
            "protocol.allow=never",
            "rev-parse",
            "--verify",
            "--end-of-options",
            &format!("{base}^{{commit}}"),
        ],
        None,
    )?;
    let commit = std::str::from_utf8(&commit)
        .map_err(|_| invalid("Git returned an invalid base commit"))?
        .trim();
    if !matches!(commit.len(), 40 | 64) || !commit.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(invalid("Git returned an invalid base commit"));
    }
    fs::create_dir_all(
        path.parent()
            .ok_or_else(|| invalid("The destination has no parent"))?,
    )
    .map_err(io_error)?;
    let path = canonical_new_path(&path)?;
    check_location(&path, &read_worktrees(root)?)?;

    // A checkout may invoke repository-configured process and smudge filters. Limit this
    // operation to the objects already available locally and use the stored file contents.
    let settings = disabled_git_filters(root)?;
    let mut args = vec![
        "-c",
        "protocol.allow=never",
        "-c",
        "submodule.recurse=false",
    ];
    for setting in &settings {
        args.extend(["-c", setting]);
    }
    let path_arg = display_path(&path);
    args.extend([
        "worktree",
        "add",
        "--no-track",
        "-b",
        branch,
        "--",
        &path_arg,
        commit,
    ]);
    run_git(root, &args, None)?;
    path.canonicalize().map_err(io_error)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn creates_linked_worktrees_from_commits_and_rejects_unsafe_locations() {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let sandbox =
            std::env::temp_dir().join(format!("ae-worktree-{}-{nonce}", std::process::id()));
        let root = sandbox.join("main repo");
        fs::create_dir_all(&root).unwrap();
        let git = |args: &[&str]| run_git(&root, args, None).unwrap();
        git(&["init", "--initial-branch=main", "-q"]);
        fs::write(root.join(".gitattributes"), "app.py filter=fixture\n").unwrap();
        fs::write(root.join("app.py"), "def committed(): return 1\n").unwrap();
        git(&["add", ".gitattributes", "app.py"]);
        git(&[
            "-c",
            "user.name=AEditor",
            "-c",
            "user.email=ae@example.invalid",
            "-c",
            "commit.gpgSign=false",
            "commit",
            "-qm",
            "first",
        ]);
        git(&["config", "filter.fixture.smudge", "echo should-not-run"]);
        git(&["config", "filter.fixture.required", "true"]);
        fs::write(root.join("app.py"), "def uncommitted(): return 2\n").unwrap();

        assert!(create_worktree(&root, "--force", "HEAD", None).is_err());
        assert!(create_worktree(&root, "inside", "HEAD", Some(&root.join("nested"))).is_err());
        assert!(create_worktree(&root, "bad-base", "does-not-exist", None).is_err());
        assert!(create_worktree(&root, "existing", "HEAD", Some(&sandbox)).is_err());
        let first = create_worktree(&root, "task/one", "HEAD", None).unwrap();
        assert!(first.ends_with(".ae-worktrees/main repo-task-one"));
        let second_path = sandbox.join("separate task two");
        let second = create_worktree(&first, "task/two", "main", Some(&second_path)).unwrap();
        assert!(same_path(&second, &second_path.canonicalize().unwrap()));
        assert!(
            create_worktree(&root, "task/one", "HEAD", Some(&sandbox.join("duplicate"))).is_err()
        );
        for tree in [&first, &second] {
            assert_eq!(
                fs::read_to_string(tree.join("app.py")).unwrap().trim_end(),
                "def committed(): return 1"
            );
        }
        fs::write(first.join("app.py"), "def agent_one(): return 3\n").unwrap();
        assert_eq!(
            fs::read_to_string(root.join("app.py")).unwrap(),
            "def uncommitted(): return 2\n"
        );
        assert_eq!(
            fs::read_to_string(second.join("app.py"))
                .unwrap()
                .trim_end(),
            "def committed(): return 1"
        );
        let overview = worktree_overview(&second).unwrap();
        let items = overview["items"].as_array().unwrap();
        assert_eq!(items.len(), 3);
        assert!(
            items
                .iter()
                .any(|row| row["active"] == true && row["branch"] == "task/two")
        );
        assert!(open_worktree_path(&second, &first).is_ok());
        assert!(open_worktree_path(&second, &sandbox).is_err());
        fs::remove_dir_all(sandbox).unwrap();
    }
}
