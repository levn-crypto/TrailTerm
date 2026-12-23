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

// Native drops supply literal absolute paths. Never interpret a bare name,
// a network share, or a device path as a local workspace-relative file.
pub(super) fn validate_drop_path(raw: &str) -> Result<(), &'static str> {
    let path = Path::new(raw);
    if !path.is_absolute() || raw.trim() != raw || raw.chars().any(char::is_control) {
        return Err("outside");
    }
    #[cfg(windows)]
    if !matches!(path.components().next(), Some(Component::Prefix(p)) if matches!(p.kind(), std::path::Prefix::Disk(_))) {
        return Err("outside");
    }
    Ok(())
}

// Normalize untrusted terminal text before probing any path.
// Only ordinary local absolute paths qualify. Never turn a blocked in-repo
// symlink or an invalid workspace path into an external-file fallback.
pub(super) fn external_path(
    root: &Path,
    launch_dir: &str,
    cwd_hint: Option<&str>,
    raw: &str,
) -> Result<PathBuf, &'static str> {
    #[cfg(unix)]
    if raw.contains('\\') || raw.starts_with("//") || raw.trim() != raw {
        return Err("outside");
    }
    let path = raw.trim().replace('\\', "/");
    let absolute = if Path::new(&path).is_absolute() {
        path
    } else {
        if path.starts_with('/') || path.contains(':') {
            return Err("outside");
        }
        let cwd = cwd_hint.map(str::to_owned).unwrap_or_else(|| display_path(Path::new(launch_dir)));
        #[cfg(unix)]
        if !cwd.starts_with('/') || cwd.starts_with("//") || cwd.contains('\\') {
            return Err("outside");
        }
        format!("{}/{path}", cwd.replace('\\', "/").trim_end_matches('/'))
    };
    if absolute.len() > 1024 || absolute.chars().any(|c| {
        c.is_control() || matches!(c, '<' | '>' | '"' | '|' | '?' | '*' | '\u{200b}'..='\u{200f}'
            | '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}' | '\u{feff}')
    }) {
        return Err("outside");
    }
    #[cfg(windows)]
    let (base, relative) = {
        let drive = absolute.get(..3).filter(|d| d.as_bytes()[0].is_ascii_alphabetic() && d.ends_with(":/"))
            .ok_or("outside")?;
        (PathBuf::from(drive.replace('/', "\\")), &absolute[3..])
    };
    #[cfg(unix)]
    let (base, relative) = (PathBuf::from("/"), absolute.strip_prefix('/').ok_or("outside")?);
    let mut parts = PathBuf::new();
    append_local(&mut parts, relative)?;
    if parts.as_os_str().is_empty() { return Err("outside"); }
    for part in &parts {
        let name = part.to_string_lossy().to_ascii_lowercase();
        if matches!(name.as_str(), ".ssh" | ".aws" | ".gnupg" | ".azure" | ".kube" | ".git-credentials"
            | ".docker" | "ai-commit-config.json") {
            return Err("sensitive");
        }
        #[cfg(windows)]
        {
            let stem = name.split('.').next().unwrap_or_default().trim_end();
            if matches!(stem, "con" | "nul" | "aux" | "prn" | "conin$" | "conout$")
                || (stem.starts_with("com") || stem.starts_with("lpt"))
                    && stem[3..].starts_with(['0','1','2','3','4','5','6','7','8','9','¹','²','³'])
                    && stem.chars().count() == 4
            {
                return Err("outside");
            }
        }
    }
    let path = base.join(parts);
    #[cfg(unix)]
    if ["/proc", "/sys", "/dev", "/run"].iter().any(|dir| path.starts_with(dir)) {
        return Err("outside");
    }
    if within_root(root, &display_path(&path).replace('\\', "/")).is_ok() {
        return Err("outside");
    }
    Ok(path)
}

// /L only queries a volume GUID. A drive letter may be mapped to a network
// share, so check the drive before walking even the first path component.
// Pass only the validated drive root, never terminal text or a file name.
#[cfg(windows)]
pub(super) fn require_local_volume(path: &Path) -> Result<(), &'static str> {
    use std::os::windows::process::CommandExt;
    let Some(Component::Prefix(prefix)) = path.components().next() else { return Err("outside"); };
    let std::path::Prefix::Disk(drive) = prefix.kind() else { return Err("outside"); };
    let system = std::env::var_os("SystemRoot").ok_or("outside")?;
    let volume = std::process::Command::new(Path::new(&system).join(r"System32\mountvol.exe"))
        .creation_flags(0x0800_0000)
        .arg(format!("{}:\\", char::from(drive)))
        .arg("/L")
        .output().map_err(|_| "outside")?;
    if !volume.status.success() || !String::from_utf8_lossy(&volume.stdout).trim().starts_with(r"\\?\Volume{") {
        return Err("outside");
    }
    Ok(())
}

#[cfg(unix)]
fn require_local_volume(fd: &std::os::fd::OwnedFd) -> Result<(), &'static str> {
    use nix::sys::statfs;
    let info = statfs::fstatfs(fd).map_err(|_| "outside")?;
    #[cfg(target_os = "macos")]
    let local = info.flags().contains(nix::mount::MntFlags::MNT_LOCAL);
    #[cfg(target_os = "linux")]
    let local = matches!(info.filesystem_type(),
        statfs::EXT4_SUPER_MAGIC | statfs::BTRFS_SUPER_MAGIC | statfs::XFS_SUPER_MAGIC
        | statfs::TMPFS_MAGIC | statfs::OVERLAYFS_SUPER_MAGIC | statfs::F2FS_SUPER_MAGIC
        | statfs::MSDOS_SUPER_MAGIC);
    if local { Ok(()) } else { Err("outside") }
}

#[cfg(unix)]
pub(super) fn read_external(path: &Path) -> Result<Vec<u8>, &'static str> {
    use nix::fcntl::{OFlag, open, openat};
    use nix::sys::stat::Mode;
    // Pin each ancestor as we walk, then inspect and read the same file descriptor.
    let flags = OFlag::O_RDONLY | OFlag::O_CLOEXEC | OFlag::O_NOFOLLOW | OFlag::O_NONBLOCK | OFlag::O_NOCTTY;
    let mut parts = path.strip_prefix("/").map_err(|_| "outside")?.components().peekable();
    let mut fd = open("/", flags | OFlag::O_DIRECTORY, Mode::empty()).map_err(|_| "outside")?;
    while let Some(part) = parts.next() {
        let Component::Normal(name) = part else { return Err("outside"); };
        let mode = if parts.peek().is_some() { flags | OFlag::O_DIRECTORY } else { flags };
        fd = openat(&fd, name, mode, Mode::empty()).map_err(|e| match e {
            nix::errno::Errno::ENOENT => "external_missing",
            _ => "outside",
        })?;
        require_local_volume(&fd)?;
    }
    read_bounded(fd.into())
}

#[cfg(windows)]
pub(super) fn read_external(path: &Path) -> Result<Vec<u8>, &'static str> {
    // Reject redirection at every level, including Windows junctions.
    let mut cursor = PathBuf::new();
    for part in path.components() {
        cursor.push(part);
        if !matches!(part, Component::Normal(_)) { continue; }
        let meta = cursor.symlink_metadata().map_err(|_| "external_missing")?;
        #[cfg(windows)]
        {
            use std::os::windows::fs::MetadataExt;
            if meta.file_attributes() & 0x400 != 0 { return Err("outside"); }
        }
        if meta.is_symlink() { return Err("outside"); }
    }
    let canonical = path.canonicalize().map_err(|_| "external_missing")?;
    let actual = display_path(&canonical).replace('\\', "/");
    if !actual.eq_ignore_ascii_case(&display_path(path).replace('\\', "/")) {
        return Err("outside");
    }
    read_preview(&canonical)
}

pub(super) fn read_preview(path: &Path) -> Result<Vec<u8>, &'static str> {
    read_bounded(std::fs::File::open(path).map_err(|_| "external_missing")?)
}

fn read_bounded(file: std::fs::File) -> Result<Vec<u8>, &'static str> {
    use std::io::Read;
    let meta = file.metadata().map_err(|_| "external_missing")?;
    if !meta.is_file() { return Err("not_file"); }
    if meta.len() > super::MAX_PREVIEW_BYTES as u64 { return Err("preview_large"); }
    let mut bytes = Vec::new();
    file.take(super::MAX_PREVIEW_BYTES as u64 + 1).read_to_end(&mut bytes)
        .map_err(|_| "external_missing")?;
    if bytes.len() > super::MAX_PREVIEW_BYTES { return Err("preview_large"); }
    Ok(bytes)
}

pub(super) fn source_scope(active: &Path, peers: &[PathBuf], root: &Path) -> Result<bool, &'static str> {
    let key = norm_key(root);
    let linked = norm_key(active) != key;
    if linked && !peers.iter().any(|p| norm_key(p) == key) {
        return Err("not_linked");
    }
    Ok(linked)
}

pub(super) fn resolve(
    active: &Path,
    peers: &[PathBuf],
    root: &Path,
    launch_dir: &str,
    cwd_hint: Option<&str>,
    raw: &str,
) -> Result<TerminalFileTarget, &'static str> {
    let linked = source_scope(active, peers, root)?;
    // A shell can report a directory after cd, but cannot grant access to it.
    let path = raw.trim().replace('\\', "/");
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
        return Err("not_file");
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
    fn drops_use_the_active_workspace_without_a_terminal_or_line_parser() {
        let root = std::env::current_dir().unwrap().canonicalize().unwrap();
        let absolute = display_path(&root.join("src/main.rs"));
        validate_drop_path(&absolute).unwrap();
        let target = resolve(&root, &[], &root, "", None, &absolute).unwrap();
        assert_eq!(target.relative_path, "src/main.rs");
        assert!(!target.linked);
        let folder = display_path(&root.join("src"));
        assert_eq!(resolve(&root, &[], &root, "", None, &folder).unwrap_err(), "not_file");
        for raw in ["src/main.rs", "../Cargo.toml", ""] {
            assert_eq!(validate_drop_path(raw), Err("outside"));
        }
    }

    #[cfg(windows)]
    #[test]
    fn dropped_external_files_keep_literal_names_and_external_guards() {
        let root = Path::new(r"D:\project");
        let path = r"D:\项目 2\source (12).ts";
        validate_drop_path(path).unwrap();
        assert_eq!(external_path(root, "", None, path).unwrap(), Path::new(path));
        for path in [r"\\server\share\file.txt", r"\\?\C:\file.txt", r"C:local.txt"] {
            assert_eq!(validate_drop_path(path), Err("outside"));
        }
        for path in [r"D:\other\.env", r"D:\other\auth.json", r"D:\other\a.txt:stream"] {
            assert!(external_path(root, "", None, path).is_err());
        }
    }

    #[cfg(unix)]
    #[test]
    fn posix_external_preview_checks_the_open_file_and_all_ancestors() {
        use std::{fs, os::unix::fs::symlink};
        let dir = std::env::temp_dir().canonicalize().unwrap()
            .join(format!("tt-preview-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        let root = dir.join("workspace");
        fs::create_dir(&root).unwrap();
        let file = dir.join("示例 (2).rs");
        fs::write(&file, b"example").unwrap();
        let absolute = file.to_str().unwrap();
        validate_drop_path(absolute).unwrap();
        let candidate = external_path(&root, "", None, absolute).unwrap();
        assert_eq!(read_external(&candidate).unwrap(), b"example");
        assert_eq!(external_path(&root, root.to_str().unwrap(), None, "../示例 (2).rs").unwrap(), file);
        for bad in ["//server/share/x", "/home/me/.ssh/config", "/user/.env", "/proc/self/status",
            "/dev/null", "/../file", "C:/file", r"\\server\share\x", "relative.rs"] {
            assert!(external_path(&root, "", None, bad).is_err(), "{bad}");
        }
        assert!(external_path(&root, "", None, root.join("a.rs").to_str().unwrap()).is_err());
        symlink(&file, dir.join("alias")).unwrap();
        symlink(&dir, dir.join("link")).unwrap();
        assert_eq!(read_external(&dir.join("alias")), Err("outside"));
        assert_eq!(read_external(&dir.join("link/示例 (2).rs")), Err("outside"));
        assert_eq!(read_external(&root), Err("not_file"));
        fs::File::create(&file).unwrap().set_len(super::super::MAX_PREVIEW_BYTES as u64 + 1).unwrap();
        assert_eq!(read_external(&file), Err("preview_large"));
        fs::remove_dir_all(dir).unwrap();
    }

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
