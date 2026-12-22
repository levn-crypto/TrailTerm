use crate::linked_workspaces::norm_key;
use ae_core::search::has_sensitive_segment;
use ae_core::worktree::display_path;
use serde::Serialize;
use std::path::{Component, Path, PathBuf};

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TerminalFileTarget {
    pub workspace_path: String,
    pub relative_path: String,
    pub linked: bool,
}

// Strip the trusted root before touching the filesystem. In particular, never
// probe a foreign drive or a UNC share supplied by a terminal output line.
fn within_root<'a>(root: &Path, path: &'a str) -> Result<&'a str, &'static str> {
    let base = display_path(root).replace('\\', "/");
    let base = base.trim_end_matches('/');
    let prefix = path.get(..base.len()).ok_or("outside")?;
    let same = if cfg!(windows) {
        prefix.eq_ignore_ascii_case(base)
    } else {
        prefix == base
    };
    if !same {
        return Err("outside");
    }
    let rest = &path[base.len()..];
    if rest.is_empty() { Ok("") } else { rest.strip_prefix('/').ok_or("outside") }
}

fn append_local(parts: &mut PathBuf, path: &str) -> Result<(), &'static str> {
    for part in Path::new(path).components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir if parts.pop() => {}
            Component::Normal(name) => {
                let name = name.to_str().ok_or("outside")?;
                if name.contains(':') || (cfg!(windows) && name.ends_with([' ', '.'])) {
                    return Err("outside");
                }
                if name.eq_ignore_ascii_case(".git") || has_sensitive_segment(name)
                    || crate::commands::is_sensitive_filename(name)
                {
                    return Err("sensitive");
                }
                parts.push(name);
            }
            _ => return Err("outside"),
        }
    }
    Ok(())
}

pub(super) fn resolve(
    active: &Path,
    peers: &[PathBuf],
    root: &Path,
    launch_dir: &str,
    cwd_hint: Option<&str>,
    raw: &str,
) -> Result<TerminalFileTarget, &'static str> {
    let key = norm_key(root);
    let linked = norm_key(active) != key;
    if linked && !peers.iter().any(|p| norm_key(p) == key) {
        return Err("not_linked");
    }
    // A shell can report a directory after cd, but cannot grant access to it.
    let path = raw.trim().trim_matches(['"', '\'']).replace('\\', "/");
    let mut relative = PathBuf::new();
    if Path::new(&path).is_absolute() {
        append_local(&mut relative, within_root(root, &path)?)?;
    } else {
        let dir = cwd_hint.map(str::to_owned).unwrap_or_else(|| display_path(Path::new(launch_dir)));
        let dir = dir.replace('\\', "/");
        append_local(&mut relative, within_root(root, &dir)?)?;
        append_local(&mut relative, &path)?;
    }
    if path.is_empty() || relative.as_os_str().is_empty() {
        return Err("missing");
    }
    let candidate = root.join(&relative);
    let canonical = candidate.canonicalize().map_err(|_| "missing")?;
    if !canonical.starts_with(root) || norm_key(&canonical) != norm_key(&candidate) {
        return Err("outside");
    }
    if !canonical.is_file() {
        return Err("missing");
    }
    let rel = canonical.strip_prefix(root).map_err(|_| "outside")?;
    let relative_path = rel.to_str().ok_or("outside")?.replace('\\', "/");
    if has_sensitive_segment(&relative_path) {
        return Err("sensitive");
    }
    Ok(TerminalFileTarget { workspace_path: display_path(root), relative_path, linked })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn link_scope_is_checked_before_looking_up_the_file() {
        let root = std::env::current_dir().unwrap().canonicalize().unwrap();
        let path = display_path(&root);
        let active = root.join("unrelated");
        assert_eq!(resolve(&active, &[], &root, &path, None, "Cargo.toml").unwrap_err(), "not_linked");
        for raw in ["../other/Cargo.toml", ".git/config", "src/.env.sample", "auth.json",
            "secrets.pem", "test.key", "src/credentials.json", "src/file.ts:stream"] {
            assert!(matches!(resolve(&root, &[], &root, &path, None, raw), Err("outside" | "sensitive")));
        }
        assert_eq!(resolve(&root, &[], &root, &path, Some("/foreign"), "Cargo.toml").unwrap_err(), "outside");
    }

    #[test]
    fn relative_links_use_the_directory_at_output_time_without_root_fallback() {
        let root = std::env::current_dir().unwrap().canonicalize().unwrap();
        let path = display_path(&root);
        let sub = display_path(&root.join("src"));
        let lookup = |raw: &str, cwd: Option<&str>| resolve(&root, &[], &root, &path, cwd, raw);
        assert_eq!(lookup("main.rs", Some(&sub)).unwrap().relative_path, "src/main.rs");
        assert_eq!(lookup("Cargo.toml", Some(&sub)).unwrap_err(), "missing");
        assert_eq!(lookup("../Cargo.toml", Some(&sub)).unwrap().relative_path, "Cargo.toml");
        let absolute = display_path(&root.join("src").join("main.rs"));
        assert_eq!(lookup(&absolute, Some("/elsewhere")).unwrap().relative_path, "src/main.rs");
        assert_eq!(lookup(&format!("{path}-other/main.rs"), None).unwrap_err(), "outside");
    }
}
