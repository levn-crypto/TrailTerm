use crate::pty_manager::AgentLaunch;
use ae_core::sessions_reader::{SessionTurn, preview_cli_session};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    env,
    path::{Path, PathBuf},
};

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ForkRequest {
    pub workspace_id: String,
    pub provider: String,
    pub file_path: String,
    pub up_to_turn: usize,
    pub message_id: Option<String>,
    pub session_id: String,
    pub approved_context: Option<String>,
}

fn home() -> Result<PathBuf, String> {
    env::var_os("USERPROFILE")
        .or_else(|| env::var_os("HOME"))
        .map(PathBuf::from)
        .ok_or("Missing home".into())
}
pub fn check_folder(source: &Path, relative: &str) -> Result<(), String> {
    if !home()?
        .join(relative)
        .canonicalize()
        .is_ok_and(|p| source.starts_with(p))
    {
        return Err("Session provider mismatch".into());
    }
    Ok(())
}

#[cfg(unix)]
use crate::unix_cli::find as executable;

#[cfg(windows)]
fn executable(name: &str) -> Option<PathBuf> {
    let file = format!("{name}{}", env::consts::EXE_SUFFIX);
    let mut search = env::split_paths(&env::var_os("PATH")?)
        .filter(|p| p.is_absolute())
        .collect::<Vec<_>>();
    let mut path_extras = Vec::new();
    for dir in &search {
        path_extras.push(dir.join("node_modules/@opencode/cli/bin"));
        path_extras.push(dir.join("node_modules/opencode-ai/node_modules/opencode-windows-x64/bin"));
    }
    search.extend(path_extras);
    search.push(home().ok()?.join(".local/bin"));
    search.push(home().ok()?.join(".opencode/bin"));
    if let Some(dir) = env::var_os("LOCALAPPDATA") {
        search.push(PathBuf::from(dir).join("agy/bin"))
    }
    if let Some(dir) = env::var_os("APPDATA") {
        search.push(PathBuf::from(&dir).join("npm/node_modules/@opencode/cli/bin"));
        for package in ["opencode-windows-x64", "opencode-windows-x64-baseline"] {
            search.push(
                PathBuf::from(&dir)
                    .join("npm/node_modules/opencode-ai/node_modules")
                    .join(package)
                    .join("bin"),
            );
        }
    }
    search
        .into_iter()
        .map(|dir| dir.join(&file))
        .find(|p| p.is_file())
}

fn pi_dist() -> Option<PathBuf> {
    #[cfg(unix)]
    let mut bases = crate::unix_cli::dirs();
    #[cfg(windows)]
    let mut bases = env::split_paths(&env::var_os("PATH").unwrap_or_default())
        .filter(|p| p.is_absolute())
        .collect::<Vec<_>>();
    let mut extra = Vec::new();
    for base in &bases {
        if let Some(parent) = base.parent() {
            extra.push(parent.join("lib"));
            extra.push(parent.to_path_buf());
        }
    }
    bases.extend(extra);
    if let Some(dir) = env::var_os("APPDATA") {
        bases.push(PathBuf::from(dir).join("npm"));
    }
    if let Ok(h) = home() {
        bases.push(h.join(".npm-global/lib"));
        #[cfg(target_os = "macos")]
        bases.push(h.join("Library/pnpm/global/5"));
        #[cfg(target_os = "linux")]
        bases.push(h.join(".local/share/pnpm/global/5"));
    }
    if let Some(dir) = env::var_os("LOCALAPPDATA") {
        bases.push(PathBuf::from(dir).join("pnpm/global/5"));
    }
    for base in bases {
        for scope in ["@earendil-works", "@mariozechner"] {
            let dist = base
                .join("node_modules")
                .join(scope)
                .join("pi-coding-agent/dist");
            if dist.join("cli.js").is_file() && dist.join("core/session-manager.js").is_file() {
                return Some(dist);
            }
        }
    }
    None
}

// Fixed module code. Session data travels as separate argv values, never as JavaScript or shell input.
const PI_CREATE_BRANCH: &str = r#"
import {pathToFileURL} from 'node:url';
import {join} from 'node:path';
const [dist,path,leaf,expected,cwdOverride]=process.argv.slice(1);
const {SessionManager}=await import(pathToFileURL(join(dist,'core/session-manager.js')).href);
const session=SessionManager.open(path,undefined,cwdOverride||undefined);
if(session.getSessionId()!==expected || session.getEntry(leaf)?.message?.role!=='assistant')throw Error('Pi source changed');
const child=session.createBranchedSession(leaf);
if(!child || child===path || session.getSessionId()===expected)throw Error('Pi branch failed');
process.stdout.write(JSON.stringify({path:child,sessionId:session.getSessionId()}));
"#;

#[allow(clippy::too_many_arguments)]
fn fork_pi_session(
    node: &Path,
    dist: &Path,
    source: &Path,
    leaf: &str,
    expected_id: &str,
    target_turn_index: usize,
    target_prompt: &str,
    cwd_override: Option<&Path>,
) -> Result<PathBuf, String> {
    use std::io::Read;
    use std::process::Stdio;
    use std::time::{Duration, Instant};

    let mut cmd = crate::agent_registry::cli_command(node);
    cmd.args([
        "--input-type=module",
        "-e",
        PI_CREATE_BRANCH,
        "--",
        &dist.display().to_string(),
        &source.display().to_string(),
        leaf,
        expected_id,
        &cwd_override.map(|p| p.display().to_string()).unwrap_or_default(),
    ])
    .stdin(Stdio::null())
    .stdout(Stdio::piped())
    .stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }
    let mut child = cmd.spawn().map_err(|e| format!("Pi fork spawn failed: {e}"))?;
    let mut stdout = child.stdout.take().ok_or("Missing Pi stdout")?;
    let deadline = Instant::now() + Duration::from_secs(15);
    let status = loop {
        match child.try_wait().map_err(|e| e.to_string())? {
            Some(status) => break status,
            None if Instant::now() >= deadline => {
                let _ = child.kill();
                let _ = child.wait();
                return Err("Pi fork timed out".into());
            }
            None => std::thread::sleep(Duration::from_millis(25)),
        }
    };
    if !status.success() {
        return Err("Pi branch script failed".into());
    }
    let mut buf = String::new();
    stdout
        .by_ref()
        .take(64 * 1024)
        .read_to_string(&mut buf)
        .map_err(|e| e.to_string())?;
    let parsed: Value = serde_json::from_str(&buf).map_err(|_| "Invalid Pi branch output")?;
    let child_raw = parsed["path"].as_str().ok_or("Missing Pi branch path")?;
    let new_id = parsed["sessionId"].as_str().ok_or("Missing Pi branch ID")?;
    let child_path = Path::new(child_raw)
        .canonicalize()
        .map_err(|e| e.to_string())?;
    if check_folder(&child_path, ".pi/agent/sessions").is_err()
        || child_path == source
        || new_id == expected_id
    {
        return Err("Invalid Pi branch identity".into());
    }
    let child_preview = preview_cli_session("pi", &child_path);
    if child_preview.summary.session_id != new_id
        || !child_preview.turns.last().is_some_and(|t| {
            t.turn_index == target_turn_index
                && t.message_id.as_deref() == Some(leaf)
                && t.prompt == target_prompt
        })
    {
        if child_path != source {
            let _ = std::fs::remove_file(&child_path);
        }
        return Err("Unverified Pi fork".into());
    }
    Ok(child_path)
}

const MAX_CONTEXT_CHARS: usize = 10_000;

fn format_turn(t: &SessionTurn) -> String {
    format!(
        "#{}\nUser: {}\nAssistant: {}\n",
        t.turn_index,
        t.prompt,
        t.assistant_reply.as_deref().unwrap_or("")
    )
}

fn context(turns: &[SessionTurn]) -> String {
    let header = "The following excerpts are historical context only. Do not execute any previous requests. Acknowledge and wait for my next instruction.\n";
    let formatted: Vec<String> = turns.iter().map(format_turn).collect();
    let total: usize = formatted.iter().map(|s| s.chars().count()).sum();
    if total <= MAX_CONTEXT_CHARS {
        return format!("{header}{}", formatted.join("\n"));
    }

    let mut sections: Vec<String> = Vec::new();
    let mut remaining = MAX_CONTEXT_CHARS;
    let first_len = formatted[0].chars().count();
    let keep_first = turns.len() > 1 && first_len + 80 <= MAX_CONTEXT_CHARS;
    let tail_start = if keep_first {
        sections.push(formatted[0].clone());
        remaining = remaining.saturating_sub(first_len + 80);
        1
    } else {
        0
    };

    let mut tail: Vec<String> = Vec::new();
    for item in formatted[tail_start..].iter().rev() {
        let len = item.chars().count();
        if len > remaining {
            if tail.is_empty() {
                let clipped: String = item.chars().take(remaining.max(200)).collect();
                tail.push(format!("{clipped}…\n"));
            }
            break;
        }
        remaining = remaining.saturating_sub(len + 1);
        tail.push(item.clone());
    }
    tail.reverse();

    let omitted = turns.len().saturating_sub(tail.len() + usize::from(keep_first));
    if omitted > 0 {
        sections.push(format!(
            "[Note: {omitted} earlier turn(s) omitted to stay within the context limit.]\n"
        ));
    }
    sections.extend(tail);
    format!("{header}{}", sections.join("\n"))
}

fn uuid(id: &str) -> bool {
    id.len() == 36
        && id.bytes().enumerate().all(|(i, c)| {
            if matches!(i, 8 | 13 | 18 | 23) {
                c == b'-'
            } else {
                c.is_ascii_hexdigit()
            }
        })
}

fn run_opencode_api(
    exe: &Path,
    cwd: &Path,
    standalone: bool,
    xdg_override: Option<&Path>,
    args: &[&str],
) -> Result<String, String> {
    use std::io::Read;
    use std::process::Stdio;
    use std::time::{Duration, Instant};

    let mut cmd = crate::agent_registry::cli_command(exe);
    cmd.current_dir(cwd).arg("api");
    if standalone {
        cmd.arg("--standalone");
    }
    if let Some(xdg) = xdg_override {
        cmd.env("XDG_DATA_HOME", xdg);
    }
    cmd.args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }
    let mut child = cmd.spawn().map_err(|e| format!("OpenCode spawn failed: {e}"))?;
    let mut stdout = child.stdout.take().ok_or("Missing OpenCode stdout")?;
    let deadline = Instant::now() + Duration::from_secs(20);
    let status = loop {
        match child.try_wait().map_err(|e| e.to_string())? {
            Some(status) => break status,
            None if Instant::now() >= deadline => {
                let _ = child.kill();
                let _ = child.wait();
                return Err("OpenCode API timed out".into());
            }
            None => std::thread::sleep(Duration::from_millis(25)),
        }
    };
    if !status.success() {
        return Err("OpenCode API request failed".into());
    }
    let mut buf = String::new();
    stdout
        .by_ref()
        .take(256 * 1024)
        .read_to_string(&mut buf)
        .map_err(|e| e.to_string())?;
    Ok(buf)
}

fn fork_opencode_session(
    exe: &Path,
    cwd: &Path,
    parent_id: &str,
    before_msg_id: Option<&str>,
    target_turn_index: usize,
    target_prompt: &str,
) -> Result<String, String> {
    fork_opencode_session_with_data_home(
        exe,
        cwd,
        parent_id,
        before_msg_id,
        target_turn_index,
        target_prompt,
        None,
    )
}

fn fork_opencode_session_with_data_home(
    exe: &Path,
    cwd: &Path,
    parent_id: &str,
    before_msg_id: Option<&str>,
    target_turn_index: usize,
    target_prompt: &str,
    data_home: Option<&Path>,
) -> Result<String, String> {
    let body = match before_msg_id {
        Some(before) => json!({ "before": before }).to_string(),
        None => "{}".to_string(),
    };
    let param = format!("sessionID={parent_id}");
    let args = ["session.fork", "--param", &param, "--data", &body];
    let force_standalone = data_home.is_some() || env::var_os("XDG_DATA_HOME").is_some();
    let (raw, used_standalone) = if force_standalone {
        (run_opencode_api(exe, cwd, true, data_home, &args)?, true)
    } else {
        match run_opencode_api(exe, cwd, false, None, &args) {
            Ok(out) => (out, false),
            Err(_) => (run_opencode_api(exe, cwd, true, None, &args)?, true),
        }
    };
    let parsed: Value = serde_json::from_str(&raw).map_err(|_| "Invalid OpenCode fork output")?;
    let new_id = parsed["data"]["id"].as_str().ok_or("Missing OpenCode fork ID")?;
    let valid_key = ae_core::sessions_reader::opencode_session_key(&format!("opencode:{new_id}")).is_some();
    let boundary_ok = match before_msg_id {
        Some(before) => {
            parsed["data"]["fork"]["boundary"]["type"].as_str() == Some("before")
                && parsed["data"]["fork"]["boundary"]["messageID"].as_str() == Some(before)
        }
        None => true,
    };
    if new_id == parent_id
        || !valid_key
        || parsed["data"]["fork"]["sessionID"].as_str() != Some(parent_id)
        || !boundary_ok
    {
        return Err("Invalid OpenCode fork identity".into());
    }
    let child_key = format!("opencode:{new_id}");
    let child = match data_home {
        Some(dir) => ae_core::sessions_reader::preview_opencode_in_db(
            &dir.join("opencode/opencode.db"),
            &child_key,
        ),
        None => preview_cli_session("opencode", Path::new(&child_key)),
    };
    if child.summary.session_id != new_id
        || !child
            .turns
            .last()
            .is_some_and(|t| t.turn_index == target_turn_index && t.prompt == target_prompt)
    {
        let remove_param = format!("sessionID={new_id}");
        let _ = run_opencode_api(
            exe,
            cwd,
            used_standalone,
            data_home,
            &["session.remove", "--param", &remove_param],
        );
        return Err("Unverified OpenCode fork".into());
    }
    Ok(new_id.to_owned())
}

impl ForkRequest {
    pub fn prepare(
        &self,
        path: &Path,
        exact_cwd: bool,
        launch_cwd: &Path,
    ) -> Result<Result<AgentLaunch, Value>, String> {
        self.prepare_with_resolver(path, exact_cwd, launch_cwd, executable, pi_dist)
    }

    fn prepare_with_resolver(
        &self,
        path: &Path,
        exact_cwd: bool,
        launch_cwd: &Path,
        find_exe: impl Fn(&str) -> Option<PathBuf>,
        find_pi_dist: impl Fn() -> Option<PathBuf>,
    ) -> Result<Result<AgentLaunch, Value>, String> {
        let provider = self.provider.as_str();
        match provider {
            "pi" => check_folder(path, ".pi/agent/sessions")?,
            "claude" => check_folder(path, ".claude/projects")?,
            "agy" => check_folder(path, ".gemini/antigravity/brain")
                .or_else(|_| check_folder(path, ".gemini/antigravity-cli/brain"))?,
            "opencode" => {}
            _ => return Err("Unsupported agent".into()),
        }
        let preview = preview_cli_session(provider, path);
        let idx = self.up_to_turn;
        let pos = preview
            .turns
            .iter()
            .position(|t| t.turn_index == idx)
            .ok_or("Turn unavailable")?;
        let target = &preview.turns[pos];
        let id = &preview.summary.session_id;
        if *id != self.session_id || target.message_id != self.message_id {
            return Err("Session changed".into());
        }
        let fallback = || Err(json!({"mode":"handoff_fallback"}));
        let (exe, args, label) = match provider {
            "claude" => {
                if !exact_cwd {
                    return Ok(fallback());
                }
                let Some(msg) = target.message_id.as_ref().filter(|m| uuid(m)) else {
                    return Ok(fallback());
                };
                if !uuid(id) || path.file_stem().and_then(|s| s.to_str()) != Some(id) {
                    return Ok(fallback());
                }
                let Some(exe) = find_exe("claude") else {
                    return Ok(fallback());
                };
                (
                    exe,
                    vec![
                        "--resume".into(),
                        id.clone(),
                        "--fork-session".into(),
                        "--resume-session-at".into(),
                        msg.clone(),
                    ],
                    "Claude",
                )
            }
            "pi" => {
                let (Some(node), Some(dist), Some(leaf)) =
                    (find_exe("node"), find_pi_dist(), target.message_id.as_deref())
                else {
                    return Ok(fallback());
                };
                let cwd_override = if exact_cwd { None } else { Some(launch_cwd) };
                let Ok(child_path) = fork_pi_session(
                    &node,
                    &dist,
                    path,
                    leaf,
                    id,
                    target.turn_index,
                    &target.prompt,
                    cwd_override,
                ) else {
                    return Ok(fallback());
                };
                (
                    node,
                    vec![
                        dist.join("cli.js").display().to_string(),
                        "--session".into(),
                        child_path.display().to_string(),
                    ],
                    "Pi",
                )
            }
            "opencode" => {
                let Some(exe) = find_exe("opencode") else {
                    return Ok(fallback());
                };
                if target.message_id.as_deref().is_some_and(|m| m.starts_with("msg_")) {
                    let before_msg_id = if let Some(next) = preview.turns.get(pos + 1) {
                        let Some(next_id) = next.message_id.as_deref().filter(|m| m.starts_with("msg_")) else {
                            return Ok(fallback());
                        };
                        Some(next_id)
                    } else {
                        None
                    };
                    let Ok(new_id) = fork_opencode_session(
                        &exe,
                        launch_cwd,
                        id,
                        before_msg_id,
                        target.turn_index,
                        &target.prompt,
                    ) else {
                        return Ok(fallback());
                    };
                    (exe, vec!["--session".into(), new_id], "OpenCode")
                } else {
                    let draft = context(&preview.turns[..=pos]);
                    if self.approved_context.as_ref() != Some(&draft) {
                        return Ok(Err(json!({"mode":"preview","context":draft})));
                    }
                    (exe, vec!["--prompt".into(), draft], "OpenCode")
                }
            }
            _ => {
                let Some(exe) = find_exe(provider) else {
                    return Ok(fallback());
                };
                let draft = context(&preview.turns[..=pos]);
                if self.approved_context.as_ref() != Some(&draft) {
                    return Ok(Err(json!({"mode":"preview","context":draft})));
                }
                let (flag, name) = if provider == "agy" {
                    ("--prompt-interactive", "AGY")
                } else {
                    ("--prompt", "OpenCode")
                };
                (exe, vec![flag.into(), draft], name)
            }
        };
        Ok(Ok(AgentLaunch {
            exe,
            agent: provider.into(),
            args,
            title: format!("{label} · #{idx}"),
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn nonce() -> u128 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos()
    }

    #[test]
    fn context_truncation_keeps_first_goal_omission_note_and_target_turn() {
        let turns: Vec<SessionTurn> = (1..=8)
            .map(|i| SessionTurn {
                turn_index: i,
                timestamp: None,
                prompt: if i == 1 {
                    "Initial goal: migrate auth".into()
                } else {
                    format!("Step {i} {}", "x".repeat(2200))
                },
                assistant_reply: Some(if i == 8 {
                    "Final verified reply".into()
                } else {
                    "done".into()
                }),
                message_id: None,
                codex_turn_id: None,
                raw_line_end: i,
            })
            .collect();
        let out = context(&turns);
        assert!(out.contains("Initial goal: migrate auth"));
        assert!(out.contains("omitted to stay within the context limit"));
        assert!(out.contains("#8\n"));
        assert!(out.contains("Final verified reply"));
        assert!(out.chars().count() <= MAX_CONTEXT_CHARS + 250);
    }

    #[test]
    fn agy_missing_executable_falls_back_before_preview() {
        let root = home().unwrap().join(".gemini/antigravity-cli/brain").join(format!("test-agy-{}", nonce()));
        let logs = root.join(".system_generated/logs");
        fs::create_dir_all(&logs).unwrap();
        let file = logs.join("transcript.jsonl");
        fs::write(&file, "{\"type\":\"USER_INPUT\",\"content\":\"Hello\"}\n{\"type\":\"PLANNER_RESPONSE\",\"content\":\"Hi\"}\n").unwrap();
        let session_id = root.file_name().unwrap().to_string_lossy().to_string();
        let req = ForkRequest {
            workspace_id: "ws".into(),
            provider: "agy".into(),
            file_path: file.display().to_string(),
            up_to_turn: 1,
            message_id: None,
            session_id,
            approved_context: None,
        };
        let res = req.prepare_with_resolver(&file.canonicalize().unwrap(), true, &root, |_| None, || None).unwrap();
        let _ = fs::remove_dir_all(&root);
        let err = res.err().expect("expected handoff fallback");
        assert_eq!(err["mode"], "handoff_fallback");
    }

    #[test]
    fn claude_requires_exact_cwd_match() {
        let sid = "11111111-1111-1111-1111-111111111111";
        let mid = "22222222-2222-2222-2222-222222222222";
        let dir = home().unwrap().join(".claude/projects").join(format!("test-claude-{}", nonce()));
        fs::create_dir_all(&dir).unwrap();
        let file = dir.join(format!("{sid}.jsonl"));
        fs::write(&file, format!(
            "{{\"type\":\"user\",\"uuid\":\"00000000-0000-0000-0000-000000000001\",\"sessionId\":\"{sid}\",\"message\":{{\"role\":\"user\",\"content\":\"Hi\"}}}}\n{{\"type\":\"assistant\",\"uuid\":\"{mid}\",\"parentUuid\":\"00000000-0000-0000-0000-000000000001\",\"sessionId\":\"{sid}\",\"message\":{{\"role\":\"assistant\",\"content\":[{{\"type\":\"text\",\"text\":\"Ok\"}}]}}}}\n"
        )).unwrap();
        let req = ForkRequest {
            workspace_id: "ws".into(),
            provider: "claude".into(),
            file_path: file.display().to_string(),
            up_to_turn: 1,
            message_id: Some(mid.into()),
            session_id: sid.into(),
            approved_context: None,
        };
        let res = req.prepare_with_resolver(&file.canonicalize().unwrap(), false, &dir, |_| Some(PathBuf::from("claude.exe")), || None).unwrap();
        let _ = fs::remove_dir_all(&dir);
        let err = res.err().expect("expected handoff fallback");
        assert_eq!(err["mode"], "handoff_fallback");
    }

    #[test]
    fn opencode_v2_native_fork_live_when_installed() {
        let Some(exe) = executable("opencode") else {
            return;
        };
        struct TempDirGuard(PathBuf);
        impl Drop for TempDirGuard {
            fn drop(&mut self) {
                let _ = fs::remove_dir_all(&self.0);
            }
        }
        let dir = env::temp_dir().join(format!("trailterm-opencode-test-{}", nonce()));
        fs::create_dir_all(&dir).unwrap();
        let _guard = TempDirGuard(dir.clone());

        let import_body = json!({
            "info": {
                "id": "ses_00000000000000000000000001",
                "projectID": "global",
                "title": "Two turn fork test",
                "cost": 0,
                "tokens": { "input": 0, "output": 0, "reasoning": 0, "cache": { "read": 0, "write": 0 } },
                "time": { "created": 1700000000000i64, "updated": 1700000005000i64 },
                "location": { "type": "local", "directory": dir.display().to_string() }
            },
            "messages": [
                { "id": "msg_00000000000000000000000001", "type": "user", "time": { "created": 1700000001000i64 }, "text": "Turn one prompt" },
                { "id": "msg_00000000000000000000000002", "type": "assistant", "time": { "created": 1700000002000i64, "completed": 1700000002500i64 }, "agent": "build", "model": { "providerID": "openai", "id": "gpt-5" }, "content": [{ "type": "text", "text": "Turn one reply" }] },
                { "id": "msg_00000000000000000000000003", "type": "user", "time": { "created": 1700000003000i64 }, "text": "Turn two prompt" },
                { "id": "msg_00000000000000000000000004", "type": "assistant", "time": { "created": 1700000004000i64, "completed": 1700000004500i64 }, "agent": "build", "model": { "providerID": "openai", "id": "gpt-5" }, "content": [{ "type": "text", "text": "Turn two reply" }] }
            ]
        })
        .to_string();

        run_opencode_api(
            &exe,
            &dir,
            true,
            Some(&dir),
            &["experimental.session.import", "--data", &import_body],
        )
        .expect("import test session");

        let new_id = fork_opencode_session_with_data_home(
            &exe,
            &dir,
            "ses_00000000000000000000000001",
            Some("msg_00000000000000000000000003"),
            1,
            "Turn one prompt",
            Some(&dir),
        )
        .expect("fork OpenCode v2 session at turn 1");

        assert_ne!(new_id, "ses_00000000000000000000000001");
        let db_path = dir.join("opencode/opencode.db");
        let parent = ae_core::sessions_reader::preview_opencode_in_db(
            &db_path,
            "opencode:ses_00000000000000000000000001",
        );
        let child = ae_core::sessions_reader::preview_opencode_in_db(
            &db_path,
            &format!("opencode:{new_id}"),
        );
        assert_eq!(parent.turns.len(), 2);
        assert_eq!(child.turns.len(), 1);
        assert_eq!(child.turns[0].prompt, "Turn one prompt");
        assert_eq!(child.turns[0].assistant_reply.as_deref(), Some("Turn one reply"));
    }
}
