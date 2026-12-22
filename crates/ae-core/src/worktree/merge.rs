//! Previewed merges between checked-out branches of one local repository.

pub mod session;

use super::{
    commit_id, display_path, git_text, invalid, local_git, open_worktree_path, read_worktrees,
};
use crate::git_ops::{disabled_git_filters, run_git_with_config};
use crate::sessions_reader::redact_secrets;
use ae_domain::error::{DomainError, ErrorCode};
use ae_domain::sha256::sha256_prefixed;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

const MAX_COMMITS: usize = 50;

fn conflict(message: &str) -> DomainError {
    DomainError::new(ErrorCode::Conflict, message)
}

fn head(root: &Path) -> Result<String, DomainError> {
    commit_id(&local_git(
        root,
        &["rev-parse", "--verify", "HEAD^{commit}"],
    )?)
}

fn head_ref(root: &Path) -> Option<String> {
    let bytes = local_git(root, &["symbolic-ref", "--quiet", "HEAD"]).ok()?;
    let value = git_text(&bytes).ok()?.trim();
    value.starts_with("refs/heads/").then(|| value.to_owned())
}

struct MergePlan {
    source_path: PathBuf,
    source_ref: Option<String>,
    source_commit: String,
    target_path: Option<PathBuf>,
    target_ref: String,
    target_commit: String,
    source_only: usize,
    target_only: usize,
}

impl MergePlan {
    fn stamp(&self) -> String {
        let material = json!([
            display_path(&self.source_path),
            self.source_ref,
            self.source_commit,
            self.target_path.as_deref().map(display_path),
            self.target_ref,
            self.target_commit,
        ]);
        sha256_prefixed(material.to_string().as_bytes())
    }
}

fn plan(root: &Path, source: &Path, target_ref: &str) -> Result<MergePlan, DomainError> {
    let target_branch = target_ref
        .strip_prefix("refs/heads/")
        .filter(|name| !name.is_empty() && name.len() <= 1024)
        .ok_or_else(|| invalid("Select a local target branch"))?;
    local_git(root, &["check-ref-format", target_ref])?;
    let source_path = open_worktree_path(root, source)?;
    let source_ref = head_ref(&source_path);
    let source_commit = head(&source_path)?;
    let target_commit = commit_id(&local_git(
        root,
        &["show-ref", "--hash", "--verify", "--", target_ref],
    )?)?;
    let mut checkouts = read_worktrees(root)?.into_iter().filter(|tree| {
        !tree.bare && !tree.prunable && tree.branch.as_deref() == Some(target_branch)
    });
    let target_path = match (checkouts.next(), checkouts.next()) {
        (Some(tree), None) => {
            let path = open_worktree_path(root, &tree.path)?;
            if head_ref(&path).as_deref() != Some(target_ref) || head(&path)? != target_commit {
                return Err(conflict(
                    "The target checkout changed. Refresh the merge preview.",
                ));
            }
            Some(path)
        }
        _ => None,
    };
    let range = format!("{target_commit}...{source_commit}");
    let counts = local_git(root, &["rev-list", "--left-right", "--count", &range, "--"])?;
    let mut counts = git_text(&counts)?.split_whitespace();
    let parse_count = |value: Option<&str>| {
        value
            .and_then(|part| part.parse::<usize>().ok())
            .ok_or_else(|| invalid("Git returned invalid branch counts"))
    };
    let target_only = parse_count(counts.next())?;
    let source_only = parse_count(counts.next())?;
    if head(&source_path)? != source_commit || head_ref(&source_path) != source_ref {
        return Err(conflict(
            "The source checkout changed. Refresh the merge preview.",
        ));
    }
    Ok(MergePlan {
        source_path,
        source_ref,
        source_commit,
        target_path,
        target_ref: target_ref.to_owned(),
        target_commit,
        source_only,
        target_only,
    })
}

pub(super) fn has_operation_in_progress(target: &Path) -> Result<bool, DomainError> {
    let git_dir = git_dir(target)?;
    for name in [
        "MERGE_HEAD",
        "CHERRY_PICK_HEAD",
        "REVERT_HEAD",
        "rebase-apply",
        "rebase-merge",
        "sequencer",
        "BISECT_START",
        "MERGE_AUTOSTASH",
    ] {
        match std::fs::symlink_metadata(git_dir.join(name)) {
            Ok(_) => return Ok(true),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
            Err(err) => return Err(super::io_error(err)),
        }
    }
    Ok(false)
}

pub(super) fn git_dir(target: &Path) -> Result<PathBuf, DomainError> {
    let bytes = local_git(target, &["rev-parse", "--absolute-git-dir"])?;
    Ok(PathBuf::from(
        git_text(&bytes)?.trim_end_matches(['\r', '\n']),
    ))
}

fn local_settings(target: &Path) -> Result<Vec<String>, DomainError> {
    let mut settings = disabled_git_filters(target)?;
    settings.extend([
        "protocol.allow=never".into(),
        "submodule.recurse=false".into(),
    ]);
    Ok(settings)
}

fn git_options(settings: &[String]) -> Vec<&str> {
    let mut args = vec!["--no-optional-locks"];
    for setting in settings {
        args.extend(["-c", setting]);
    }
    args
}

fn target_has_changes(target: &Path) -> Result<bool, DomainError> {
    let settings = local_settings(target)?;
    let mut args = git_options(&settings);
    args.extend([
        "status",
        "--porcelain=v1",
        "-z",
        "--untracked-files=all",
        "--ignore-submodules=dirty",
        "--",
    ]);
    Ok(!local_git(target, &args)?.is_empty())
}

fn config_enabled(target: &Path, key: &str) -> Result<bool, DomainError> {
    let bytes = local_git(
        target,
        &["config", "--type=bool", "--default=false", "--get", key],
    )?;
    Ok(git_text(&bytes)?.trim() == "true")
}

fn merge_state(plan: &MergePlan) -> Result<&'static str, DomainError> {
    if plan.source_ref.is_none() {
        return Ok("sourceDetached");
    }
    if plan.source_only == 0 {
        return Ok("upToDate");
    }
    let Some(target) = plan.target_path.as_deref() else {
        return Ok("targetUnavailable");
    };
    if has_operation_in_progress(target)? {
        return Ok("operationInProgress");
    }
    if target_has_changes(target)? {
        return Ok("targetDirty");
    }
    if config_enabled(target, "merge.verifySignatures")? {
        return Ok("signatureRequired");
    }
    if plan.target_only > 0 {
        if config_enabled(target, "commit.gpgSign")? {
            return Ok("signatureRequired");
        }
        let keys = local_git(target, &["config", "--null", "--name-only", "--list"])?;
        if git_text(&keys)?.split('\0').any(|key| {
            key.strip_prefix("merge.")
                .is_some_and(|name| name.ends_with(".driver"))
        }) {
            return Ok("customMergeDriver");
        }
        return Ok("diverged");
    }
    Ok("ready")
}

pub fn preview(root: &Path, source: &Path, target_ref: &str) -> Result<Value, DomainError> {
    let plan = plan(root, source, target_ref)?;
    let state = merge_state(&plan)?;
    let mut commits = Vec::new();
    if plan.source_only > 0 {
        let range = format!("{}..{}", plan.target_commit, plan.source_commit);
        let count = format!("--max-count={MAX_COMMITS}");
        let bytes = local_git(
            root,
            &[
                "log",
                "--no-show-signature",
                "--no-decorate",
                "--format=%H%x00%s",
                "-z",
                &count,
                &range,
                "--",
            ],
        )?;
        let mut fields = bytes.split(|&byte| byte == 0);
        while let (Some(id), Some(subject)) = (fields.next(), fields.next()) {
            let id = commit_id(id)?;
            let subject = redact_secrets(&String::from_utf8_lossy(subject));
            commits.push(json!({ "id": id, "subject": subject }));
        }
    }
    let source_branch = plan
        .source_ref
        .as_deref()
        .and_then(|value| value.strip_prefix("refs/heads/"));
    Ok(json!({
        "state": state,
        "sourceBranch": source_branch,
        "sourceCommit": plan.source_commit,
        "targetBranch": plan.target_ref.strip_prefix("refs/heads/"),
        "targetCommit": plan.target_commit,
        "targetPath": plan.target_path.as_deref().map(display_path),
        "incomingCount": plan.source_only,
        "commits": commits,
        "confirmation": matches!(state, "ready" | "diverged").then(|| plan.stamp()),
    }))
}

pub struct MergeResult {
    pub target_path: PathBuf,
    pub commit: String,
}

fn validate_plan(plan: &MergePlan, confirmation: &str, expected: &str) -> Result<(), DomainError> {
    if plan.stamp() != confirmation || merge_state(plan)? != expected {
        return Err(conflict(
            "The branches or target checkout changed. Refresh the merge preview.",
        ));
    }
    Ok(())
}

fn execute_merge(plan: &MergePlan, target: &Path, mode: &[&str]) -> Result<Vec<u8>, DomainError> {
    let branch = plan
        .target_ref
        .strip_prefix("refs/heads/")
        .ok_or_else(|| invalid("Select a local target branch"))?;
    let merge_options = format!("branch.{branch}.mergeOptions");
    let mut settings = local_settings(target)?;
    settings.extend([
        "rerere.enabled=false".into(),
        "rerere.autoupdate=false".into(),
    ]);
    let mut args = git_options(&settings);
    args.push("merge");
    args.extend(mode);
    args.extend([
        "--no-squash",
        "--no-autostash",
        "--no-overwrite-ignore",
        "--no-edit",
        "--no-stat",
        "--",
        &plan.source_commit,
    ]);
    if head_ref(target).as_deref() != Some(plan.target_ref.as_str())
        || head(target)? != plan.target_commit
        || head(&plan.source_path)? != plan.source_commit
        || head_ref(&plan.source_path) != plan.source_ref
    {
        return Err(conflict("A checkout changed. Refresh the merge preview."));
    }
    run_git_with_config(target, &args, None, Some((&merge_options, "")))
}

pub fn fast_forward(
    root: &Path,
    source: &Path,
    target_ref: &str,
    confirmation: &str,
) -> Result<MergeResult, DomainError> {
    let plan = plan(root, source, target_ref)?;
    validate_plan(&plan, confirmation, "ready")?;
    let target = plan
        .target_path
        .as_deref()
        .ok_or_else(|| conflict("The target checkout is unavailable"))?;
    execute_merge(&plan, target, &["--ff-only"])?;
    if head_ref(target).as_deref() != Some(target_ref) || head(target)? != plan.source_commit {
        return Err(conflict(
            "Git finished but the target head changed. Refresh to inspect the result.",
        ));
    }
    Ok(MergeResult {
        target_path: target.to_owned(),
        commit: plan.source_commit,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::time::{SystemTime, UNIX_EPOCH};

    struct Repo {
        sandbox: PathBuf,
        primary: PathBuf,
        feature: PathBuf,
    }

    impl Repo {
        fn new() -> Self {
            let stamp = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos();
            let sandbox = std::env::temp_dir()
                .join(format!("ae-worktree-merge-{}-{stamp}", std::process::id()));
            let primary = sandbox.join("primary");
            fs::create_dir_all(&primary).unwrap();
            local_git(&primary, &["init", "-b", "main"]).unwrap();
            local_git(&primary, &["config", "--local", "user.name", "AEditor Test"]).unwrap();
            local_git(
                &primary,
                &["config", "--local", "user.email", "test@example.invalid"],
            )
            .unwrap();
            local_git(&primary, &["config", "--local", "commit.gpgsign", "false"]).unwrap();
            fs::write(primary.join(".gitignore"), "local-cache.txt\n").unwrap();
            fs::write(primary.join("app.txt"), "base\n").unwrap();
            local_git(&primary, &["add", "--", ".gitignore", "app.txt"]).unwrap();
            commit(&primary, "initial");
            let feature = sandbox.join("feature");
            let feature =
                super::super::create_worktree(&primary, "feature", "HEAD", Some(&feature)).unwrap();
            Self {
                sandbox,
                primary,
                feature,
            }
        }

        fn preview(&self) -> Value {
            preview(&self.feature, &self.feature, "refs/heads/main").unwrap()
        }

        fn merge(&self, stamp: &str) -> Result<MergeResult, DomainError> {
            fast_forward(&self.feature, &self.feature, "refs/heads/main", stamp)
        }
    }

    impl Drop for Repo {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.sandbox);
        }
    }

    fn commit(root: &Path, subject: &str) {
        local_git(
            root,
            &[
                "-c",
                "user.name=AEditor Test",
                "-c",
                "user.email=test@example.invalid",
                "-c",
                "commit.gpgsign=false",
                "commit",
                "-m",
                subject,
            ],
        )
        .unwrap();
    }

    fn change_and_commit(root: &Path, text: &str, subject: &str) {
        fs::write(root.join("app.txt"), text).unwrap();
        local_git(root, &["add", "--", "app.txt"]).unwrap();
        commit(root, subject);
    }

    #[test]
    fn revalidates_preview_and_only_updates_target_checkout() {
        let repo = Repo::new();
        let base = head(&repo.primary).unwrap();
        change_and_commit(&repo.feature, "first\n", "first incoming");
        let original = repo.preview();
        assert_eq!(original["state"], "ready");
        let old_stamp = original["confirmation"].as_str().unwrap();

        change_and_commit(&repo.feature, "second\n", "second incoming");
        let incoming = head(&repo.feature).unwrap();
        assert!(repo.merge(old_stamp).is_err());
        assert_eq!(head(&repo.primary).unwrap(), base);

        let update = repo.preview();
        assert_eq!(update["incomingCount"], 2);
        assert_eq!(update["commits"][0]["subject"], "second incoming");
        assert_eq!(update["commits"][1]["subject"], "first incoming");
        assert_eq!(update["commits"][0]["id"], incoming);
        let stamp = update["confirmation"].as_str().unwrap();

        fs::write(repo.primary.join("untracked.txt"), "local").unwrap();
        assert_eq!(repo.preview()["state"], "targetDirty");
        assert!(repo.merge(stamp).is_err());
        assert_eq!(head(&repo.primary).unwrap(), base);
        fs::remove_file(repo.primary.join("untracked.txt")).unwrap();

        fs::write(repo.primary.join(".git").join("MERGE_HEAD"), &incoming).unwrap();
        assert_eq!(repo.preview()["state"], "operationInProgress");
        fs::remove_file(repo.primary.join(".git").join("MERGE_HEAD")).unwrap();

        local_git(
            &repo.primary,
            &[
                "config",
                "--local",
                "branch.main.mergeOptions",
                "--no-ff --autostash",
            ],
        )
        .unwrap();
        fs::write(repo.feature.join("app.txt"), "uncommitted\n").unwrap();
        let result = repo.merge(stamp).unwrap();
        assert_eq!(result.commit, incoming);
        assert_eq!(head(&repo.primary).unwrap(), incoming);
        assert_eq!(head_ref(&repo.primary).as_deref(), Some("refs/heads/main"));
        assert_eq!(
            fs::read_to_string(repo.primary.join("app.txt"))
                .unwrap()
                .trim(),
            "second"
        );
        assert_eq!(
            fs::read_to_string(repo.feature.join("app.txt")).unwrap(),
            "uncommitted\n"
        );
        assert_eq!(repo.preview()["state"], "upToDate");
    }

    #[test]
    fn refuses_ignored_file_collision_and_diverged_branches() {
        let repo = Repo::new();
        let base = head(&repo.primary).unwrap();
        fs::write(repo.feature.join("local-cache.txt"), "incoming").unwrap();
        local_git(&repo.feature, &["add", "--force", "--", "local-cache.txt"]).unwrap();
        commit(&repo.feature, "add previously ignored file");

        fs::write(repo.primary.join("local-cache.txt"), "keep local").unwrap();
        local_git(
            &repo.primary,
            &["config", "--local", "merge.verifySignatures", "true"],
        )
        .unwrap();
        assert_eq!(repo.preview()["state"], "signatureRequired");
        local_git(
            &repo.primary,
            &["config", "--local", "--unset", "merge.verifySignatures"],
        )
        .unwrap();
        let update = repo.preview();
        assert_eq!(update["state"], "ready");
        assert!(
            repo.merge(update["confirmation"].as_str().unwrap())
                .is_err()
        );
        assert_eq!(head(&repo.primary).unwrap(), base);
        assert_eq!(
            fs::read_to_string(repo.primary.join("local-cache.txt")).unwrap(),
            "keep local"
        );

        change_and_commit(&repo.primary, "target change\n", "target commit");
        let update = repo.preview();
        assert_eq!(update["state"], "diverged");
        assert!(
            repo.merge(update["confirmation"].as_str().unwrap())
                .is_err()
        );
        assert!(
            session::begin(
                &repo.feature,
                &repo.feature,
                "refs/heads/main",
                update["confirmation"].as_str().unwrap()
            )
            .is_err()
        );
        assert_eq!(
            fs::read_to_string(repo.primary.join("local-cache.txt")).unwrap(),
            "keep local"
        );
    }

    #[test]
    fn resolves_and_aborts_a_diverged_merge_in_the_target_checkout() {
        let repo = Repo::new();
        change_and_commit(&repo.primary, "target\n", "target edit");
        change_and_commit(&repo.feature, "source\n", "source edit");
        let target = head(&repo.primary).unwrap();
        let source = head(&repo.feature).unwrap();
        fs::write(repo.feature.join("app.txt"), "uncommitted source\n").unwrap();

        let begin = || {
            let preview = repo.preview();
            assert_eq!(preview["state"], "diverged");
            session::begin(
                &repo.feature,
                &repo.feature,
                "refs/heads/main",
                preview["confirmation"].as_str().unwrap(),
            )
            .unwrap()
            .1
        };
        let staged = begin();
        assert_eq!(staged.conflicts, 1);
        assert!(!staged.can_finish);
        assert_eq!(head(&repo.primary).unwrap(), target);
        assert!(session::status(&repo.feature).unwrap().is_none());
        assert!(session::complete(&repo.primary, &staged.id, session::Action::Finish).is_err());
        assert!(session::stage_resolution(&repo.primary, &staged.id, "app.txt").is_err());
        assert!(session::complete(&repo.primary, "stale-id", session::Action::Abort).is_err());
        fs::write(repo.primary.join("user-note.txt"), "keep this local note").unwrap();
        local_git(&repo.primary, &["add", "--", "user-note.txt"]).unwrap();
        assert!(session::complete(&repo.primary, &staged.id, session::Action::Abort).is_err());
        local_git(&repo.primary, &["reset", "HEAD", "--", "user-note.txt"]).unwrap();
        assert_eq!(
            session::complete(&repo.primary, &staged.id, session::Action::Abort).unwrap(),
            target
        );
        assert_eq!(
            fs::read_to_string(repo.primary.join("app.txt"))
                .unwrap()
                .trim(),
            "target"
        );
        assert_eq!(
            fs::read_to_string(repo.primary.join("user-note.txt")).unwrap(),
            "keep this local note"
        );
        assert!(session::status(&repo.primary).unwrap().is_none());
        fs::remove_file(repo.primary.join("user-note.txt")).unwrap();
        fs::write(
            repo.primary.join("local-cache.txt"),
            "ignored but unrelated",
        )
        .unwrap();

        let pending = begin();
        assert_ne!(pending.id, staged.id);
        fs::write(repo.primary.join("app.txt"), "target\nsource\n").unwrap();
        assert!(!session::status(&repo.primary).unwrap().unwrap().can_finish);
        session::stage_resolution(&repo.primary, &pending.id, "app.txt").unwrap();
        assert!(session::status(&repo.primary).unwrap().unwrap().can_finish);
        local_git(
            &repo.primary,
            &["config", "--local", "user.name", "AEditor Test"],
        )
        .unwrap();
        local_git(
            &repo.primary,
            &["config", "--local", "user.email", "test@example.invalid"],
        )
        .unwrap();
        let merged =
            session::complete(&repo.primary, &pending.id, session::Action::Finish).unwrap();
        let parents = local_git(&repo.primary, &["show", "-s", "--format=%P", &merged]).unwrap();
        assert_eq!(
            git_text(&parents).unwrap().trim(),
            format!("{target} {source}")
        );
        assert!(session::status(&repo.primary).unwrap().is_none());
        assert_eq!(
            fs::read_to_string(repo.primary.join("local-cache.txt")).unwrap(),
            "ignored but unrelated"
        );
        assert_eq!(
            fs::read_to_string(repo.feature.join("app.txt")).unwrap(),
            "uncommitted source\n"
        );
    }

    #[test]
    fn reviews_a_clean_diverged_merge_before_committing() {
        let repo = Repo::new();
        change_and_commit(&repo.primary, "target\n", "target edit");
        fs::write(repo.feature.join("incoming.txt"), "source\n").unwrap();
        local_git(&repo.feature, &["add", "--", "incoming.txt"]).unwrap();
        commit(&repo.feature, "new file");
        let target = head(&repo.primary).unwrap();
        local_git(
            &repo.primary,
            &["config", "--local", "merge.custom.driver", "must-not-run"],
        )
        .unwrap();
        assert_eq!(repo.preview()["state"], "customMergeDriver");
        local_git(
            &repo.primary,
            &["config", "--local", "--unset", "merge.custom.driver"],
        )
        .unwrap();
        let preview = repo.preview();
        let progress = session::begin(
            &repo.feature,
            &repo.feature,
            "refs/heads/main",
            preview["confirmation"].as_str().unwrap(),
        )
        .unwrap()
        .1;
        assert_eq!(progress.conflicts, 0);
        assert!(progress.can_finish);
        assert_eq!(head(&repo.primary).unwrap(), target);
        assert!(repo.primary.join("incoming.txt").is_file());
        session::complete(&repo.primary, &progress.id, session::Action::Abort).unwrap();
        assert!(!repo.primary.join("incoming.txt").exists());
        assert_eq!(head(&repo.primary).unwrap(), target);
    }
}
