//! Local session matching for the live Terminal. A working directory alone does not identify a conversation.

use super::{
    SessionPreview, SessionTurn, collect_jsonl_files_recursive, cwd_matches_workspace,
    extra_sessions, normalize_path_key, read_claude_jsonl, read_codex_jsonl, user_home,
};
use crate::search::has_sensitive_segment;
use ae_domain::sha256::sha256_bytes;
use serde_json::{Value, json};
use std::collections::BTreeSet;
use std::fs;
use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

const MAX_CANDIDATES_PER_PROVIDER: usize = 12;
const MAX_TRANSCRIPT_BYTES: u64 = 64 * 1024 * 1024;
const MAX_RESUME_CANDIDATES: usize = 24;
const MAX_RESUME_SCAN_BYTES: u64 = 128 * 1024 * 1024;

#[derive(Clone, Debug)]
pub struct SubmissionProof {
    pub digest: String,
    pub after: String,
    pub before: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TerminalConversation {
    Jsonl {
        provider: &'static str,
        path: PathBuf,
        allowed_root: PathBuf,
    },
    OpenCode {
        db_path: PathBuf,
        allowed_root: PathBuf,
        session_id: String,
    },
}

pub struct TerminalTurns {
    pub conversation: TerminalConversation,
    revision: String,
    preview: SessionPreview,
}

impl TerminalConversation {
    fn provider(&self) -> &'static str {
        match self {
            Self::Jsonl { provider, .. } => provider,
            Self::OpenCode { .. } => "opencode",
        }
    }

    pub fn revision(&self) -> Option<String> {
        match self {
            Self::Jsonl { path, allowed_root, .. } => {
                let canon = path.canonicalize().ok()?;
                if canon != *path
                    || !canon.starts_with(allowed_root)
                    || has_sensitive_segment(&canon.to_string_lossy().replace('\\', "/"))
                {
                    return None;
                }
                let meta = fs::metadata(&canon).ok()?;
                if !meta.is_file() || meta.len() > MAX_TRANSCRIPT_BYTES {
                    return None;
                }
                let time = meta.modified().ok()?.duration_since(UNIX_EPOCH).ok()?;
                Some(format!("{}:{}", time.as_nanos(), meta.len()))
            }
            Self::OpenCode { db_path, allowed_root, session_id } => {
                extra_sessions::opencode_session_key(&format!("opencode:{session_id}"))?;
                let canon = db_path.canonicalize().ok()?;
                if canon != *db_path
                    || !canon.starts_with(allowed_root)
                    || has_sensitive_segment(&canon.to_string_lossy().replace('\\', "/"))
                {
                    return None;
                }
                if !fs::metadata(&canon).ok()?.is_file() {
                    return None;
                }
                extra_sessions::opencode_v2_session_revision(&canon, session_id)
            }
        }
    }

    pub fn read(&self, workspace_root: &Path) -> Option<TerminalTurns> {
        let revision = self.revision()?;
        let preview = match self {
            Self::Jsonl { provider, path, .. } => match *provider {
                "codex" => read_codex_jsonl(path, true),
                "claude" => read_claude_jsonl(path, true),
                "pi" => extra_sessions::read_pi_jsonl(path, true),
                _ => return None,
            },
            Self::OpenCode { db_path, session_id, .. } => {
                extra_sessions::read_opencode_v2_session(db_path, session_id, true)?
            }
        };
        let workspace = normalize_path_key(&workspace_root.to_string_lossy());
        if preview.summary.status != "ok"
            || !preview
                .summary
                .cwd
                .as_deref()
                .is_some_and(|cwd| cwd_matches_workspace(cwd, &workspace))
        {
            return None;
        }
        Some(TerminalTurns {
            conversation: self.clone(),
            revision,
            preview,
        })
    }
}

fn digest_prefix(text: &str, limit: usize) -> String {
    let normalized = text
        .split([' ', '\r', '\n', '\t'])
        .filter(|word| !word.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    let prefix: String = normalized.chars().take(limit).collect();
    sha256_bytes(prefix.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn prompt_digest(text: &str) -> String {
    digest_prefix(text, 180)
}

fn replay_digest(prompt: &str) -> String {
    digest_prefix(prompt.trim_start().lines().next().unwrap_or(""), 40)
}

fn looks_like_uuid(id: &str) -> bool {
    id.len() == 36
        && id.bytes().enumerate().all(|(i, byte)| {
            if matches!(i, 8 | 13 | 18 | 23) {
                byte == b'-'
            } else {
                byte.is_ascii_hexdigit()
            }
        })
}

fn matches_proof(turn: &SessionTurn, proof: &SubmissionProof) -> bool {
    let Some(timestamp) = &turn.timestamp else {
        return false;
    };
    if !timestamp.ends_with('Z') && !timestamp.ends_with("+00:00") {
        return false;
    }
    timestamp.get(..19).is_some_and(|time| {
        time >= proof.after.as_str()
            && time <= proof.before.as_str()
            && prompt_digest(&turn.prompt) == proof.digest
    })
}

impl TerminalTurns {
    pub fn matches(&self, proofs: &[SubmissionProof]) -> bool {
        self.preview
            .turns
            .iter()
            .rev()
            .take(12)
            .any(|turn| proofs.iter().any(|proof| matches_proof(turn, proof)))
    }

    pub fn to_json(&self) -> Value {
        json!({
            "kind": "updated",
            "conversationId": format!("{}:{}", self.conversation.provider(), self.preview.summary.session_id),
            "revision": self.revision,
            "turns": self.preview.turns.iter().map(|turn| json!({
                "turnIndex": turn.turn_index,
                "timestamp": turn.timestamp,
                "prompt": turn.prompt,
                "assistantReply": turn.assistant_reply,
            })).collect::<Vec<_>>(),
        })
    }
}

fn codex_workspace_header(path: &Path, workspace: &str) -> bool {
    let Ok(file) = fs::File::open(path) else {
        return false;
    };
    let mut reader = BufReader::new(file.take(64 * 1024));
    let mut first = String::new();
    if reader.read_line(&mut first).is_err() {
        return false;
    }
    let Ok(row) = serde_json::from_str::<Value>(&first) else {
        return false;
    };
    row["type"] == "session_meta"
        && row["payload"]["cwd"]
            .as_str()
            .is_some_and(|cwd| cwd_matches_workspace(cwd, workspace))
}

/// Resolve a resumed Codex thread by its explicit UUID or unique replay evidence.
/// Replay only considers matching workspace rollouts, including inactive ones.
pub fn resume_codex_turns(
    workspace_root: &Path,
    session_id: Option<&str>,
    replayed: &[(String, bool)],
    list_unmatched: bool,
) -> (Option<TerminalTurns>, Vec<Value>) {
    let Some(home) = user_home() else {
        return (None, Vec::new());
    };
    resume_codex_turns_in(&home, workspace_root, session_id, replayed, list_unmatched)
}

fn resume_codex_turns_in(
    home: &Path,
    workspace_root: &Path,
    session_id: Option<&str>,
    replayed: &[(String, bool)],
    list_unmatched: bool,
) -> (Option<TerminalTurns>, Vec<Value>) {
    if session_id.is_some_and(|id| !looks_like_uuid(id))
        || (session_id.is_none() && replayed.is_empty() && !list_unmatched)
    {
        return (None, Vec::new());
    }
    let Ok(allowed_root) = home.join(".codex/sessions").canonicalize() else {
        return (None, Vec::new());
    };
    let workspace = normalize_path_key(&workspace_root.to_string_lossy());
    let mut files = Vec::new();
    collect_jsonl_files_recursive(&allowed_root, 0, &mut files);
    files.sort_unstable_by_key(|(mtime, _)| std::cmp::Reverse(*mtime));
    let mut matches = Vec::new();
    let mut choices = Vec::new();
    let mut budget = MAX_RESUME_SCAN_BYTES;
    let mut inspected = 0;
    for (_, path) in files {
        if let Some(id) = session_id
            && !path
                .file_stem()
                .and_then(|name| name.to_str())
                .is_some_and(|name| {
                    name.to_ascii_lowercase()
                        .ends_with(&id.to_ascii_lowercase())
                })
        {
            continue;
        }
        let Ok(path) = path.canonicalize() else {
            continue;
        };
        let source = TerminalConversation::Jsonl {
            provider: "codex",
            path: path.clone(),
            allowed_root: allowed_root.clone(),
        };
        if source.revision().is_none() || !codex_workspace_header(&path, &workspace) {
            continue;
        }
        let Ok(meta) = fs::metadata(&path) else {
            continue;
        };
        if inspected >= MAX_RESUME_CANDIDATES || meta.len() > budget {
            break;
        }
        inspected += 1;
        budget -= meta.len();
        let Some(turns) = source.read(workspace_root) else {
            continue;
        };
        if turns.preview.turns.is_empty() {
            continue;
        }
        if let Some(id) = session_id {
            if turns.preview.summary.session_id.eq_ignore_ascii_case(id) {
                return (Some(turns), Vec::new());
            }
            continue;
        }
        if list_unmatched && looks_like_uuid(&turns.preview.summary.session_id) {
            choices.push(json!({
                "sessionId": turns.preview.summary.session_id,
                "title": turns.preview.summary.title,
                "lastActiveSecs": turns.preview.summary.last_active_secs,
            }));
        }
        let hashes: BTreeSet<_> = turns
            .preview
            .turns
            .iter()
            .map(|turn| replay_digest(&turn.prompt))
            .collect();
        let matched = replayed
            .iter()
            .filter(|(digest, _)| hashes.contains(digest))
            .collect::<Vec<_>>();
        if matched.len() >= 2 || matched.iter().any(|(_, strong)| *strong) {
            matches.push(turns);
        }
    }
    ((matches.len() == 1).then(|| matches.remove(0)), choices)
}

/// Require a uniquely matching transcript evidenced by a submission from this PTY.
pub fn find_terminal_turns(
    workspace_root: &Path,
    proofs: &[SubmissionProof],
) -> Option<TerminalTurns> {
    let home = user_home()?;
    find_terminal_turns_in(&home, workspace_root, proofs, true)
}

fn find_terminal_turns_in(
    home: &Path,
    workspace_root: &Path,
    proofs: &[SubmissionProof],
    include_env: bool,
) -> Option<TerminalTurns> {
    if proofs.is_empty() {
        return None;
    }
    let recent = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()?
        .as_secs()
        .saturating_sub(90);
    let mut found = None;
    for (provider, dir) in [
        ("codex", ".codex/sessions"),
        ("claude", ".claude/projects"),
        ("pi", ".pi/agent/sessions"),
    ] {
        let Ok(allowed_root) = home.join(dir).canonicalize() else {
            continue;
        };
        let mut files = Vec::new();
        collect_jsonl_files_recursive(&allowed_root, 0, &mut files);
        files.sort_unstable_by_key(|(mtime, _)| std::cmp::Reverse(*mtime));
        for (_, path) in files
            .into_iter()
            .filter(|(mtime, _)| u64::try_from(*mtime).is_ok_and(|secs| secs >= recent))
            .take(MAX_CANDIDATES_PER_PROVIDER)
        {
            let Ok(path) = path.canonicalize() else {
                continue;
            };
            let conversation = TerminalConversation::Jsonl {
                provider,
                path,
                allowed_root: allowed_root.clone(),
            };
            if let Some(turns) = conversation.read(workspace_root)
                && turns.matches(proofs)
            {
                if found.is_some() {
                    return None;
                }
                found = Some(turns);
            }
        }
    }
    let workspace = normalize_path_key(&workspace_root.to_string_lossy());
    let recent_ms = i64::try_from(recent).unwrap_or(0).saturating_mul(1000);
    let mut seen_dbs = BTreeSet::new();
    for candidate in extra_sessions::opencode_db_candidates_for_home(home, include_env) {
        let Ok(canon_db) = candidate.canonicalize() else {
            continue;
        };
        let Some(allowed_root) = canon_db.parent().and_then(|p| p.canonicalize().ok()) else {
            continue;
        };
        if !canon_db.is_file()
            || !canon_db.starts_with(&allowed_root)
            || !seen_dbs.insert(canon_db.clone())
        {
            continue;
        }
        for session_id in extra_sessions::recent_opencode_v2_sessions(
            &canon_db,
            &workspace,
            recent_ms,
            MAX_CANDIDATES_PER_PROVIDER,
        ) {
            let conversation = TerminalConversation::OpenCode {
                db_path: canon_db.clone(),
                allowed_root: allowed_root.clone(),
                session_id,
            };
            if let Some(turns) = conversation.read(workspace_root)
                && turns.matches(proofs)
            {
                if found.is_some() {
                    return None;
                }
                found = Some(turns);
            }
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn old_codex_picker_resume_resolves_without_a_new_submission() {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let home = std::env::temp_dir().join(format!("ae-codex-resume-{nonce}"));
        let workspace = home.join("work");
        let sessions = home.join(".codex/sessions/2026/01/01");
        fs::create_dir_all(&sessions).unwrap();
        let first = "12345678-1234-1234-1234-123456789012";
        let second = "87654321-4321-4321-4321-210987654321";
        let old_prompt = "Review the saved database migration before releasing";
        let shared_prompt = "Check the saved permission regression fixtures";
        for (id, prompt) in [
            (first, old_prompt),
            (second, "Review a different archived project plan"),
        ] {
            let rows = [
                json!({"type":"session_meta", "payload":{"id":id,"cwd":workspace}}),
                json!({"type":"event_msg","timestamp":"2026-01-01T12:00:00Z","payload":{"type":"user_message","message":prompt}}),
                json!({"type":"event_msg","timestamp":"2026-01-01T12:01:00Z","payload":{"type":"user_message","message":shared_prompt}}),
                json!({"type":"event_msg","payload":{"type":"agent_message","message":"Saved answer"}}),
            ].map(|row| row.to_string()).join("\n");
            let path = sessions.join(format!("rollout-2026-01-01T12-00-00-{id}.jsonl"));
            fs::write(&path, rows).unwrap();
            fs::OpenOptions::new()
                .write(true)
                .open(path)
                .unwrap()
                .set_times(
                    fs::FileTimes::new()
                        .set_modified(SystemTime::now() - Duration::from_secs(3600)),
                )
                .unwrap();
        }
        let (exact, _) = resume_codex_turns_in(&home, &workspace, Some(first), &[], false);
        assert_eq!(exact.unwrap().preview.summary.session_id, first);
        let (by_replay, _) = resume_codex_turns_in(
            &home,
            &workspace,
            None,
            &[(replay_digest(old_prompt), true)],
            false,
        );
        assert_eq!(
            by_replay.unwrap().preview.turns[1]
                .assistant_reply
                .as_deref(),
            Some("Saved answer")
        );
        let (ambiguous, choices) = resume_codex_turns_in(
            &home,
            &workspace,
            None,
            &[(replay_digest(shared_prompt), true)],
            true,
        );
        assert!(ambiguous.is_none());
        assert_eq!(choices.len(), 2);
        assert!(
            choices
                .iter()
                .all(|choice| choice.get("filePath").is_none())
        );
        let (outside_workspace, _) =
            resume_codex_turns_in(&home, &home.join("other"), Some(first), &[], true);
        assert!(outside_workspace.is_none());
        fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn terminal_match_uses_prompt_time_and_workspace_and_refuses_ambiguity() {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let home = std::env::temp_dir().join(format!("ae-terminal-turns-{nonce}"));
        let workspace = home.join("work");
        let sessions = home.join(".codex/sessions");
        fs::create_dir_all(&sessions).unwrap();
        let timestamp = "2026-12-11T21:03:15.123Z";
        let rows = [
            json!({"type":"session_meta", "payload": {"id":"sample","cwd":workspace}}),
            json!({"type":"event_msg","timestamp":timestamp,"payload":{"type":"user_message","message":"Review  the migration"}}),
            json!({"type":"response_item","timestamp":timestamp,"payload":{"type":"message","role":"user","content":[{"text":"Review  the migration"}]}}),
            json!({"type":"event_msg","payload":{"type":"agent_message","message":"Verified, token=exampletoken1234"}}),
        ].map(|row| row.to_string()).join("\n");
        fs::write(sessions.join("one.jsonl"), &rows).unwrap();
        let proof = SubmissionProof {
            digest: prompt_digest("Review the migration"),
            after: "2026-12-11T21:03:14".into(),
            before: "2026-12-11T21:03:20".into(),
        };
        let turns =
            find_terminal_turns_in(&home, &workspace, std::slice::from_ref(&proof), false).unwrap();
        assert_eq!(turns.to_json()["turns"].as_array().unwrap().len(), 1);
        assert_eq!(
            turns.to_json()["turns"][0]["assistantReply"],
            "Verified, [REDACTED]"
        );
        assert!(
            find_terminal_turns_in(&home, &home.join("other"), std::slice::from_ref(&proof), false)
                .is_none()
        );
        let stale = SubmissionProof {
            before: "2026-12-11T21:03:14".into(),
            ..proof.clone()
        };
        assert!(find_terminal_turns_in(&home, &workspace, &[stale], false).is_none());
        fs::write(sessions.join("two.jsonl"), rows).unwrap();
        assert!(find_terminal_turns_in(&home, &workspace, &[proof], false).is_none());
        fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn claude_terminal_history_keeps_recent_turns_and_recorded_reply_segments() {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let home = std::env::temp_dir().join(format!("ae-claude-terminal-turns-{nonce}"));
        let workspace = home.join("work");
        let sessions = home.join(".claude/projects/project");
        fs::create_dir_all(&sessions).unwrap();
        let mut rows = Vec::new();
        for turn in 1..=165 {
            rows.push(json!({
                "type":"user", "cwd":workspace, "sessionId":"claude-fixture",
                "timestamp":"2026-12-11T21:03:15.123Z", "message": {"content": format!("Review change {turn}")}
            }).to_string());
            for text in ["First finding", "Final finding"] {
                rows.push(json!({
                    "type":"assistant", "sessionId":"claude-fixture", "message": {"content":[{"type":"text","text":text}]}
                }).to_string());
            }
        }
        fs::write(sessions.join("fixture.jsonl"), rows.join("\n")).unwrap();
        let proof = SubmissionProof {
            digest: prompt_digest("Review change 165"),
            after: "2026-12-11T21:03:14".into(),
            before: "2026-12-11T21:03:20".into(),
        };
        let turns = find_terminal_turns_in(&home, &workspace, &[proof], false).unwrap();
        assert_eq!(turns.to_json()["conversationId"], "claude:claude-fixture");
        let last = turns.preview.turns.last().unwrap();
        assert_eq!(last.turn_index, 165);
        assert_eq!(
            last.assistant_reply.as_deref(),
            Some("First finding\n\nFinal finding")
        );
        assert_eq!(turns.preview.turns.first().unwrap().turn_index, 6);
        fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn pi_terminal_history_matches_active_branch_and_refuses_ambiguity() {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let home = std::env::temp_dir().join(format!("ae-pi-terminal-turns-{nonce}"));
        let workspace = home.join("work");
        let sessions = home.join(".pi/agent/sessions/project");
        fs::create_dir_all(&sessions).unwrap();
        let rows = [
            json!({"type":"session","id":"pi-sess-1","cwd":workspace}),
            json!({"type":"message","id":"m1","parentId":null,"timestamp":"2026-12-11T21:03:15.250Z","message":{"role":"user","content":"Check Pi branch logic"}}),
            json!({"type":"message","id":"m2","parentId":"m1","timestamp":"2026-12-11T21:03:16.000Z","message":{"role":"assistant","content":[{"type":"text","text":"Abandoned reply"}]}}),
            json!({"type":"message","id":"m3","parentId":"m1","timestamp":"2026-12-11T21:03:17.000Z","message":{"role":"assistant","content":[{"type":"text","text":"Active reply, token=exampletoken1234"}]}}),
        ]
        .map(|row| row.to_string())
        .join("\n");
        fs::write(sessions.join("one.jsonl"), &rows).unwrap();
        let proof = SubmissionProof {
            digest: prompt_digest("Check Pi branch logic"),
            after: "2026-12-11T21:03:14".into(),
            before: "2026-12-11T21:03:20".into(),
        };
        let turns = find_terminal_turns_in(&home, &workspace, std::slice::from_ref(&proof), false).unwrap();
        assert_eq!(turns.to_json()["conversationId"], "pi:pi-sess-1");
        assert_eq!(turns.to_json()["turns"][0]["assistantReply"], "Active reply, [REDACTED]");
        assert!(find_terminal_turns_in(&home, &home.join("other"), std::slice::from_ref(&proof), false).is_none());
        fs::write(sessions.join("two.jsonl"), &rows).unwrap();
        assert!(find_terminal_turns_in(&home, &workspace, &[proof], false).is_none());
        fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn opencode_v2_terminal_history_matches_tracks_revision_and_refuses_ambiguity() {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let home = std::env::temp_dir().join(format!("ae-oc2-terminal-turns-{nonce}"));
        let workspace = home.join("work");
        let db_dir = home.join(".local/share/opencode");
        fs::create_dir_all(&db_dir).unwrap();
        let db_path = db_dir.join("opencode.db");
        let now_ms = i64::try_from(SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_millis()).unwrap();
        let msg_ms = now_ms;
        let msg_rfc = extra_sessions::unix_timestamp_to_rfc3339(msg_ms).unwrap();
        let proof = SubmissionProof {
            digest: prompt_digest("Inspect OpenCode v2 timeline"),
            after: extra_sessions::unix_timestamp_to_rfc3339(msg_ms - 5_000).unwrap()[..19].to_owned(),
            before: extra_sessions::unix_timestamp_to_rfc3339(msg_ms + 5_000).unwrap()[..19].to_owned(),
        };
        let conn = rusqlite::Connection::open(&db_path).unwrap();
        conn.execute_batch(
            "CREATE TABLE session_v2(id TEXT,directory TEXT,title TEXT,time_updated INTEGER,time_archived INTEGER);
             CREATE TABLE session_message(id TEXT,session_id TEXT,type TEXT,seq INTEGER,time_created INTEGER,data TEXT);
             CREATE TABLE session_part(message_id TEXT,session_id TEXT,ordinal INTEGER,type TEXT,data TEXT);",
        )
        .unwrap();
        conn.execute(
            "INSERT INTO session_v2 VALUES('ses_live',?1,'Live task',?2,NULL),('ses_arch',?1,'Archived',?2,?2)",
            (workspace.to_string_lossy().as_ref(), now_ms),
        )
        .unwrap();
        conn.execute(
            "INSERT INTO session_message VALUES('msg_u1','ses_live','user',1,?1,'{\"text\":\"Inspect OpenCode v2 timeline\"}'),('msg_a1','ses_live','assistant',2,?1,'{\"content\":[]}'),('msg_u2','ses_arch','user',1,?1,'{\"text\":\"Inspect OpenCode v2 timeline\"}')",
            [msg_ms],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO session_part VALUES('msg_a1','ses_live',0,'text','{\"text\":\"Part reply, token=exampletoken1234\"}')",
            [],
        )
        .unwrap();
        let turns = find_terminal_turns_in(&home, &workspace, std::slice::from_ref(&proof), false).unwrap();
        assert_eq!(turns.to_json()["conversationId"], "opencode:ses_live");
        assert_eq!(turns.to_json()["turns"][0]["timestamp"], msg_rfc);
        assert_eq!(turns.to_json()["turns"][0]["assistantReply"], "Part reply, [REDACTED]");
        let rev_before = turns.conversation.revision().unwrap();
        conn.execute(
            "INSERT INTO session_part VALUES('msg_a1','ses_live',1,'text','{\"text\":\"More streamed text\"}')",
            [],
        )
        .unwrap();
        let rev_after = turns.conversation.revision().unwrap();
        assert_ne!(rev_before, rev_after);
        assert!(find_terminal_turns_in(&home, &home.join("other"), std::slice::from_ref(&proof), false).is_none());
        conn.execute(
            "INSERT INTO session_v2 VALUES('ses_dup',?1,'Dup',?2,NULL)",
            (workspace.to_string_lossy().as_ref(), now_ms),
        )
        .unwrap();
        conn.execute(
            "INSERT INTO session_message VALUES('msg_u3','ses_dup','user',1,?1,'{\"text\":\"Inspect OpenCode v2 timeline\"}')",
            [msg_ms],
        )
        .unwrap();
        assert!(find_terminal_turns_in(&home, &workspace, &[proof], false).is_none());
        drop(conn);
        fs::remove_dir_all(home).unwrap();
    }
}
