//! Cross-CLI Handoff Packet (`DEV-29-04`) and KV-Cache-Safe Prefix Rewind/Fork (`DEV-29-06`).

use super::{SessionTurn, extract_paths_from_str, preview_cli_session, redact_secrets};
use crate::git_diff::collect_workspace_git_diff;
use crate::git_ops::{get_git_status_summary, local_git_safe};
use crate::graph::impact::get_impact_radius_json;
use crate::search::has_sensitive_segment;
use crate::storage::StorageDb;
use ae_domain::sha256::sha256_prefixed;
use regex::Regex;
use serde_json::{Value, json};
use std::collections::HashSet;
use std::fs;
use std::path::Path;
use std::sync::OnceLock;
use std::time::{SystemTime, UNIX_EPOCH};

const MAX_HANDOFF_CHARS: usize = 6000;
const MAX_DIFF_SNIPPET_CHARS: usize = 1400;

struct RecentCommit {
    hash: String,
    subject: String,
    files: Vec<String>,
}

fn is_non_code_doc_or_asset(rel: &str) -> bool {
    let lower = rel.to_ascii_lowercase();
    lower.ends_with(".md")
        || lower.ends_with(".png")
        || lower.ends_with(".jpg")
        || lower.ends_with(".jpeg")
        || lower.ends_with(".gif")
        || lower.ends_with(".webp")
        || lower.ends_with(".svg")
        || lower.ends_with(".pdf")
}

fn is_trivial_turn(prompt: &str) -> bool {
    let trimmed = prompt
        .trim()
        .trim_end_matches(['。', '！', '!', '~', '.', '，', ',', '？', '?']);
    if trimmed.is_empty() {
        return true;
    }
    let lower = trimmed.to_ascii_lowercase();
    matches!(
        lower.as_str(),
        "重编"
            | "重新编译"
            | "已关闭"
            | "关闭了"
            | "关掉了"
            | "好的"
            | "好"
            | "ok"
            | "可以"
            | "可以了"
            | "可以的"
            | "没问题"
            | "没问题了"
            | "推送"
            | "推送到远端"
            | "推到远端"
            | "提交并推送"
            | "改"
            | "修"
            | "继续"
            | "明白"
            | "明白了"
            | "算了"
    )
}

fn finish_packet(md: String, is_zh: bool) -> String {
    if md.chars().count() > MAX_HANDOFF_CHARS {
        let note = if is_zh { "\n…仓库详情或 Diff 已按字符上限截断。" }
            else { "\n…Repository details or diff clipped to the character limit." };
        let head: String = md.chars().take(MAX_HANDOFF_CHARS - note.chars().count()).collect();
        format!("{head}{note}")
    } else {
        md
    }
}

fn diff_omitted_note(is_zh: bool) -> &'static str {
    if is_zh { "\nDiff 超出剩余字符上限，未附代码片段。\n" }
    else { "\nDiff omitted because it exceeds the remaining character budget.\n" }
}

fn clip_str(s: &str, max_chars: usize) -> String {
    let mut chars = s.chars();
    let head: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() {
        format!("{head}…")
    } else {
        head
    }
}

fn compact_one_line(s: &str, max_chars: usize) -> String {
    let red = redact_secrets(s);
    let collapsed = red.split_whitespace().collect::<Vec<_>>().join(" ");
    clip_str(&collapsed, max_chars)
}

fn compact_reply_summary(reply: &str, max_chars: usize) -> String {
    static RE_MD_LINK: OnceLock<Regex> = OnceLock::new();
    let re_link = RE_MD_LINK.get_or_init(|| Regex::new(r"\[([^\]]+)\]\(file:///[^)]+\)").unwrap());
    let redacted = redact_secrets(reply);
    let cleaned = re_link.replace_all(&redacted, "$1");
    let mut parts: Vec<String> = Vec::new();
    let mut in_fence = false;
    for raw_line in cleaned.lines() {
        let line = raw_line.trim();
        if line.starts_with("```") {
            in_fence = !in_fence;
            continue;
        }
        if in_fence || line.is_empty() || line == "---" {
            continue;
        }
        if line.starts_with('|') && line.ends_with('|') {
            continue;
        }
        let stripped = line
            .trim_start_matches('#')
            .trim_start_matches(['-', '*', ' '])
            .replace("**", "");
        let norm = stripped.split_whitespace().collect::<Vec<_>>().join(" ");
        if !norm.is_empty() {
            parts.push(norm);
        }
    }
    super::message_excerpt(&parts.join("\n"), max_chars).replace('\n', "；")
}

fn normalize_repo_path(raw: &str, ws_name: &str) -> String {
    let mut p = raw.trim().replace('\\', "/");
    while let Some(rest) = p.strip_prefix("./") {
        p = rest.to_string();
    }
    let prefix = format!("{}/", ws_name.to_ascii_lowercase());
    if p.to_ascii_lowercase().starts_with(&prefix) && p.len() > prefix.len() {
        p = p[prefix.len()..].to_string();
    }
    p
}

fn collect_recent_git_commits(workspace_root: &Path) -> (usize, Vec<RecentCommit>) {
    let ahead = local_git_safe(
        workspace_root,
        &["rev-list", "--left-right", "--count", "HEAD...@{upstream}"],
    )
    .ok()
    .and_then(|out| {
        String::from_utf8_lossy(&out)
            .split_whitespace()
            .next()
            .and_then(|s| s.parse::<usize>().ok())
    })
    .unwrap_or(0);

    let mut commits = Vec::new();
    let Ok(out) = local_git_safe(
        workspace_root,
        &["log", "-n", "5", "--name-only", "--pretty=format:@@@%h%x09%s"],
    ) else {
        return (ahead, commits);
    };
    let stdout = String::from_utf8_lossy(&out);
    for raw_line in stdout.lines() {
        let line = raw_line.trim();
        if line.is_empty() {
            continue;
        }
        if let Some(meta) = line.strip_prefix("@@@") {
            let (hash, subject) = meta.split_once('\t').unwrap_or((meta, ""));
            commits.push(RecentCommit {
                hash: hash.trim().to_string(),
                subject: compact_one_line(subject, 110),
                files: Vec::new(),
            });
        } else if let Some(last) = commits.last_mut()
            && !has_sensitive_segment(line)
        {
            last.files.push(line.replace('\\', "/"));
        }
    }
    (ahead, commits)
}

fn pick_handoff_turns(turns: &[SessionTurn]) -> Vec<&SessionTurn> {
    let mut picked: Vec<&SessionTurn> = Vec::new();
    for turn in turns.iter().rev() {
        if !is_trivial_turn(&turn.prompt) {
            picked.push(turn);
            if picked.len() >= 6 {
                break;
            }
        }
    }
    if picked.is_empty() {
        picked = turns.iter().rev().take(3).collect();
    }
    picked.reverse();
    if let Some(goal) = turns.iter().find(|t| !is_trivial_turn(&t.prompt))
        && picked.first().is_some_and(|t| t.turn_index != goal.turn_index)
    {
        picked.insert(0, goal);
    }
    picked
}

fn collect_recent_files(
    ws_name: &str,
    changed_files: &[String],
    commits: &[RecentCommit],
    turns: &[SessionTurn],
    preview_touched: &[String],
) -> Vec<String> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    let mut push_path = |raw: &str| {
        if out.len() >= 12 {
            return;
        }
        let norm = normalize_repo_path(raw, ws_name);
        if norm.is_empty() || has_sensitive_segment(&norm) {
            return;
        }
        if seen.insert(norm.to_ascii_lowercase()) {
            out.push(norm);
        }
    };

    for f in changed_files {
        push_path(f);
    }
    for c in commits.iter().take(3) {
        for f in &c.files {
            push_path(f);
        }
    }
    let mut turn_paths = Vec::new();
    for t in turns.iter().rev().take(12) {
        extract_paths_from_str(&t.prompt, &mut turn_paths);
        if let Some(r) = t.assistant_reply.as_deref() {
            extract_paths_from_str(r, &mut turn_paths);
        }
    }
    for f in turn_paths.iter().rev() {
        push_path(f);
    }
    for f in preview_touched {
        push_path(f);
    }
    out
}

pub fn build_handoff_packet(
    db: Option<&StorageDb>,
    workspace_id: &str,
    workspace_root: &Path,
    provider: Option<&str>,
    session_path: Option<&Path>,
    up_to_turn: Option<usize>,
    locale: &str,
) -> Result<Value, &'static str> {
    let is_zh = locale.to_ascii_lowercase().starts_with("zh");
    let ws_name = workspace_root
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or(workspace_id);

    // Collect live Git state first (used for provenance, file ordering, and budgeted diff appendix).
    let mut changed_files: Vec<String> = Vec::new();
    let (ahead_count, recent_commits) = collect_recent_git_commits(workspace_root);
    let git_status = get_git_status_summary(workspace_root)
        .ok()
        .filter(|s| s.is_git_repo);
    if let Some(st) = git_status.as_ref() {
        let mut seen = std::collections::BTreeSet::new();
        for f in st.staged.iter().chain(st.unstaged.iter()) {
            if !has_sensitive_segment(&f.relative_path) && seen.insert(f.relative_path.clone()) {
                changed_files.push(f.relative_path.clone());
            }
        }
    }

    // Collect session preview (if a specific session was selected).
    let mut session_turns_slice: Vec<SessionTurn> = Vec::new();
    let mut preview_touched: Vec<String> = Vec::new();
    let mut session_section = String::new();
    let mut session_clipped = false;
    let mut session_prov_label: Option<String> = None;
    let mut is_historical_cutoff = false;
    if session_path.is_some() && provider.is_none() {
        return Err(if is_zh { "缺少会话来源，请重新选择。" } else { "Missing session provider. Select the session again." });
    }
    if let (Some(prov), Some(spath)) = (provider, session_path) {
        let prev = preview_cli_session(prov, spath);
        if prev.summary.status != "ok" || prev.turns.is_empty() {
            return Err(if is_zh { "会话不可用，请刷新后重试。" } else { "Session unavailable. Refresh and retry." });
        }
        {
            let end_pos = match up_to_turn {
                Some(tnum) => prev
                    .turns
                    .iter()
                    .position(|t| t.turn_index == tnum)
                    .map(|p| p + 1)
                    .ok_or(if is_zh { "所选轮次不在会话预览中，请刷新后重新选择。" } else { "Turn unavailable. Refresh and select a turn again." })?,
                None => prev.turns.len(),
            };
            is_historical_cutoff = end_pos < prev.turns.len();
            let limit_turn = prev.turns[end_pos - 1].turn_index;
            let picked = pick_handoff_turns(&prev.turns[..end_pos]);
            let reply_turn_ids: HashSet<usize> = picked
                .iter()
                .rev()
                .filter(|t| t.assistant_reply.as_deref().is_some_and(|r| !r.trim().is_empty()))
                .take(3)
                .map(|t| t.turn_index)
                .collect();

            session_prov_label = Some(if is_zh {
                format!("{} · 截至第 {} 轮", prev.summary.provider, limit_turn)
            } else {
                format!("{} · up to turn {}", prev.summary.provider, limit_turn)
            });
            if is_zh {
                session_section.push_str(&format!(
                    "## 1. 本会话近期任务与进展（{} · 截至第 {} 轮）\n",
                    prev.summary.provider, limit_turn
                ));
            } else {
                session_section.push_str(&format!(
                    "## 1. Session Tasks & Progress ({} · up to turn {})\n",
                    prev.summary.provider, limit_turn
                ));
            }
            session_clipped = limit_turn > picked.len() || picked.iter().any(|turn| {
                turn.prompt.chars().count() > 180 || turn.assistant_reply.as_ref().is_some_and(|reply|
                    !reply_turn_ids.contains(&turn.turn_index) || reply.chars().count() > 260)
            });
            if prev.turns[0].turn_index > 1 {
                session_section.push_str(if is_zh { "早期轮次不在预览中，原始目标可能缺失。\n" }
                    else { "Early turns unavailable. Original goal may be missing.\n" });
            }
            for turn in &picked {
                session_section.push_str(&format!(
                    "- **#{}** {}\n",
                    turn.turn_index,
                    super::message_excerpt(&turn.prompt.split_whitespace().collect::<Vec<_>>().join(" "), 180)
                ));
                if reply_turn_ids.contains(&turn.turn_index)
                    && let Some(reply) = turn.assistant_reply.as_deref()
                {
                    let summary = compact_reply_summary(reply, 260);
                    if !summary.is_empty() {
                        let prefix = if is_zh { "  - 进展：" } else { "  - Result: " };
                        session_section.push_str(&format!("{prefix}{summary}\n"));
                    }
                }
            }
            if session_clipped {
                session_section.push_str(if is_zh { "会话已精简，部分轮次或消息内容已省略。\n" }
                    else { "Session condensed. Some turns or message content omitted.\n" });
            }
            session_section.push('\n');
            session_turns_slice = prev.turns[..end_pos].to_vec();
            if !is_historical_cutoff { preview_touched = prev.touched_files; }
        }
    }

    let title = clip_str(ws_name, 160);
    // Priority 1 (always preserved before diff): Header, Provenance, Session Context, and Handoff Instruction.
    let mut md = String::new();
    if is_zh {
        md.push_str(&format!("# 跨 CLI 交接包 — {title}\n\n"));
        if let Some(lbl) = &session_prov_label {
            let branch_note = git_status
                .as_ref()
                .map(|s| format!("分支 `{}` 的当前实时工作区", clip_str(&s.branch, 160)))
                .unwrap_or_else(|| "当前实时工作区".to_string());
            md.push_str(&format!("> 来源会话：{lbl}；代码状态取自{branch_note}"));
            if is_historical_cutoff {
                md.push_str("（注意：对话已按历史轮次截断，下方 Git 改动仍反映当前磁盘状态，且可能包含其他任务改动）");
            } else {
                md.push_str("（注意：工作区未提交改动与近期提交可能包含其他任务修改，请结合会话上下文核对归属）");
            }
            md.push_str("。\n\n");
        }
    } else {
        md.push_str(&format!("# Cross-CLI Handoff Packet — {title}\n\n"));
        if let Some(lbl) = &session_prov_label {
            let branch_note = git_status
                .as_ref()
                .map(|s| format!("live workspace on branch `{}`", clip_str(&s.branch, 160)))
                .unwrap_or_else(|| "live workspace".to_string());
            md.push_str(&format!("> Source session: {lbl}; code snapshot from {branch_note}"));
            if is_historical_cutoff {
                md.push_str(" (note: conversation is truncated at an earlier turn while Git status reflects current disk state)");
            } else {
                md.push_str(" (note: uncommitted files and recent commits may include unrelated edits)");
            }
            md.push_str(".\n\n");
        }
    }

    md.push_str(&session_section);
    md.push_str(if is_zh { "未列出的目标、决策、失败或下一步均待核实，请勿推断已完成。\n\n" }
        else { "Confirm any missing goals, decisions, failures or next steps before assuming completion.\n\n" });

    if is_zh {
        md.push_str("## 2. 接力指令\n请基于以上会话目标、已验证/失败结论以及下方实时代码状态直接继续推进，不要重复已完成步骤；若发现未提交改动与本任务无关请勿误改。\n\n");
    } else {
        md.push_str("## 2. Handoff Instruction\nContinue directly from the session goal, prior findings/failures, and live repository state below without repeating completed steps; verify ownership before touching unrelated uncommitted files.\n\n");
    }

    // Priority 2: Compact repository summary, active files, and semantic impact radius.
    let mut diff_report_cache = None;
    let mut omitted_items = 0usize;
    if let Some(st) = git_status.as_ref() {
        let ahead_tag = if ahead_count > 0 {
            if is_zh {
                format!(" · 领先远端 {ahead_count} 个提交")
            } else {
                format!(" · {ahead_count} ahead of upstream")
            }
        } else {
            String::new()
        };
        if is_zh {
            md.push_str(&format!("## 3. 仓库状态与近期提交（分支 `{}`{}）\n", st.branch, ahead_tag));
        } else {
            md.push_str(&format!("## 3. Repo Status & Recent Commits (branch `{}`{})\n", st.branch, ahead_tag));
        }
        if !recent_commits.is_empty() {
            for (idx, c) in recent_commits.iter().enumerate() {
                let unpushed = if idx < ahead_count {
                    if is_zh { " [未推送]" } else { " [unpushed]" }
                } else {
                    ""
                };
                let files_hint = if c.files.is_empty() {
                    String::new()
                } else {
                    let list = c.files.iter().take(4).map(|f| format!("`{f}`")).collect::<Vec<_>>().join(", ");
                    let more = if c.files.len() > 4 { format!(" (+{})", c.files.len() - 4) } else { String::new() };
                    format!(" — {list}{more}")
                };
                md.push_str(&format!("- `{}`{} {}{}\n", c.hash, unpushed, c.subject, files_hint));
            }
        }
        if let Ok(rep) = collect_workspace_git_diff(workspace_id, workspace_root) {
            let mut code_files = Vec::new();
            let mut doc_count = 0usize;
            for df in rep.files.iter().filter(|f| !has_sensitive_segment(&f.relative_path)) {
                if df.status == "A" && is_non_code_doc_or_asset(&df.relative_path) {
                    doc_count += 1;
                } else {
                    code_files.push(df);
                }
            }
            if !code_files.is_empty() {
                md.push_str(if is_zh { "\n### 未提交改动\n" } else { "\n### Uncommitted Changes\n" });
                for df in code_files.iter().take(12) {
                    md.push_str(&format!("- `[{}]` `{}` (+{}/-{})\n", df.status, df.relative_path, df.added_lines, df.removed_lines));
                }
                if code_files.len() > 12 {
                    let extra = code_files.len() - 12;
                    omitted_items += extra;
                    if is_zh {
                        md.push_str(&format!("- （另有 {extra} 个未提交文件已省略）\n"));
                    } else {
                        md.push_str(&format!("- ({extra} more uncommitted files omitted)\n"));
                    }
                }
            } else if doc_count == 0 {
                md.push_str(if is_zh {
                    if recent_commits.is_empty() {
                        "- 工作区干净（无未提交改动）\n"
                    } else {
                        "- 未提交改动：无（最新改动已包含在上方提交中）\n"
                    }
                } else if recent_commits.is_empty() {
                    "- Working tree is clean\n"
                } else {
                    "- Uncommitted changes: none (latest edits are in the commits above)\n"
                });
            }
            if doc_count > 0 {
                if is_zh {
                    md.push_str(&format!("- （另有 {doc_count} 个未跟踪文档/图片已折叠）\n"));
                } else {
                    md.push_str(&format!("- ({doc_count} untracked docs/images omitted)\n"));
                }
            }
            diff_report_cache = Some(rep);
        }
        md.push('\n');
    }

    let recent_files = collect_recent_files(
        ws_name,
        &changed_files,
        &recent_commits,
        &session_turns_slice,
        &preview_touched,
    );
    if !recent_files.is_empty() {
        let heading = if is_zh { "## 4. 最近活跃文件\n" } else { "## 4. Recently Active Files\n" };
        md.push_str(heading);
        let line = recent_files.iter().map(|f| format!("`{f}`")).collect::<Vec<_>>().join(", ");
        md.push_str(&format!("{line}\n\n"));
    }

    if let Some(storage) = db
        && !changed_files.is_empty()
        && let Ok(imp) = get_impact_radius_json(storage, workspace_id, workspace_root, &changed_files, &[])
    {
        let syms = imp["impactedSymbols"].as_array().map(Vec::len).unwrap_or(0);
        let eps = imp["impactedEndpoints"].as_array().map(Vec::len).unwrap_or(0);
        let tests = imp["recommendedTests"].as_array().map(Vec::len).unwrap_or(0);
        if syms > 0 || eps > 0 || tests > 0 {
            md.push_str(if is_zh { "## 5. 语义图影响半径\n" } else { "## 5. Semantic Impact Radius\n" });
            if is_zh {
                md.push_str(&format!("- 受波及符号：{syms} · 受影响接口：{eps} · 关联测试：{tests}\n"));
            } else {
                md.push_str(&format!("- Impacted symbols: {syms} · Endpoints: {eps} · Recommended tests: {tests}\n"));
            }
            if let Some(ep_arr) = imp["impactedEndpoints"].as_array() {
                for ep in ep_arr.iter().take(6) {
                    if let (Some(m), Some(p)) = (ep["httpMethod"].as_str(), ep["rawPath"].as_str()) {
                        md.push_str(&format!("  - API `{m} {p}`\n"));
                    }
                }
            }
            if let Some(t_arr) = imp["recommendedTests"].as_array() {
                for t in t_arr.iter().take(6) {
                    if let Some(tp) = t.as_str() {
                        md.push_str(&format!("  - Test `{tp}`\n"));
                    }
                }
            }
            md.push('\n');
        }
    }

    // Priority 3: Spend remaining character budget on key modified diff snippets so goals/instructions are never truncated.
    let mut diff_truncated = false;
    if let Some(rep) = diff_report_cache.as_ref() {
        let used_chars = md.chars().count();
        let diff_budget = MAX_HANDOFF_CHARS
            .saturating_sub(used_chars + 160)
            .min(MAX_DIFF_SNIPPET_CHARS);
        let modified: Vec<_> = rep
            .files
            .iter()
            .filter(|f| f.status == "M" && !has_sensitive_segment(&f.relative_path))
            .collect();
        if !modified.is_empty() && diff_budget >= 120 {
            let mut snippet = String::new();
            let mut included_files = 0usize;
            for df in &modified {
                let header = format!("--- {}\n", df.relative_path);
                if snippet.chars().count() + header.chars().count() >= diff_budget {
                    diff_truncated = true;
                    break;
                }
                snippet.push_str(&header);
                included_files += 1;
                for h in &df.hunks {
                    for l in &h.lines {
                        if l.kind == "context" {
                            continue;
                        }
                        let ch = if l.kind == "add" { '+' } else { '-' };
                        let line_s = format!("{ch}{}\n", redact_secrets(&l.text));
                        if snippet.chars().count() + line_s.chars().count() > diff_budget {
                            diff_truncated = true;
                            break;
                        }
                        snippet.push_str(&line_s);
                    }
                    if diff_truncated {
                        break;
                    }
                }
                if diff_truncated {
                    break;
                }
            }
            if !snippet.trim().is_empty() {
                md.push_str(if is_zh {
                    "## 6. 关键修改代码片段\n```diff\n"
                } else {
                    "## 6. Key Modified Diff Snippets\n```diff\n"
                });
                md.push_str(snippet.trim_end());
                md.push_str("\n```\n");
                if diff_truncated {
                    let skipped = modified.len().saturating_sub(included_files);
                    omitted_items += skipped;
                    if is_zh {
                        md.push_str(&format!(
                            "…（Diff 已按字符预算截断，另有 {skipped} 个修改文件未展开）\n"
                        ));
                    } else {
                        md.push_str(&format!(
                            "...(diff clipped to stay compact; {skipped} more modified files omitted)\n"
                        ));
                    }
                }
            } else {
                omitted_items += modified.len();
                md.push_str(diff_omitted_note(is_zh));
            }
        } else if !modified.is_empty() {
            diff_truncated = true;
            omitted_items += modified.len();
            md.push_str(diff_omitted_note(is_zh));
        }
    }

    let overflow_truncated = md.chars().count() > MAX_HANDOFF_CHARS;
    let truncated = session_clipped || diff_truncated || overflow_truncated || omitted_items > 0;
    let final_md = finish_packet(md, is_zh);
    let approx_tokens = (final_md.chars().count() / 3).max(1);

    Ok(json!({
        "kind": "session",
        "markdown": final_md,
        "approxTokens": approx_tokens,
        "truncated": truncated,
        "omittedItems": omitted_items,
        "changedFileCount": changed_files.len(),
    }))
}

fn nonce_hex() -> String {
    let n = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    format!("{n:x}")
}

/// KV-Cache-Safe Prefix Fork (`DEV-29-06`):
/// Truncates ONLY after Turn `up_to_turn` (never deletes middle turns!), preserving 100%
/// byte-identical prefix lines `1..=raw_line_end` in a brand-new sibling JSONL file so the
/// original session file is never mutated.
pub fn fork_session_prefix_safe(
    provider: &str,
    session_path: &Path,
    up_to_turn: usize,
) -> Value {
    if provider.eq_ignore_ascii_case("agy") {
        return json!({
            "mode": "handoff_fallback",
            "reason": "AGY transcript is strictly read-only; falling back to clean Handoff Packet",
        });
    }
    let prev = preview_cli_session(provider, session_path);
    if prev.summary.status != "ok" || prev.turns.is_empty() {
        return json!({
            "mode": "handoff_fallback",
            "reason": prev.unsupported_reason.unwrap_or_else(|| "Session format does not support direct prefix fork".to_string()),
        });
    }
    let Some(target_turn) = prev.turns.iter().find(|t| t.turn_index == up_to_turn) else {
        return json!({
            "mode": "handoff_fallback",
            "reason": format!("Turn {up_to_turn} out of range (available: {}..={})",
                prev.turns.first().map_or(0, |t| t.turn_index),
                prev.turns.last().map_or(0, |t| t.turn_index)),
        });
    };
    let Ok(raw_bytes) = fs::read(session_path) else {
        return json!({ "mode": "handoff_fallback", "reason": "Failed to read session file" });
    };

    // Slice exact prefix bytes covering lines 1..=target_turn.raw_line_end (byte-identical!).
    let mut line_count = 0usize;
    let mut cut_offset = raw_bytes.len();
    for (i, &b) in raw_bytes.iter().enumerate() {
        if b == b'\n' {
            line_count += 1;
            if line_count == target_turn.raw_line_end {
                cut_offset = i + 1;
                break;
            }
        }
    }
    let prefix_bytes = &raw_bytes[..cut_offset];
    let prefix_hash = sha256_prefixed(prefix_bytes);

    let Some(parent) = session_path.parent() else {
        return json!({ "mode": "handoff_fallback", "reason": "Invalid session parent directory" });
    };
    let stem = session_path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("fork");
    let tag = nonce_hex();
    let new_id = format!("{stem}-fork-t{up_to_turn}-{}", &tag[tag.len().saturating_sub(6)..]);
    let new_path = parent.join(format!("{new_id}.jsonl"));

    if let Err(e) = fs::write(&new_path, prefix_bytes) {
        return json!({ "mode": "handoff_fallback", "reason": format!("Fork write failed: {e}") });
    }
    let verify_hash = fs::read(&new_path)
        .map(|b| sha256_prefixed(&b))
        .unwrap_or_default();
    let verified = verify_hash == prefix_hash;

    let resume_cmd = match provider.to_ascii_lowercase().as_str() {
        "claude" => format!("claude --resume {new_id}"),
        "codex" => format!("codex resume {new_id}"),
        _ => String::new(),
    };

    json!({
        "mode": "forked",
        "provider": provider,
        "newSessionId": new_id,
        "newPath": new_path.display().to_string(),
        "keptTurns": up_to_turn,
        "prefixSha256": prefix_hash,
        "prefixVerified": verified,
        "resumeCommand": resume_cmd,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unknown_jsonl_degrades_cleanly_and_prefix_fork_preserves_exact_bytes() {
        let nonce = nonce_hex();
        let dir = std::env::temp_dir().join(format!("ae-sess-{nonce}"));
        fs::create_dir_all(&dir).unwrap();

        let corrupt = dir.join("bad.jsonl");
        fs::write(&corrupt, "not valid json\n<<<binary>>>").unwrap();
        let bad_prev = preview_cli_session("codex", &corrupt);
        assert_eq!(bad_prev.summary.status, "unsupported_format");

        let valid = dir.join("sess-demo.jsonl");
        let l1 = r#"{"type":"session_meta","payload":{"id":"demo-1","cwd":"D:\\proj"}}"#;
        let l2 = r#"{"type":"response_item","payload":{"type":"message","role":"user","content":[{"text":"Fix login bug with sk-1234567890abcdef and \"password\":\"qpKuBdZ0PtxXVss3\""}]}}"#;
        let l3 = r#"{"type":"response_item","payload":{"type":"message","role":"assistant","content":[{"text":"Root cause: Digest nonce mismatch"}]}}"#;
        let l4 = r#"{"type":"response_item","payload":{"type":"message","role":"user","content":[{"text":"Now refactor auth"}]}}"#;
        let full = format!("{l1}\n{l2}\n{l3}\n{l4}\n");
        fs::write(&valid, &full).unwrap();

        let prev = preview_cli_session("codex", &valid);
        assert_eq!(prev.summary.status, "ok");
        assert_eq!(prev.turns.len(), 2);
        assert!(prev.turns[0].prompt.contains("[REDACTED]"));
        assert!(!prev.turns[0].prompt.contains("sk-1234567890abcdef"));
        assert!(!prev.turns[0].prompt.contains("qpKuBdZ0PtxXVss3"));
        assert_eq!(
            prev.turns[0].assistant_reply.as_deref(),
            Some("Root cause: Digest nonce mismatch")
        );

        let pkt = build_handoff_packet(None, "ws-test", &dir, Some("codex"), Some(&valid), None, "zh-CN").unwrap();
        let md = pkt["markdown"].as_str().unwrap();
        assert!(md.contains("Root cause: Digest nonce mismatch"));
        assert!(!md.contains("qpKuBdZ0PtxXVss3"));
        assert!(!md.contains("受波及符号：0"));

        let agy_file = dir.join("transcript.jsonl");
        fs::write(
            &agy_file,
            "{\"type\":\"USER_INPUT\",\"content\":\"Check D:\\\\proj bug\"}\n{\"type\":\"PLANNER_RESPONSE\",\"content\":\"Found the issue in auth.py\"}\n",
        )
        .unwrap();
        let agy_prev = super::super::parse_agy_transcript(&agy_file, Some("d:/proj"));
        assert_eq!(agy_prev.summary.provider, "agy");
        assert_eq!(agy_prev.turns.len(), 1);
        assert_eq!(
            agy_prev.turns[0].assistant_reply.as_deref(),
            Some("Found the issue in auth.py")
        );

        let forked = fork_session_prefix_safe("codex", &valid, 1);
        assert_eq!(forked["mode"], "forked");
        assert_eq!(forked["prefixVerified"], true);
        let expected_prefix = format!("{l1}\n{l2}\n{l3}\n");
        assert_eq!(forked["prefixSha256"], sha256_prefixed(expected_prefix.as_bytes()));
        assert_eq!(fs::read_to_string(&valid).unwrap(), full); // original untouched!

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn handoff_skips_trivial_turns_compacts_tables_and_orders_recent_files() {
        let turns = vec![
            SessionTurn {
                turn_index: 1,
                timestamp: None,
                prompt: "优化 SessionInspectorModal 样式".into(),
                assistant_reply: Some("修改了 [SessionInspectorModal.tsx](file:///D:/ExampleRepo/apps/desktop/src/features/terminal/SessionInspectorModal.tsx)\n| a | b |\n| --- | --- |\n| 1 | 2 |\n已精简顶栏与卡片。".into()),
                raw_line_end: 2,
            },
            SessionTurn {
                turn_index: 2,
                timestamp: None,
                prompt: "重编".into(),
                assistant_reply: Some("编译完成".into()),
                raw_line_end: 4,
            },
            SessionTurn {
                turn_index: 3,
                timestamp: None,
                prompt: "已关闭。".into(),
                assistant_reply: Some("好的".into()),
                raw_line_end: 6,
            },
        ];
        let picked = pick_handoff_turns(&turns);
        assert_eq!(picked.len(), 1);
        assert_eq!(picked[0].turn_index, 1);

        let summary = compact_reply_summary(turns[0].assistant_reply.as_deref().unwrap(), 200);
        assert!(summary.contains("SessionInspectorModal.tsx"));
        assert!(!summary.contains("file:///"));
        assert!(!summary.contains("| a | b |"));

        let files = collect_recent_files(
            "ExampleRepo",
            &[],
            &[],
            &turns,
            &["ExampleRepo/apps/desktop/src/styles/app.css".into()],
        );
        assert_eq!(files[0], "apps/desktop/src/features/terminal/SessionInspectorModal.tsx");
        assert!(files.iter().any(|f| f == "apps/desktop/src/styles/app.css"));
    }

    #[test]
    fn labelled_findings_survive_both_preview_and_handoff_limits() {
        let filler = "长日志".repeat(800);
        let reply = format!("{filler}\n决策：唯一索引\nFailure: timeout\nNext step: retry\n{filler}");
        let preview = super::super::preview_message(&reply, 2000);
        let summary = compact_reply_summary(&preview, 260);
        assert!(summary.chars().count() <= 260);
        for expected in ["决策：唯一索引", "Failure: timeout", "Next step: retry"] {
            assert!(summary.contains(expected), "{summary}");
        }
    }

    #[test]
    fn long_paths_leave_room_for_a_localized_omission_notice() {
        for zh in [true, false] {
            let mut md = format!("目标 🎯\n下一步\n{}", "超长目录/".repeat(1300));
            md.push_str(diff_omitted_note(zh));
            let text = finish_packet(md, zh);
            assert_eq!(text.chars().count(), MAX_HANDOFF_CHARS);
            assert!(text.starts_with("目标 🎯\n下一步"));
            assert!(text.ends_with(if zh { "截断。" } else { "character limit." }));
            assert!(finish_packet(diff_omitted_note(zh).into(), zh).contains("Diff"));
        }
    }

    #[test]
    fn long_session_keeps_goal_and_tail_without_crossing_cutoff() {
        let dir = std::env::temp_dir().join(format!("ae-long-session-{}", nonce_hex()));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("codex.jsonl");
        let mut lines = String::new();
        for n in 1..=12 {
            for (kind, message) in [
                ("user_message", format!("任务{n}：{}禁止推送{n}", "长输入".repeat(600))),
                ("agent_message", format!("{}\n失败{n}：锁超时\n下一步{n}：重试", "说明".repeat(1200))),
            ] {
                lines.push_str(&json!({"type":"event_msg","payload":{"type":kind,"message":message}}).to_string());
                lines.push('\n');
            }
        }
        fs::write(&path, lines).unwrap();
        let build = |end| build_handoff_packet(None, "ws", &dir, Some("codex"), Some(&path), Some(end), "zh");
        assert!(build(13).is_err());
        let packet = build(11).unwrap();
        let text = packet["markdown"].as_str().unwrap();
        assert!(text.contains("任务1：") && text.contains("任务11："));
        assert!(text.contains("禁止推送11"));
        assert!(text.contains("失败11：") && text.contains("下一步11："));
        assert!(!text.contains("任务12：") && !text.contains("下一步12："));
        assert!(text.contains("接力指令") && text.chars().count() <= MAX_HANDOFF_CHARS);
        assert_eq!(packet["truncated"], true);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn handoff_preserves_session_goals_and_instruction_under_large_diffs() {
        let dir = std::env::temp_dir().join(format!("ae-handoff-prio-{}", nonce_hex()));
        fs::create_dir_all(&dir).unwrap();
        let run = |args: &[&str]| {
            let st = std::process::Command::new("git")
                .current_dir(&dir)
                .args(args)
                .status()
                .unwrap();
            assert!(st.success());
        };
        run(&["init", "-q", "-b", "main"]);
        run(&["config", "user.name", "Test"]);
        run(&["config", "user.email", "test@example.invalid"]);
        run(&["config", "commit.gpgsign", "false"]);
        fs::write(dir.join("big.py"), "x = 1\n").unwrap();
        run(&["add", "big.py"]);
        run(&["commit", "-qm", "init"]);

        // Create a large uncommitted diff well above MAX_HANDOFF_CHARS.
        let huge: String = (0..220)
            .map(|i| format!("line_{i:03} = \"{}\"\n", "a".repeat(60)))
            .collect();
        fs::write(dir.join("big.py"), huge).unwrap();

        let sess = dir.join("codex.jsonl");
        let l1 = r#"{"type":"session_meta","payload":{"cwd":"d:/proj"}}"#;
        let l2 = r#"{"type":"event_msg","payload":{"type":"user_message","message":"Fix payment idempotency bug"}}"#;
        let l3 = r#"{"type":"event_msg","payload":{"type":"agent_message","message":"Tried local lock; still reproduces on concurrent webhook."}}"#;
        let l4 = r#"{"type":"event_msg","payload":{"type":"user_message","message":"Check unique constraint next"}}"#;
        fs::write(&sess, format!("{l1}\n{l2}\n{l3}\n{l4}\n")).unwrap();

        let pkt = build_handoff_packet(None, "ws1", &dir, Some("codex"), Some(&sess), Some(1), "zh").unwrap();
        let md = pkt["markdown"].as_str().unwrap();
        assert_eq!(pkt["truncated"], true);
        let idx_task = md.find("## 1. 本会话近期任务与进展").unwrap();
        let idx_inst = md.find("## 2. 接力指令").unwrap();
        let idx_git = md.find("## 3. 仓库状态与近期提交").unwrap();
        assert!(idx_task < idx_inst && idx_inst < idx_git);
        assert!(md.contains("Fix payment idempotency bug"));
        assert!(md.contains("Tried local lock"));
        assert!(md.contains("对话已按历史轮次截断"));

        let _ = fs::remove_dir_all(&dir);
    }
}
