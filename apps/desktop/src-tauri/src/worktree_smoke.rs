//! Exercise two native terminals and their real MCP children in separate linked trees.

use crate::commands::{HostState, SaveInput, open_document_for_smoke, save_and_refresh_bound};
use crate::pty_manager::{PtySessionDto, create_bound_terminal};
use crate::workspace_ops::open_local_workspace_sync;
use ae_core::storage::StorageDb;
use ae_core::worktree::{create_worktree, display_path};
use serde_json::{Value, json};
use std::fs;
use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant};

fn git(root: &Path, args: &[&str]) -> Result<(), String> {
    let status = Command::new("git")
        .current_dir(root)
        .args([
            "-c",
            "core.hooksPath=/dev/null",
            "-c",
            "core.autocrlf=false",
        ])
        .args(args)
        .output()
        .map_err(|e| e.to_string())?;
    if !status.status.success() {
        return Err(String::from_utf8_lossy(&status.stderr).into_owned());
    }
    Ok(())
}

fn wait_for<T>(mut read: impl FnMut() -> Option<T>, what: &str) -> Result<T, String> {
    let started = Instant::now();
    loop {
        if let Some(value) = read() {
            return Ok(value);
        }
        if started.elapsed() >= Duration::from_secs(12) {
            return Err(format!("Timed out waiting for {what}"));
        }
        std::thread::sleep(Duration::from_millis(75));
    }
}

fn type_command(state: &HostState, pty: &PtySessionDto, command: &str) -> Result<(), String> {
    let enter = if cfg!(windows) { "\r\n" } else { "\n" };
    state
        .pty
        .write_raw(&pty.session_id, &format!("{command}{enter}"))
}

fn write_agent_file(state: &HostState, pty: &PtySessionDto, name: &str) -> Result<(), String> {
    let command = match pty.shell.as_str() {
        "pwsh" | "powershell" => format!(
            "Set-Content -LiteralPath app.py -Value 'def {name}(): return 7' -Encoding ascii"
        ),
        "cmd" => format!("echo def {name}^(^): return 7>app.py"),
        _ => format!("printf '%s\\n' 'def {name}(): return 7' > app.py"),
    };
    type_command(state, pty, &command)
}

fn request(
    state: &HostState,
    pty: &PtySessionDto,
    root: &Path,
    arguments: Value,
) -> Result<Value, String> {
    let input = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "tools/call",
        "params": { "name": "get_project_overview", "arguments": arguments },
    });
    fs::write(root.join("request.json"), format!("{input}\n")).map_err(|e| e.to_string())?;
    let reply = root.join("reply.json");
    let command = match pty.shell.as_str() {
        "pwsh" | "powershell" => {
            "Get-Content -LiteralPath request.json | & $env:AE_PROXY_BIN --stdio | Set-Content -LiteralPath reply.json -Encoding ascii"
        }
        "cmd" => "type request.json | \"%AE_PROXY_BIN%\" --stdio > reply.json",
        _ => "cat request.json | \"$AE_PROXY_BIN\" --stdio > reply.json",
    };
    type_command(state, pty, command)?;
    let parsed = wait_for(
        || serde_json::from_str::<Value>(&fs::read_to_string(&reply).ok()?).ok(),
        "MCP reply",
    )?;
    fs::remove_file(reply).map_err(|e| e.to_string())?;
    Ok(parsed)
}

pub fn run(state: &HostState) -> Result<Value, String> {
    let root = state.session_dir.join("worktree-smoke").join("primary");
    fs::create_dir_all(&root).map_err(|e| e.to_string())?;
    git(&root, &["init", "--initial-branch=main", "-q"])?;
    fs::write(root.join("app.py"), "def base(): return 1\n").map_err(|e| e.to_string())?;
    git(&root, &["add", "--", "app.py"])?;
    git(
        &root,
        &[
            "-c",
            "user.email=ae@example.invalid",
            "-c",
            "user.name=AEditor",
            "-c",
            "commit.gpgSign=false",
            "commit",
            "-qm",
            "worktree fixture",
        ],
    )?;
    let a = create_worktree(&root, "agent-a", "HEAD", None).map_err(|e| e.message)?;
    let b = create_worktree(&root, "agent-b", "HEAD", None).map_err(|e| e.message)?;

    let recent = [
        display_path(&root.join("missing-recent-workspace")),
        display_path(&a),
        display_path(&b),
    ];
    if !crate::workspace_ops::restore_workspace_from_recent(state, &recent)
        || !ae_core::worktree::is_current_worktree(&state.active_workspace().1, &a)
    {
        return Err("Startup did not restore the first available recent workspace".into());
    }
    let (a_id, _, a_db) = state.active_workspace();
    let a_terminal = create_bound_terminal(state, None, None, None, None, Some(a_id.clone()))?;
    open_local_workspace_sync(state, &display_path(&b))?;
    let (b_id, _, b_db) = state.active_workspace();
    let b_terminal = create_bound_terminal(state, None, None, None, None, Some(b_id.clone()))?;
    if cfg!(windows) {
        for terminal in [&a_terminal, &b_terminal] {
            // In the GUI xterm answers ConPTY's cursor-position query.
            state.pty.write_raw(&terminal.session_id, "\x1b[1;1R")?;
        }
        std::thread::sleep(Duration::from_millis(500));
    }
    if a_id == b_id || a_db == b_db || a_terminal.cwd == b_terminal.cwd {
        return Err(
            "Worktree isolation did not allocate separate workspace IDs, databases and PTYs".into(),
        );
    }

    let b_document = open_document_for_smoke(state, "app.py")?;
    let stale = SaveInput {
        relative_path: "app.py".into(),
        expected_hash: b_document.base_hash,
        document_revision: b_document.document_revision,
        text: "def should_not_be_written(): return 9\n".into(),
    };
    if save_and_refresh_bound(state, stale, Some(&a_id)).is_ok() {
        return Err("A save bound to the other worktree was accepted".into());
    }
    write_agent_file(state, &a_terminal, "agent_a")?;
    write_agent_file(state, &b_terminal, "agent_b")?;
    for (path, expected, terminal) in [
        (&a, "def agent_a()", &a_terminal),
        (&b, "def agent_b()", &b_terminal),
    ] {
        wait_for(
            || {
                fs::read_to_string(path.join("app.py"))
                    .ok()?
                    .starts_with(expected)
                    .then_some(())
            },
            expected,
        )
        .map_err(|error| {
            let output = state
                .pty
                .get_recent_output(&terminal.session_id)
                .unwrap_or_default();
            let output = ae_core::sessions_reader::redact_secrets(&output);
            format!(
                "{error}. Terminal tail: {}",
                &output[output.ceil_char_boundary(output.len().saturating_sub(360))..]
            )
        })?;
    }
    if fs::read_to_string(root.join("app.py")).map_err(|e| e.to_string())?
        != "def base(): return 1\n"
    {
        return Err("Parallel terminal updates changed the primary checkout".into());
    }

    crate::watcher::scan_and_flush_now(state, true);
    let switched = open_local_workspace_sync(state, &display_path(&a))?;
    if switched["workspaceId"] != a_id {
        return Err("Returning to a worktree changed its workspace ID".into());
    }
    for (db_path, id, label) in [(a_db, &a_id, "app.agent_a"), (b_db, &b_id, "app.agent_b")] {
        let db = StorageDb::open_read_only(&db_path.ok_or("Worktree has no SQLite database")?)
            .map_err(|e| e.message)?;
        let graph = ae_core::graph::load_head_graph(&db, id).map_err(|e| e.message)?;
        if !graph.nodes.values().any(|node| node.label == label) {
            return Err(format!("The workspace index does not contain {label}"));
        }
    }

    for (pty, path, workspace) in [(&a_terminal, &a, &a_id), (&b_terminal, &b, &b_id)] {
        let response = request(state, pty, path, json!({}))?;
        let content = response["result"]["content"][0]["text"]
            .as_str()
            .ok_or("Missing MCP content")?;
        let overview: Value = serde_json::from_str(content).map_err(|e| e.to_string())?;
        if response["result"]["isError"] != false || overview["workspace_id"] != *workspace {
            return Err("An MCP child was routed to the wrong workspace".into());
        }
    }
    let rejected = request(state, &b_terminal, &b, json!({ "workspace_id": a_id }))?;
    if rejected["result"]["isError"] != true {
        return Err("An MCP child was allowed to query another workspace".into());
    }
    let compared = ae_core::worktree::open_worktree_path(&a, &b).map_err(|error| error.message)?;
    let target = "refs/heads/main";
    let summary =
        ae_core::worktree::compare::summarize(&compared, target).map_err(|error| error.message)?;
    let expected = (
        summary["headCommit"]
            .as_str()
            .ok_or("Missing worktree HEAD")?,
        summary["targetCommit"]
            .as_str()
            .ok_or("Missing target HEAD")?,
    );
    let preview = ae_core::worktree::compare::file_diff(
        &compared,
        target,
        expected,
        ae_core::worktree::compare::DiffScope::Unstaged,
        "app.py",
    )
    .map_err(|error| error.message)?;
    if !preview.to_string().contains("def agent_b()") || state.active_workspace().0 != a_id {
        return Err("Comparing a background worktree displayed the wrong checkout or switched the workspace".into());
    }
    git(&a, &["add", "--", "app.py"])?;
    git(
        &a,
        &[
            "-c",
            "user.name=AEditor",
            "-c",
            "user.email=smoke@example.invalid",
            "-c",
            "commit.gpgSign=false",
            "commit",
            "-qm",
            "agent-a change",
        ],
    )?;
    let preview =
        ae_core::worktree::merge::preview(&a, &a, "refs/heads/main").map_err(|e| e.message)?;
    let confirmation = preview["confirmation"]
        .as_str()
        .ok_or_else(|| format!("Fast-forward unavailable: {preview}"))?;
    let result = ae_core::worktree::merge::fast_forward(&a, &a, "refs/heads/main", confirmation)
        .map_err(|e| e.message)?;
    if preview["sourceCommit"] != result.commit
        || preview["incomingCount"] != 1
        || !fs::read_to_string(root.join("app.py"))
            .map_err(|e| e.to_string())?
            .starts_with("def agent_a()")
        || !fs::read_to_string(b.join("app.py"))
            .map_err(|e| e.to_string())?
            .starts_with("def agent_b()")
        || state.active_workspace().0 != a_id
    {
        return Err("Fast-forward changed an unrelated worktree or switched the workspace".into());
    }
    git(&b, &["add", "--", "app.py"])?;
    git(
        &b,
        &[
            "-c",
            "user.name=AEditor",
            "-c",
            "user.email=smoke@example.invalid",
            "-c",
            "commit.gpgSign=false",
            "commit",
            "-qm",
            "agent-b change",
        ],
    )?;
    use ae_core::worktree::merge::session::{self, Action};
    let begin = || {
        let preview =
            ae_core::worktree::merge::preview(&a, &b, "refs/heads/main").map_err(|e| e.message)?;
        let confirmation = preview["confirmation"]
            .as_str()
            .ok_or_else(|| "Regular merge unavailable".to_string())?;
        let (target, progress) =
            session::begin(&a, &b, "refs/heads/main", confirmation).map_err(|e| e.message)?;
        if progress.conflicts != 1 || !ae_core::worktree::is_current_worktree(&root, &target) {
            return Err("Expected one conflict in the background target".to_string());
        }
        Ok(progress)
    };
    let progress = begin()?;
    let restored = session::complete(&root, &progress.id, Action::Abort).map_err(|e| e.message)?;
    if restored != result.commit {
        return Err("Aborting the regular merge did not restore the target commit".into());
    }
    let progress = begin()?;
    open_local_workspace_sync(state, &display_path(&root))?;
    let doc = open_document_for_smoke(state, "app.py")?;
    if ae_core::git_ops::conflict::parse_conflict_blocks(&doc.text).len() != 1 {
        return Err("The target editor did not open the conflicted file".into());
    }
    let expected = "def agent_a(): return 1\ndef agent_b(): return 2\n";
    let (target_ws, _, _) = state.active_workspace();
    save_and_refresh_bound(
        state,
        SaveInput {
            relative_path: "app.py".into(),
            expected_hash: doc.base_hash,
            document_revision: doc.document_revision,
            text: expected.into(),
        },
        Some(&target_ws),
    )?;
    session::stage_resolution(&root, &progress.id, "app.py").map_err(|e| e.message)?;
    git(&root, &["config", "--local", "user.name", "AEditor"])?;
    git(
        &root,
        &["config", "--local", "user.email", "smoke@example.invalid"],
    )?;
    let merged = session::complete(&root, &progress.id, Action::Finish).map_err(|e| e.message)?;
    if merged == restored || session::status(&root).map_err(|e| e.message)?.is_some() {
        return Err("Finishing the regular merge did not create a commit".into());
    }
    let cleanup_storage = root.parent().ok_or("Missing worktree smoke directory")?;
    let request = b.join("request.json");
    if request.is_file() {
        fs::rename(&request, cleanup_storage.join("session-input.json"))
            .map_err(|e| e.to_string())?;
    }
    let base = "refs/heads/main";
    let blocked = crate::workspace_ops::preview_worktree_cleanup(state, &target_ws, &b, base)?;
    if blocked["state"] != "terminalActive" || !blocked["confirmation"].is_null() {
        return Err(format!(
            "An active terminal should block cleanup, got {}",
            blocked["state"]
        ));
    }
    state.pty.close_session(&a_terminal.session_id)?;
    state.pty.close_session(&b_terminal.session_id)?;
    if state
        .session_hub
        .lock()
        .map_err(|_| "Session hub unavailable")?
        .sessions
        .list_sessions()
        .iter()
        .any(|session| session.active)
    {
        return Err("Closing a worktree terminal did not revoke its MCP session".into());
    }
    let preview = crate::workspace_ops::preview_worktree_cleanup(state, &target_ws, &b, base)?;
    let confirmation = preview["confirmation"]
        .as_str()
        .ok_or_else(|| format!("Cleanup unavailable: {}", preview["state"]))?;
    let recycle = cleanup_storage.join("recycled-agent-b");
    let removed = crate::workspace_ops::cleanup_worktree(
        state,
        &target_ws,
        &b,
        base,
        confirmation,
        |path| {
            fs::rename(path, &recycle).map_err(|e| {
                ae_domain::error::DomainError::new(
                    ae_domain::error::ErrorCode::StorageError,
                    e.to_string(),
                )
            })
        },
    )?;
    if removed["registrationRemoved"] != true || b.exists() || !recycle.join("app.py").exists() {
        return Err(
            "Worktree cleanup did not preserve its contents or clear its registration".into(),
        );
    }
    git(
        &root,
        &["show-ref", "--quiet", "--verify", "refs/heads/agent-b"],
    )?;
    let hub = state
        .session_hub
        .lock()
        .map_err(|_| "Session hub unavailable")?;
    if hub.active_workspace_id != target_ws || hub.workspaces.contains_key(&b_id) {
        return Err(
            "Worktree cleanup changed the active workspace or kept a stale workspace entry".into(),
        );
    }
    Ok(json!({
        "worktreeSmoke": true,
        "restoredRecentWorkspace": true,
        "isolatedPtyWrites": true,
        "separateSnapshotDatabases": true,
        "mcpRetainedWorkspaceAfterSwitch": true,
        "crossWorkspaceSaveAndMcpRejected": true,
        "comparedBackgroundWorktreeWithoutSwitching": true,
        "fastForwardedBackgroundTargetWithoutSwitching": true,
        "resolvedAndAbortedDivergedMerge": true,
        "cleanedMergedWorktreeAfterTerminalClosed": true,
        "terminalCredentialsRevoked": true,
    }))
}
