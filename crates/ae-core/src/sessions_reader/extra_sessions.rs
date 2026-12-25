use super::*;
use rusqlite::{Connection, OpenFlags};
use std::collections::HashMap;
use std::time::Duration;

pub(super) fn unix_timestamp_to_rfc3339(raw: i64) -> Option<String> {
    let (secs, millis) = if raw >= 1_000_000_000_000 {
        (raw / 1000, u32::try_from(raw % 1000).ok()?)
    } else if raw >= 1_000_000_000 {
        (raw, 0)
    } else {
        return None;
    };
    let days = secs.div_euclid(86_400);
    let secs_of_day = secs.rem_euclid(86_400);
    let hour = secs_of_day / 3600;
    let minute = (secs_of_day % 3600) / 60;
    let second = secs_of_day % 60;
    // Howard Hinnant's civil_from_days algorithm (UTC Gregorian calendar).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let mut year = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    if month <= 2 {
        year += 1;
    }
    Some(format!(
        "{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}.{millis:03}Z"
    ))
}

fn value_timestamp(v: &Value) -> Option<String> {
    v.get("timestamp").and_then(|ts| {
        ts.as_str()
            .filter(|s| !s.trim().is_empty())
            .map(str::to_owned)
            .or_else(|| ts.as_i64().and_then(unix_timestamp_to_rfc3339))
    })
}

fn preview(
    provider: &str,
    key: &Path,
    id: String,
    cwd: Option<String>,
    time: i64,
    turns: Vec<SessionTurn>,
) -> SessionPreview {
    SessionPreview {
        summary: SessionSummary {
            provider: provider.into(),
            session_id: id,
            file_path: key.display().to_string(),
            cwd,
            title: turns
                .first()
                .map(|t| clip_preview(&t.prompt, 72))
                .unwrap_or_default(),
            last_prompt: turns.last().map(|t| clip_preview(&t.prompt, 120)),
            last_active_secs: time,
            turn_count: turns.last().map_or(0, |t| t.turn_index),
            status: if turns.is_empty() {
                "unsupported_format"
            } else {
                "ok"
            }
            .into(),
            resume_command: None,
        },
        turns,
        touched_files: vec![],
        unsupported_reason: None,
    }
}

#[allow(clippy::too_many_arguments)]
fn message(
    turns: &mut Vec<SessionTurn>,
    count: &mut usize,
    role: &str,
    text: &str,
    id: &str,
    row: usize,
    ts: Option<String>,
    terminal: bool,
) {
    if text.trim().is_empty() {
        return;
    }
    if role == "user" {
        record_turn(turns, count, ts, text, row, terminal);
    } else if role == "assistant"
        && let Some(last) = turns.last_mut()
    {
        record_session_reply(last, text, terminal);
        last.raw_line_end = row;
        last.message_id = Some(id.to_owned());
    }
}

pub(super) fn read_pi_jsonl(path: &Path, terminal: bool) -> SessionPreview {
    let invalid = || {
        unsupported_preview(
            "pi",
            String::new(),
            path,
            file_mtime_secs(path),
            "Invalid Pi session tree",
        )
    };
    let Ok(raw) = fs::read_to_string(path) else {
        return invalid();
    };
    let mut rows = raw
        .lines()
        .filter(|line| !line.trim().is_empty())
        .map(serde_json::from_str::<Value>);
    let Some(Ok(header)) = rows.next() else {
        return invalid();
    };
    let Some(id) = header["id"]
        .as_str()
        .filter(|_| header["type"] == "session")
    else {
        return invalid();
    };
    let mut entries = HashMap::new();
    let mut leaf = None;
    for (i, row) in rows.enumerate() {
        let Ok(v) = row else { return invalid() };
        let Some(key) = v["id"].as_str().map(str::to_owned) else {
            return invalid();
        };
        leaf = Some(key.clone());
        if entries.insert(key, (i + 2, v)).is_some() {
            return invalid();
        }
    }
    // Only ancestors of the current leaf belong to the active conversation.
    let mut branch = vec![];
    while let Some(key) = leaf {
        let Some((n, v)) = entries.remove(&key) else {
            return invalid();
        };
        leaf = v["parentId"].as_str().map(str::to_owned);
        if v["type"] == "message" {
            branch.push((n, v, key));
        }
    }
    let mut turns = vec![];
    let mut count = 0;
    for (n, v, key) in branch.into_iter().rev() {
        let m = &v["message"];
        let text = extract_claude_user_text(m).unwrap_or_default();
        let ts = value_timestamp(&v).or_else(|| value_timestamp(m));
        message(
            &mut turns,
            &mut count,
            m["role"].as_str().unwrap_or_default(),
            &text,
            &key,
            n,
            ts,
            terminal,
        );
    }
    preview(
        "pi",
        path,
        id.into(),
        header["cwd"].as_str().map(str::to_owned),
        file_mtime_secs(path),
        turns,
    )
}

pub(super) fn pi(path: &Path) -> SessionPreview {
    read_pi_jsonl(path, false)
}

// A virtual key is never accepted as a database path. The DB is always the user's fixed local store.
pub fn opencode_session_key(raw: &str) -> Option<&str> {
    raw.strip_prefix("opencode:").filter(|s| {
        s.starts_with("ses_")
            && s.len() > 4
            && s.len() < 128
            && s.bytes()
                .all(|c| c.is_ascii_alphanumeric() || c == b'_' || c == b'-')
    })
}

pub(super) fn opencode_db_candidates_for_home(home: &Path, include_env: bool) -> Vec<PathBuf> {
    let mut candidates = Vec::new();
    let mut push = |p: PathBuf| {
        if !candidates.contains(&p) {
            candidates.push(p);
        }
    };
    if include_env
        && let Some(xdg) = std::env::var_os("XDG_DATA_HOME")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
    {
        push(xdg.join("opencode/opencode.db"));
    }
    push(home.join(".local/share/opencode/opencode.db"));
    #[cfg(windows)]
    if include_env
        && let Some(local_app) = std::env::var_os("LOCALAPPDATA")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
    {
        push(local_app.join("opencode/opencode.db"));
    }
    candidates
}

fn opencode_db_candidates(home: &Path) -> Vec<PathBuf> {
    opencode_db_candidates_for_home(home, true)
}

fn open_opencode_ro(db_path: &Path) -> Option<Connection> {
    let conn = Connection::open_with_flags(db_path, OpenFlags::SQLITE_OPEN_READ_ONLY).ok()?;
    let _ = conn.busy_timeout(Duration::from_millis(200));
    Some(conn)
}

fn db(home: &Path) -> rusqlite::Result<Connection> {
    let candidates = opencode_db_candidates(home);
    let path = candidates
        .iter()
        .find(|p| p.is_file())
        .or_else(|| candidates.first())
        .expect("at least one OpenCode DB candidate");
    Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)
}

fn has_table(conn: &Connection, table: &str) -> bool {
    conn.query_row(
        "SELECT 1 FROM sqlite_master WHERE type='table' AND name=?1 LIMIT 1",
        [table],
        |_| Ok(()),
    )
    .is_ok()
}

fn read_v2_parts(conn: &Connection, session_id: &str, message_id: &str) -> String {
    if !has_table(conn, "session_part") {
        return String::new();
    }
    let Ok(mut stmt) = conn.prepare(
        "SELECT json_extract(data,'$.text') FROM session_part
         WHERE session_id=?1 AND message_id=?2 AND type='text' ORDER BY ordinal",
    ) else {
        return String::new();
    };
    let Ok(rows) = stmt.query_map([session_id, message_id], |r| r.get::<_, Option<String>>(0)) else {
        return String::new();
    };
    rows.flatten()
        .flatten()
        .filter(|s| !s.trim().is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}

fn extract_v2_assistant_text(data: &Value) -> String {
    let Some(arr) = data.get("content").and_then(Value::as_array) else {
        return String::new();
    };
    arr.iter()
        .filter(|item| item.get("type").and_then(Value::as_str) == Some("text"))
        .filter_map(|item| item.get("text").and_then(Value::as_str))
        .filter(|s| !s.trim().is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}

fn read_session_v2(conn: &Connection, id: &str, terminal: bool) -> rusqlite::Result<SessionPreview> {
    let (cwd, title, time): (String, String, i64) = conn.query_row(
        "SELECT directory,coalesce(title,''),time_updated FROM session_v2 WHERE id=?1",
        [id],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
    )?;
    let mut stmt = conn.prepare(
        "SELECT id,type,time_created,data FROM session_message
         WHERE session_id=?1 AND type IN ('user','assistant')
         ORDER BY seq,time_created,id",
    )?;
    let mut rows = stmt.query([id])?;
    let mut turns = vec![];
    let mut count = 0;
    let mut current_reply = String::new();
    while let Some(row) = rows.next()? {
        let msg_id: String = row.get(0)?;
        let msg_type: String = row.get(1)?;
        let time_created: i64 = row.get(2)?;
        let data_raw: String = row.get(3)?;
        let data: Value = serde_json::from_str(&data_raw).unwrap_or(Value::Null);
        if msg_type == "user" {
            let mut text = data["text"].as_str().unwrap_or_default().trim().to_owned();
            if text.is_empty() {
                text = read_v2_parts(conn, id, &msg_id);
            }
            if !text.trim().is_empty() {
                let ts = unix_timestamp_to_rfc3339(time_created);
                record_turn(&mut turns, &mut count, ts, &text, 0, terminal);
                current_reply.clear();
                if let Some(last) = turns.last_mut() {
                    last.message_id = Some(msg_id);
                }
            }
        } else if msg_type == "assistant"
            && let Some(last) = turns.last_mut()
        {
            let mut text = extract_v2_assistant_text(&data);
            if text.is_empty() {
                text = read_v2_parts(conn, id, &msg_id);
            }
            if !text.trim().is_empty() {
                if terminal {
                    record_session_reply(last, &text, true);
                } else {
                    const MAX_OPENCODE_REPLY_CHARS: usize = 24_000;
                    if current_reply.chars().count() < MAX_OPENCODE_REPLY_CHARS {
                        if !current_reply.is_empty() {
                            current_reply.push_str("\n\n");
                        }
                        let remain = MAX_OPENCODE_REPLY_CHARS.saturating_sub(current_reply.chars().count());
                        current_reply.extend(text.trim().chars().take(remain));
                    }
                    last.assistant_reply = Some(preview_message(&current_reply, 2000));
                }
            }
        }
    }
    let mut p = preview(
        "opencode",
        Path::new(&format!("opencode:{id}")),
        id.into(),
        Some(cwd),
        time / 1000,
        turns,
    );
    p.summary.resume_command = Some(format!("opencode --session {id}"));
    if p.summary.title.is_empty() && !title.trim().is_empty() {
        p.summary.title = preview_message(&title, 72);
    }
    Ok(p)
}

fn read_session(conn: &Connection, id: &str, terminal: bool) -> rusqlite::Result<SessionPreview> {
    if has_table(conn, "session_v2") && has_table(conn, "session_message") {
        return read_session_v2(conn, id, terminal);
    }
    let (cwd, time): (String, i64) = conn.query_row(
        "SELECT directory,time_updated FROM session WHERE id=?1",
        [id],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    let mut stmt=conn.prepare("SELECT m.id,json_extract(m.data,'$.role'),json_extract(p.data,'$.text'),m.time_created
        FROM message m JOIN part p ON p.message_id=m.id AND p.session_id=m.session_id
        WHERE m.session_id=?1 AND json_extract(p.data,'$.type')='text'
        AND coalesce(json_extract(p.data,'$.synthetic'),0)=0 AND coalesce(json_extract(p.data,'$.ignored'),0)=0
        ORDER BY m.time_created,m.id,p.id")?;
    let mut rows = stmt.query([id])?;
    let mut turns = vec![];
    let mut count = 0;
    let mut pending: Option<(String, String, String, Option<String>)> = None;
    while let Some(row) = rows.next()? {
        let key: String = row.get(0)?;
        let part: String = row.get(2)?;
        if let Some((prev, _, text, _)) = pending.as_mut()
            && prev == &key
        {
            text.push('\n');
            text.push_str(&part);
            continue;
        }
        if let Some((prev, role, text, ts)) = pending.take() {
            message(&mut turns, &mut count, &role, &text, &prev, 0, ts, terminal)
        }
        let ts = row.get::<_, i64>(3).ok().and_then(unix_timestamp_to_rfc3339);
        pending = Some((key, row.get(1)?, part, ts));
    }
    if let Some((prev, role, text, ts)) = pending {
        message(&mut turns, &mut count, &role, &text, &prev, 0, ts, terminal)
    }
    Ok(preview(
        "opencode",
        Path::new(&format!("opencode:{id}")),
        id.into(),
        Some(cwd),
        time / 1000,
        turns,
    ))
}

pub(super) fn opencode_v2_session_revision(db_path: &Path, session_id: &str) -> Option<String> {
    let conn = open_opencode_ro(db_path)?;
    if !has_table(&conn, "session_v2") || !has_table(&conn, "session_message") {
        return None;
    }
    let (updated, msg_count, max_seq, msg_bytes): (i64, i64, i64, i64) = conn
        .query_row(
            "SELECT s.time_updated,
             (SELECT COUNT(*) FROM session_message m WHERE m.session_id=s.id),
             (SELECT COALESCE(MAX(m.seq),0) FROM session_message m WHERE m.session_id=s.id),
             (SELECT COALESCE(SUM(LENGTH(m.data)),0) FROM session_message m WHERE m.session_id=s.id)
             FROM session_v2 s WHERE s.id=?1 AND s.time_archived IS NULL",
            [session_id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )
        .ok()?;
    let (part_count, part_bytes): (i64, i64) = if has_table(&conn, "session_part") {
        conn.query_row(
            "SELECT COUNT(*), COALESCE(SUM(LENGTH(data)),0) FROM session_part WHERE session_id=?1",
            [session_id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap_or((0, 0))
    } else {
        (0, 0)
    };
    Some(format!(
        "oc2:{updated}:{msg_count}:{max_seq}:{msg_bytes}:{part_count}:{part_bytes}"
    ))
}

pub(super) fn read_opencode_v2_session(
    db_path: &Path,
    session_id: &str,
    terminal: bool,
) -> Option<SessionPreview> {
    let conn = open_opencode_ro(db_path)?;
    if !has_table(&conn, "session_v2") || !has_table(&conn, "session_message") {
        return None;
    }
    conn.query_row(
        "SELECT 1 FROM session_v2 WHERE id=?1 AND time_archived IS NULL LIMIT 1",
        [session_id],
        |_| Ok(()),
    )
    .ok()?;
    read_session_v2(&conn, session_id, terminal).ok()
}

pub(super) fn recent_opencode_v2_sessions(
    db_path: &Path,
    workspace: &str,
    recent_ms: i64,
    limit: usize,
) -> Vec<String> {
    let Some(conn) = open_opencode_ro(db_path) else {
        return Vec::new();
    };
    if !has_table(&conn, "session_v2") || !has_table(&conn, "session_message") {
        return Vec::new();
    }
    let sql_limit = i64::try_from(limit.saturating_mul(4)).unwrap_or(64);
    let Ok(mut stmt) = conn.prepare(
        "SELECT s.id, s.directory FROM session_v2 s
         WHERE s.time_archived IS NULL
           AND (s.time_updated >= ?1 OR EXISTS(
             SELECT 1 FROM session_message m WHERE m.session_id=s.id AND m.time_created >= ?1
           ))
         ORDER BY s.time_updated DESC LIMIT ?2",
    ) else {
        return Vec::new();
    };
    let Ok(rows) = stmt.query_map((recent_ms, sql_limit), |r| {
        Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
    }) else {
        return Vec::new();
    };
    rows.flatten()
        .filter(|(id, dir)| {
            opencode_session_key(&format!("opencode:{id}")).is_some()
                && cwd_matches_workspace(dir, workspace)
        })
        .map(|(id, _)| id)
        .take(limit)
        .collect()
}

pub(super) fn opencode(key: &Path) -> SessionPreview {
    key.to_str()
        .and_then(opencode_session_key)
        .and_then(|id| read_session(&db(&user_home()?).ok()?, id, false).ok())
        .unwrap_or_else(|| {
            unsupported_preview(
                "opencode",
                String::new(),
                key,
                0,
                "Unavailable OpenCode session",
            )
        })
}

pub fn preview_opencode_in_db(db_path: &Path, raw_key: &str) -> SessionPreview {
    let key = Path::new(raw_key);
    opencode_session_key(raw_key)
        .and_then(|id| {
            let conn = Connection::open_with_flags(db_path, OpenFlags::SQLITE_OPEN_READ_ONLY).ok()?;
            read_session(&conn, id, false).ok()
        })
        .unwrap_or_else(|| {
            unsupported_preview(
                "opencode",
                String::new(),
                key,
                0,
                "Unavailable OpenCode session",
            )
        })
}

fn list_opencode_sessions(conn: &Connection, ws: &str, all: bool) -> Vec<SessionSummary> {
    let mut out = Vec::new();
    let is_v2 = has_table(conn, "session_v2") && has_table(conn, "session_message");
    let sql = if is_v2 {
        "SELECT s.id,s.directory,coalesce(s.title,''),s.time_updated,
         (SELECT COUNT(*) FROM session_message m WHERE m.session_id=s.id AND m.type='user')
         FROM session_v2 s WHERE s.time_archived IS NULL ORDER BY s.time_updated DESC LIMIT 120"
    } else {
        "SELECT s.id,s.directory,s.title,s.time_updated,
         (SELECT COUNT(*) FROM message m WHERE m.session_id=s.id AND json_extract(m.data,'$.role')='user')
         FROM session s ORDER BY s.time_updated DESC LIMIT 120"
    };
    let Ok(mut stmt) = conn.prepare(sql) else {
        return out;
    };
    let Ok(rows) = stmt.query_map([], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, String>(2)?,
            r.get::<_, i64>(3)?,
            r.get::<_, i64>(4)?,
        ))
    }) else {
        return out;
    };
    for (id, cwd, title, time, count) in rows.flatten() {
        let key = format!("opencode:{id}");
        if opencode_session_key(&key).is_none() || (!all && !cwd_matches_workspace(&cwd, ws)) {
            continue;
        }
        let resume_command = is_v2.then(|| format!("opencode --session {id}"));
        out.push(SessionSummary {
            provider: "opencode".into(),
            session_id: id,
            file_path: key,
            cwd: Some(cwd),
            title: preview_message(&title, 72),
            last_prompt: None,
            last_active_secs: time / 1000,
            turn_count: usize::try_from(count).unwrap_or(0),
            status: "ok".into(),
            resume_command,
        });
    }
    out
}

pub(super) fn append(
    results: &mut Vec<SessionSummary>,
    home: &Path,
    provider: Option<&str>,
    ws: &str,
    all: bool,
) {
    let accept = |name| provider.is_none() || provider == Some("all") || provider == Some(name);
    if accept("pi") {
        let mut files = vec![];
        collect_jsonl_files_recursive(&home.join(".pi/agent/sessions"), 0, &mut files);
        files.sort_by_key(|x| std::cmp::Reverse(x.0));
        for (_, path) in files.into_iter().take(MAX_SCAN_FILES_PER_PROVIDER) {
            let summary = pi(&path).summary;
            if summary.turn_count > 0
                && (all
                    || summary
                        .cwd
                        .as_deref()
                        .is_some_and(|c| cwd_matches_workspace(c, ws)))
            {
                results.push(summary)
            }
        }
    }
    if accept("opencode") && let Ok(conn) = db(home) {
        results.extend(list_opencode_sessions(&conn, ws, all));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn opencode_parts_are_grouped_and_scoped() {
        assert!(opencode_session_key("opencode:ses_../file").is_none());
        let c = Connection::open_in_memory().unwrap();
        c.execute_batch(r#"CREATE TABLE session(id,directory,time_updated);CREATE TABLE message(id,session_id,time_created,data);CREATE TABLE part(id,session_id,message_id,data);
        INSERT INTO session VALUES('ses_a','/demo',5000);
        INSERT INTO message VALUES('m','ses_a',1,'{"role":"user"}'),('n','ses_a',2,'{"role":"assistant"}');
        INSERT INTO part VALUES(1,'ses_a','m','{"type":"text","text":"hello"}'),(2,'ses_a','m','{"type":"text","text":"world"}'),(3,'ses_b','m','{"type":"text","text":"wrong"}'),(4,'ses_a','n','{"type":"text","text":"ok"}');"#).unwrap();
        let v = read_session(&c, "ses_a", false).unwrap();
        assert_eq!(v.turns.len(), 1);
        assert!(v.turns[0].prompt.contains("world"));
        assert!(!v.turns[0].prompt.contains("wrong"));
        assert_eq!(v.turns[0].assistant_reply.as_deref(), Some("ok"));
    }

    #[test]
    fn opencode_list_reports_user_turn_count_and_filters_workspace() {
        let c = Connection::open_in_memory().unwrap();
        c.execute_batch(
            r#"CREATE TABLE session(id,directory,title,time_updated);
            CREATE TABLE message(id,session_id,time_created,data);
            INSERT INTO session VALUES('ses_a','D:/ws','Task A',5000),('ses_b','D:/other','Task B',4000);
            INSERT INTO message VALUES('m1','ses_a',1,'{"role":"user"}'),('m2','ses_a',2,'{"role":"assistant"}'),('m3','ses_a',3,'{"role":"user"}');"#,
        )
        .unwrap();
        let ws_only = list_opencode_sessions(&c, &normalize_path_key("D:/ws"), false);
        assert_eq!(ws_only.len(), 1);
        assert_eq!(ws_only[0].session_id, "ses_a");
        assert_eq!(ws_only[0].turn_count, 2);
        let all = list_opencode_sessions(&c, &normalize_path_key("D:/ws"), true);
        assert_eq!(all.len(), 2);
        assert_eq!(all[1].turn_count, 0);
    }

    #[test]
    fn opencode_v2_reads_messages_parts_user_ids_and_turn_counts() {
        let c = Connection::open_in_memory().unwrap();
        c.execute_batch(
            r#"CREATE TABLE session_v2(id,directory,title,time_updated,time_archived);
            CREATE TABLE session_message(id,session_id,type,seq,time_created,data);
            CREATE TABLE session_part(message_id,session_id,ordinal,type,data);
            INSERT INTO session_v2 VALUES('ses_v2a','D:/ws','V2 task',9000,NULL);
            INSERT INTO session_message VALUES
              ('msg_u1','ses_v2a','user',1,100,'{"text":"First question"}'),
              ('msg_a1','ses_v2a','assistant',2,200,'{"content":[{"type":"text","text":"Direct answer"}]}'),
              ('msg_u2','ses_v2a','user',3,300,'{"text":"Second question"}'),
              ('msg_a2','ses_v2a','assistant',4,400,'{"content":[]}');
            INSERT INTO session_part VALUES
              ('msg_a2','ses_v2a',0,'text','{"text":"Part fallback answer"}');"#,
        )
        .unwrap();
        let listed = list_opencode_sessions(&c, &normalize_path_key("D:/ws"), false);
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].turn_count, 2);
        assert_eq!(listed[0].resume_command.as_deref(), Some("opencode --session ses_v2a"));

        let prev = read_session(&c, "ses_v2a", false).unwrap();
        assert_eq!(prev.summary.resume_command.as_deref(), Some("opencode --session ses_v2a"));
        assert_eq!(prev.turns.len(), 2);
        assert_eq!(prev.turns[0].message_id.as_deref(), Some("msg_u1"));
        assert_eq!(prev.turns[0].assistant_reply.as_deref(), Some("Direct answer"));
        assert_eq!(prev.turns[1].message_id.as_deref(), Some("msg_u2"));
        assert_eq!(prev.turns[1].assistant_reply.as_deref(), Some("Part fallback answer"));
    }

    #[test]
    fn opencode_db_candidates_include_standard_locations() {
        let home = Path::new(if cfg!(windows) { r"C:\Users\demo" } else { "/home/demo" });
        let candidates = opencode_db_candidates(home);
        assert!(candidates.contains(&home.join(".local/share/opencode/opencode.db")));
        #[cfg(windows)]
        if let Some(local_app) = std::env::var_os("LOCALAPPDATA")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
        {
            assert!(candidates.contains(&local_app.join("opencode/opencode.db")));
        }
    }
    #[test]
    fn pi_ignores_abandoned_branches() {
        let path = std::env::temp_dir().join(format!("trailterm-pi-{}.jsonl", std::process::id()));
        fs::write(&path,r#"{"type":"session","id":"demo"}
{"type":"message","id":"a","parentId":null,"message":{"role":"user","content":"Hello"}}
{"type":"message","id":"b","parentId":"a","message":{"role":"assistant","content":[{"type":"text","text":"wrong"}]}}
{"type":"message","id":"c","parentId":"a","message":{"role":"assistant","content":[{"type":"text","text":"right"}]}}"#).unwrap();
        let v = pi(&path);
        fs::remove_file(&path).unwrap();
        assert_eq!(v.turns[0].message_id.as_deref(), Some("c"));
        assert_eq!(v.turns[0].assistant_reply.as_deref(), Some("right"));
    }

    #[test]
    fn unix_timestamp_to_rfc3339_handles_ms_secs_leap_day_and_small_ints() {
        assert_eq!(unix_timestamp_to_rfc3339(0), None);
        assert_eq!(unix_timestamp_to_rfc3339(100), None);
        assert_eq!(
            unix_timestamp_to_rfc3339(1_700_000_000),
            Some("2023-11-14T22:13:20.000Z".into())
        );
        assert_eq!(
            unix_timestamp_to_rfc3339(1_709_251_199_500),
            Some("2024-02-29T23:59:59.500Z".into())
        );
    }
}
