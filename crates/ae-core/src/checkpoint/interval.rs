//! Explicit, in-memory disk comparison. No writes, polling or author attribution.
use super::{diff::build_diff_file, restore::read_current};
use crate::git_ops::{parse_porcelain_v2_z, run_git};
use crate::search::has_sensitive_segment;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

const LIMIT: usize = 16 * 1024 * 1024;
const FILES: usize = 4000;

#[derive(PartialEq)]
enum Content {
    Text(String),
    Missing,
    Unknown,
}

#[derive(PartialEq)]
pub struct Interval {
    root: PathBuf,
    branch: String,
    head: String,
    dirty: BTreeSet<String>,
    files: BTreeMap<String, Content>,
    bytes: usize,
}

fn scan(root: &Path) -> Option<Interval> {
    let root = root.canonicalize().ok()?;
    if !run_git(&root, &["rev-parse", "--show-prefix"], None)
        .ok()?
        .trim_ascii()
        .is_empty()
    {
        return None;
    }
    let status = run_git(
        &root,
        &[
            "--no-optional-locks",
            "status",
            "--porcelain=v2",
            "--branch",
            "--no-renames",
            "--untracked-files=all",
            "-z",
        ],
        None,
    )
    .ok()?;
    std::str::from_utf8(&status).ok()?;
    let summary = parse_porcelain_v2_z(&status);
    let dirty: BTreeSet<_> = summary
        .staged
        .into_iter()
        .chain(summary.unstaged)
        .map(|f| f.relative_path)
        .collect();
    let names = run_git(
        &root,
        &[
            "ls-files",
            "-z",
            "--cached",
            "--others",
            "--exclude-standard",
        ],
        None,
    )
    .ok()?;
    let mut paths = dirty.clone();
    for path in std::str::from_utf8(&names).ok()?.split_terminator('\0') {
        if !has_sensitive_segment(path) {
            if path.contains('\\') {
                return None;
            }
            paths.insert(path.to_owned());
        }
    }
    if paths.len() > FILES {
        return None;
    }
    let mut files = BTreeMap::new();
    let mut bytes = 0;
    for path in paths {
        let content = match read_current(&root, &path) {
            Ok(None) => Content::Missing,
            Ok(Some(data)) if !data.contains(&0) && bytes + data.len() <= LIMIT => {
                match String::from_utf8(data) {
                    Ok(text) => {
                        bytes += text.len();
                        Content::Text(text)
                    }
                    Err(_) => Content::Unknown,
                }
            }
            _ => Content::Unknown,
        };
        files.insert(path, content);
    }
    Some(Interval {
        root,
        branch: summary.branch,
        head: summary.head_commit?,
        dirty,
        files,
        bytes,
    })
}

impl Interval {
    pub fn capture(root: &Path) -> Option<Self> {
        let first = scan(root)?;
        // Reject unstable captures rather than silently presenting a mixed baseline.
        (first == scan(root)?).then_some(first)
    }

    pub fn info(&self) -> Value {
        json!({"branch":self.branch,"head":self.head,"bytes":self.bytes,"files":self.files.len(),
            "unknown":self.files.values().filter(|c| matches!(c, Content::Unknown)).count()})
    }

    pub fn compare(&self, root: &Path) -> Option<Value> {
        let now = Self::capture(root)?;
        if self.root != now.root || self.branch != now.branch || self.head != now.head {
            return None;
        }
        self.report(&now)
    }

    fn report(&self, now: &Self) -> Option<Value> {
        let mut changes = Vec::new();
        let mut unchanged = Vec::new();
        let mut unknown = Vec::new();
        let mut budget = 2 * 1024 * 1024;
        for path in self
            .files
            .keys()
            .chain(now.files.keys())
            .collect::<BTreeSet<_>>()
        {
            let before = self.files.get(path).unwrap_or(&Content::Missing);
            let after = now.files.get(path).unwrap_or(&Content::Missing);
            let prior = self.dirty.contains(path);
            if matches!(before, Content::Unknown)
                || matches!(after, Content::Unknown)
                || (!now.files.contains_key(path)
                    && !matches!(read_current(&now.root, path), Ok(None)))
            {
                unknown.push(path);
            } else if before == after {
                if prior {
                    unchanged.push(path);
                }
            } else {
                let old = if let Content::Text(s) = before {
                    Some(s.as_str())
                } else {
                    None
                };
                let new = if let Content::Text(s) = after {
                    Some(s.as_str())
                } else {
                    None
                };
                let status = if old.is_none() {
                    "A"
                } else if new.is_none() {
                    "D"
                } else {
                    "M"
                };
                let size = old.map_or(0, str::len) + new.map_or(0, str::len);
                let diff = if size <= budget
                    && size <= 256 * 1024
                    && old
                        .into_iter()
                        .chain(new)
                        .map(|s| s.lines().count())
                        .sum::<usize>()
                        <= 5000
                {
                    budget -= size;
                    build_diff_file(path, old, new).map(|file| file.to_json())
                } else {
                    None
                };
                // Identify exactly the disk version shown, including lines outside the
                // displayed hunks. A deleted file must differ from an empty file.
                let version = new.map_or_else(
                    || "deleted".to_owned(),
                    |text| ae_domain::sha256::sha256_prefixed(text.as_bytes()),
                );
                changes.push(json!({"path":path,"prior":prior,"status":status,"diff":diff,"version":version}));
            }
        }
        Some(json!({"changes":changes,"unchanged":unchanged,"unknown":unknown}))
    }
}

mod reference;
pub use reference::{checkpoint_reference, head_reference};

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn interval_mixed_changes() {
        let root = std::env::temp_dir().join(format!(
            "trailterm-interval-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir(&root).unwrap();
        let git = |args: &[&str]| run_git(&root, args, None).unwrap();
        git(&["init", "-b", "main"]);
        for name in ["a", "b", "old", "gone"] {
            fs::write(root.join(name), "initial").unwrap();
        }
        git(&["add", "."]);
        git(&[
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.invalid",
            "-c",
            "commit.gpgsign=false",
            "commit",
            "-m",
            "init",
        ]);
        fs::write(root.join("a"), "prior").unwrap();
        git(&["add", "a"]);
        fs::write(root.join("b"), "untouched").unwrap();
        fs::write(root.join("untracked"), "prior").unwrap();
        fs::write(root.join(".env.local"), "excluded").unwrap();
        fs::write(root.join("binary"), [0, 1]).unwrap();
        let start = Interval::capture(&root).unwrap();
        assert!(!start.files.contains_key(".env.local"));
        fs::write(root.join("a"), "during").unwrap();
        fs::write(root.join("untracked"), "during").unwrap();
        fs::write(root.join("created"), "").unwrap();
        fs::rename(root.join("old"), root.join("new")).unwrap();
        fs::rename(root.join("gone"), root.join("ignored.key")).unwrap();
        let report = start.compare(&root).unwrap();
        assert_eq!(report["unchanged"], json!(["b"]));
        assert_eq!(report["unknown"], json!(["binary"]));
        let changes = report["changes"].as_array().unwrap();
        assert_eq!(changes.len(), 6);
        assert_eq!(changes[0]["prior"], true);
        assert!(changes[0]["diff"].to_string().contains("prior"));
        assert_eq!(changes[1]["status"], "A");
        assert_eq!(changes[2]["status"], "D");
        assert_ne!(changes[1]["version"], changes[2]["version"]);
        assert_eq!(changes[2]["version"], "deleted");
        assert_eq!(changes[5]["prior"], true);
        let head = head_reference(&root).unwrap();
        assert_eq!(head["report"]["changes"].as_array().unwrap().len(), 7);
        assert!(
            head["report"]["changes"][0]["diff"]
                .to_string()
                .contains("initial")
        );
        assert!(!head.to_string().contains("ignored.key"));
        assert_eq!(start.compare(&root).unwrap(), report);
        fs::write(root.join("a"), "during\n").unwrap();
        let edited = start.compare(&root).unwrap();
        assert_eq!(edited["changes"][0]["diff"], changes[0]["diff"]);
        assert_ne!(edited["changes"][0]["version"], changes[0]["version"]);
        git(&["switch", "-c", "other"]);
        assert!(start.compare(&root).is_none());
    }

    #[test]
    #[ignore = "manual read-only trial in the development checkout"]
    fn interval_local_trial() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let start = Interval::capture(&root).unwrap();
        eprintln!("{}", start.info());
        let report = start.compare(&root).unwrap();
        assert_eq!(report["changes"], json!([]));
        eprintln!("prior={}", report["unchanged"].as_array().unwrap().len());
    }
}
