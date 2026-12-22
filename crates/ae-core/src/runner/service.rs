//! Controlled test execution service with explicit approval, bounded I/O,
//! per-run isolated JUnit reporting, cancel/timeout handling, and crash recovery.

use crate::runner::junit::parse_junit_file;
use crate::runner::manifest::{
    DEFAULT_ISOLATION_NOTE, compute_input_manifest, compute_spec_fingerprint,
    validate_contained_cwd, verify_executable,
};
use crate::runner::{
    PreparedTestRun, ResultSource, RunStatus, TestApproval, TestRunRecord, TestSpec, TestStatus,
    evaluate_verdict,
};
use ae_domain::error::{DomainError, ErrorCode};
use std::collections::HashMap;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

pub const MAX_OUTPUT_BYTES: usize = 64 * 1024;
pub const DEFAULT_APPROVAL_TTL_MS: u64 = 5 * 60 * 1000;

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

pub struct ControlledTestRunner {
    workspace_root: PathBuf,
    runs_dir: PathBuf,
    policy_revision: u64,
    next_seq: u64,
    prepared: HashMap<String, PreparedTestRun>,
    history: Vec<TestRunRecord>,
}

impl ControlledTestRunner {
    pub fn new(workspace_root: PathBuf, runs_dir: PathBuf) -> Self {
        let _ = fs::create_dir_all(&runs_dir);
        Self {
            workspace_root,
            runs_dir,
            policy_revision: 1,
            next_seq: 0,
            prepared: HashMap::new(),
            history: Vec::new(),
        }
    }

    pub fn history(&self) -> &[TestRunRecord] {
        &self.history
    }

    /// Scans per-run intent files and recovers any unfinished `STARTING`/`RUNNING` runs as `UNKNOWN`
    /// without re-executing them (DEV-20-11).
    pub fn recover_unfinished_runs(&mut self) -> Result<Vec<TestRunRecord>, DomainError> {
        let mut recovered = Vec::new();
        let Ok(entries) = fs::read_dir(&self.runs_dir) else {
            return Ok(recovered);
        };
        for entry in entries.flatten() {
            let dir = entry.path();
            let marker = dir.join("intent.state");
            let Ok(text) = fs::read_to_string(&marker) else {
                continue;
            };
            let first = text.lines().next().unwrap_or("");
            if first != "STARTING" && first != "RUNNING" {
                continue;
            }
            let run_id = entry.file_name().to_string_lossy().to_string();
            let mut fields = HashMap::new();
            for line in text.lines().skip(1) {
                if let Some((k, v)) = line.split_once('=') {
                    fields.insert(k.to_string(), v.to_string());
                }
            }
            let _ = fs::write(&marker, format!("RECOVERED_UNKNOWN\nrun_id={run_id}\n"));
            let record = TestRunRecord {
                git_revision: None,
                run_id,
                workspace_id: fields.remove("workspace_id").unwrap_or_default(),
                workspace_epoch: fields.get("workspace_epoch").and_then(|s| s.parse().ok()).unwrap_or(0),
                snapshot_id: fields.remove("snapshot_id").filter(|s| !s.is_empty()),
                approval_id: fields.remove("approval_id").filter(|s| !s.is_empty()),
                spec_fingerprint: fields.remove("spec_fingerprint").unwrap_or_default(),
                executable: fields.remove("executable").unwrap_or_default(),
                argv: Vec::new(),
                cwd: fields.remove("cwd").unwrap_or_default(),
                input_manifest_hash: fields.remove("input_manifest_hash").unwrap_or_default(),
                post_manifest_hash: None,
                stale: true,
                stale_reason: Some("recovered_after_crash_unverified".to_string()),
                isolation_note: DEFAULT_ISOLATION_NOTE.to_string(),
                started_at_ms: fields.get("started_at_ms").and_then(|s| s.parse().ok()).unwrap_or(0),
                ended_at_ms: Some(now_ms()),
                elapsed_ms: None,
                exit_code: None,
                cancel_requested: false,
                timed_out: false,
                run_status: RunStatus::Unknown,
                test_status: TestStatus::Unknown,
                status_reason: "crash_recovery".to_string(),
                result_source: ResultSource::None,
                report: None,
                report_error: Some("process interrupted before completion; not re-executed".to_string()),
                stdout: String::new(),
                stderr: String::new(),
                output_truncated: false,
            };
            self.history.push(record.clone());
            recovered.push(record);
        }
        Ok(recovered)
    }

    /// Prepares a controlled test run (NOT_RUN), capturing exact manifest and spec fingerprint.
    pub fn prepare(
        &mut self,
        spec: TestSpec,
        ttl_ms: Option<u64>,
    ) -> Result<PreparedTestRun, DomainError> {
        if spec.workspace_id.is_empty() || spec.timeout_ms == 0 || spec.timeout_ms > 300_000 {
            return Err(DomainError::new(
                ErrorCode::InvalidArgument,
                "invalid workspace_id or timeout_ms (1..=300000)",
            ));
        }
        let executable = verify_executable(&spec.executable, &spec.executable_sha256)?;
        let cwd = validate_contained_cwd(&self.workspace_root, &spec.cwd)?;
        let manifest = compute_input_manifest(&self.workspace_root)?;

        let normalized = TestSpec {
            executable,
            cwd,
            ..spec
        };
        let spec_fingerprint = compute_spec_fingerprint(&normalized, &manifest.manifest_hash);
        self.next_seq += 1;
        let created_at_ms = now_ms();
        let ttl = ttl_ms.unwrap_or(DEFAULT_APPROVAL_TTL_MS);
        let run_id = format!("run-{}-{}", created_at_ms, self.next_seq);

        let prepared = PreparedTestRun {
            run_id: run_id.clone(),
            spec: normalized,
            input_manifest_hash: manifest.manifest_hash,
            input_file_count: manifest.file_count,
            spec_fingerprint,
            runs_repository_code: true,
            isolation_note: DEFAULT_ISOLATION_NOTE.to_string(),
            created_at_ms,
            expires_at_ms: created_at_ms.saturating_add(ttl),
            approval: None,
            executed: false,
        };
        self.prepared.insert(run_id, prepared.clone());
        Ok(prepared)
    }

    /// Explicitly approves a prepared run bound to exact `(run_id, spec_fingerprint, input_manifest_hash)`.
    pub fn approve(
        &mut self,
        run_id: &str,
        expected_spec_fingerprint: &str,
        expected_manifest_hash: &str,
    ) -> Result<TestApproval, DomainError> {
        let now = now_ms();
        let entry = self.prepared.get_mut(run_id).ok_or_else(|| {
            DomainError::new(ErrorCode::NotFound, format!("prepared run '{run_id}' not found"))
        })?;
        if entry.executed {
            return Err(DomainError::new(
                ErrorCode::Conflict,
                "run already executed; create a new run to retry",
            ));
        }
        if now > entry.expires_at_ms {
            return Err(DomainError::new(
                ErrorCode::PermissionDenied,
                "prepared test run approval window has expired",
            ));
        }
        if entry.spec_fingerprint != expected_spec_fingerprint
            || entry.input_manifest_hash != expected_manifest_hash
        {
            return Err(DomainError::new(
                ErrorCode::PermissionDenied,
                "approval fingerprint or input manifest mismatch",
            ));
        }
        let approval = TestApproval {
            approval_id: format!("appr-{}-{}", now, self.next_seq),
            run_id: run_id.to_string(),
            spec_fingerprint: entry.spec_fingerprint.clone(),
            input_manifest_hash: entry.input_manifest_hash.clone(),
            approved_at_ms: now,
            expires_at_ms: entry.expires_at_ms,
            policy_revision: self.policy_revision,
        };
        entry.approval = Some(approval.clone());
        Ok(approval)
    }

    /// Checks whether any previously recorded run has become stale due to later workspace edits.
    pub fn refresh_staleness(&mut self) -> Result<(), DomainError> {
        let current = compute_input_manifest(&self.workspace_root)?.manifest_hash;
        for record in &mut self.history {
            if !record.stale && record.input_manifest_hash != current {
                record.stale = true;
                record.post_manifest_hash = Some(current.clone());
                record.stale_reason = Some("workspace_files_changed_after_run".to_string());
            }
        }
        Ok(())
    }

    /// Executes an explicitly approved run once (no shell interpolation, isolated JUnit path).
    pub fn execute(
        &mut self,
        run_id: &str,
        expected_spec_fingerprint: &str,
        cancel_flag: Option<Arc<AtomicBool>>,
    ) -> Result<TestRunRecord, DomainError> {
        let now = now_ms();
        let prepared = self.prepared.get_mut(run_id).ok_or_else(|| {
            DomainError::new(ErrorCode::NotFound, format!("prepared run '{run_id}' not found"))
        })?;
        if prepared.executed {
            return Err(DomainError::new(
                ErrorCode::Conflict,
                "approval already consumed; create a new run to retry",
            ));
        }
        let approval = prepared.approval.clone().ok_or_else(|| {
            DomainError::new(ErrorCode::PermissionDenied, "explicit user approval required")
        })?;
        if now > approval.expires_at_ms || now > prepared.expires_at_ms {
            return Err(DomainError::new(
                ErrorCode::PermissionDenied,
                "test approval has expired",
            ));
        }
        let current_fp = compute_spec_fingerprint(&prepared.spec, &prepared.input_manifest_hash);
        if current_fp != expected_spec_fingerprint
            || current_fp != approval.spec_fingerprint
            || current_fp != prepared.spec_fingerprint
        {
            return Err(DomainError::new(
                ErrorCode::PermissionDenied,
                "test spec changed after approval",
            ));
        }
        let executable = verify_executable(&prepared.spec.executable, &prepared.spec.executable_sha256)?;
        let cwd = validate_contained_cwd(&self.workspace_root, &prepared.spec.cwd)?;
        let git_revision = test_revision(&self.workspace_root);
        let current_manifest = compute_input_manifest(&self.workspace_root)?;
        if current_manifest.manifest_hash != approval.input_manifest_hash {
            self.prepared.remove(run_id);
            return Err(DomainError::new(
                ErrorCode::SourceStale,
                "Workspace inputs changed after preparation. Prepare and approve a new test run.",
            ));
        }
        if now_ms() > approval.expires_at_ms || now_ms() > prepared.expires_at_ms {
            return Err(DomainError::new(ErrorCode::PermissionDenied, "test approval has expired"));
        }
        prepared.executed = true;
        let prepared_snapshot = prepared.clone();

        let run_dir = self.runs_dir.join(run_id);
        fs::create_dir_all(&run_dir).map_err(|e| {
            DomainError::new(ErrorCode::StorageError, format!("create run dir failed: {e}"))
        })?;
        let report_path = run_dir.join("junit.xml");
        let marker_path = run_dir.join("intent.state");
        let started_at_ms = now_ms();
        write_intent(&marker_path, "STARTING", &prepared_snapshot, &approval.approval_id, started_at_ms)?;

        let mut argv = prepared_snapshot.spec.argv.clone();
        if prepared_snapshot.spec.junit_xml {
            argv.push(format!("--junitxml={}", report_path.display()));
        }

        let cwd_clean = strip_verbatim_prefix(&cwd);
        let mut cmd = Command::new(&executable);
        cmd.args(&argv)
            .current_dir(&cwd_clean)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .env_clear()
            .env("PYTHONUTF8", "1")
            .env("PYTHONDONTWRITEBYTECODE", "1")
            .env("PYTEST_DISABLE_PLUGIN_AUTOLOAD", "1")
            .env("PYTHONPATH", &cwd_clean);
        for key in [
            "SystemRoot",
            "TEMP",
            "TMP",
            "PATHEXT",
            "WINDIR",
            "USERPROFILE",
            "APPDATA",
            "LOCALAPPDATA",
        ] {
            if let Some(val) = std::env::var_os(key) {
                cmd.env(key, val);
            }
        }
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
        }

        let mut child = cmd.spawn().map_err(|e| {
            let _ = write_intent(&marker_path, "SPAWN_FAILED", &prepared_snapshot, &approval.approval_id, started_at_ms);
            DomainError::new(ErrorCode::SourceUnavailable, format!("failed to spawn test runner: {e}"))
        })?;
        write_intent(&marker_path, "RUNNING", &prepared_snapshot, &approval.approval_id, started_at_ms)?;

        let stdout_handle = child.stdout.take().map(spawn_bounded_reader);
        let stderr_handle = child.stderr.take().map(spawn_bounded_reader);

        let start = Instant::now();
        let timeout = Duration::from_millis(prepared_snapshot.spec.timeout_ms);
        let mut cancel_requested = false;
        let mut timed_out = false;
        let mut exit_code = None;
        loop {
            if let Some(flag) = &cancel_flag
                && flag.load(Ordering::Relaxed)
            {
                cancel_requested = true;
                let _ = child.kill();
                let _ = child.wait();
                break;
            }
            match child.try_wait() {
                Ok(Some(status)) => {
                    exit_code = status.code();
                    break;
                }
                Ok(None) => {
                    if start.elapsed() >= timeout {
                        timed_out = true;
                        let _ = child.kill();
                        let _ = child.wait();
                        break;
                    }
                    thread::sleep(Duration::from_millis(15));
                }
                Err(_) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    break;
                }
            }
        }
        let ended_at_ms = now_ms();
        let elapsed_ms = start.elapsed().as_millis() as u64;
        let (stdout, out_trunc) = join_reader(stdout_handle);
        let (stderr, err_trunc) = join_reader(stderr_handle);

        let (report, report_error) = if prepared_snapshot.spec.junit_xml && !cancel_requested && !timed_out {
            match parse_junit_file(&report_path) {
                Ok(rep) => (Some(rep), None),
                Err(err) => (None, Some(err)),
            }
        } else {
            (None, None)
        };

        let (run_status, test_status, status_reason, result_source) = evaluate_verdict(
            exit_code,
            cancel_requested,
            timed_out,
            report.as_ref(),
            report_error.as_ref(),
        );
        let post_manifest_hash = compute_input_manifest(&self.workspace_root).ok().map(|m| m.manifest_hash);
        let stale = post_manifest_hash.as_deref() != Some(prepared_snapshot.input_manifest_hash.as_str());
        let stale_reason = if stale {
            Some("workspace_files_changed_during_run".to_string())
        } else {
            None
        };
        let _ = write_intent(&marker_path, run_status.as_str(), &prepared_snapshot, &approval.approval_id, started_at_ms);

        let record = TestRunRecord {
            git_revision: git_revision.filter(|rev| test_revision(&self.workspace_root).as_ref() == Some(rev)),
            run_id: prepared_snapshot.run_id,
            workspace_id: prepared_snapshot.spec.workspace_id,
            workspace_epoch: prepared_snapshot.spec.workspace_epoch,
            snapshot_id: prepared_snapshot.spec.snapshot_id,
            approval_id: Some(approval.approval_id),
            spec_fingerprint: prepared_snapshot.spec_fingerprint,
            executable: executable.to_string_lossy().to_string(),
            argv,
            cwd: cwd.to_string_lossy().to_string(),
            input_manifest_hash: prepared_snapshot.input_manifest_hash,
            post_manifest_hash,
            stale,
            stale_reason,
            isolation_note: prepared_snapshot.isolation_note,
            started_at_ms,
            ended_at_ms: Some(ended_at_ms),
            elapsed_ms: Some(elapsed_ms),
            exit_code,
            cancel_requested,
            timed_out,
            run_status,
            test_status,
            status_reason,
            result_source,
            report,
            report_error: report_error.map(|err| err.message),
            stdout,
            stderr,
            output_truncated: out_trunc || err_trunc,
        };
        self.history.push(record.clone());
        Ok(record)
    }
}

fn strip_verbatim_prefix(path: &Path) -> PathBuf {
    let s = path.to_string_lossy();
    if let Some(stripped) = s.strip_prefix(r"\\?\") {
        PathBuf::from(stripped)
    } else {
        path.to_path_buf()
    }
}

fn write_intent(
    path: &Path,
    state: &str,
    prepared: &PreparedTestRun,
    approval_id: &str,
    started_at_ms: u64,
) -> Result<(), DomainError> {
    let body = format!(
        "{state}\nworkspace_id={}\nworkspace_epoch={}\nsnapshot_id={}\napproval_id={approval_id}\nspec_fingerprint={}\nexecutable={}\ncwd={}\ninput_manifest_hash={}\nstarted_at_ms={started_at_ms}\n",
        prepared.spec.workspace_id,
        prepared.spec.workspace_epoch,
        prepared.spec.snapshot_id.as_deref().unwrap_or(""),
        prepared.spec_fingerprint,
        prepared.spec.executable.to_string_lossy(),
        prepared.spec.cwd.to_string_lossy(),
        prepared.input_manifest_hash,
    );
    fs::write(path, body).map_err(|e| {
        DomainError::new(ErrorCode::StorageError, format!("write run intent failed: {e}"))
    })
}

fn spawn_bounded_reader<R: Read + Send + 'static>(
    mut reader: R,
) -> thread::JoinHandle<(String, bool)> {
    thread::spawn(move || {
        let mut buf = Vec::new();
        let mut chunk = [0u8; 4096];
        let mut truncated = false;
        while let Ok(n) = reader.read(&mut chunk) {
            if n == 0 {
                break;
            }
            if buf.len() < MAX_OUTPUT_BYTES {
                let take = (MAX_OUTPUT_BYTES - buf.len()).min(n);
                buf.extend_from_slice(&chunk[..take]);
                if take < n {
                    truncated = true;
                }
            } else {
                truncated = true;
            }
        }
        (String::from_utf8_lossy(&buf).into_owned(), truncated)
    })
}

fn join_reader(handle: Option<thread::JoinHandle<(String, bool)>>) -> (String, bool) {
    handle
        .and_then(|h| h.join().ok())
        .unwrap_or_else(|| (String::new(), false))
}

pub(crate) fn test_revision(root: &std::path::Path) -> Option<(String, String)> {
    let status = crate::git_ops::get_git_status_summary(root).ok()?;
    Some((status.branch, status.head_commit?))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runner::junit::parse_junit_xml;
    use crate::runner::classify_self_reported;
    use ae_domain::sha256::{hex_lower, sha256_bytes};

    fn make_temp_dir(label: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "ae-runner-test-{label}-{}-{}",
            std::process::id(),
            now_ms()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn junit_rejects_xxe_corrupt_and_zero_tests_never_pass() {
        let xxe = r#"<!DOCTYPE foo [<!ENTITY xxe SYSTEM "file:///etc/passwd">]><testsuite tests="1"/>"#;
        assert_eq!(parse_junit_xml(xxe).unwrap_err().code, ErrorCode::PermissionDenied);
        assert!(parse_junit_xml("<not-junit/>").is_err());

        let zero = parse_junit_xml(r#"<testsuite tests="0" failures="0" errors="0" skipped="0"/>"#).unwrap();
        let (rs, ts, reason, src) = evaluate_verdict(Some(0), false, false, Some(&zero), None);
        assert_eq!(rs, RunStatus::Succeeded);
        assert_eq!(ts, TestStatus::Unknown);
        assert_eq!(reason, "zero_tests_executed");
        assert_eq!(src, ResultSource::ControlledReport);

        let all_skip = parse_junit_xml(
            r#"<testsuite tests="2" skipped="2"><testcase name="a"><skipped/></testcase><testcase name="b"><skipped/></testcase></testsuite>"#,
        ).unwrap();
        let (_, ts_skip, reason_skip, _) = evaluate_verdict(Some(0), false, false, Some(&all_skip), None);
        assert_eq!(ts_skip, TestStatus::Unknown);
        assert_eq!(reason_skip, "all_tests_skipped");

        let (rs_no_rep, ts_no_rep, _, src_no_rep) = evaluate_verdict(Some(0), false, false, None, None);
        assert_eq!(rs_no_rep, RunStatus::Succeeded);
        assert_eq!(ts_no_rep, TestStatus::Unknown);
        assert_eq!(src_no_rep, ResultSource::ControlledExitOnly);

        let (ts_self, src_self, _) = classify_self_reported("All 5 tests passed!");
        assert_eq!(ts_self, TestStatus::Unknown);
        assert_eq!(src_self, ResultSource::SelfReported);
    }

    #[test]
    fn approval_expiry_cwd_escape_mismatch_and_crash_recovery() {
        let base = make_temp_dir("guards");
        let ws = base.join("ws");
        let runs = base.join("runs");
        let outside = base.join("outside");
        fs::create_dir_all(&ws).unwrap();
        fs::create_dir_all(&outside).unwrap();
        fs::write(ws.join("a.py"), b"x = 1\n").unwrap();

        let fake_exe = base.join("fake-runner.bin");
        fs::write(&fake_exe, b"controlled-runner-binary").unwrap();
        let exe_hash = hex_lower(&sha256_bytes(b"controlled-runner-binary"));

        let mut runner = ControlledTestRunner::new(ws.clone(), runs.clone());

        // 1. Path escape rejected
        let escape_spec = TestSpec {
            workspace_id: "ws-1".into(),
            workspace_epoch: 1,
            snapshot_id: None,
            executable: fake_exe.clone(),
            executable_sha256: exe_hash.clone(),
            argv: vec!["--version".into()],
            cwd: outside.clone(),
            timeout_ms: 5000,
            junit_xml: false,
        };
        assert_eq!(runner.prepare(escape_spec, None).unwrap_err().code, ErrorCode::PermissionDenied);

        // 2. Approval fingerprint mismatch & unapproved execution rejected
        let good_spec = TestSpec {
            workspace_id: "ws-1".into(),
            workspace_epoch: 1,
            snapshot_id: Some("sha256:abc".into()),
            executable: fake_exe.clone(),
            executable_sha256: exe_hash.clone(),
            argv: vec!["-m".into(), "pytest".into()],
            cwd: ws.clone(),
            timeout_ms: 5000,
            junit_xml: true,
        };
        let prep = runner.prepare(good_spec.clone(), Some(60_000)).unwrap();
        assert_eq!(
            runner.execute(&prep.run_id, &prep.spec_fingerprint, None).unwrap_err().code,
            ErrorCode::PermissionDenied
        );
        assert_eq!(
            runner.approve(&prep.run_id, "sha256:wrong", &prep.input_manifest_hash).unwrap_err().code,
            ErrorCode::PermissionDenied
        );
        runner.approve(&prep.run_id, &prep.spec_fingerprint, &prep.input_manifest_hash).unwrap();
        assert_eq!(
            runner.execute(&prep.run_id, "sha256:tampered", None).unwrap_err().code,
            ErrorCode::PermissionDenied
        );

        fs::write(ws.join("changed.py"), "# changed after approval").unwrap();
        assert_eq!(
            runner.execute(&prep.run_id, &prep.spec_fingerprint, None).unwrap_err().code,
            ErrorCode::SourceStale
        );
        assert!(!runs.join(&prep.run_id).exists());
        fs::remove_file(ws.join("changed.py")).unwrap();
        assert_eq!(
            runner.execute(&prep.run_id, &prep.spec_fingerprint, None).unwrap_err().code,
            ErrorCode::NotFound
        );

        // 3. Expired approval rejected
        let expired = runner.prepare(good_spec, Some(0)).unwrap();
        thread::sleep(Duration::from_millis(5));
        assert_eq!(
            runner.approve(&expired.run_id, &expired.spec_fingerprint, &expired.input_manifest_hash)
                .unwrap_err()
                .code,
            ErrorCode::PermissionDenied
        );

        // 4. Crash recovery marks RUNNING intent as UNKNOWN without re-executing
        let crashed_dir = runs.join("run-crashed-99");
        fs::create_dir_all(&crashed_dir).unwrap();
        fs::write(
            crashed_dir.join("intent.state"),
            "RUNNING\nworkspace_id=ws-1\nworkspace_epoch=1\ninput_manifest_hash=sha256:123\nstarted_at_ms=100\n",
        )
        .unwrap();
        let recovered = runner.recover_unfinished_runs().unwrap();
        assert_eq!(recovered.len(), 1);
        assert_eq!(recovered[0].run_status, RunStatus::Unknown);
        assert_eq!(recovered[0].test_status, TestStatus::Unknown);
        assert_eq!(recovered[0].status_reason, "crash_recovery");
        assert!(recovered[0].stale);

        let _ = fs::remove_dir_all(&base);
    }
}
