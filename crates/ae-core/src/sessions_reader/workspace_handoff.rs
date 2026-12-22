//! Local, read-only workspace handoff. Project notes are optional and attributed.

use super::{handoff_changes::change_evidence, redact_secrets};
use crate::git_ops::{local_git_safe, parse_porcelain_v2_z};
use crate::runner::{ResultSource, RunStatus, TestRunRecord, TestStatus};
use crate::search::has_sensitive_segment;
use serde_json::{Value, json};
use std::collections::BTreeSet;
use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const MAX_NOTE_BYTES: u64 = 24 * 1024;
const MAX_CHANGED_PATHS: usize = 12;
const MAX_ARTIFACTS: usize = 8;

/// One disk scan can verify an entire page of runs without holding the runner lock.
pub struct TestInputs {
    revision: Option<(String, String)>,
    manifest: Option<String>,
}

impl TestInputs {
    pub fn read(root: &Path) -> Self {
        use crate::runner::{manifest::compute_input_manifest, service::test_revision};
        let before = test_revision(root);
        let manifest = compute_input_manifest(root).ok().map(|m| m.manifest_hash);
        let revision = before.filter(|rev| test_revision(root).as_ref() == Some(rev));
        Self { revision, manifest }
    }
}

pub struct WorkspaceTestBaseline {
    target: Option<String>,
    revision: Option<(String, String)>,
    manifest: Option<String>,
    freshness: &'static str,
    completed_at_ms: u64,
    run: RunStatus,
    test: TestStatus,
    source: ResultSource,
    counts: Option<(u64, u64, u64, u64, u64)>,
}

pub fn pytest_target(args: &[String]) -> Option<String> {
    let [module, pytest, plugin, cache, quiet, path, tail @ ..] = args else { return None };
    if module != "-m" || pytest != "pytest" || plugin != "-p" || cache != "no:cacheprovider"
        || quiet != "-q" || has_sensitive_segment(path) || path.contains(['`', '\n', '\r']) {
        return None;
    }
    let filter = if let [flag, expr, ..] = tail && flag == "-k" {
        format!(" -k {expr}")
    } else { String::new() };
    Some(redact_secrets(&format!("pytest {path}{filter}")))
}

impl WorkspaceTestBaseline {
    pub fn from_record(record: &TestRunRecord) -> Option<Self> {
        Some(Self {
            completed_at_ms: record.ended_at_ms?,
            target: pytest_target(&record.argv),
            revision: record.git_revision.clone(),
            manifest: (!record.stale && record.post_manifest_hash.as_ref() == Some(&record.input_manifest_hash))
                .then(|| record.input_manifest_hash.clone()),
            freshness: if matches!(record.stale_reason.as_deref(),
                Some("workspace_files_changed_after_run" | "workspace_files_changed_during_run"))
                && record.post_manifest_hash.is_some() { "filesChanged" } else { "unchecked" },
            run: record.run_status,
            test: record.test_status,
            source: record.result_source,
            counts: record
                .report
                .as_ref()
                .map(|r| (r.passed, r.total, r.failed, r.errors, r.skipped)),
        })
    }
    pub fn recheck(&mut self, root: &Path) {
        self.compare(&TestInputs::read(root));
    }

    pub fn compare(&mut self, current: &TestInputs) -> &'static str {
        self.freshness = match (&self.manifest, &current.manifest, &self.revision, &current.revision) {
            (None, _, _, _) if self.freshness == "filesChanged" => "filesChanged",
            (Some(expected), Some(actual), _, _) if expected != actual => "filesChanged",
            (_, _, Some(expected), Some(actual)) if expected != actual => "revisionChanged",
            (Some(_), Some(_), Some(_), Some(_)) if self.target.is_some() => "matched",
            _ => "unverified",
        };
        self.freshness
    }

    pub fn summary(&self) -> Value {
        json!({"target":self.target,"run":self.run.as_str(),"test":self.test.as_str(),
            "endedAtMs":self.completed_at_ms,"matched":self.freshness == "matched","freshness":self.freshness})
    }
}

fn in_workspace(root: &Path, path: &Path) -> Option<PathBuf> {
    let resolved = path.canonicalize().ok()?;
    let relative = resolved
        .strip_prefix(root)
        .ok()?
        .to_string_lossy()
        .replace('\\', "/");
    (!has_sensitive_segment(&relative)).then_some(resolved)
}

fn read_small(root: &Path, relative: &str) -> Option<String> {
    let path = in_workspace(root, &root.join(relative))?;
    if !fs::metadata(&path).ok()?.is_file() {
        return None;
    }
    let mut text = String::new();
    File::open(path)
        .ok()?
        .take(MAX_NOTE_BYTES + 1)
        .read_to_string(&mut text)
        .ok()?;
    (text.len() as u64 <= MAX_NOTE_BYTES).then_some(text)
}

fn cargo_name(manifest: &str, section: &str) -> Option<String> {
    let fields = manifest
        .lines()
        .skip_while(|line| line.trim() != section)
        .skip(1);
    fields
        .take_while(|line| !line.trim_start().starts_with('['))
        .find_map(|line| {
            let (key, rhs) = line.split_once('=')?;
            let name = rhs.trim().strip_prefix('"')?.split('"').next()?;
            (key.trim() == "name" && !name.is_empty()).then(|| name.to_string())
        })
}

fn clean_line(text: &str, limit: usize) -> String {
    let mut chars = text.trim().chars().filter(|ch| !ch.is_control());
    let mut line: String = chars.by_ref().take(limit).collect();
    if chars.next().is_some() {
        line.push('…');
    }
    line
}

fn age_label(age: Duration, zh: bool) -> String {
    let minutes = age.as_secs() / 60;
    if minutes >= 1440 {
        format!(
            "{}{}",
            minutes / 1440,
            if zh { " 天前" } else { " days ago" }
        )
    } else if minutes >= 60 {
        format!(
            "{}{}",
            minutes / 60,
            if zh { " 小时前" } else { " hours ago" }
        )
    } else if minutes > 0 {
        format!("{minutes}{}", if zh { " 分钟前" } else { " minutes ago" })
    } else if zh {
        "不到 1 分钟前".into()
    } else {
        "less than a minute ago".into()
    }
}

fn release_artifacts(root: &Path, zh: bool) -> Vec<String> {
    let Some(directory) = in_workspace(root, &root.join("target/release")) else {
        return Vec::new();
    };
    let Ok(entries) = fs::read_dir(directory) else {
        return Vec::new();
    };
    let mut artifacts = entries
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name().into_string().ok()?;
            let relative = format!("target/release/{name}");
            if !entry.file_type().ok()?.is_file() || has_sensitive_segment(&relative) {
                return None;
            }
            let metadata = entry.metadata().ok()?;
            #[cfg(windows)]
            let executable = name.to_ascii_lowercase().ends_with(".exe");
            #[cfg(unix)]
            let executable = {
                use std::os::unix::fs::PermissionsExt;
                Path::new(&name).extension().is_none() && metadata.permissions().mode() & 0o111 != 0
            };
            #[cfg(not(any(unix, windows)))]
            let executable = false;
            executable.then(|| {
                let mut line = format!(
                    "  - `{}` ({} bytes",
                    clean_line(&relative, 180),
                    metadata.len()
                );
                if let Ok(age) = metadata
                    .modified()
                    .and_then(|m| m.elapsed().map_err(std::io::Error::other))
                {
                    line.push_str(&format!(
                        ", {} {}",
                        if zh { "最后修改" } else { "modified" },
                        age_label(age, zh)
                    ));
                }
                line.push_str(")\n");
                line
            })
        })
        .collect::<Vec<_>>();
    artifacts.sort_unstable();
    artifacts
}

fn note_section<'a>(note: &'a str, heading: &str) -> &'a str {
    let Some(start) = note.match_indices(heading).find_map(|(offset, _)| {
        let end = offset + heading.len();
        let boundary = offset == 0 || note.as_bytes()[offset - 1] == b'\n';
        (boundary && note[end..].starts_with(['\r', '\n'])).then_some(end)
    }) else {
        return "";
    };
    note[start..]
        .split("\n## ")
        .next()
        .unwrap_or_default()
        .trim()
}

fn append_note(md: &mut String, note: &str, heading: &str, caption: &str, limit: usize) -> bool {
    let section = note_section(note, heading);
    if section.is_empty() {
        return false;
    }
    md.push_str(caption);
    let mut chars = section.chars();
    md.extend(chars.by_ref().take(limit));
    let truncated = chars.next().is_some();
    if truncated {
        md.push('…');
    }
    md.push_str("\n\n");
    truncated
}

pub fn build_workspace_handoff(
    workspace_root: &Path,
    locale: &str,
    verification: Option<&WorkspaceTestBaseline>,
) -> Value {
    let zh = locale.to_ascii_lowercase().starts_with("zh");
    let label = |cn, en| if zh { cn } else { en };
    let canonical = workspace_root.canonicalize().ok();
    let root = canonical.as_deref().unwrap_or(workspace_root);
    let note_path = label("docs/handoff.md", "docs/handoff.en.md");
    let note = read_small(root, note_path).unwrap_or_default();
    let desktop = ["apps/desktop/src-tauri", "src-tauri", "."]
        .into_iter()
        .find_map(|dir| {
            let config = read_small(root, &format!("{dir}/tauri.conf.json"))?;
            let config: Value = serde_json::from_str(&config).ok()?;
            let manifest = read_small(root, &format!("{dir}/Cargo.toml")).unwrap_or_default();
            Some((config, manifest))
        });
    let folder = workspace_root
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("Workspace");
    let product = desktop
        .as_ref()
        .and_then(|(config, _)| config["productName"].as_str())
        .filter(|name| !name.trim().is_empty())
        .unwrap_or(folder);
    let title = clean_line(product, 100);
    let mut md = format!(
        "# {title} {}\n\n{}\n\n",
        label("跨 Agent 交接包", "Cross-Agent Handoff"),
        label(
            "## 1. 仓库基线与当前状态",
            "## 1. Repository Baseline and Current State"
        ),
    );
    md.push_str(&format!(
        "- **{}** `{}`\n",
        label("本地路径", "Local path"),
        clean_line(&workspace_root.to_string_lossy(), 300)
    ));
    if let Some((config, manifest)) = desktop {
        for (field, value) in [
            (
                label("Cargo 包", "Cargo package"),
                cargo_name(&manifest, "[package]"),
            ),
            (label("二进制", "Binary"), cargo_name(&manifest, "[[bin]]")),
            (
                label("Tauri 标识符", "Tauri identifier"),
                config["identifier"].as_str().map(str::to_owned),
            ),
        ] {
            if let Some(value) = value {
                md.push_str(&format!("- **{field}** `{}`\n", clean_line(&value, 100)));
            }
        }
    }

    let mut changed = BTreeSet::new();
    let mut dirty = false;
    let mut truncated = false;
    let mut head_commit = None;
    let mut untracked = BTreeSet::new();
    let mut sensitive_renames = BTreeSet::new();
    if let Ok(raw) = local_git_safe(
        root,
        &[
            "status",
            "--porcelain=v2",
            "--branch",
            "-z",
            "--renames",
            "--untracked-files=all",
        ],
    ) {
        let status = parse_porcelain_v2_z(&raw);
        head_commit = status.head_commit.clone();
        untracked.extend(
            status
                .unstaged
                .iter()
                .filter(|file| file.status == "U" && !file.conflicted)
                .map(|file| file.relative_path.clone()),
        );
        dirty = raw
            .split(|&b| b == 0)
            .any(|line| line.first().is_some_and(|b| *b != b'#'));
        let records = String::from_utf8_lossy(&raw);
        let mut entries = records.split('\0');
        while let Some(entry) = entries.next() {
            if let Some(rename) = entry.strip_prefix("2 ")
                && let Some(target) = rename.splitn(9, ' ').nth(8)
                && entries.next().is_some_and(has_sensitive_segment)
            {
                sensitive_renames.insert(target.to_owned());
            }
        }
        let upstream = records
            .split('\0')
            .find_map(|line| line.strip_prefix("# branch.upstream "));
        let has_comparison = records
            .split('\0')
            .any(|line| line.starts_with("# branch.ab "));
        let head = status
            .head_commit
            .as_deref()
            .unwrap_or(label("尚无提交", "no commits yet"));
        md.push_str(&format!(
            "- **Git** `{}` · HEAD `{head}` · {}\n",
            clean_line(&status.branch, 100),
            if dirty {
                label("有未提交改动", "working tree has uncommitted changes")
            } else {
                label("工作区干净", "working tree clean")
            },
        ));
        if let Some(upstream) = upstream.filter(|_| has_comparison) {
            md.push_str(&format!(
                "- **{}** `{}` (+{} / -{})\n",
                label("本地上游跟踪对比", "Local upstream comparison"),
                clean_line(upstream, 100),
                status.ahead,
                status.behind
            ));
        } else {
            md.push_str(label(
                "- 无可用的上游跟踪对比。\n",
                "- Upstream tracking comparison unavailable.\n",
            ));
        }
        changed.extend(
            status
                .staged
                .iter()
                .chain(&status.unstaged)
                .map(|file| file.relative_path.clone()),
        );
        if !changed.is_empty() {
            md.push_str(&format!(
                "- **{}** ({})\n",
                label("未提交路径", "Uncommitted paths"),
                changed.len()
            ));
            for path in changed.iter().take(MAX_CHANGED_PATHS) {
                md.push_str(&format!("  - `{}`\n", clean_line(path, 180)));
            }
            if changed.len() > MAX_CHANGED_PATHS {
                truncated = true;
                md.push_str(label(
                    "  - … 其余路径见 Git 状态。\n",
                    "  - … See Git status for the remaining paths.\n",
                ));
            }
        }
    } else {
        md.push_str(label("- Git 状态不可用。\n", "- Git status unavailable.\n"));
    }

    let artifacts = release_artifacts(root, zh);
    if !artifacts.is_empty() {
        md.push_str(label(
            "- **本地 Release 产物**（对应提交未核验）\n",
            "- **Local release artifacts** (source revision unverified)\n",
        ));
        for line in artifacts.iter().take(MAX_ARTIFACTS) {
            md.push_str(line);
        }
        if artifacts.len() > MAX_ARTIFACTS {
            truncated = true;
            md.push_str(label(
                "  - … 其余产物见 `target/release`。\n",
                "  - … See `target/release` for the remaining artifacts.\n",
            ));
        }
    }
    md.push_str(label("\n### 验证基线\n", "\n### Verification Baseline\n"));
    if let Some(record) = verification {
        md.push_str(&format!(
            "- {} `{}` / `{}` · `{}`",
            label("最近应用内测试记录", "Latest in-app test record"),
            record.run.as_str(),
            record.test.as_str(),
            record.source.as_str()
        ));
        if let Some((passed, total, failed, errors, skipped)) = record.counts {
            md.push_str(&format!(
                " ({passed}/{total} {}, {failed} {}, {errors} {}, {skipped} {})",
                label("通过", "passed"),
                label("失败", "failed"),
                label("错误", "errors"),
                label("跳过", "skipped")
            ));
        }
        if let Some(age) = UNIX_EPOCH
            .checked_add(Duration::from_millis(record.completed_at_ms))
            .and_then(|when| SystemTime::now().duration_since(when).ok())
        {
            md.push_str(&format!(" · {}", age_label(age, zh)));
        }
        if let Some(target) = &record.target {
            md.push_str(&format!(" · `{target}`"));
        }
        md.push_str(if record.freshness == "matched" {
            label("。核对时分支、HEAD 和磁盘输入清单一致，仅适用于所列测试，不代表暂存区。\n\n",
                ". Branch, HEAD and disk manifest matched at review time. Listed tests only, not the staged snapshot.\n\n")
        } else if record.freshness == "filesChanged" {
            label("。结果已过期，磁盘输入已变化，仅供历史参考。\n\n", ". Stale: disk inputs changed. Historical only.\n\n")
        } else if record.freshness == "revisionChanged" {
            label("。结果已过期，分支或 HEAD 已变化，仅供历史参考。\n\n", ". Stale: branch or HEAD changed. Historical only.\n\n")
        } else {
            label("。仅供历史参考，本次改动尚未核实。\n\n", ". Historical only. Current changes unverified.\n\n")
        });
    } else {
        md.push_str(label(
            "- 暂无可核对的应用内测试记录。\n\n",
            "- No in-app test record available.\n\n",
        ));
    }
    let note_source = format!(
        "{} `{note_path}`\n\n",
        label("项目维护记录，见", "Project-maintained notes from")
    );
    truncated |= append_note(
        &mut md,
        &note,
        label("## 验证基线", "## Verification Baseline"),
        &note_source,
        1300,
    );

    md.push_str(label(
        "## 2. 已完成功能里程碑\n\n",
        "## 2. Completed Milestones\n\n",
    ));
    let evidence_paths = changed.difference(&sensitive_renames).cloned().collect();
    let (evidence_commit, evidence) = change_evidence(
        root,
        &evidence_paths,
        &untracked,
        head_commit.as_deref(),
        dirty,
    );
    if !evidence.is_empty() {
        if let Some(rev) = evidence_commit {
            md.push_str(&format!(
                "### {} `{rev}`\n",
                label(
                    "最新非合并提交的改动证据",
                    "Change Evidence From the Latest Non-Merge Commit"
                )
            ));
        } else {
            md.push_str(label(
                "### 当前在做的改动（未提交）\n",
                "### Work in Progress (Uncommitted)\n",
            ));
        }
        md.push_str(label("- 以下为变更节选。`+行号` 是新版本位置，`-行号` 是旧版本位置。\n",
            "- Selected changes. `+line` refers to the new version and `-line` to the previous version.\n"));
        md.push_str(&evidence);
        md.push('\n');
    }
    truncated |= append_note(
        &mut md,
        &note,
        label("## 已完成功能里程碑", "## Completed Milestones"),
        &note_source,
        2600,
    );
    if note_section(
        &note,
        label("## 已完成功能里程碑", "## Completed Milestones"),
    )
    .is_empty()
        && let Some(readme) = read_small(root, "README.md")
        && !readme.contains("PRIVATE KEY-----")
    {
        append_excerpt(
            &mut md,
            &readme,
            label(
                "### 项目说明（README.md）\n",
                "### Project Context (README.md)\n",
            ),
            5,
        );
    }
    if head_commit.is_some()
        && let Ok(log) = local_git_safe(
            root,
            &[
                "log",
                "--no-patch",
                "--no-merges",
                "--no-show-signature",
                "--no-notes",
                "--format=%h%x09%s",
                "-n",
                "18",
                "HEAD",
                "--",
            ],
        )
    {
        md.push_str(label(
            "### 最近有说明的提交\n",
            "### Recent Descriptive Commits\n",
        ));
        for (id, subject) in String::from_utf8_lossy(&log)
            .lines()
            .filter_map(|line| line.split_once('\t'))
            .filter(|(_, subject)| {
                !matches!(
                    subject.trim().to_ascii_lowercase().as_str(),
                    "" | "fix" | "fixes" | "update" | "wip"
                )
            })
            .take(6)
        {
            md.push_str(&format!("- `{id}` {}\n", clean_line(subject, 180)));
        }
        md.push('\n');
    } else if note_section(
        &note,
        label("## 已完成功能里程碑", "## Completed Milestones"),
    )
    .is_empty()
    {
        md.push_str(label(
            "- 暂无里程碑资料或可用提交记录。\n\n",
            "- No milestone notes or commit history available.\n\n",
        ));
    }

    md.push_str(label(
        "## 3. 不可破坏的项目红线\n\n",
        "## 3. Project Rules to Preserve\n\n",
    ));
    let rules = label("## 不可破坏的项目红线", "## Project Rules to Preserve");
    truncated |= append_note(&mut md, &note, rules, &note_source, 1900);
    if in_workspace(root, &root.join("AGENTS.md")).is_some_and(|path| path.is_file()) {
        md.push_str(label("- 操作前先读仓库根目录的 `AGENTS.md` 与目标目录下适用的项目指令。\n\n",
            "- Read the root `AGENTS.md` and any applicable instructions under the target directory before making changes.\n\n"));
        if note_section(&note, rules).is_empty()
            && let Some(agents) = read_small(root, "AGENTS.md")
            && !agents.contains("PRIVATE KEY-----")
        {
            append_excerpt(
                &mut md,
                &agents,
                label(
                    "### 项目指令节选（AGENTS.md）\n",
                    "### Project Instructions (AGENTS.md excerpt)\n",
                ),
                8,
            );
        }
    } else if note_section(&note, rules).is_empty() {
        md.push_str(label("- 暂无项目红线资料。接手前核对项目文档与目录级约定。\n\n",
            "- No project rule notes available. Check project documentation and directory-level conventions before making changes.\n\n"));
    }

    md.push_str(label(
        "## 4. 下一步可选方向\n\n",
        "## 4. Suggested Next Steps\n\n",
    ));
    if dirty {
        md.push_str(label("- 先核对现有未提交改动，接续相关工作并验证受影响的流程。\n\n",
            "- Review the uncommitted changes first, then continue the relevant work and verify the affected flows.\n\n"));
        for path in changed
            .iter()
            .filter(|path| {
                let name = path.rsplit('/').next().unwrap_or(path);
                name.starts_with("test_") || name.ends_with("_test.py") || name.contains(".test.")
            })
            .take(3)
        {
            md.push_str(&format!(
                "- {} `{}`\n",
                label(
                    "优先检查和验证改动中的测试脚本",
                    "Review and verify the changed test file"
                ),
                clean_line(path, 180)
            ));
        }
        md.push('\n');
    }
    let next = label("## 下一步可选方向", "## Suggested Next Steps");
    truncated |= append_note(&mut md, &note, next, &note_source, 1500);
    if note_section(&note, next).is_empty() && !dirty {
        md.push_str(label("- 根据当前仓库基线和任务目标确定下一项，并补齐所需验证。\n",
            "- Confirm the next task against the repository baseline and run its required checks.\n"));
    }

    let markdown =
        redact_secrets(&md).replace(|ch: char| ch.is_control() && !matches!(ch, '\n' | '\t'), "");
    json!({
        "kind": "workspace",
        "approxTokens": (markdown.chars().count() / 3).max(1),
        "markdown": markdown,
        "truncated": truncated,
        "changedFileCount": changed.len(),
    })
}

fn append_excerpt(md: &mut String, source: &str, heading: &str, limit: usize) {
    let excerpt = source
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with(['#', '`', '<']))
        .take(limit)
        .map(|line| format!("> {}\n", clean_line(line, 220)))
        .collect::<String>();
    if !excerpt.is_empty() {
        md.push_str(heading);
        md.push_str(&excerpt);
        md.push('\n');
    }
}

/// Only insert the model's analysis, keeping the captured facts and project rules intact.
pub fn apply_workspace_analysis(packet: &mut Value, raw: &str, locale: &str) -> bool {
    let raw = raw.trim();
    let raw = raw
        .strip_prefix("```json")
        .and_then(|text| text.strip_suffix("```"))
        .unwrap_or(raw);
    let Ok(summary) = serde_json::from_str::<Value>(raw) else {
        return false;
    };
    let render = |key: &str| {
        summary[key]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .take(5)
            .map(|line| format!("- {}\n", clean_line(&redact_secrets(line), 400)))
            .collect::<String>()
    };
    let changes = render("summary");
    let next = render("next_steps");
    if changes.is_empty() || next.is_empty() {
        return false;
    }
    let zh = locale.to_ascii_lowercase().starts_with("zh");
    let Some(md) = packet["markdown"].as_str() else {
        return false;
    };
    let changes_title = if zh {
        "### AI 接手摘要"
    } else {
        "### AI Handoff Summary"
    };
    let next_title = if zh {
        "### AI 建议的接手步骤"
    } else {
        "### AI-Suggested Handoff Steps"
    };
    let (milestones, next_section) = if zh {
        ("## 2. 已完成功能里程碑", "## 4. 下一步可选方向")
    } else {
        ("## 2. Completed Milestones", "## 4. Suggested Next Steps")
    };
    let md = md
        .replacen(
            milestones,
            &format!("{milestones}\n\n{changes_title}\n{changes}"),
            1,
        )
        .replacen(
            next_section,
            &format!("{next_section}\n\n{next_title}\n{next}"),
            1,
        );
    packet["approxTokens"] = json!((md.chars().count() / 3).max(1));
    packet["markdown"] = json!(md);
    true
}

#[cfg(test)]
mod tests {
    #[test]
    fn test_scope_omits_report_and_sensitive_targets() {
        let mut argv: Vec<String> = "-m pytest -p no:cacheprovider -q tests/a.py -k login --junitxml=/private/report"
            .split_whitespace().map(String::from).collect();
        assert_eq!(super::pytest_target(&argv).as_deref(), Some("pytest tests/a.py -k login"));
        argv[5] = ".env.local".into();
        assert!(super::pytest_target(&argv).is_none());
        assert!(super::pytest_target(&[]).is_none());
    }

    use super::*;
    use crate::git_ops::run_git;

    fn fixture() -> PathBuf {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!(
            "ae-workspace-handoff-{}-{nonce}",
            std::process::id()
        ));
        fs::create_dir_all(root.join("docs")).unwrap();
        root
    }

    #[test]
    fn evidence_requires_matching_branch_and_disk_inputs() {
        let root = fixture();
        fs::write(root.join("test_login.py"), "pass\n").unwrap();
        run_git(&root, &["init", "-b", "main"], None).unwrap();
        run_git(&root, &["add", "--", "test_login.py"], None).unwrap();
        run_git(&root, &[
            "-c", "user.name=Test", "-c", "user.email=test@example.invalid",
            "-c", "commit.gpgsign=false", "commit", "-m", "initial",
        ], None).unwrap();
        let mut evidence = WorkspaceTestBaseline {
            target: Some("pytest test_login.py".into()),
            revision: crate::runner::service::test_revision(&root),
            manifest: Some(crate::runner::manifest::compute_input_manifest(&root).unwrap().manifest_hash),
            freshness: "unchecked",
            completed_at_ms: 1,
            run: RunStatus::Succeeded,
            test: TestStatus::Passed,
            source: ResultSource::ControlledReport,
            counts: Some((1, 1, 0, 0, 0)),
        };
        evidence.recheck(&root);
        assert_eq!(evidence.freshness, "matched");
        run_git(&root, &["switch", "-c", "other"], None).unwrap();
        evidence.recheck(&root);
        assert_eq!(evidence.freshness, "revisionChanged");
        run_git(&root, &["switch", "main"], None).unwrap();
        evidence.recheck(&root);
        assert_eq!(evidence.freshness, "matched");
        // A staged snapshot can differ from the exact on-disk bytes pytest saw.
        fs::write(root.join("test_login.py"), "assert False\n").unwrap();
        run_git(&root, &["add", "--", "test_login.py"], None).unwrap();
        fs::write(root.join("test_login.py"), "pass\n").unwrap();
        evidence.recheck(&root);
        assert_eq!(evidence.freshness, "matched");
        let staged = build_workspace_handoff(&root, "en", Some(&evidence));
        assert!(staged["markdown"].as_str().unwrap().contains("not the staged snapshot"));
        run_git(&root, &["add", "--", "test_login.py"], None).unwrap();
        run_git(&root, &[
            "-c", "user.name=Test", "-c", "user.email=test@example.invalid",
            "-c", "commit.gpgsign=false", "commit", "--allow-empty", "-m", "advance HEAD",
        ], None).unwrap();
        evidence.recheck(&root);
        assert_eq!(evidence.freshness, "revisionChanged");
        evidence.revision = crate::runner::service::test_revision(&root);
        fs::write(root.join("test_login.py"), "assert False\n").unwrap();
        evidence.recheck(&root);
        assert_eq!(evidence.freshness, "filesChanged");
        let packet = build_workspace_handoff(&root, "en", Some(&evidence));
        let markdown = packet["markdown"].as_str().unwrap();
        assert!(markdown.contains("pytest test_login.py"));
        assert!(markdown.contains("Historical only"));
        assert!(markdown.contains("disk inputs changed"));
        evidence.recheck(&root.join("missing"));
        assert_eq!(evidence.freshness, "unverified");
    }

    #[test]
    fn workspace_packet_combines_git_facts_with_attributed_notes() {
        let root = fixture();
        fs::create_dir_all(root.join("src-tauri")).unwrap();
        fs::write(
            root.join("src-tauri/tauri.conf.json"),
            r#"{"productName":"Test App","identifier":"dev.test.app"}"#,
        )
        .unwrap();
        fs::write(
            root.join("src-tauri/Cargo.toml"),
            "[package]\nname = \"test-desktop\"\n[[bin]]\nname = \"TestApp\"\n",
        )
        .unwrap();
        fs::write(root.join("app.py"), "pass\n").unwrap();
        run_git(&root, &["init", "-b", "main"], None).unwrap();
        run_git(&root, &["add", "--", "app.py"], None).unwrap();
        run_git(
            &root,
            &[
                "-c",
                "user.name=Test",
                "-c",
                "user.email=test@example.invalid",
                "-c",
                "commit.gpgsign=false",
                "commit",
                "-m",
                "Add workspace entry point",
            ],
            None,
        )
        .unwrap();
        for args in [
            &["update-ref", "refs/remotes/origin/main", "HEAD"][..],
            &[
                "config",
                "remote.origin.fetch",
                "+refs/heads/*:refs/remotes/origin/*",
            ],
            &["config", "branch.main.remote", "origin"],
            &["config", "branch.main.merge", "refs/heads/main"],
        ] {
            run_git(&root, args, None).unwrap();
        }
        fs::write(root.join("app.py"), "print('next')\n").unwrap();
        let secret = "sk-this-is-a-fake-credential-12345";
        fs::write(root.join(".env.local"), "PRIVATE_ONLY_DO_NOT_EXPORT=12345").unwrap();
        fs::write(root.join("docs/handoff.md"), format!(
            "## 验证基线\r\n历史检查已通过\r\n## 已完成功能里程碑\r\n基础索引\r\n## 不可破坏的项目红线\r\n静态工具表 {secret}\r\n## 下一步可选方向\r\n验收终端\r\n"
        )).unwrap();

        let packet = build_workspace_handoff(&root, "zh-CN", None);
        let md = packet["markdown"].as_str().unwrap();
        for expected in [
            "# Test App 跨 Agent 交接包",
            "## 1. 仓库基线与当前状态",
            "## 2. 已完成功能里程碑",
            "## 3. 不可破坏的项目红线",
            "## 4. 下一步可选方向",
            "历史检查已通过",
            "基础索引",
            "静态工具表 [REDACTED]",
            "验收终端",
            "暂无可核对的应用内测试记录",
            "Add workspace entry point",
            "`origin/main` (+0 / -0)",
            "`app.py`",
            "`test-desktop`",
            "`TestApp`",
        ] {
            assert!(md.contains(expected), "missing {expected} in {md}");
        }
        assert!(!md.contains(secret));
        assert!(!md.contains(".env.local"));
        assert!(!md.contains("PRIVATE_ONLY_DO_NOT_EXPORT"));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn workspace_packet_keeps_four_sections_without_notes_or_git() {
        let root = fixture();
        fs::write(root.join("AGENTS.md"), "Use the project rules.\n").unwrap();
        let packet = build_workspace_handoff(&root, "en", None);
        let md = packet["markdown"].as_str().unwrap();
        assert_eq!(packet["kind"], "workspace");
        assert_eq!(md.lines().filter(|line| line.starts_with("## ")).count(), 4);
        assert!(md.contains("Git status unavailable."));
        assert!(md.contains("`AGENTS.md`"));
        assert!(md.contains("> Use the project rules."));
        assert!(md.contains("No in-app test record available."));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn handoff_exposes_change_anchors_and_adds_ai_analysis_without_replacing_facts() {
        let root = fixture();
        run_git(&root, &["init", "-b", "main"], None).unwrap();
        fs::create_dir(root.join("migrations")).unwrap();
        fs::create_dir(root.join("scripts")).unwrap();
        fs::write(
            root.join("migrations/admin_permissions.sql"),
            "CREATE TABLE permissions (id integer);\nGRANT SELECT ON permissions TO admin;\n",
        )
        .unwrap();
        fs::write(
            root.join("scripts/test_admin_permissions.py"),
            "def test_admin_has_select():\n    assert can_select('admin')\n",
        )
        .unwrap();
        fs::write(
            root.join(".env.local"),
            "PRIVATE_ONLY=sample-should-stay-out",
        )
        .unwrap();
        run_git(
            &root,
            &["add", "--", "migrations/admin_permissions.sql"],
            None,
        )
        .unwrap();
        let mut packet = build_workspace_handoff(&root, "zh", None);
        let md = packet["markdown"].as_str().unwrap();
        for expected in [
            "当前在做的改动（未提交）",
            "+2  `GRANT SELECT ON permissions TO admin;`",
            "def test_admin_has_select()",
            "优先检查和验证改动中的测试脚本",
        ] {
            assert!(md.contains(expected), "{md}");
        }
        assert!(!md.contains(".env.local"));
        assert!(!md.contains("sample-should-stay-out"));
        let response = r#"{"summary":["SQL grants SELECT to admin; the Python test checks it."],
            "next_steps":["Verify migrations/admin_permissions.sql before exercising the permission tests."]}"#;
        assert!(apply_workspace_analysis(&mut packet, response, "zh"));
        let md = packet["markdown"].as_str().unwrap();
        assert_eq!(md.lines().filter(|line| line.starts_with("## ")).count(), 4);
        assert!(md.contains("当前在做的改动"));
        assert!(md.contains("AI 接手摘要"));
        assert!(md.contains("AI 建议的接手步骤"));
        assert!(md.contains("尚无提交"));
        assert!(!apply_workspace_analysis(&mut packet, "not JSON", "zh"));
        fs::remove_dir_all(root).unwrap();
    }
}
