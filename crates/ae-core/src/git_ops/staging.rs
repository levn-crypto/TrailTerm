//! Prepare a semantic group on an isolated Git index. The live index is never reset.
use super::{local_git_index, local_git_safe, parse_porcelain_v2_z, validate_paths};
use ae_domain::error::{DomainError, ErrorCode};
use ae_domain::sha256::sha256_prefixed;
use std::collections::BTreeSet;
use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

pub(super) struct Scope {
    pub revision: String,
    pub staged: BTreeSet<String>,
    pub partial: Vec<String>,
    pub blocked: bool,
    unstaged: BTreeSet<String>,
    unborn: bool,
}

impl Scope {
    pub fn files(&self) -> Vec<String> {
        self.staged.union(&self.unstaged).cloned().collect()
    }
}

fn conflict() -> DomainError {
    DomainError::new(ErrorCode::Conflict, "stage_preview_changed")
}

fn io(_: std::io::Error) -> DomainError {
    DomainError::new(ErrorCode::StorageError, "stage_index_failed")
}

pub(super) fn preview(root: &Path) -> Result<Scope, DomainError> {
    let root = root.canonicalize().map_err(io)?;
    // Porcelain paths are relative to the repository root. Never rebase them
    // onto a project opened inside a larger checkout.
    if !local_git_safe(&root, &["rev-parse", "--show-prefix"])?.iter().all(u8::is_ascii_whitespace) {
        return Err(conflict());
    }
    let mut evidence = local_git_safe(&root, &[
        "status", "--porcelain=v2", "--branch", "--no-renames", "--untracked-files=all", "-z",
    ])?;
    let status = parse_porcelain_v2_z(&evidence);
    let staged: BTreeSet<_> = status.staged.iter().map(|f| f.relative_path.clone()).collect();
    let unstaged: BTreeSet<_> = status.unstaged.iter().map(|f| f.relative_path.clone()).collect();
    // Do not silently replace an index containing an unreported (e.g. protected) path.
    let cached = local_git_safe(&root, &["diff", "--cached", "--no-ext-diff", "--no-renames", "--name-only", "-z"])?;
    let mut blocked = status.unstaged.iter().any(|f| f.conflicted)
        || cached.split(|b| *b == 0).filter(|p| !p.is_empty()).count() != staged.len();
    // Porcelain includes the staged object IDs but not the working tree bytes.
    // Stream the latter in fixed-size chunks to bound memory on large changes.
    let mut chunk = vec![0; 256 * 1024];
    for rel in &unstaged {
        let path = root.join(rel.replace('/', std::path::MAIN_SEPARATOR_STR));
        match fs::symlink_metadata(&path) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Ok(meta) if meta.is_file() && path.canonicalize().is_ok_and(|p| p == path) => {}
            _ => { blocked = true; continue; }
        }
        let mut file = fs::File::open(path).map_err(io)?;
        evidence.extend_from_slice(rel.as_bytes());
        loop {
            let n = file.read(&mut chunk).map_err(io)?;
            if n == 0 { break; }
            evidence.extend_from_slice(&ae_domain::sha256::sha256_bytes(&chunk[..n]));
        }
    }
    Ok(Scope {
        revision: sha256_prefixed(&evidence),
        partial: staged.intersection(&unstaged).cloned().collect(),
        staged,
        unstaged,
        blocked,
        unborn: status.head_commit.is_none(),
    })
}

pub fn stage_group(
    root: &Path,
    paths: &[String],
    revision: &str,
    replace: bool,
    recycle: impl Fn(&Path) -> Result<(), DomainError>,
) -> Result<(), DomainError> {
    let paths = validate_paths(paths)?;
    let scope = preview(root)?;
    if paths.is_empty() || scope.revision != revision || scope.blocked || !scope.partial.is_empty()
        || paths.iter().any(|p| !scope.staged.contains(p) && !scope.unstaged.contains(p))
    {
        return Err(conflict());
    }
    let add: Vec<_> = paths.iter().filter(|p| scope.unstaged.contains(*p)).map(String::as_str).collect();
    let remove: Vec<_> = scope.staged.iter().filter(|p| replace && !paths.contains(p)).map(String::as_str).collect();
    let raw = local_git_safe(root, &["rev-parse", "--path-format=absolute", "--git-path", "index"])?;
    let index = PathBuf::from(std::str::from_utf8(&raw).map_err(|_| conflict())?.trim_end());
    let lock = index.with_file_name("index.lock");
    let mut add_args = vec!["--literal-pathspecs", "add", "--all", "--"];
    add_args.extend(&add);
    // A fresh repository may have no index yet. There is no prior selection
    // to replace, and one git add already uses Git's own atomic lock.
    if !index.try_exists().map_err(io)? {
        if !scope.staged.is_empty() || add.is_empty() || preview(root)?.revision != revision {
            return Err(conflict());
        }
        local_git_safe(root, &add_args)?;
        return Ok(());
    }
    let mut output = fs::File::create_new(&lock).map_err(io)?;
    let result = (|| {
        let mut source = fs::File::open(&index).map_err(io)?;
        std::io::copy(&mut source, &mut output).map_err(io)?;
        output.flush().map_err(io)?;
        drop(output);
        drop(source);
        if preview(root)?.revision != revision { return Err(conflict()); }
        if !remove.is_empty() {
            let mut args = if scope.unborn {
                vec!["--literal-pathspecs", "rm", "--cached", "--quiet", "--"]
            } else {
                vec!["--literal-pathspecs", "restore", "--staged", "--"]
            };
            args.extend(remove);
            local_git_index(root, &args, Some(&lock))?;
        }
        if !add.is_empty() {
            local_git_index(root, &add_args, Some(&lock))?;
        }
        if preview(root)?.revision != revision { return Err(conflict()); }
        fs::rename(&lock, &index).map_err(io)
    })();
    if result.is_err() && recycle(&lock).is_err() {
        return Err(DomainError::new(ErrorCode::StorageError, "stage_cleanup_failed"));
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::git_ops::run_git;

    #[test]
    fn group_preserves_partial_and_stale_indexes_and_only_replaces_on_request() {
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap();
        let root = std::env::temp_dir().join(format!("ae-group-{}", now.as_nanos()));
        fs::create_dir(&root).unwrap();
        let git = |args: &[&str]| run_git(&root, args, None).unwrap();
        git(&["init", "-q"]);
        let a = root.join("a.txt");
        let b = root.join("b.txt");
        fs::write(&a, "original").unwrap();
        git(&["add", "a.txt"]);
        git(&["-c", "user.name=Test", "-c", "user.email=t@test.invalid", "commit", "-qm", "initial"]);
        fs::write(&a, "staged").unwrap();
        git(&["add", "a.txt"]);
        fs::write(&a, "more edits").unwrap();
        fs::write(&b, "new").unwrap();
        let staged = || git(&["ls-files", "--stage"]);
        let initial = staged();
        let apply = |rev: &str, replace| stage_group(&root, &["b.txt".into()], rev, replace,
            |p| fs::rename(p, root.join(".git/recycled")).map_err(io));
        let p = preview(&root).unwrap();
        assert_eq!(p.partial, ["a.txt"]);
        assert!(apply(&p.revision, true).is_err());
        assert_eq!(initial, staged());
        fs::write(&a, "staged").unwrap();
        let rev = preview(&root).unwrap().revision;
        fs::write(&b, "different").unwrap();
        assert!(apply(&rev, true).is_err());
        assert_eq!(initial, staged());
        let rev = preview(&root).unwrap().revision;
        let lock = root.join(".git/index.lock");
        fs::write(&lock, "owned by another process").unwrap();
        assert!(apply(&rev, true).is_err());
        assert_eq!(initial, staged());
        fs::rename(lock, root.join(".git/other-lock")).unwrap();
        // Let our writer acquire the real lock, then fail Git's update of
        // the isolated copy. The original index must still be byte-identical.
        let original = fs::read(root.join(".git/index")).unwrap();
        let inner = root.join(".git/index.lock.lock");
        fs::write(&inner, "busy").unwrap();
        assert!(apply(&rev, true).is_err());
        assert_eq!(fs::read(root.join(".git/index")).unwrap(), original);
        assert!(!root.join(".git/index.lock").exists());
        fs::rename(inner, root.join(".git/other-inner")).unwrap();
        apply(&rev, false).unwrap();
        assert_eq!(git(&["show", ":a.txt"]), b"staged");
        assert_eq!(git(&["show", ":b.txt"]), b"different");
        apply(&preview(&root).unwrap().revision, true).unwrap();
        assert_eq!(git(&["show", ":a.txt"]), b"original");
        assert_eq!(fs::read(&a).unwrap(), b"staged");
        assert_eq!(git(&["show", ":b.txt"]), b"different");
        let _ = fs::remove_dir_all(root);
    }
}
