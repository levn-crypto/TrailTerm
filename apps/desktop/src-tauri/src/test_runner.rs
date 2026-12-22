//! Tauri commands and E2E-06 smoke harness for the controlled test runner.

use crate::commands::HostState;
use ae_core::fs::document_service::validate_relative_path;
use ae_core::runner::{
    PreparedTestRun, ResultSource, RunStatus, TestApproval, TestCaseItem, TestReportSummary,
    TestRunRecord, TestSpec, TestStatus, classify_self_reported,
};
use ae_domain::error::{DomainError, ErrorCode};
use serde::Serialize;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::Duration;

fn python_config(path: Option<PathBuf>, hash: Option<String>) -> Result<(PathBuf, String), DomainError> {
    match (path, hash) {
        (Some(exe), Some(hash)) if exe.is_absolute() && hash.len() == 64
            && hash.bytes().all(|b| b.is_ascii_hexdigit()) => Ok((exe, hash)),
        _ => Err(DomainError::new(ErrorCode::InvalidArgument,
            "test_python_config: set AE_TEST_PYTHON to an absolute path and AE_TEST_PYTHON_SHA256 to its trusted SHA-256")),
    }
}

fn configured_python() -> Result<(PathBuf, String), DomainError> {
    python_config(
        std::env::var_os("AE_TEST_PYTHON").map(PathBuf::from),
        std::env::var("AE_TEST_PYTHON_SHA256").ok(),
    )
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PreparedTestRunDto {
    pub run_id: String,
    pub workspace_id: String,
    pub workspace_epoch: u64,
    pub snapshot_id: Option<String>,
    pub executable: String,
    pub argv: Vec<String>,
    pub cwd: String,
    pub timeout_ms: u64,
    pub input_manifest_hash: String,
    pub input_file_count: usize,
    pub spec_fingerprint: String,
    pub runs_repository_code: bool,
    pub isolation_note: String,
    pub created_at_ms: u64,
    pub expires_at_ms: u64,
    pub approved: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TestApprovalDto {
    pub approval_id: String,
    pub run_id: String,
    pub spec_fingerprint: String,
    pub input_manifest_hash: String,
    pub approved_at_ms: u64,
    pub expires_at_ms: u64,
    pub policy_revision: u64,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TestCaseDto {
    pub classname: String,
    pub name: String,
    pub status: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TestReportDto {
    pub total: u64,
    pub passed: u64,
    pub failed: u64,
    pub errors: u64,
    pub skipped: u64,
    pub cases: Vec<TestCaseDto>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TestRunRecordDto {
    pub run_id: String,
    pub workspace_id: String,
    pub workspace_epoch: u64,
    pub snapshot_id: Option<String>,
    pub approval_id: Option<String>,
    pub spec_fingerprint: String,
    pub executable: String,
    pub argv: Vec<String>,
    pub cwd: String,
    pub input_manifest_hash: String,
    pub post_manifest_hash: Option<String>,
    pub test_target: Option<String>,
    pub freshness: &'static str,
    pub stale: bool,
    pub stale_reason: Option<String>,
    pub isolation_note: String,
    pub started_at_ms: u64,
    pub ended_at_ms: Option<u64>,
    pub elapsed_ms: Option<u64>,
    pub exit_code: Option<i32>,
    pub cancel_requested: bool,
    pub timed_out: bool,
    pub run_status: &'static str,
    pub test_status: &'static str,
    pub status_reason: String,
    pub result_source: &'static str,
    pub report: Option<TestReportDto>,
    pub report_error: Option<String>,
    pub stdout: String,
    pub stderr: String,
    pub output_truncated: bool,
}

fn to_prepared_dto(p: PreparedTestRun) -> PreparedTestRunDto {
    PreparedTestRunDto {
        run_id: p.run_id,
        workspace_id: p.spec.workspace_id,
        workspace_epoch: p.spec.workspace_epoch,
        snapshot_id: p.spec.snapshot_id,
        executable: p.spec.executable.to_string_lossy().to_string(),
        argv: p.spec.argv,
        cwd: p.spec.cwd.to_string_lossy().to_string(),
        timeout_ms: p.spec.timeout_ms,
        input_manifest_hash: p.input_manifest_hash,
        input_file_count: p.input_file_count,
        spec_fingerprint: p.spec_fingerprint,
        runs_repository_code: p.runs_repository_code,
        isolation_note: p.isolation_note,
        created_at_ms: p.created_at_ms,
        expires_at_ms: p.expires_at_ms,
        approved: p.approval.is_some(),
    }
}

fn to_approval_dto(a: TestApproval) -> TestApprovalDto {
    TestApprovalDto {
        approval_id: a.approval_id,
        run_id: a.run_id,
        spec_fingerprint: a.spec_fingerprint,
        input_manifest_hash: a.input_manifest_hash,
        approved_at_ms: a.approved_at_ms,
        expires_at_ms: a.expires_at_ms,
        policy_revision: a.policy_revision,
    }
}

fn to_report_dto(r: TestReportSummary) -> TestReportDto {
    TestReportDto {
        total: r.total,
        passed: r.passed,
        failed: r.failed,
        errors: r.errors,
        skipped: r.skipped,
        cases: r
            .cases
            .into_iter()
            .map(|c: TestCaseItem| TestCaseDto {
                classname: c.classname,
                name: c.name,
                status: c.status,
            })
            .collect(),
    }
}

fn to_record_dto(r: TestRunRecord) -> TestRunRecordDto {
    TestRunRecordDto {
        run_id: r.run_id,
        workspace_id: r.workspace_id,
        workspace_epoch: r.workspace_epoch,
        snapshot_id: r.snapshot_id,
        approval_id: r.approval_id,
        spec_fingerprint: r.spec_fingerprint,
        executable: r.executable,
        test_target: ae_core::sessions_reader::workspace_handoff::pytest_target(&r.argv),
        argv: r.argv,
        cwd: r.cwd,
        input_manifest_hash: r.input_manifest_hash,
        post_manifest_hash: r.post_manifest_hash,
        freshness: "unchecked",
        stale: r.stale,
        stale_reason: r.stale_reason,
        isolation_note: r.isolation_note,
        started_at_ms: r.started_at_ms,
        ended_at_ms: r.ended_at_ms,
        elapsed_ms: r.elapsed_ms,
        exit_code: r.exit_code,
        cancel_requested: r.cancel_requested,
        timed_out: r.timed_out,
        run_status: r.run_status.as_str(),
        test_status: r.test_status.as_str(),
        status_reason: r.status_reason,
        result_source: r.result_source.as_str(),
        report: r.report.map(to_report_dto),
        report_error: r.report_error,
        stdout: r.stdout,
        stderr: r.stderr,
        output_truncated: r.output_truncated,
    }
}

fn current_snapshot_id(state: &HostState) -> Option<String> {
    crate::commands::load_snapshot_graph(state)
        .ok()
        .and_then(|g| g["snapshotId"].as_str().map(ToOwned::to_owned))
}

fn build_pytest_spec(
    state: &HostState,
    target_test: Option<&str>,
    filter_expr: Option<&str>,
    timeout_ms: Option<u64>,
) -> Result<TestSpec, DomainError> {
    let target = target_test.unwrap_or_default().trim();
    let rel = validate_relative_path(target)?;
    let (ws_id, root, _) = state.active_workspace();
    let canonical = root.canonicalize().map_err(|_| DomainError::new(ErrorCode::NotFound, "test_target"))?;
    let path = canonical.join(rel.replace('/', std::path::MAIN_SEPARATOR_STR));
    if rel.starts_with('-') || rel.contains(':') || ae_core::search::has_sensitive_segment(&rel)
        || !path.canonicalize().is_ok_and(|p| p == path && p.starts_with(&canonical))
        || !(path.is_dir() || (path.is_file() && rel.ends_with(".py")))
    {
        return Err(DomainError::new(ErrorCode::InvalidArgument, "test_target"));
    }
    let mut argv = vec![
        "-m".to_string(),
        "pytest".to_string(),
        "-p".to_string(),
        "no:cacheprovider".to_string(),
        "-q".to_string(),
        rel,
    ];
    if let Some(expr) = filter_expr.map(str::trim).filter(|s| !s.is_empty()) {
        if expr.len() > 80
            || !expr
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b' ' | b'-' | b'.'))
        {
            return Err(DomainError::new(
                ErrorCode::InvalidArgument,
                "filter expression contains disallowed characters",
            ));
        }
        argv.push("-k".to_string());
        argv.push(expr.to_string());
    }
    let (executable, executable_sha256) = configured_python()?;
    Ok(TestSpec {
        workspace_id: ws_id,
        workspace_epoch: 1,
        snapshot_id: current_snapshot_id(state),
        executable,
        executable_sha256,
        argv,
        cwd: root,
        timeout_ms: timeout_ms.unwrap_or(30_000),
        junit_xml: true,
    })
}

#[tauri::command]
pub fn prepare_test_run(
    state: tauri::State<'_, HostState>,
    target_test: Option<String>,
    filter_expr: Option<String>,
    timeout_ms: Option<u64>,
) -> Result<PreparedTestRunDto, String> {
    let spec = build_pytest_spec(&state, target_test.as_deref(), filter_expr.as_deref(), timeout_ms)
        .map_err(|e| e.to_envelope_json())?;
    let mut runner = state
        .test_runner
        .lock()
        .map_err(|_| DomainError::new(ErrorCode::StorageError, "test runner lock unavailable").to_envelope_json())?;
    runner
        .prepare(spec, None)
        .map(to_prepared_dto)
        .map_err(|e| e.to_envelope_json())
}

#[tauri::command]
pub fn approve_test_run(
    state: tauri::State<'_, HostState>,
    run_id: String,
    spec_fingerprint: String,
    input_manifest_hash: String,
) -> Result<TestApprovalDto, String> {
    let mut runner = state
        .test_runner
        .lock()
        .map_err(|_| DomainError::new(ErrorCode::StorageError, "test runner lock unavailable").to_envelope_json())?;
    runner
        .approve(&run_id, &spec_fingerprint, &input_manifest_hash)
        .map(to_approval_dto)
        .map_err(|e| e.to_envelope_json())
}

#[tauri::command]
pub async fn execute_test_run(
    state: tauri::State<'_, HostState>,
    run_id: String,
    spec_fingerprint: String,
) -> Result<TestRunRecordDto, String> {
    let host = state.inner().clone();
    let flag = Arc::new(AtomicBool::new(false));
    if let Ok(mut map) = host.test_cancel.lock() {
        map.insert(run_id.clone(), Arc::clone(&flag));
    }
    let id_for_cleanup = run_id.clone();
    let res = tauri::async_runtime::spawn_blocking(move || {
        let mut runner = host
            .test_runner
            .lock()
            .map_err(|_| DomainError::new(ErrorCode::StorageError, "test runner lock unavailable").to_envelope_json())?;
        runner
            .execute(&run_id, &spec_fingerprint, Some(flag))
            .map(to_record_dto)
            .map_err(|e| e.to_envelope_json())
    })
    .await
    .map_err(|e| DomainError::new(ErrorCode::StorageError, e.to_string()).to_envelope_json())?;
    if let Ok(mut map) = state.test_cancel.lock() {
        map.remove(&id_for_cleanup);
    }
    res
}

#[tauri::command]
pub fn cancel_test_run(state: tauri::State<'_, HostState>, run_id: String) -> Result<bool, String> {
    let map = state
        .test_cancel
        .lock()
        .map_err(|_| DomainError::new(ErrorCode::StorageError, "cancel map unavailable").to_envelope_json())?;
    if let Some(flag) = map.get(&run_id) {
        flag.store(true, Ordering::Relaxed);
        return Ok(true);
    }
    Ok(false)
}

#[tauri::command]
pub async fn list_test_runs(state: tauri::State<'_, HostState>, workspace_id: String) -> Result<Vec<TestRunRecordDto>, String> {
    use ae_core::sessions_reader::workspace_handoff::{TestInputs, WorkspaceTestBaseline};
    let host = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let (id, root, _) = host.active_workspace();
        if id != workspace_id { return Err("workspace_changed".to_owned()); }
        let records: Vec<_> = host.test_runner.try_lock().map_err(|_| "runner_busy".to_owned())?
            .history().iter().rev().filter(|r| r.workspace_id == id).cloned().collect();
        if records.is_empty() { return Ok(Vec::new()); }
        let inputs = TestInputs::read(&root);
        if host.active_workspace().0 != id { return Err("workspace_changed".to_owned()); }
        Ok(records.into_iter().map(|record| {
            let freshness = WorkspaceTestBaseline::from_record(&record)
                .map_or("unverified", |mut baseline| baseline.compare(&inputs));
            let mut dto = to_record_dto(record);
            dto.freshness = freshness;
            if matches!(freshness, "filesChanged" | "revisionChanged") {
                dto.stale = true;
                dto.stale_reason.get_or_insert_with(|| freshness.to_owned());
            }
            dto
        }).collect())
    }).await.map_err(|e| e.to_string())?
}

/// Live E2E-06 smoke suite covering approval guards, passed/failed/zero-test/cancelled/no-report/
/// self-reported/stale-during-run cases against the verified Python/pytest runtime.
pub fn test_runner_smoke(state: &HostState) -> Result<serde_json::Value, String> {
    if std::env::var_os("AE_WORKSPACE_ROOT").is_some() {
        return Err("E2E-06 requires an isolated fixture. Unset AE_WORKSPACE_ROOT.".into());
    }
    let mut runner = state.test_runner.lock().map_err(|_| "test runner lock unavailable")?;
    let service_file = state.scratch_root.join("pkg").join("service.py");
    let orig_service = std::fs::read_to_string(&service_file).map_err(|e| e.to_string())?;

    // 1. Approval guard + passing controlled pytest run
    let spec_pass = build_pytest_spec(state, Some("tests/test_service.py"), None, Some(30_000))
        .map_err(|e| e.to_envelope_json())?;
    let stale = runner.prepare(spec_pass.clone(), Some(60_000)).map_err(|e| e.to_envelope_json())?;
    runner.approve(&stale.run_id, &stale.spec_fingerprint, &stale.input_manifest_hash)
        .map_err(|e| e.to_envelope_json())?;
    std::fs::write(&service_file, format!("{orig_service}\n# edited after approval\n")).map_err(|e| e.to_string())?;
    let rejected = runner.execute(&stale.run_id, &stale.spec_fingerprint, None);
    std::fs::write(&service_file, &orig_service).map_err(|e| e.to_string())?;
    let stale_approval_rejected = matches!(rejected, Err(e) if e.code == ErrorCode::SourceStale);
    let stale_run_started = state.scratch_root.parent().unwrap().join("test-runs").join(&stale.run_id).exists();
    if !stale_approval_rejected || stale_run_started {
        return Err("E2E-06 stale approval reached test process startup".into());
    }
    let prep_pass = runner.prepare(spec_pass, Some(60_000)).map_err(|e| e.to_envelope_json())?;
    let unapproved_rejected = runner.execute(&prep_pass.run_id, &prep_pass.spec_fingerprint, None).is_err();
    let bad_fp_rejected = runner.approve(&prep_pass.run_id, "sha256:bad", &prep_pass.input_manifest_hash).is_err();
    runner
        .approve(&prep_pass.run_id, &prep_pass.spec_fingerprint, &prep_pass.input_manifest_hash)
        .map_err(|e| e.to_envelope_json())?;
    let pass_run = runner
        .execute(&prep_pass.run_id, &prep_pass.spec_fingerprint, None)
        .map_err(|e| e.to_envelope_json())?;
    let replay_rejected = runner.execute(&prep_pass.run_id, &prep_pass.spec_fingerprint, None).is_err();
    if !unapproved_rejected || !bad_fp_rejected || !replay_rejected
        || pass_run.run_status != RunStatus::Succeeded
        || pass_run.test_status != TestStatus::Passed
        || pass_run.result_source != ResultSource::ControlledReport
        || pass_run.stale
        || pass_run.report.as_ref().map(|r| (r.total, r.passed)) != Some((1, 1))
    {
        return Err("E2E-06 passing run or approval guard check failed".into());
    }

    // 2. Failing test run + staleness marking on previous run
    let broken = orig_service.replace("return plus(x, 1)", "return plus(x, 2)");
    std::fs::write(&service_file, &broken).map_err(|e| e.to_string())?;
    runner.refresh_staleness().map_err(|e| e.to_envelope_json())?;
    let prev_became_stale = runner.history().first().is_some_and(|r| r.stale);
    let spec_fail = build_pytest_spec(state, Some("tests/test_service.py"), None, Some(30_000))
        .map_err(|e| e.to_envelope_json())?;
    let prep_fail = runner.prepare(spec_fail, Some(60_000)).map_err(|e| e.to_envelope_json())?;
    runner
        .approve(&prep_fail.run_id, &prep_fail.spec_fingerprint, &prep_fail.input_manifest_hash)
        .map_err(|e| e.to_envelope_json())?;
    let fail_run = runner
        .execute(&prep_fail.run_id, &prep_fail.spec_fingerprint, None)
        .map_err(|e| e.to_envelope_json())?;
    std::fs::write(&service_file, &orig_service).map_err(|e| e.to_string())?;
    if !prev_became_stale
        || fail_run.run_status != RunStatus::Failed
        || fail_run.test_status != TestStatus::Failed
        || fail_run.result_source != ResultSource::ControlledReport
        || fail_run.report.as_ref().map(|r| r.failed) != Some(1)
    {
        return Err("E2E-06 failing run or post-edit stale check failed".into());
    }

    // 3. Zero-test run (NEVER PASSED)
    let spec_zero = build_pytest_spec(state, Some("tests/test_service.py"), Some("no_such_case_xyz"), Some(30_000))
        .map_err(|e| e.to_envelope_json())?;
    let prep_zero = runner.prepare(spec_zero, Some(60_000)).map_err(|e| e.to_envelope_json())?;
    runner
        .approve(&prep_zero.run_id, &prep_zero.spec_fingerprint, &prep_zero.input_manifest_hash)
        .map_err(|e| e.to_envelope_json())?;
    let zero_run = runner
        .execute(&prep_zero.run_id, &prep_zero.spec_fingerprint, None)
        .map_err(|e| e.to_envelope_json())?;
    if zero_run.test_status != TestStatus::Unknown
        || zero_run.status_reason != "zero_tests_executed"
        || zero_run.report.as_ref().map(|r| r.total) != Some(0)
    {
        return Err("E2E-06 zero-test run must report UNKNOWN (zero_tests_executed)".into());
    }

    // 4. Cancelled run (real process cancelled mid-flight)
    let (python_exe, python_hash) = configured_python().map_err(|e| e.to_envelope_json())?;
    let spec_cancel = TestSpec {
        workspace_id: state.workspace_id.clone(),
        workspace_epoch: 1,
        snapshot_id: current_snapshot_id(state),
        executable: python_exe.clone(),
        executable_sha256: python_hash.clone(),
        argv: vec!["-c".into(), "import time; time.sleep(5)".into()],
        cwd: state.scratch_root.clone(),
        timeout_ms: 10_000,
        junit_xml: false,
    };
    let prep_cancel = runner.prepare(spec_cancel, Some(60_000)).map_err(|e| e.to_envelope_json())?;
    runner
        .approve(&prep_cancel.run_id, &prep_cancel.spec_fingerprint, &prep_cancel.input_manifest_hash)
        .map_err(|e| e.to_envelope_json())?;
    let cancel_flag = Arc::new(AtomicBool::new(false));
    let trigger = Arc::clone(&cancel_flag);
    let cancel_thread = thread::spawn(move || {
        thread::sleep(Duration::from_millis(180));
        trigger.store(true, Ordering::Relaxed);
    });
    let cancel_run = runner
        .execute(&prep_cancel.run_id, &prep_cancel.spec_fingerprint, Some(cancel_flag))
        .map_err(|e| e.to_envelope_json())?;
    let _ = cancel_thread.join();
    if cancel_run.run_status != RunStatus::Cancelled
        || cancel_run.test_status != TestStatus::Cancelled
        || !cancel_run.cancel_requested
    {
        return Err("E2E-06 cancelled run verification failed".into());
    }

    // 5. Exit-0 without report + mid-run file edit staleness + self-reported non-pass
    // Let the child create an input after startup. A timer can fire before approval revalidation.
    let spec_norep = TestSpec {
        workspace_id: state.workspace_id.clone(),
        workspace_epoch: 1,
        snapshot_id: current_snapshot_id(state),
        executable: python_exe,
        executable_sha256: python_hash,
        argv: vec!["-c".into(), "from pathlib import Path; Path('mid_run_probe.py').touch(exist_ok=False); print('All tests passed')".into()],
        cwd: state.scratch_root.clone(),
        timeout_ms: 10_000,
        junit_xml: false,
    };
    let prep_norep = runner.prepare(spec_norep, Some(60_000)).map_err(|e| e.to_envelope_json())?;
    runner
        .approve(&prep_norep.run_id, &prep_norep.spec_fingerprint, &prep_norep.input_manifest_hash)
        .map_err(|e| e.to_envelope_json())?;
    let norep_run = runner
        .execute(&prep_norep.run_id, &prep_norep.spec_fingerprint, None)
        .map_err(|e| e.to_envelope_json())?;
    if norep_run.run_status != RunStatus::Succeeded
        || norep_run.test_status != TestStatus::Unknown
        || norep_run.result_source != ResultSource::ControlledExitOnly
        || !norep_run.stale
    {
        return Err("E2E-06 exit-0-without-report or mid-run stale check failed".into());
    }

    let (self_status, self_source, self_reason) = classify_self_reported("CLI claims: 1 passed");
    if self_status != TestStatus::Unknown || self_source != ResultSource::SelfReported {
        return Err("E2E-06 self-reported claim must stay UNKNOWN".into());
    }

    Ok(serde_json::json!({
        "e2e06": true,
        "approvalGuards": { "unapprovedRejected": unapproved_rejected, "badFingerprintRejected": bad_fp_rejected, "replayRejected": replay_rejected,
            "staleApprovalRejected": stale_approval_rejected, "staleRunStarted": stale_run_started },
        "passedRun": to_record_dto(pass_run),
        "prevBecameStaleAfterEdit": prev_became_stale,
        "failedRun": to_record_dto(fail_run),
        "zeroTestRun": to_record_dto(zero_run),
        "cancelledRun": to_record_dto(cancel_run),
        "exitZeroNoReportStaleRun": to_record_dto(norep_run),
        "selfReportedClaim": { "testStatus": self_status.as_str(), "resultSource": self_source.as_str(), "reason": self_reason }
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn python_requires_both_explicit_settings_and_a_valid_digest() {
        let exe = std::env::current_exe().unwrap();
        let hash = "aB".repeat(32);
        assert!(python_config(None, None).is_err());
        assert!(python_config(None, Some(hash.clone())).is_err());
        assert!(python_config(Some(exe.clone()), None).is_err());
        assert!(python_config(Some("python".into()), Some(hash.clone())).is_err());
        for invalid in ["0".repeat(63), "x".repeat(64), "0".repeat(65)] {
            assert!(python_config(Some(exe.clone()), Some(invalid)).is_err());
        }
        let pair = python_config(Some(exe.clone()), Some(hash.clone())).unwrap();
        assert_eq!(pair, (exe, hash));
    }
}
