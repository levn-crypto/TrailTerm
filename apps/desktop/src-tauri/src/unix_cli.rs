//! GUI launches may inherit only the system PATH. Use the same absolute
//! directories for discovery, PTYs, and interpreters used by npm shims.
use nix::unistd::{AccessFlags, access};
use std::env;
use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};

fn search_dirs(path: &OsStr, home: Option<&Path>) -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    let mut add = |dir: PathBuf| {
        if dir.is_absolute() && !dirs.contains(&dir) && env::join_paths([&dir]).is_ok() {
            dirs.push(dir);
        }
    };
    for dir in env::split_paths(path) {
        add(dir);
    }
    if let Some(home) = home {
        for suffix in [
            ".local/bin",
            ".npm-global/bin",
            ".opencode/bin",
            ".bun/bin",
            ".volta/bin",
            ".agy/bin",
            ".local/share/pnpm",
            ".local/share/mise/shims",
            ".asdf/shims",
            ".cargo/bin",
        ] {
            add(home.join(suffix));
        }
        #[cfg(target_os = "macos")]
        add(home.join("Library/pnpm"));
    }
    for dir in [
        "/opt/homebrew/bin",
        "/usr/local/bin",
        "/home/linuxbrew/.linuxbrew/bin",
        "/usr/bin",
        "/bin",
    ] {
        add(PathBuf::from(dir));
    }
    dirs
}

pub fn dirs() -> Vec<PathBuf> {
    let home = env::var_os("HOME").map(PathBuf::from);
    search_dirs(&env::var_os("PATH").unwrap_or_default(), home.as_deref())
}

pub fn child_path() -> OsString {
    env::join_paths(dirs()).expect("each CLI directory is a valid PATH entry")
}

fn executable(path: &Path) -> bool {
    path.is_file() && access(path, AccessFlags::X_OK).is_ok()
}

fn find_in(name: &str, dirs: &[PathBuf]) -> Option<PathBuf> {
    let path = Path::new(name);
    if path.is_absolute() {
        return executable(path).then(|| path.to_owned());
    }
    if name.is_empty() || name.contains('/') {
        return None;
    }
    dirs.iter()
        .map(|dir| dir.join(name))
        .find(|p| executable(p))
}

pub fn find(name: &str) -> Option<PathBuf> {
    find_in(name, &dirs())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::os::unix::fs::{PermissionsExt, symlink};

    #[test]
    fn gui_path_supports_all_agents_and_executable_shims() {
        let home = env::temp_dir()
            .canonicalize()
            .unwrap()
            .join(format!("tt-cli-{}", std::process::id()));
        fs::create_dir(&home).unwrap();
        let first = home.join("preferred");
        let local = home.join(".local/bin");
        let npm = home.join(".npm-global/bin");
        for dir in [&first, &local, &npm] {
            fs::create_dir_all(dir).unwrap();
        }
        let path = env::join_paths([Path::new("."), Path::new(""), &first, &first]).unwrap();
        let dirs = search_dirs(&path, Some(&home));
        assert_eq!(dirs[..3], [first.clone(), local.clone(), npm.clone()]);
        assert!(dirs.contains(&home.join(".local/share/pnpm")));
        assert!(dirs.contains(&home.join(".cargo/bin")));
        #[cfg(target_os = "macos")]
        assert!(dirs.contains(&home.join("Library/pnpm")));
        assert!(dirs.contains(&PathBuf::from("/opt/homebrew/bin")));
        assert!(find_in("../other", &dirs).is_none());
        let shim = npm.join("shim");
        fs::write(&shim, "#!/usr/bin/env tt-test-interpreter\n").unwrap();
        fs::set_permissions(&shim, fs::Permissions::from_mode(0o700)).unwrap();
        let interpreter = local.join("tt-test-interpreter");
        fs::write(&interpreter, "#!/bin/sh\nprintf '%s' \"$1\"\n").unwrap();
        fs::set_permissions(&interpreter, fs::Permissions::from_mode(0o700)).unwrap();
        for name in ["codex", "claude", "pi", "opencode", "agy"] {
            fs::write(first.join(name), "not executable").unwrap();
            symlink(&shim, npm.join(name)).unwrap();
            let exe = find_in(name, &dirs).unwrap();
            assert_eq!(exe, npm.join(name));
            let output = std::process::Command::new(&exe)
                .env("PATH", env::join_paths(&dirs).unwrap())
                .output()
                .unwrap();
            assert!(output.status.success(), "{name}: {output:?}");
            assert_eq!(
                String::from_utf8(output.stdout).unwrap().trim(),
                exe.to_str().unwrap()
            );
            fs::set_permissions(first.join(name), fs::Permissions::from_mode(0o700)).unwrap();
            assert_eq!(find_in(name, &dirs).unwrap(), first.join(name));
        }
        fs::remove_dir_all(home).unwrap();
    }
}
