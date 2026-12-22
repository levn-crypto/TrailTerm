//! Commit timeline history (`git log`) and single-commit detail diff (`DEV-19-15`).

use super::run_git;
use crate::fs::document_service::validate_relative_path;
use crate::python::parser::PythonParser;
use crate::search::has_sensitive_segment;
use ae_domain::error::{DomainError, ErrorCode};
use serde_json::{Value, json};
use std::ops::Range;
use std::path::Path;

#[derive(Debug, Clone)]
pub struct CommitFileStat {
    pub relative_path: String,
    pub added: usize,
    pub removed: usize,
    pub binary: bool,
}

#[derive(Debug, Clone)]
pub struct CommitEntry {
    pub hash: String,
    pub short_hash: String,
    pub parents: Vec<String>,
    pub author: String,
    pub timestamp: i64,
    pub refs: Vec<String>,
    pub subject: String,
    pub files: Vec<CommitFileStat>,
}

impl CommitEntry {
    pub fn to_json(&self) -> Value {
        json!({
            "hash": self.hash,
            "shortHash": self.short_hash,
            "parents": self.parents,
            "author": self.author,
            "timestamp": self.timestamp,
            "refs": self.refs,
            "subject": self.subject,
            "files": self.files.iter().map(|f| json!({
                "relativePath": f.relative_path,
                "added": f.added,
                "removed": f.removed,
                "binary": f.binary,
            })).collect::<Vec<_>>(),
        })
    }
}

pub fn git_log_history(
    root: &Path,
    limit: usize,
    offset: usize,
    query: Option<&str>,
) -> Result<Vec<CommitEntry>, DomainError> {
    log_entries(root, limit, offset, query, None, false)
}

pub fn git_log_history_scoped(
    root: &Path,
    limit: usize,
    offset: usize,
    query: Option<&str>,
    all_branches: bool,
) -> Result<Vec<CommitEntry>, DomainError> {
    log_entries(root, limit, offset, query, None, all_branches)
}

pub fn git_file_history(root: &Path, path: &str, limit: usize, offset: usize) -> Result<Vec<CommitEntry>, DomainError> {
    log_entries(root, limit, offset, None, Some(history_path(path)?), false)
}

fn log_entries(
    root: &Path,
    limit: usize,
    offset: usize,
    query: Option<&str>,
    file: Option<String>,
    all_branches: bool,
) -> Result<Vec<CommitEntry>, DomainError> {
    let lim = limit.clamp(1, 200).to_string();
    let skip = offset.to_string();
    let mut args: Vec<String> = vec!["log".into()];
    if file.is_none() {
        args.push("--topo-order".into());
        if all_branches {
            args.push("--exclude=refs/stash".into());
            args.push("--all".into());
        }
    }
    args.extend([
        "--format=%x1e%H%x1f%h%x1f%P%x1f%an%x1f%at%x1f%D%x1f%s".into(),
        "--numstat".into(),
        "-n".into(),
        lim,
        format!("--skip={skip}"),
    ]);
    if let Some(path) = file {
        args.insert(0, "--literal-pathspecs".into());
        args.extend(["--no-renames".into(), "--".into(), path]);
    }
    let q = query.map(str::trim).filter(|s| !s.is_empty());
    let arg_refs: Vec<&str> = args.iter().map(String::as_str).collect();
    let out = match run_git(root, &arg_refs, None) {
        Ok(b) => b,
        Err(err) if err.message.contains("does not have any commits") => return Ok(Vec::new()),
        Err(err) => return Err(err),
    };
    let raw = String::from_utf8_lossy(&out);
    let mut entries = parse_log_entries(&raw);
    if let Some(needle) = q {
        let lower = needle.to_ascii_lowercase();
        entries.retain(|e| {
            e.subject.to_ascii_lowercase().contains(&lower)
                || e.short_hash.to_ascii_lowercase().starts_with(&lower)
                || e.author.to_ascii_lowercase().contains(&lower)
                || e.files
                    .iter()
                    .any(|f| f.relative_path.to_ascii_lowercase().contains(&lower))
        });
    }
    Ok(entries)
}

/// Git interprets the line range against HEAD and walks only edits to that range.
pub fn git_function_history(
    root: &Path,
    rel_path: &str,
    start_line: usize,
    end_line: usize,
    limit: usize,
) -> Result<Vec<Value>, DomainError> {
    git_function_history_at(root, rel_path, start_line, end_line, limit, "HEAD")
}

fn git_function_history_at(
    root: &Path,
    rel_path: &str,
    start_line: usize,
    end_line: usize,
    limit: usize,
    revision: &str,
) -> Result<Vec<Value>, DomainError> {
    let rel = history_path(rel_path)?;
    if start_line == 0 || end_line < start_line {
        return Err(DomainError::new(ErrorCode::InvalidArgument, "invalid line range"));
    }
    let range = format!("{start_line},{end_line}:{rel}");
    let limit = limit.clamp(1, 20).to_string();
    let output = run_git(root, &[
        "--no-pager", "-c", "log.follow=false", "log", "--no-ext-diff", "--no-textconv", "--no-color",
        "--no-decorate", "--no-notes", "--no-show-signature", "--no-renames",
        "--format=%x00%H%x00%h%x00%an%x00%at%x00%s%x00", "-n", &limit, "-L", &range, revision,
    ], None)?;
    let decoded = String::from_utf8_lossy(&output);
    let fields: Vec<_> = decoded.split('\0').skip(1).collect();
    Ok(fields.chunks_exact(6).filter_map(|row| {
        let patch = row[5].trim_matches(['\r', '\n']);
        if patch.lines().take_while(|line| !line.starts_with("@@")).any(|line| {
            line.strip_prefix("--- ").or_else(|| line.strip_prefix("+++ ")).is_some_and(|path| {
                has_sensitive_segment(path.trim_matches('"').trim_end_matches('\t'))
            })
        }) {
            return None;
        }
        const PATCH_LIMIT: usize = 64 * 1024;
        let truncated = patch.len() > PATCH_LIMIT;
        let patch = &patch[..patch.floor_char_boundary(PATCH_LIMIT.min(patch.len()))];
        Some(json!({
            "hash": row[0], "shortHash": row[1], "author": row[2],
            "timestamp": row[3].parse::<i64>().unwrap_or_default(), "subject": row[4],
            "patch": patch, "truncated": truncated,
        }))
    }).collect())
}

fn history_path(rel: &str) -> Result<String, DomainError> {
    let rel = validate_relative_path(rel)?;
    if has_sensitive_segment(&rel) || rel.contains(':') || rel.chars().any(char::is_control) {
        return Err(DomainError::new(ErrorCode::PermissionDenied, "path unavailable for line history"));
    }
    Ok(rel)
}

/// Resolve the symbol and read its history using the same committed revision.
pub fn git_python_function_history(root: &Path, rel_path: &str, name: &str, limit: usize) -> Result<Value, DomainError> {
    let rel = history_path(rel_path)?;
    let revision = history_head(root)?;
    let (start, end) = python_function_range_at(root, &rel, name, &revision)?;
    let commits = git_function_history_at(root, &rel, start, end, limit, &revision)?;
    Ok(json!({ "startLine": start, "endLine": end, "commits": commits }))
}

fn history_head(root: &Path) -> Result<String, DomainError> {
    let output = run_git(root, &["rev-parse", "--verify", "HEAD^{commit}"], None)?;
    let revision = String::from_utf8_lossy(&output);
    let revision = revision.trim();
    if !matches!(revision.len(), 40 | 64) || !revision.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(DomainError::new(ErrorCode::StorageError, "git returned an invalid HEAD identity"));
    }
    Ok(revision.to_string())
}

pub(crate) struct FunctionSite {
    pub name: String,
    pub signature: String,
    pub span: Range<usize>,
}

fn indexed_function_sites(path: &str, source: &[u8]) -> Result<Vec<FunctionSite>, DomainError> {
    if crate::java::indexer::is_java_source(path) {
        crate::java::function_sites(source)
    } else {
        crate::typescript::function_sites(path, source)
    }
}

/// Resolve a function from the current document or a graph snapshot against Git's committed tree.
pub fn git_indexed_function_history(
    root: &Path,
    relative_path: &str,
    source: &str,
    byte_offset: usize,
    limit: usize,
) -> Result<Value, DomainError> {
    let rel = history_path(relative_path)?;
    let sites = indexed_function_sites(&rel, source.as_bytes())?;
    let target = sites.iter()
        .filter(|site| site.span.contains(&byte_offset))
        .min_by_key(|site| site.span.len())
        .ok_or_else(|| DomainError::new(ErrorCode::NotFound, "no function at the requested source position"))?;
    let overloaded = sites.iter().filter(|site| site.name == target.name).count() > 1;
    let revision = history_head(root)?;
    let committed = run_git(root, &["cat-file", "blob", &format!("{revision}:{rel}")], None)?;
    let committed_sites = indexed_function_sites(&rel, &committed)?;
    let mut candidates = committed_sites.iter().filter(|site| site.name == target.name);
    let first = candidates.next();
    let matched = if let Some(first) = first
        && candidates.clone().next().is_none() && !overloaded
    {
        Some(first)
    } else {
        let mut exact = first.into_iter().chain(candidates).filter(|site| site.signature == target.signature);
        exact.next().filter(|_| exact.next().is_none())
    };
    let matched = matched.ok_or_else(|| {
        DomainError::new(ErrorCode::NotFound, "function has no unambiguous declaration in HEAD")
    })?;
    let line = |byte| committed[..byte].iter().filter(|&&b| b == b'\n').count() + 1;
    let start = line(matched.span.start);
    let end = line(matched.span.end.saturating_sub(1));
    let commits = git_function_history_at(root, &rel, start, end, limit, &revision)?;
    Ok(json!({ "startLine": start, "endLine": end, "commits": commits }))
}

fn python_function_range_at(root: &Path, rel_path: &str, name: &str, revision: &str) -> Result<(usize, usize), DomainError> {
    let rel = history_path(rel_path)?;
    let source = run_git(root, &["--no-pager", "show", &format!("{revision}:{rel}")], None)?;
    let parsed = PythonParser::new()?.parse(&rel, "", &source)?;
    let module_path = rel.strip_prefix("src/").filter(|_| root.join("src").is_dir()).unwrap_or(&rel);
    let module = module_path.trim_end_matches(".py").replace('/', ".");
    let module = module.strip_suffix(".__init__").unwrap_or(&module);
    let mut matches: Vec<_> = parsed.decls.iter().filter(|decl| {
        decl.kind == "Function" && (decl.qualified_suffix == name
            || name.strip_prefix(module).and_then(|rest| rest.strip_prefix('.')) == Some(decl.qualified_suffix.as_str()))
    }).collect();
    matches.sort_by_key(|decl| std::cmp::Reverse(decl.qualified_suffix.len()));
    let found = matches.first().filter(|first| {
        matches.get(1).is_none_or(|other| other.qualified_suffix.len() != first.qualified_suffix.len())
    }).ok_or_else(|| DomainError::new(ErrorCode::NotFound, "function has no unambiguous declaration in HEAD"))?;
    let line = |byte| source[..byte].iter().filter(|&&b| b == b'\n').count() + 1;
    Ok((line(found.start), line(found.end.saturating_sub(1))))
}

fn parse_log_entries(raw: &str) -> Vec<CommitEntry> {
    let mut out = Vec::new();
    for chunk in raw.split('\x1e') {
        let chunk = chunk.trim_start_matches(['\r', '\n']);
        if chunk.is_empty() {
            continue;
        }
        let mut lines = chunk.lines();
        let Some(header) = lines.next() else { continue; };
        let cols: Vec<&str> = header.split('\x1f').collect();
        if cols.len() < 7 {
            continue;
        }
        let refs: Vec<String> = cols[5]
            .split(',')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string)
            .collect();
        let mut files = Vec::new();
        for stat_line in lines {
            let trimmed = stat_line.trim();
            if trimmed.is_empty() {
                continue;
            }
            let parts: Vec<&str> = trimmed.splitn(3, '\t').collect();
            if parts.len() != 3 {
                continue;
            }
            let path = parts[2].replace('\\', "/");
            if has_sensitive_segment(&path) {
                continue;
            }
            let binary = parts[0] == "-" || parts[1] == "-";
            files.push(CommitFileStat {
                relative_path: path,
                added: parts[0].parse().unwrap_or(0),
                removed: parts[1].parse().unwrap_or(0),
                binary,
            });
        }
        out.push(CommitEntry {
            hash: cols[0].to_string(),
            short_hash: cols[1].to_string(),
            parents: cols[2].split_whitespace().map(ToString::to_string).collect(),
            author: cols[3].to_string(),
            timestamp: cols[4].parse().unwrap_or(0),
            refs,
            subject: cols[6].to_string(),
            files,
        });
    }
    out
}

fn validate_commit_hash(raw: &str) -> Result<&str, DomainError> {
    let hash = raw.trim();
    if hash.len() < 4 || hash.len() > 64 || !hash.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(DomainError::new(ErrorCode::InvalidArgument, "invalid commit hash"));
    }
    Ok(hash)
}

pub fn git_commit_detail(root: &Path, commit_hash: &str) -> Result<Value, DomainError> {
    let hash = validate_commit_hash(commit_hash)?;
    let out = run_git(
        root,
        &["show", "--no-color", "--no-ext-diff", "--unified=3", "--stat=120", hash],
        None,
    )?;
    let text = String::from_utf8_lossy(&out);
    let truncated = text.len() > 128 * 1024;
    let body: String = text.chars().take(64 * 1024).collect();
    Ok(json!({
        "commitHash": hash,
        "patch": body,
        "truncated": truncated,
    }))
}

pub fn git_cherry_pick(root: &Path, commit_hash: &str) -> Result<String, DomainError> {
    let hash = validate_commit_hash(commit_hash)?;
    super::branch_stash::ensure_clean_tracked_tree(root, "cherry-picking a commit")?;
    let out = run_git(root, &["cherry-pick", hash], None)?;
    Ok(String::from_utf8_lossy(&out).trim().to_string())
}

pub fn git_revert_commit(root: &Path, commit_hash: &str) -> Result<String, DomainError> {
    let hash = validate_commit_hash(commit_hash)?;
    super::branch_stash::ensure_clean_tracked_tree(root, "reverting a commit")?;
    let parents_out = run_git(root, &["rev-list", "--parents", "-n", "1", hash], None)?;
    let parent_count = String::from_utf8_lossy(&parents_out)
        .split_whitespace()
        .count()
        .saturating_sub(1);
    let args: Vec<&str> = if parent_count > 1 {
        vec!["revert", "--no-edit", "-m", "1", hash]
    } else {
        vec!["revert", "--no-edit", hash]
    };
    let out = run_git(root, &args, None)?;
    Ok(String::from_utf8_lossy(&out).trim().to_string())
}

pub fn git_reset_to_commit(root: &Path, commit_hash: &str, mode: &str) -> Result<(), DomainError> {
    let hash = validate_commit_hash(commit_hash)?;
    let flag = match mode {
        "soft" => "--soft",
        "mixed" => "--mixed",
        _ => {
            return Err(DomainError::new(
                ErrorCode::InvalidArgument,
                "Only soft or mixed reset is permitted from the history menu",
            ));
        }
    };
    if super::branch_stash::has_git_operation_in_progress(root)? {
        return Err(DomainError::new(
            ErrorCode::Conflict,
            "Cannot reset while a Git merge, rebase, or cherry-pick is in progress",
        ));
    }
    run_git(root, &["reset", flag, hash], None)?;
    Ok(())
}

pub fn git_create_branch_at(root: &Path, branch: &str, commit_hash: &str) -> Result<String, DomainError> {
    let hash = validate_commit_hash(commit_hash)?;
    let name = super::branch_stash::validate_branch_name(root, branch)?;
    super::branch_stash::ensure_clean_tracked_tree(root, "creating a branch")?;
    super::local_git_safe(root, &["switch", "-c", &name, hash])?;
    Ok(name)
}

pub fn git_create_tag(root: &Path, tag: &str, commit_hash: &str, push_remote: bool) -> Result<String, DomainError> {
    let hash = validate_commit_hash(commit_hash)?;
    let clean = tag.trim();
    if clean.is_empty() || clean.len() > 128 || clean.starts_with('-') || clean.chars().any(char::is_control) {
        return Err(DomainError::new(ErrorCode::InvalidArgument, "Invalid Git tag name"));
    }
    run_git(root, &["check-ref-format", &format!("refs/tags/{clean}")], None)
        .map_err(|_| DomainError::new(ErrorCode::InvalidArgument, "Invalid Git tag name"))?;
    run_git(root, &["tag", "--", clean, hash], None)?;
    if push_remote {
        run_git(root, &["push", "origin", &format!("refs/tags/{clean}")], None)?;
    }
    Ok(clean.to_string())
}

#[cfg(test)]
mod function_history_tests {
    use super::*;
    use std::fs;

    #[test]
    fn line_history_keeps_function_diffs_and_resolves_head_scope() {
        let root = std::env::temp_dir().join(format!("ae-fn-history-{}", std::process::id()));
        fs::create_dir_all(&root).unwrap();
        let git = |args: &[&str]| run_git(&root, args, None).unwrap();
        git(&["init", "-q"]);
        let commit = |message| {
            git(&["add", "code.py"]);
            git(&["-c", "user.name=AEditor", "-c", "user.email=ae@example.invalid", "-c", "commit.gpgSign=false", "commit", "-qm", message]);
        };
        let file = root.join("code.py");
        fs::write(&file, "class Example:\n    def read(self):\n        return 1\n\ndef other():\n    return 7\n").unwrap();
        commit("initial");
        let changed = "class Example:\n    def read(self):\n        return 2\n\ndef other():\n    return 7\n";
        fs::write(&file, changed).unwrap();
        commit("change read");
        fs::write(&file, changed.replace("return 7", "return 8")).unwrap();
        commit("change other");
        fs::write(&file, format!("\n\n{changed}")).unwrap();

        let history = git_python_function_history(&root, "code.py", "code.Example.read", 20).unwrap();
        assert_eq!((history["startLine"].as_u64(), history["endLine"].as_u64()), (Some(2), Some(3)));
        assert_eq!(history["commits"][0]["subject"], "change read");
        let entries = git_function_history(&root, "code.py", 2, 3, 20).unwrap();
        assert_eq!(entries.iter().map(|row| row["subject"].as_str().unwrap()).collect::<Vec<_>>(), ["change read", "initial"]);
        assert!(entries[0]["patch"].as_str().unwrap().contains("+        return 2"));
        assert!(!entries[0]["patch"].as_str().unwrap().contains("return 8"));
        assert!(git_function_history(&root, ".env.development", 1, 1, 20).is_err());
        assert!(git_function_history(&root, "../code.py", 1, 1, 20).is_err());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn indexed_history_uses_committed_script_and_java_ranges() {
        let root = std::env::temp_dir().join(format!("ae-indexed-history-{}", std::process::id()));
        fs::create_dir_all(&root).unwrap();
        let git = |args: &[&str]| run_git(&root, args, None).unwrap();
        git(&["init", "-q"]);
        let commit = |message| {
            git(&["add", "--", "Panel.tsx", "Status.java"]);
            git(&["-c", "user.name=AEditor", "-c", "user.email=ae@example.invalid",
                "-c", "commit.gpgSign=false", "commit", "-qm", message]);
        };
        let script = "export const Panel = (x: number) => <b>{x + 1}</b>;\n";
        let java = "package demo;\nclass Status {\n  int value(int n) { return n + 1; }\n  int value(String s) { return 7; }\n}\n";
        fs::write(root.join("Panel.tsx"), script).unwrap();
        fs::write(root.join("Status.java"), java).unwrap();
        commit("initial");
        let script = script.replace("x + 1", "x + 2");
        let java = java.replace("n + 1", "n + 2");
        fs::write(root.join("Panel.tsx"), &script).unwrap();
        fs::write(root.join("Status.java"), &java).unwrap();
        commit("change selected implementations");
        fs::write(root.join("Status.java"), java.replace("return 7", "return 8")).unwrap();
        commit("change other overload");
        for (path, changed, marker, line) in [
            ("Panel.tsx", script, "x + 2", 1),
            ("Status.java", java, "n + 2", 3),
        ] {
            let moved = format!("\n\n// local edit\n{changed}");
            let history = git_indexed_function_history(&root, path, &moved, moved.find(marker).unwrap(), 20).unwrap();
            assert_eq!(history["startLine"], line);
            assert_eq!(history["commits"][0]["subject"], "change selected implementations");
            assert_eq!(history["commits"].as_array().unwrap().len(), 2);
        }
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn all_branches_history_includes_diverged_branches_and_excludes_stash() {
        let root = std::env::temp_dir().join(format!("ae-all-branch-history-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        let git = |args: &[&str]| run_git(&root, args, None).unwrap();
        git(&["init", "-q", "-b", "main"]);
        let commit = |file: &str, body: &str, msg: &str| {
            fs::write(root.join(file), body).unwrap();
            git(&["add", file]);
            git(&[
                "-c", "user.name=AEditor", "-c", "user.email=ae@example.invalid",
                "-c", "commit.gpgSign=false", "commit", "-qm", msg,
            ]);
        };
        commit("a.txt", "base\n", "base commit");
        git(&["checkout", "-qb", "feature"]);
        commit("b.txt", "feat\n", "feature tip");
        git(&["checkout", "-q", "main"]);
        commit("a.txt", "main-next\n", "main tip");
        fs::write(root.join("a.txt"), "dirty-stash\n").unwrap();
        git(&["-c", "user.name=AEditor", "-c", "user.email=ae@example.invalid", "stash", "push", "-qm", "wip-stash"]);

        let head_only = git_log_history_scoped(&root, 20, 0, None, false).unwrap();
        let head_subjects: Vec<&str> = head_only.iter().map(|e| e.subject.as_str()).collect();
        assert!(head_subjects.contains(&"main tip"));
        assert!(!head_subjects.contains(&"feature tip"));

        let all = git_log_history_scoped(&root, 20, 0, None, true).unwrap();
        let all_subjects: Vec<&str> = all.iter().map(|e| e.subject.as_str()).collect();
        assert!(all_subjects.contains(&"main tip"));
        assert!(all_subjects.contains(&"feature tip"));
        assert!(all_subjects.contains(&"base commit"));
        assert!(!all_subjects.iter().any(|s| s.contains("wip-stash")));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn commit_actions_branch_merge_delete_and_amend_work_safely() {
        let root = std::env::temp_dir().join(format!("ae-git-actions-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        let git = |args: &[&str]| run_git(&root, args, None).unwrap();
        git(&["init", "-q", "-b", "main"]);
        git(&["config", "user.name", "AEditor"]);
        git(&["config", "user.email", "ae@example.invalid"]);
        git(&["config", "commit.gpgSign", "false"]);
        let commit = |file: &str, body: &str, msg: &str| {
            fs::write(root.join(file), body).unwrap();
            git(&["add", file]);
            git(&["commit", "-qm", msg]);
        };
        commit("a.txt", "v1\n", "init");
        let base_sha = String::from_utf8_lossy(&git(&["rev-parse", "HEAD"])).trim().to_string();

        // Tag + branch at commit
        assert_eq!(git_create_tag(&root, "v1.0.0", &base_sha, false).unwrap(), "v1.0.0");
        assert_eq!(git_create_branch_at(&root, "feat", &base_sha).unwrap(), "feat");
        commit("b.txt", "feat\n", "feat commit");
        let feat_sha = String::from_utf8_lossy(&git(&["rev-parse", "HEAD"])).trim().to_string();

        // Switch back to main, cherry-pick, amend message, revert, reset --soft, reject --hard
        git(&["switch", "-q", "main"]);
        git_cherry_pick(&root, &feat_sha).unwrap();
        assert_eq!(super::super::git_last_commit_message(&root).unwrap(), "feat commit");
        super::super::commit_staged_with_options(&root, "feat amended", true).unwrap();
        assert_eq!(super::super::git_last_commit_message(&root).unwrap(), "feat amended");

        let amended_sha = String::from_utf8_lossy(&git(&["rev-parse", "HEAD"])).trim().to_string();
        git_revert_commit(&root, &amended_sha).unwrap();
        assert!(git_reset_to_commit(&root, &base_sha, "hard").is_err());
        git_reset_to_commit(&root, &base_sha, "soft").unwrap();
        git(&["reset", "--hard", "HEAD"]);

        // Merge feat and safe-delete it
        super::super::branch_stash::git_merge_branch(&root, "feat").unwrap();
        super::super::branch_stash::git_delete_branch(&root, "feat", false).unwrap();
        assert!(super::super::branch_stash::git_delete_branch(&root, "main", false).is_err());
        let _ = fs::remove_dir_all(&root);
    }
}
