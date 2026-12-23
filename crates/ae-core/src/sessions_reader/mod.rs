//! Read-only Session Inspector, Cross-CLI Handoff Packet, and KV-Cache-Safe Prefix Fork (`DEV-29.2` / `29.3`).
//! Strictly read-only on third-party CLI logs; unknown schemas degrade cleanly to `UNSUPPORTED_FORMAT`.

mod extra_sessions;
pub use extra_sessions::{opencode_session_key, preview_opencode_in_db};
pub mod handoff;
mod handoff_changes;
pub mod terminal_turns;
pub mod workspace_handoff;

use regex::Regex;
use serde_json::{Value, json};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::UNIX_EPOCH;

const MAX_SCAN_FILES_PER_PROVIDER: usize = 120;
const MAX_PREVIEW_TURNS: usize = 200;
const MAX_TERMINAL_TURNS: usize = 160;

#[derive(Debug, Clone)]
pub struct SessionTurn {
    pub turn_index: usize,
    pub timestamp: Option<String>,
    pub prompt: String,
    pub assistant_reply: Option<String>,
    pub message_id: Option<String>,
    pub codex_turn_id: Option<String>,
    pub raw_line_end: usize, // 1-based inclusive JSONL line number ending this turn prefix
}

#[derive(Debug, Clone)]
pub struct SessionSummary {
    pub provider: String, // "codex" | "claude" | "agy"
    pub session_id: String,
    pub file_path: String,
    pub cwd: Option<String>,
    pub title: String,
    pub last_prompt: Option<String>,
    pub last_active_secs: i64,
    pub turn_count: usize,
    pub status: String, // "ok" | "unsupported_format"
    pub resume_command: Option<String>,
}

impl SessionSummary {
    pub fn to_json(&self) -> Value {
        json!({
            "provider": self.provider,
            "sessionId": self.session_id,
            "filePath": self.file_path,
            "cwd": self.cwd,
            "title": self.title,
            "lastPrompt": self.last_prompt,
            "lastActiveSecs": self.last_active_secs,
            "turnCount": self.turn_count,
            "status": self.status,
            "resumeCommand": self.resume_command,
        })
    }
}

#[derive(Debug, Clone)]
pub struct SessionPreview {
    pub summary: SessionSummary,
    pub turns: Vec<SessionTurn>,
    pub touched_files: Vec<String>,
    pub unsupported_reason: Option<String>,
}

impl SessionPreview {
    pub fn to_json(&self) -> Value {
        json!({
            "summary": self.summary.to_json(),
            "turns": self.turns.iter().map(|t| json!({
                "turnIndex": t.turn_index,
                "messageId": t.message_id,
                "codexTurnId": t.codex_turn_id,
                "timestamp": t.timestamp,
                "prompt": t.prompt,
                "assistantReply": t.assistant_reply,
                "rawLineEnd": t.raw_line_end,
            })).collect::<Vec<_>>(),
            "touchedFiles": self.touched_files,
            "unsupportedReason": self.unsupported_reason,
        })
    }
}

pub fn redact_secrets(text: &str) -> String {
    static RE_JSON_KV: OnceLock<Regex> = OnceLock::new();
    static RE_SECRET: OnceLock<Regex> = OnceLock::new();
    let re_kv = RE_JSON_KV.get_or_init(|| {
        Regex::new(r#"(?i)(["']?(?:api[_-]?key|access[_-]?token|refresh[_-]?token|auth[_-]?token|token|secret|password|passwd|pwd|private[_-]?key)["']?\s*[:=]\s*["'])([^"'\r\n]{2,})(["'])"#)
            .unwrap()
    });
    let re_raw = RE_SECRET.get_or_init(|| {
        Regex::new(r#"(?i)(sk-[A-Za-z0-9_\-]{12,}|gh[pousr]_[A-Za-z0-9]{16,}|AIza[0-9A-Za-z_\-]{20,}|AKIA[0-9A-Z]{16}|aetok_[a-f0-9]{64}|Bearer\s+[A-Za-z0-9._\-]{16,}|(?:api[_-]?key|token|secret|password|passwd)\s*[:=]\s*[^\s,;'"\}]{4,})"#)
            .unwrap()
    });
    let step1 = re_kv.replace_all(text, "${1}[REDACTED]${3}");
    re_raw.replace_all(&step1, "[REDACTED]").into_owned()
}

pub(crate) fn normalize_path_key(raw: &str) -> String {
    let trimmed = raw
        .trim()
        .trim_start_matches(r"\\?\")
        .replace('\\', "/");
    let no_trail = trimmed.trim_end_matches('/');
    if cfg!(windows) {
        no_trail.to_ascii_lowercase()
    } else {
        no_trail.to_string()
    }
}

fn cwd_matches_workspace(cwd: &str, ws_norm: &str) -> bool {
    let c = normalize_path_key(cwd);
    c == ws_norm || c.starts_with(&format!("{ws_norm}/"))
}

fn file_mtime_secs(path: &Path) -> i64 {
    fs::metadata(path)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| i64::try_from(d.as_secs()).unwrap_or(0))
        .unwrap_or(0)
}

fn clean_user_prompt(raw: &str) -> String {
    let mut text = raw.replace('\r', "");
    if let Some(start) = text.find("<USER_REQUEST>") {
        let after = &text[start + "<USER_REQUEST>".len()..];
        text = match after.find("</USER_REQUEST>") {
            Some(end) => after[..end].to_string(),
            None => after.to_string(),
        };
    }
    for tag in [
        "<ADDITIONAL_METADATA>",
        "<USER_SETTINGS_CHANGE>",
        "<SYSTEM_MESSAGE>",
        "<CONTEXT_SUMMARY>",
    ] {
        if let Some(idx) = text.find(tag) {
            text.truncate(idx);
        }
    }
    text.trim().to_string()
}

// Keep conclusions at the end of long messages. Input must already be redacted.
fn message_excerpt(text: &str, limit: usize) -> String {
    let count = text.chars().count();
    if count <= limit { return text.to_owned(); }
    // Reserve space for the latest explicitly labelled decision, failure and next step.
    static LABEL: OnceLock<Regex> = OnceLock::new();
    let label = LABEL.get_or_init(|| Regex::new(
        r"(?i)^(?:(决策|决定|decision)|(失败|阻塞|failure|failed|blocker)|(下一步|next steps?))\s*[:：]"
    ).unwrap());
    debug_assert!(limit >= 64);
    let mut highlights = [None; 3];
    let mut fenced = false;
    for (index, line) in text.lines().enumerate() {
        if line.trim_start().starts_with("```") {
            fenced = !fenced;
            continue;
        }
        if fenced { continue; }
        let line = line.trim_start_matches([' ', '#', '-', '*']);
        if let Some(captures) = label.captures(line) {
            for (i, slot) in highlights.iter_mut().enumerate() {
                if captures.get(i + 1).is_some() { *slot = Some((index, line)); }
            }
        }
    }
    let mut middle = String::from(" … ");
    highlights.sort_unstable();
    let edge = limit / 5 - 4;
    let prefix: String = text.chars().take(edge).collect();
    let suffix: String = text.chars().skip(count - edge).collect();
    for (_, line) in highlights.into_iter().flatten() {
        if prefix.contains(line) || suffix.contains(line) { continue; }
        middle.push('\n');
        middle.extend(line.chars().take((limit / 6).min(120)));
        middle.push_str("\n… ");
    }
    let remaining = limit - middle.chars().count();
    let tail = remaining / 2;
    let head: String = text.chars().take(remaining - tail).collect();
    let end: String = text.chars().skip(count - tail).collect();
    format!("{head}{middle}{end}")
}

fn preview_message(text: &str, limit: usize) -> String {
    message_excerpt(redact_secrets(text).replace('\r', "").trim(), limit)
}

fn preview_prompt(text: &str, terminal: bool) -> String {
    if terminal { clip_preview(text, 4000) } else { preview_message(text, 1200) }
}

fn clip_preview(s: &str, max_chars: usize) -> String {
    let clean = redact_secrets(s).replace('\r', "");
    let compact = clean.trim();
    if compact.chars().count() <= max_chars {
        compact.to_string()
    } else {
        let head: String = compact.chars().take(max_chars).collect();
        format!("{head}…")
    }
}

fn extract_codex_text(payload: &Value) -> Option<String> {
    if let Some(msg) = payload.get("message").and_then(Value::as_str) {
        return Some(msg.to_string());
    }
    if let Some(arr) = payload.get("content").and_then(Value::as_array) {
        let mut parts = Vec::new();
        for item in arr {
            if let Some(t) = item.get("text").and_then(Value::as_str) {
                parts.push(t);
            }
        }
        if !parts.is_empty() {
            return Some(parts.join("\n"));
        }
    }
    None
}

fn is_system_boilerplate_prompt(text: &str) -> bool {
    let cleaned = clean_user_prompt(text);
    let t = cleaned.trim();
    t.is_empty()
        || t.starts_with("# AGENTS.md")
        || t.starts_with("<environment_context>")
        || t.starts_with("<INSTRUCTIONS>")
        || t.starts_with("<permissions")
        || t.starts_with("<collaboration_mode>")
        || t.starts_with("<user_instructions>")
}

pub(super) fn extract_paths_from_str(s: &str, out: &mut Vec<String>) {
    static RE_PATH: OnceLock<Regex> = OnceLock::new();
    let re = RE_PATH.get_or_init(|| {
        Regex::new(r"\b([A-Za-z0-9_.\-]+/[A-Za-z0-9_.\-/]+\.(?:py|rs|ts|tsx|js|jsx|css|sql|json|toml|md|html))\b").unwrap()
    });
    for cap in re.captures_iter(s) {
        if let Some(m) = cap.get(1) {
            let p = m.as_str();
            let lower = p.to_ascii_lowercase();
            if lower.starts_with("a/")
                || lower.starts_with("b/")
                || lower.contains("node_modules/")
                || lower.contains("/target/")
                || lower.starts_with("target/")
                || lower.contains(".git/")
                || lower.contains(".system_generated/")
                || p.starts_with("Express/")
                || p.starts_with("React/")
                || p.starts_with("Vue/")
                || p.starts_with("Node/")
            {
                continue;
            }
            if let Some(pos) = out.iter().position(|existing| existing == p) {
                out.remove(pos);
            }
            out.push(p.to_string());
            if out.len() > 24 {
                out.remove(0);
            }
        }
    }
}

fn finalize_recent_paths(mut paths: Vec<String>) -> Vec<String> {
    paths.reverse();
    paths
}

fn record_turn(
    turns: &mut Vec<SessionTurn>,
    total_turns: &mut usize,
    timestamp: Option<String>,
    prompt: &str,
    line_no: usize,
    terminal: bool,
) {
    let cleaned = clean_user_prompt(prompt);
    if cleaned.is_empty() {
        return;
    }
    *total_turns += 1;
    let index = *total_turns;
    let limit = if terminal { MAX_TERMINAL_TURNS } else { MAX_PREVIEW_TURNS };
    if turns.len() >= limit {
        turns.remove(0);
    }
    turns.push(SessionTurn {
        turn_index: index,
        timestamp,
        prompt: preview_prompt(&cleaned, terminal),
        assistant_reply: None,
        message_id: None,
        codex_turn_id: None,
        raw_line_end: line_no,
    });
}

fn record_session_reply(turn: &mut SessionTurn, text: &str, terminal: bool) {
    if !terminal {
        turn.assistant_reply = Some(preview_message(text, 2000));
        return;
    }
    let part = clip_preview(text, 12000);
    turn.assistant_reply = Some(match turn.assistant_reply.take() {
        Some(previous) if previous == part || previous.ends_with(&format!("\n\n{part}")) => previous,
        Some(previous) if !part.starts_with(&previous) => clip_preview(&format!("{previous}\n\n{part}"), 12000),
        _ => part,
    });
}

pub fn parse_codex_jsonl(path: &Path) -> SessionPreview {
    read_codex_jsonl(path, false)
}

fn read_codex_jsonl(path: &Path, terminal: bool) -> SessionPreview {
    let mtime = file_mtime_secs(path);
    let fallback_id = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("codex-session")
        .to_string();
    let Ok(raw) = fs::read_to_string(path) else {
        return unsupported_preview("codex", fallback_id, path, mtime, "UNSUPPORTED_FORMAT: unreadable file");
    };

    let mut session_id = fallback_id.clone();
    let mut cwd: Option<String> = None;
    let mut turns: Vec<SessionTurn> = Vec::new();
    let mut total_turns = 0usize;
    let mut first_title: Option<String> = None;
    let mut touched: Vec<String> = Vec::new();
    let mut parsed_any = false;
    let mut last_terminal_user_was_event = false;
    let mut current_turn = None;
    let mut have_meta = false;

    for (idx, line) in raw.lines().enumerate() {
        let line_no = idx + 1;
        let Ok(v) = serde_json::from_str::<Value>(line) else { continue };
        parsed_any = true;
        let kind = v.get("type").and_then(Value::as_str).unwrap_or("");
        let payload = v.get("payload").unwrap_or(&Value::Null);
        let ts = v.get("timestamp").and_then(Value::as_str).map(ToOwned::to_owned);

        // A native fork starts with its own metadata followed by the parent's.
        if (kind == "event_msg" && payload["type"] == "task_started")
            || (kind == "turn_context" && payload["turn_id"].is_string())
        {
            current_turn = payload["turn_id"].as_str().map(str::to_owned);
        } else if kind == "session_meta" && !have_meta {
            have_meta = true;
            if let Some(id) = payload.get("id").and_then(Value::as_str) {
                session_id = id.to_string();
            }
            if let Some(c) = payload.get("cwd").and_then(Value::as_str) {
                cwd = Some(c.to_string());
            }
        } else if kind == "response_item"
            && payload.get("type").and_then(Value::as_str) == Some("message")
            && payload.get("role").and_then(Value::as_str) == Some("user")
            && let Some(text) = extract_codex_text(payload)
            && !is_system_boilerplate_prompt(&text)
        {
            if terminal && last_terminal_user_was_event
                && turns.last().is_some_and(|turn| turn.assistant_reply.is_none()
                    && turn.prompt == clip_preview(&text, 4000))
            {
                last_terminal_user_was_event = false;
                continue;
            }
            if let Some(last) = turns.last_mut() {
                last.raw_line_end = line_no.saturating_sub(1).max(last.raw_line_end);
            }
            if first_title.is_none() {
                let c = clean_user_prompt(&text);
                if !c.is_empty() {
                    first_title = Some(clip_preview(&c, 72));
                }
            }
            let previous = total_turns;
            record_turn(&mut turns, &mut total_turns, ts, &text, line_no, terminal);
            if total_turns > previous {
                turns.last_mut().unwrap().codex_turn_id = current_turn.clone();
            }
            last_terminal_user_was_event = false;
        } else if kind == "response_item"
            && payload.get("type").and_then(Value::as_str) == Some("message")
            && payload.get("role").and_then(Value::as_str) == Some("assistant")
            && let Some(text) = extract_codex_text(payload)
            && !text.trim().is_empty()
        {
            if let Some(last) = turns.last_mut() {
                record_session_reply(last, &text, terminal);
            }
        } else if kind == "event_msg"
            && payload.get("type").and_then(Value::as_str) == Some("user_message")
            && let Some(text) = extract_codex_text(payload)
            && !is_system_boilerplate_prompt(&text)
        {
            let cleaned_text = clean_user_prompt(&text);
            let clipped = preview_prompt(&cleaned_text, terminal);
            if turns.last().is_none_or(|t| t.prompt != clipped || terminal && (
                t.assistant_reply.is_some() || last_terminal_user_was_event
            )) {
                if first_title.is_none() && !cleaned_text.is_empty() {
                    first_title = Some(clip_preview(&cleaned_text, 72));
                }
                let previous = total_turns;
                record_turn(&mut turns, &mut total_turns, ts, &text, line_no, terminal);
                if total_turns > previous {
                    turns.last_mut().unwrap().codex_turn_id = current_turn.clone();
                }
                last_terminal_user_was_event = true;
            } else if terminal {
                last_terminal_user_was_event = false;
            }
        } else if kind == "event_msg"
            && payload.get("type").and_then(Value::as_str) == Some("agent_message")
            && let Some(text) = extract_codex_text(payload)
            && !text.trim().is_empty()
        {
            if let Some(last) = turns.last_mut() {
                record_session_reply(last, &text, terminal);
            }
        } else if kind == "response_item"
            && !terminal
            && let Some(args) = payload.get("arguments").and_then(Value::as_str)
        {
            extract_paths_from_str(args, &mut touched);
        }
    }

    let total_lines = raw.lines().count();
    if let Some(last) = turns.last_mut() {
        last.raw_line_end = total_lines;
    }

    if !parsed_any {
        return unsupported_preview("codex", session_id, path, mtime, "UNSUPPORTED_FORMAT: invalid JSONL");
    }

    let title = first_title
        .or_else(|| turns.first().map(|t| clip_preview(&t.prompt, 72)))
        .unwrap_or_else(|| format!("Codex session {}", &session_id[..session_id.len().min(8)]));
    let last_prompt = turns.last().map(|t| clip_preview(&t.prompt, 84));
    SessionPreview {
        summary: SessionSummary {
            provider: "codex".to_string(),
            session_id: session_id.clone(),
            file_path: path.display().to_string(),
            cwd,
            title,
            last_prompt,
            last_active_secs: mtime,
            turn_count: total_turns,
            status: "ok".to_string(),
            resume_command: Some(format!("codex resume {session_id}")),
        },
        turns,
        touched_files: finalize_recent_paths(touched),
        unsupported_reason: None,
    }
}

fn unsupported_preview(
    provider: &str,
    session_id: String,
    path: &Path,
    mtime: i64,
    reason: &str,
) -> SessionPreview {
    SessionPreview {
        summary: SessionSummary {
            provider: provider.to_string(),
            session_id: session_id.clone(),
            file_path: path.display().to_string(),
            cwd: None,
            title: format!("[UNSUPPORTED_FORMAT] {session_id}"),
            last_prompt: None,
            last_active_secs: mtime,
            turn_count: 0,
            status: "unsupported_format".to_string(),
            resume_command: None,
        },
        turns: Vec::new(),
        touched_files: Vec::new(),
        unsupported_reason: Some(reason.to_string()),
    }
}

fn extract_claude_user_text(msg: &Value) -> Option<String> {
    let content = msg.get("content")?;
    if let Some(s) = content.as_str() {
        return Some(s.to_string());
    }
    if let Some(arr) = content.as_array() {
        let mut parts = Vec::new();
        for item in arr {
            if item.get("type").and_then(Value::as_str) == Some("text")
                && let Some(t) = item.get("text").and_then(Value::as_str)
            {
                parts.push(t);
            }
        }
        if !parts.is_empty() {
            return Some(parts.join("\n"));
        }
    }
    None
}

pub fn parse_claude_jsonl(path: &Path) -> SessionPreview {
    read_claude_jsonl(path, false)
}

fn read_claude_jsonl(path: &Path, terminal: bool) -> SessionPreview {
    let mtime = file_mtime_secs(path);
    let fallback_id = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("claude-session")
        .to_string();
    let Ok(raw) = fs::read_to_string(path) else {
        return unsupported_preview("claude", fallback_id, path, mtime, "UNSUPPORTED_FORMAT: unreadable file");
    };

    let mut session_id = fallback_id.clone();
    let mut cwd: Option<String> = None;
    let mut turns: Vec<SessionTurn> = Vec::new();
    let mut total_turns = 0usize;
    let mut first_title: Option<String> = None;
    let mut touched: Vec<String> = Vec::new();
    let mut parsed_rows: Vec<(usize, Value)> = Vec::new();

    for (idx, line) in raw.lines().enumerate() {
        let Ok(v) = serde_json::from_str::<Value>(line) else { continue };
        if let Some(sid) = v.get("sessionId").and_then(Value::as_str) {
            session_id = sid.to_string();
        }
        if cwd.is_none()
            && let Some(c) = v.get("cwd").and_then(Value::as_str)
        {
            cwd = Some(c.to_string());
        }
        parsed_rows.push((idx + 1, v));
    }
    let parsed_any = !parsed_rows.is_empty();

    // Filter out sidechain rows and follow the active parentUuid chain when present.
    let mut by_uuid: std::collections::HashMap<&str, usize> = std::collections::HashMap::new();
    let mut has_chain = false;
    let mut tip_idx: Option<usize> = None;
    for (pos, (_, v)) in parsed_rows.iter().enumerate() {
        if v.get("isSidechain").and_then(Value::as_bool) == Some(true) {
            continue;
        }
        if let Some(u) = v.get("uuid").and_then(Value::as_str) {
            by_uuid.insert(u, pos);
            let kind = v.get("type").and_then(Value::as_str).unwrap_or("");
            if matches!(kind, "user" | "assistant") {
                tip_idx = Some(pos);
            }
        }
        if v.get("parentUuid").and_then(Value::as_str).is_some()
            || v.get("logicalParentUuid").and_then(Value::as_str).is_some()
        {
            has_chain = true;
        }
    }
    let active_rows: Option<std::collections::HashSet<usize>> = if has_chain
        && let Some(start) = tip_idx
    {
        let mut active = std::collections::HashSet::new();
        let mut visited = std::collections::HashSet::new();
        let mut cursor = Some(start);
        while let Some(pos) = cursor {
            let v = &parsed_rows[pos].1;
            let Some(u) = v.get("uuid").and_then(Value::as_str) else { break };
            if !visited.insert(u) {
                break;
            }
            active.insert(pos);
            let parent = v
                .get("parentUuid")
                .and_then(Value::as_str)
                .or_else(|| v.get("logicalParentUuid").and_then(Value::as_str));
            cursor = parent.and_then(|p| by_uuid.get(p).copied());
        }
        (!active.is_empty()).then_some(active)
    } else {
        None
    };

    for (pos, (line_no, v)) in parsed_rows.iter().enumerate() {
        let line_no = *line_no;
        if v.get("isSidechain").and_then(Value::as_bool) == Some(true) {
            continue;
        }
        if let Some(active) = &active_rows
            && !active.contains(&pos)
        {
            continue;
        }
        let kind = v.get("type").and_then(Value::as_str).unwrap_or("");
        let is_meta = v.get("isMeta").and_then(Value::as_bool).unwrap_or(false);
        let ts = v.get("timestamp").and_then(Value::as_str).map(ToOwned::to_owned);

        if kind == "user" && !is_meta {
            if let Some(msg) = v.get("message")
                && let Some(text) = extract_claude_user_text(msg)
                && !is_system_boilerplate_prompt(&text)
            {
                if let Some(last) = turns.last_mut() {
                    last.raw_line_end = line_no.saturating_sub(1).max(last.raw_line_end);
                }
                if first_title.is_none() {
                    let c = clean_user_prompt(&text);
                    if !c.is_empty() {
                        first_title = Some(clip_preview(&c, 72));
                    }
                }
                record_turn(&mut turns, &mut total_turns, ts, &text, line_no, terminal);
            }
        } else if kind == "assistant"
            && let Some(msg) = v.get("message")
        {
            if let Some(last) = turns.last_mut() {
                if let Some(u) = v.get("uuid").and_then(Value::as_str) {
                    last.message_id = Some(u.to_owned());
                }
                if let Some(text) = extract_claude_user_text(msg)
                    && !text.trim().is_empty()
                {
                    record_session_reply(last, &text, terminal);
                }
            }
            if !terminal {
                let serialized = msg.to_string();
                extract_paths_from_str(&serialized, &mut touched);
            }
        }
    }

    let total_lines = raw.lines().count();
    if let Some(last) = turns.last_mut() {
        last.raw_line_end = total_lines;
    }

    if !parsed_any {
        return unsupported_preview("claude", session_id, path, mtime, "UNSUPPORTED_FORMAT: invalid JSONL");
    }

    let title = first_title
        .or_else(|| turns.first().map(|t| clip_preview(&t.prompt, 72)))
        .unwrap_or_else(|| format!("Claude session {}", &session_id[..session_id.len().min(8)]));
    let last_prompt = turns.last().map(|t| clip_preview(&t.prompt, 84));
    SessionPreview {
        summary: SessionSummary {
            provider: "claude".to_string(),
            session_id: session_id.clone(),
            file_path: path.display().to_string(),
            cwd,
            title,
            last_prompt,
            last_active_secs: mtime,
            turn_count: total_turns,
            status: "ok".to_string(),
            resume_command: Some(format!("claude --resume {session_id}")),
        },
        turns,
        touched_files: finalize_recent_paths(touched),
        unsupported_reason: None,
    }
}

fn collect_jsonl_files_recursive(dir: &Path, depth: usize, out: &mut Vec<(i64, PathBuf)>) {
    if depth > 5 || !dir.is_dir() {
        return;
    }
    let Ok(entries) = fs::read_dir(dir) else { return };
    for entry in entries.flatten() {
        let p = entry.path();
        let Ok(ft) = entry.file_type() else { continue };
        if ft.is_symlink() {
            continue;
        }
        if ft.is_dir() {
            collect_jsonl_files_recursive(&p, depth + 1, out);
        } else if ft.is_file()
            && p.extension().and_then(|e| e.to_str()) == Some("jsonl")
        {
            out.push((file_mtime_secs(&p), p));
        }
    }
}

fn user_home() -> Option<PathBuf> {
    std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .map(PathBuf::from)
}

pub fn list_cli_sessions(
    workspace_root: &Path,
    provider_filter: Option<&str>,
    include_all_workspaces: bool,
    limit: usize,
) -> Vec<SessionSummary> {
    let Some(home) = user_home() else { return Vec::new() };
    let ws_norm = normalize_path_key(&workspace_root.display().to_string());
    let mut results: Vec<SessionSummary> = Vec::new();
    let pf = provider_filter.map(|s| s.to_ascii_lowercase());

    if pf.as_deref().is_none_or(|p| p == "all" || p == "codex") {
        let mut files = Vec::new();
        collect_jsonl_files_recursive(&home.join(".codex/sessions"), 0, &mut files);
        files.sort_by_key(|b| std::cmp::Reverse(b.0));
        for (_, p) in files.into_iter().take(MAX_SCAN_FILES_PER_PROVIDER) {
            let prev = parse_codex_jsonl(&p);
            if !include_all_workspaces {
                let matched = prev
                    .summary
                    .cwd
                    .as_deref()
                    .is_some_and(|c| cwd_matches_workspace(c, &ws_norm));
                if !matched {
                    continue;
                }
            }
            if prev.summary.turn_count > 0 || prev.summary.status == "unsupported_format" {
                results.push(prev.summary);
            }
        }
    }

    if pf.as_deref().is_none_or(|p| p == "all" || p == "claude") {
        let mut files = Vec::new();
        collect_jsonl_files_recursive(&home.join(".claude/projects"), 0, &mut files);
        files.sort_by_key(|b| std::cmp::Reverse(b.0));
        for (_, p) in files.into_iter().take(MAX_SCAN_FILES_PER_PROVIDER) {
            let prev = parse_claude_jsonl(&p);
            if !include_all_workspaces {
                let matched = prev
                    .summary
                    .cwd
                    .as_deref()
                    .is_some_and(|c| cwd_matches_workspace(c, &ws_norm));
                if !matched {
                    continue;
                }
            }
            if prev.summary.turn_count > 0 || prev.summary.status == "unsupported_format" {
                results.push(prev.summary);
            }
        }
    }

    if pf.as_deref().is_none_or(|p| p == "all" || p == "agy") {
        let mut agy_files: Vec<(i64, PathBuf)> = Vec::new();
        for rel in [".gemini/antigravity/brain", ".gemini/antigravity-cli/brain"] {
            let brain_dir = home.join(rel);
            if let Ok(entries) = fs::read_dir(&brain_dir) {
                for entry in entries.flatten() {
                    let tr = entry.path().join(".system_generated/logs/transcript.jsonl");
                    if tr.is_file() {
                        agy_files.push((file_mtime_secs(&tr), tr));
                    }
                }
            }
        }
        agy_files.sort_by_key(|b| std::cmp::Reverse(b.0));
        for (_, p) in agy_files.into_iter().take(MAX_SCAN_FILES_PER_PROVIDER) {
            let prev = parse_agy_transcript(&p, Some(&ws_norm));
            if !include_all_workspaces {
                let matched = prev
                    .summary
                    .cwd
                    .as_deref()
                    .is_some_and(|c| cwd_matches_workspace(c, &ws_norm));
                if !matched {
                    continue;
                }
            }
            if prev.summary.turn_count > 0 || prev.summary.status == "unsupported_format" {
                results.push(prev.summary);
            }
        }
    }

    extra_sessions::append(&mut results, &home, pf.as_deref(), &ws_norm, include_all_workspaces);
    results.sort_by_key(|b| std::cmp::Reverse(b.last_active_secs));
    results.truncate(limit.clamp(1, 60));
    results
}

pub fn parse_agy_transcript(path: &Path, target_ws_norm: Option<&str>) -> SessionPreview {
    let mtime = file_mtime_secs(path);
    let conv_id = path
        .ancestors()
        .nth(3)
        .and_then(|p| p.file_name())
        .and_then(|s| s.to_str())
        .unwrap_or("agy-conversation")
        .to_string();
    let Ok(raw) = fs::read_to_string(path) else {
        return unsupported_preview("agy", conv_id, path, mtime, "UNSUPPORTED_FORMAT: unreadable transcript");
    };

    let mut turns: Vec<SessionTurn> = Vec::new();
    let mut total_turns = 0usize;
    let mut first_title: Option<String> = None;
    let mut touched: Vec<String> = Vec::new();
    let mut parsed_any = false;
    let mut matched_cwd: Option<String> = None;
    let mut current_reply = String::new();

    for (idx, line) in raw.lines().enumerate() {
        let line_no = idx + 1;
        let Ok(v) = serde_json::from_str::<Value>(line) else { continue };
        parsed_any = true;
        let kind = v.get("type").and_then(Value::as_str).unwrap_or("");
        let ts = v.get("created_at").and_then(Value::as_str).map(ToOwned::to_owned);

        if matched_cwd.is_none()
            && let Some(ws_norm) = target_ws_norm
        {
            let line_norm = normalize_path_key(line);
            if line_norm.contains(ws_norm) {
                matched_cwd = Some(ws_norm.to_string());
            }
        }

        if kind == "USER_INPUT"
            && let Some(content) = v.get("content").and_then(Value::as_str)
            && !is_system_boilerplate_prompt(content)
        {
            if let Some(last) = turns.last_mut() {
                last.raw_line_end = line_no.saturating_sub(1).max(last.raw_line_end);
            }
            let cleaned = clean_user_prompt(content);
            if !cleaned.is_empty() {
                if first_title.is_none() {
                    first_title = Some(clip_preview(&cleaned, 72));
                }
                current_reply.clear();
                total_turns += 1;
                if turns.len() >= MAX_PREVIEW_TURNS {
                    turns.remove(0);
                }
                turns.push(SessionTurn {
                    turn_index: total_turns,
                    timestamp: ts,
                    prompt: preview_message(&cleaned, 1200),
                    assistant_reply: None,
                    message_id: None,
                    codex_turn_id: None,
                    raw_line_end: line_no,
                });
            }
        } else if kind == "PLANNER_RESPONSE" {
            if let Some(content) = v.get("content").and_then(Value::as_str)
                && !content.trim().is_empty()
                && let Some(last) = turns.last_mut()
            {
                const MAX_AGY_REPLY_CHARS: usize = 24_000;
                if current_reply.chars().count() < MAX_AGY_REPLY_CHARS {
                    if !current_reply.is_empty() {
                        current_reply.push_str("\n\n");
                    }
                    let remain = MAX_AGY_REPLY_CHARS.saturating_sub(current_reply.chars().count());
                    current_reply.extend(content.trim().chars().take(remain));
                }
                last.assistant_reply = Some(preview_message(&current_reply, 2000));
            }
            if let Some(tc) = v.get("tool_calls") {
                extract_paths_from_str(&tc.to_string(), &mut touched);
            }
        }
    }

    let total_lines = raw.lines().count();
    if let Some(last) = turns.last_mut() {
        last.raw_line_end = total_lines;
    }

    if !parsed_any {
        return unsupported_preview("agy", conv_id, path, mtime, "UNSUPPORTED_FORMAT: invalid AGY transcript");
    }

    let title = first_title
        .or_else(|| turns.first().map(|t| clip_preview(&t.prompt, 72)))
        .unwrap_or_else(|| format!("AGY session {}", &conv_id[..conv_id.len().min(8)]));
    let last_prompt = turns.last().map(|t| clip_preview(&t.prompt, 84));
    SessionPreview {
        summary: SessionSummary {
            provider: "agy".to_string(),
            session_id: conv_id,
            file_path: path.display().to_string(),
            cwd: matched_cwd,
            title,
            last_prompt,
            last_active_secs: mtime,
            turn_count: total_turns,
            status: "ok".to_string(),
            resume_command: None,
        },
        turns,
        touched_files: finalize_recent_paths(touched),
        unsupported_reason: None,
    }
}

pub fn preview_cli_session(provider: &str, file_path: &Path) -> SessionPreview {
    let mtime = file_mtime_secs(file_path);
    let fallback_id = file_path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("session")
        .to_string();
    match provider.to_ascii_lowercase().as_str() {
        "pi" => extra_sessions::pi(file_path),
        "opencode" => extra_sessions::opencode(file_path),
        "codex" => parse_codex_jsonl(file_path),
        "claude" => parse_claude_jsonl(file_path),
        "agy" => parse_agy_transcript(file_path, None),
        other => unsupported_preview(
            other,
            fallback_id,
            file_path,
            mtime,
            "UNSUPPORTED_FORMAT: read-only adapter does not parse this provider format",
        ),
    }
}
