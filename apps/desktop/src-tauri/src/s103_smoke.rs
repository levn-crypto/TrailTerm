//! S1-03 end-to-end verification harness (`--s1-03-smoke <ae_proxy_exe>`).
//! Exercises multi-workspace isolation, real `ae-proxy --stdio` over loopback IPC, all 7 MCP tools,
//! snapshot-pinned pagination across S1->S2, Context review/stale/UNKNOWN recovery, approved body
//! edit + Git Diff + Snapshot B, UI switch isolation, revocation, disconnect (`CORE_UNAVAILABLE`),
//! Controlled Test Runner alignment, and desensitized NDJSON audit under a single `run_id`.

use crate::session::{CoreLoopbackServer, SessionHub, WorkspaceEntry, terminate_process_tree};
use ae_core::git_diff::collect_workspace_git_diff;
use ae_core::python::{PythonIndexOptions, PythonIndexer};
use ae_core::runner::manifest::compute_input_manifest;
use ae_core::runner::service::ControlledTestRunner;
use ae_core::runner::{RunStatus, TestSpec, TestStatus};
use ae_core::storage::StorageDb;
use serde_json::{Value, json};
use std::collections::BTreeSet;
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::{Arc, Mutex};

struct ProxyClient {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
    next_id: u64,
}

impl Drop for ProxyClient {
    fn drop(&mut self) {
        let pid = self.child.id();
        let _ = self.child.kill();
        terminate_process_tree(pid);
        let _ = self.child.wait();
    }
}

impl ProxyClient {
    fn spawn(proxy_exe: &Path, endpoint: &str, token: &str, audit_path: &Path) -> Result<Self, String> {
        let mut cmd = Command::new(proxy_exe);
        cmd.arg("--stdio")
            .env_clear()
            .env("AE_CORE_ENDPOINT", endpoint)
            .env("AE_SESSION_TOKEN", token)
            .env("AE_AUDIT_LOG", audit_path)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        for key in ["SystemRoot", "TEMP", "TMP", "TMPDIR"] {
            if let Some(val) = std::env::var_os(key) {
                cmd.env(key, val);
            }
        }
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(0x0800_0000);
        }
        let mut child = cmd.spawn().map_err(|e| format!("spawn ae-proxy failed: {e}"))?;
        let stdin = child.stdin.take().ok_or("missing proxy stdin")?;
        let stdout = BufReader::new(child.stdout.take().ok_or("missing proxy stdout")?);
        Ok(Self { child, stdin, stdout, next_id: 1 })
    }

    fn rpc(&mut self, method: &str, params: Value) -> Result<Value, String> {
        let id = self.next_id;
        self.next_id += 1;
        let msg = json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params });
        writeln!(self.stdin, "{msg}").and_then(|_| self.stdin.flush()).map_err(|e| e.to_string())?;
        let mut line = String::new();
        let n = self.stdout.read_line(&mut line).map_err(|e| e.to_string())?;
        if n == 0 {
            return Err("proxy closed stdout unexpectedly".into());
        }
        serde_json::from_str(&line).map_err(|e| format!("non-JSON proxy stdout: {e} ({line})"))
    }

    fn call_tool(&mut self, name: &str, arguments: Value) -> Result<(bool, Value), String> {
        let resp = self.rpc("tools/call", json!({ "name": name, "arguments": arguments }))?;
        let is_err = resp["result"]["isError"].as_bool().unwrap_or(true);
        let text = resp["result"]["content"][0]["text"]
            .as_str()
            .ok_or_else(|| format!("missing tool content in {resp}"))?;
        let parsed: Value = serde_json::from_str(text).map_err(|e| e.to_string())?;
        Ok((!is_err, parsed))
    }
}

fn copy_dir(src: &Path, dst: &Path) -> Result<(), String> {
    fs::create_dir_all(dst).map_err(|e| e.to_string())?;
    for entry in fs::read_dir(src).map_err(|e| e.to_string())? {
        let entry = entry.map_err(|e| e.to_string())?;
        let to = dst.join(entry.file_name());
        if entry.file_type().map_err(|e| e.to_string())?.is_dir() {
            copy_dir(&entry.path(), &to)?;
        } else {
            fs::copy(entry.path(), to).map_err(|e| e.to_string())?;
        }
    }
    Ok(())
}

fn git_init_and_commit(dir: &Path) -> Result<(), String> {
    for args in [
        &["init", "-q"][..],
        &["config", "user.name", "S1-03 Smoke"][..],
        &["config", "user.email", "s103@local.test"][..],
        &["add", "."][..],
        &["commit", "-q", "-m", "baseline"][..],
    ] {
        let mut cmd = Command::new("git");
        cmd.current_dir(dir).args(args).stdout(Stdio::null()).stderr(Stdio::null());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(0x0800_0000);
        }
        let st = cmd.status().map_err(|e| format!("git {:?} failed: {e}", args))?;
        if !st.success() {
            return Err(format!("git {:?} exited with {st}", args));
        }
    }
    Ok(())
}

pub fn run_s1_03_smoke(repo_root: &Path, proxy_exe: &Path) -> Result<Value, String> {
    if !proxy_exe.is_file() {
        return Err(format!("ae-proxy binary not found: {}", proxy_exe.display()));
    }
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis();
    let run_id = format!("s1-03-run-{nonce}-{}", std::process::id());
    let temp_base = std::env::temp_dir()
        .canonicalize()
        .map_err(|e| format!("resolve temp_dir failed: {e}"))?;
    let work = temp_base.join(&run_id);
    let ws_a = work.join("ws-alpha");
    let ws_b = work.join("ws-beta");
    copy_dir(&repo_root.join("tests/fixtures/python/minimal"), &ws_a)?;
    copy_dir(&repo_root.join("tests/fixtures/python/inventory"), &ws_b)?;
    git_init_and_commit(&ws_a)?;

    let db_a_path = work.join("alpha.sqlite");
    let db_b_path = work.join("beta.sqlite");
    let core_audit = work.join("core-audit.ndjson");
    let proxy_audit_a = work.join("proxy-a-audit.ndjson");
    let proxy_audit_b = work.join("proxy-b-audit.ndjson");

    // 1. Index Workspace A (Snapshot A) and Workspace B
    let opts_a = PythonIndexOptions {
        workspace_id: "ws-alpha".into(),
        lineage: "workspace-lineage".into(),
        source_root: ".".into(),
        skip_paths: BTreeSet::new(),
    };
    let opts_b = PythonIndexOptions {
        workspace_id: "ws-beta".into(),
        lineage: "workspace-lineage".into(),
        source_root: ".".into(),
        skip_paths: BTreeSet::new(),
    };
    let mut idx_a = PythonIndexer::new().map_err(|e| e.to_envelope_json())?;
    let mut idx_b = PythonIndexer::new().map_err(|e| e.to_envelope_json())?;
    let snap_a1 = idx_a.index_workspace(&ws_a, &opts_a).map_err(|e| e.to_envelope_json())?;
    let snap_b1 = idx_b.index_workspace(&ws_b, &opts_b).map_err(|e| e.to_envelope_json())?;
    let mut db_a = StorageDb::open_read_write(&db_a_path).map_err(|e| e.to_envelope_json())?;
    let p_a1 = db_a
        .publish_snapshot(&snap_a1.to_publish_request(Some(1), None, vec![], vec![]))
        .map_err(|e| e.to_envelope_json())?;
    let mut db_b = StorageDb::open_read_write(&db_b_path).map_err(|e| e.to_envelope_json())?;
    let _p_b1 = db_b
        .publish_snapshot(&snap_b1.to_publish_request(Some(1), None, vec![], vec![]))
        .map_err(|e| e.to_envelope_json())?;
    drop(db_b);

    // 2. Start CoreLoopbackServer with Workspace A + Workspace B and spawn two real ae-proxy processes
    let mut hub = SessionHub::new(
        WorkspaceEntry {
            workspace_id: "ws-alpha".into(),
            label: "Workspace Alpha".into(),
            root_path: ws_a.clone(),
            db_path: db_a_path.clone(),
        },
        core_audit.clone(),
    );
    hub.workspaces.insert(
        "ws-beta".into(),
        WorkspaceEntry {
            workspace_id: "ws-beta".into(),
            label: "Workspace Beta".into(),
            root_path: ws_b.clone(),
            db_path: db_b_path.clone(),
        },
    );
    let (sess_a, tok_a) = hub.sessions.create_session("ws-alpha").map_err(|e| e.to_envelope_json())?;
    let (_sess_b, tok_b) = hub.sessions.create_session("ws-beta").map_err(|e| e.to_envelope_json())?;
    let hub_arc = Arc::new(Mutex::new(hub));
    let server = CoreLoopbackServer::start(hub_arc.clone())?;
    let endpoint = server.addr.to_string();

    let mut proxy_a = ProxyClient::spawn(proxy_exe, &endpoint, &tok_a, &proxy_audit_a)?;
    let mut proxy_b = ProxyClient::spawn(proxy_exe, &endpoint, &tok_b, &proxy_audit_b)?;

    let init_a = proxy_a.rpc("initialize", json!({}))?;
    if init_a["result"]["serverInfo"]["name"] != "ae-proxy" {
        return Err("Unexpected ae-proxy initialize response".into());
    }
    let tools_list = proxy_a.rpc("tools/list", json!({}))?;
    let advertised = tools_list["result"]["tools"].as_array().ok_or("Expected an MCP tools array")?;
    let names: Vec<_> = advertised.iter().map(|tool| tool["name"].as_str().unwrap_or_default()).collect();
    if names != ae_core::semantic::TOOL_NAMES {
        return Err(format!("Unexpected MCP tool names or order: {names:?}"));
    }

    // 3. Query overview, status, search (page 1 on Snapshot A), symbol, source, callers, callees
    let (ok_ov, ov) = proxy_a.call_tool("get_project_overview", json!({}))?;
    if !ok_ov || ov["snapshot_id"] != p_a1.snapshot_id {
        return Err("get_project_overview failed".into());
    }
    let (ok_p1, page1) = proxy_a.call_tool("search_symbols", json!({ "query": "pkg", "limit": 2 }))?;
    if !ok_p1 || page1["truncated"] != true {
        return Err("search_symbols page 1 failed".into());
    }
    let s1_cursor = page1["next_cursor"].as_str().ok_or("missing S1 next_cursor")?.to_string();
    let add_before = snap_a1.nodes.iter().find(|n| n.qualified_name == "pkg.math_ops.add").ok_or("missing add")?;
    let total_before = snap_a1.nodes.iter().find(|n| n.qualified_name == "pkg.service.total").ok_or("missing total")?;
    let (ok_src, src1) = proxy_a.call_tool("get_symbol_source", json!({ "identity_id": add_before.identity_id }))?;
    let (ok_callers, callers1) = proxy_a.call_tool("get_callers", json!({ "identity_id": add_before.identity_id, "hops": 2 }))?;
    let (ok_callees, callees1) = proxy_a.call_tool("get_callees", json!({ "identity_id": total_before.identity_id, "hops": 1 }))?;
    if !ok_src || !src1["data"]["text"].as_str().unwrap_or("").contains("return a + b")
        || !ok_callers || callers1["data"]["edges"].as_array().map(Vec::len).unwrap_or(0) < 2
        || !ok_callees || callees1["data"]["edges"].as_array().map(Vec::len).unwrap_or(0) < 1
    {
        return Err("Source or bidirectional callers/callees check failed".into());
    }

    // 4. Context Draft -> Review -> Claim -> Crash Recovery (UNKNOWN, no resend)
    let draft1 = db_a.context_draft("ws-alpha", &p_a1.snapshot_id, &add_before.identity_id).map_err(|e| e.to_envelope_json())?;
    let cid1 = draft1["id"].as_str().ok_or("missing context id")?.to_string();
    let chash1 = draft1["hash"].as_str().ok_or("missing context hash")?.to_string();
    if db_a.context_claim("ws-alpha", &cid1, &chash1, Some(&sess_a.session_id)).is_ok() {
        return Err("Unreviewed Context claim was accepted".into());
    }
    let _ = db_a.context_review("ws-alpha", &cid1, &chash1).map_err(|e| e.to_envelope_json())?;
    let claimed = db_a.context_claim("ws-alpha", &cid1, &chash1, Some(&sess_a.session_id)).map_err(|e| e.to_envelope_json())?;
    if claimed.is_none() || db_a.context_recover_on_startup("ws-alpha").map_err(|e| e.to_envelope_json())? != 1 {
        return Err("Context claim or crash recovery failed".into());
    }
    let unknown_status = db_a.context_status("ws-alpha", &cid1, &chash1).map_err(|e| e.to_envelope_json())?;
    if unknown_status["state"] != "UNKNOWN"
        || db_a.context_claim("ws-alpha", &cid1, &chash1, Some(&sess_a.session_id)).map_err(|e| e.to_envelope_json())?.is_some()
    {
        return Err("UNKNOWN Context was not preserved or allowed auto-resend".into());
    }

    // 5. Apply approved function body edit in Workspace A -> Snapshot B + Git Diff + event replay
    let math_file = ws_a.join("pkg/math_ops.py");
    fs::write(&math_file, "def add(a: int, b: int) -> int:\n    return a + b + 1\n").map_err(|e| e.to_string())?;
    let snap_a2 = idx_a.index_workspace(&ws_a, &opts_a).map_err(|e| e.to_envelope_json())?;
    let p_a2 = db_a
        .publish_snapshot(&snap_a2.to_publish_request(Some(p_a1.epoch), Some(p_a1.snapshot_id.clone()), vec![], vec![]))
        .map_err(|e| e.to_envelope_json())?;
    let add_after = snap_a2.nodes.iter().find(|n| n.qualified_name == "pkg.math_ops.add").ok_or("missing add S2")?;
    let calls_after = snap_a2.edges.iter().find(|e| e.relation_type == "CALLS" && e.target_identity == add_after.identity_id).ok_or("missing CALLS S2")?;
    if add_after.identity_id != add_before.identity_id
        || add_after.version_id == add_before.version_id
        || calls_after.target_version != add_after.version_id
    {
        return Err("Snapshot B node/edge version update mismatch".into());
    }

    // Stale Context (bound to S1) rejected after S2 head advance
    let stale_d = db_a.context_draft("ws-alpha", &p_a1.snapshot_id, &add_before.identity_id).map_err(|e| e.to_envelope_json())?;
    let scid = stale_d["id"].as_str().unwrap().to_string();
    let schash = stale_d["hash"].as_str().unwrap().to_string();
    let _ = db_a.context_review("ws-alpha", &scid, &schash).map_err(|e| e.to_envelope_json())?;
    if db_a.context_claim("ws-alpha", &scid, &schash, Some(&sess_a.session_id)).is_ok() {
        return Err("Stale Context claim was accepted after Snapshot B".into());
    }

    // Git Diff Review locates pkg/math_ops.py line 2!
    let diff = collect_workspace_git_diff("ws-alpha", &ws_a).map_err(|e| e.to_envelope_json())?;
    let diff_ok = diff.is_git_repo
        && diff.files.len() == 1
        && diff.files[0].relative_path == "pkg/math_ops.py"
        && diff.files[0].added_lines == 1
        && diff.files[0].removed_lines == 1;
    if !diff_ok {
        return Err(format!("Git diff verification failed: {}", diff.to_json()));
    }

    // Event cursor replay catches graph.snapshot.updated for S2
    let ev_page = db_a.replay_events("ws-alpha", 0, 10, None, None).map_err(|e| e.to_envelope_json())?;
    if ev_page.events.len() < 2 || ev_page.events.last().unwrap().snapshot_id != p_a2.snapshot_id {
        return Err("Event replay missed Snapshot B update".into());
    }

    // S1 cursor still reads S1 page 2 after S2 publish!
    let (ok_p2, page2) = proxy_a.call_tool("search_symbols", json!({ "query": "pkg", "limit": 2, "cursor": s1_cursor }))?;
    if !ok_p2 || page2["snapshot_id"] != p_a1.snapshot_id || page2["freshness"]["head"] != "stale" {
        return Err("S1 cursor pagination failed after Snapshot B".into());
    }

    // 6. Switch UI active workspace to Workspace B -> Session A stays bound to Alpha & cross-workspace rejected!
    hub_arc.lock().unwrap().active_workspace_id = "ws-beta".into();
    let (ok_still_a, still_a) = proxy_a.call_tool("get_project_overview", json!({}))?;
    if !ok_still_a || still_a["workspace_id"] != "ws-alpha" {
        return Err("UI workspace switch illegally rebound Session A".into());
    }
    let (ok_cross_ws, cross_ws) = proxy_a.call_tool("get_project_overview", json!({ "workspace_id": "ws-beta" }))?;
    let (ok_cross_cur, cross_cur) = proxy_b.call_tool("search_symbols", json!({ "query": "pkg", "limit": 2, "cursor": s1_cursor }))?;
    if ok_cross_ws || cross_ws["code"] != "PERMISSION_DENIED" || ok_cross_cur || cross_cur["code"] != "PERMISSION_DENIED" {
        return Err("Cross-workspace request or cursor was not rejected with PERMISSION_DENIED".into());
    }

    // 7. Revoke Session A -> Session A fails immediately while Session B stays unaffected!
    hub_arc.lock().unwrap().sessions.revoke_session(&sess_a.session_id).map_err(|e| e.to_envelope_json())?;
    let (ok_rev, rev_err) = proxy_a.call_tool("get_project_overview", json!({}))?;
    let (ok_b_alive, b_ov) = proxy_b.call_tool("get_project_overview", json!({}))?;
    if ok_rev || rev_err["code"] != "PERMISSION_DENIED" || !ok_b_alive || b_ov["workspace_id"] != "ws-beta" {
        return Err("Revocation isolation failed".into());
    }

    // 8. Drop Core loopback server -> proxy_b MUST return CORE_UNAVAILABLE cleanly!
    drop(server);
    let (ok_disc, disc_err) = proxy_b.call_tool("get_project_overview", json!({}))?;
    if ok_disc || disc_err["code"] != "CORE_UNAVAILABLE" {
        return Err(format!("Expected CORE_UNAVAILABLE after Core disconnect, got {disc_err}"));
    }

    // 9. Controlled Test Runner on Workspace A after Snapshot B (verify exit code, JUnit, & manifest alignment)
    let mut runner = ControlledTestRunner::new(ws_a.clone(), work.join("test-runs"));
    let (py_exe, py_sha) = resolve_smoke_python()?;
    let prepared = runner
        .prepare(
            TestSpec {
                workspace_id: "ws-alpha".into(),
                workspace_epoch: u64::try_from(p_a2.epoch).unwrap_or(1),
                snapshot_id: Some(p_a2.snapshot_id.clone()),
                executable: py_exe,
                executable_sha256: py_sha,
                argv: vec!["-m".into(), "pytest".into(), "tests/test_service.py".into()],
                cwd: ws_a.clone(),
                timeout_ms: 30_000,
                junit_xml: true,
            },
            None,
        )
        .map_err(|e| e.to_envelope_json())?;
    let manifest_now = compute_input_manifest(&ws_a).map_err(|e| e.to_envelope_json())?;
    if prepared.input_manifest_hash != manifest_now.manifest_hash {
        return Err("Controlled test input manifest mismatch".into());
    }
    let _approval = runner
        .approve(&prepared.run_id, &prepared.spec_fingerprint, &prepared.input_manifest_hash)
        .map_err(|e| e.to_envelope_json())?;
    let finalized = runner
        .execute(&prepared.run_id, &prepared.spec_fingerprint, None)
        .map_err(|e| e.to_envelope_json())?;
    // After body edit (a+b+1), assert total(2)==3 now fails -> exit code 1, RunStatus::Failed & TestStatus::Failed!
    if finalized.run_status != RunStatus::Failed || finalized.test_status != TestStatus::Failed {
        return Err(format!("Expected failed pytest after body mutation, got {:?}/{:?}", finalized.run_status, finalized.test_status));
    }

    // 10. Verify desensitized NDJSON audit logs (zero tokens, zero queries, zero source text!)
    let mut audit_lines = 0usize;
    for path in [&core_audit, &proxy_audit_a, &proxy_audit_b] {
        let raw = fs::read_to_string(path).map_err(|e| format!("missing audit {}: {e}", path.display()))?;
        audit_lines += raw.lines().count();
        if raw.contains(&tok_a) || raw.contains(&tok_b) || raw.contains("return a + b") || raw.contains("\"query\"") {
            return Err(format!("Audit log desensitization violation in {}", path.display()));
        }
    }

    drop(proxy_a);
    drop(proxy_b);
    drop(db_a);
    let _ = fs::remove_dir_all(&work);

    Ok(json!({
        "s103": true,
        "runId": run_id,
        "snapshotA": p_a1.snapshot_id,
        "snapshotB": p_a2.snapshot_id,
        "toolsExposed": advertised.len(),
        "modelEndpointsExposed": names.contains(&"get_model_endpoints"),
        "s1CursorAfterS2Ok": true,
        "contextUnknownNoResendOk": true,
        "staleContextRejected": true,
        "gitDiffFile": "pkg/math_ops.py",
        "uiSwitchSessionIsolated": true,
        "crossWorkspaceRejected": true,
        "revocationIsolated": true,
        "coreDisconnectUnavailable": true,
        "controlledTestRunId": finalized.run_id,
        "controlledTestExitCode": finalized.exit_code,
        "controlledTestStatus": "FAILED",
        "desensitizedAuditLines": audit_lines,
    }))
}

fn resolve_smoke_python() -> Result<(PathBuf, String), String> {
    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Ok(explicit) = std::env::var("AE_SMOKE_PYTHON") {
        let p = PathBuf::from(explicit.trim());
        if p.is_file() {
            candidates.push(p);
        }
    }
    let finder = if cfg!(windows) { "where.exe" } else { "which" };
    let names: &[&str] = if cfg!(windows) {
        &["python.exe", "python"]
    } else {
        &["python3", "python"]
    };
    for name in names {
        if let Ok(out) = Command::new(finder).arg(name).output()
            && out.status.success()
        {
            for line in String::from_utf8_lossy(&out.stdout).lines() {
                let p = PathBuf::from(line.trim());
                if p.is_file() && !candidates.contains(&p) {
                    candidates.push(p);
                }
            }
        }
    }
    let mut chosen: Option<PathBuf> = None;
    for cand in &candidates {
        if Command::new(cand)
            .args(["-m", "pytest", "--version"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|s| s.success())
        {
            chosen = Some(cand.clone());
            break;
        }
    }
    let py_exe = chosen.ok_or_else(|| {
        "No Python executable with pytest found on PATH (set AE_SMOKE_PYTHON or install pytest)"
            .to_string()
    })?;
    let bytes = fs::read(&py_exe)
        .map_err(|e| format!("failed to hash python executable {}: {e}", py_exe.display()))?;
    let py_sha = ae_domain::sha256::sha256_prefixed(&bytes)
        .trim_start_matches("sha256:")
        .to_ascii_uppercase();
    Ok((py_exe, py_sha))
}
