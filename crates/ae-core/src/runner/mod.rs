//! Controlled test runner domain model, manifest binding, safe JUnit parser, and execution service.
//! Implements PRD 12.4, P0-10 E2E-06, and DEV-20.

pub mod junit;
pub mod manifest;
pub mod service;

use ae_domain::error::{DomainError, ErrorCode};
use std::path::PathBuf;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RunStatus {
    NotRun,
    Running,
    Succeeded,
    Failed,
    Cancelled,
    TimedOut,
    Unknown,
}

impl RunStatus {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::NotRun => "NOT_RUN",
            Self::Running => "RUNNING",
            Self::Succeeded => "SUCCEEDED",
            Self::Failed => "FAILED",
            Self::Cancelled => "CANCELLED",
            Self::TimedOut => "TIMED_OUT",
            Self::Unknown => "UNKNOWN",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TestStatus {
    NotRun,
    Running,
    Passed,
    Failed,
    Cancelled,
    TimedOut,
    Unknown,
}

impl TestStatus {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::NotRun => "NOT_RUN",
            Self::Running => "RUNNING",
            Self::Passed => "PASSED",
            Self::Failed => "FAILED",
            Self::Cancelled => "CANCELLED",
            Self::TimedOut => "TIMED_OUT",
            Self::Unknown => "UNKNOWN",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResultSource {
    ControlledReport,
    ControlledExitOnly,
    SelfReported,
    None,
}

impl ResultSource {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ControlledReport => "controlled_report",
            Self::ControlledExitOnly => "controlled_exit_only",
            Self::SelfReported => "self_reported",
            Self::None => "none",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TestCaseItem {
    pub classname: String,
    pub name: String,
    pub status: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TestReportSummary {
    pub total: u64,
    pub passed: u64,
    pub failed: u64,
    pub errors: u64,
    pub skipped: u64,
    pub cases: Vec<TestCaseItem>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TestSpec {
    pub workspace_id: String,
    pub workspace_epoch: u64,
    pub snapshot_id: Option<String>,
    pub executable: PathBuf,
    pub executable_sha256: String,
    pub argv: Vec<String>,
    pub cwd: PathBuf,
    pub timeout_ms: u64,
    pub junit_xml: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TestApproval {
    pub approval_id: String,
    pub run_id: String,
    pub spec_fingerprint: String,
    pub input_manifest_hash: String,
    pub approved_at_ms: u64,
    pub expires_at_ms: u64,
    pub policy_revision: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreparedTestRun {
    pub run_id: String,
    pub spec: TestSpec,
    pub input_manifest_hash: String,
    pub input_file_count: usize,
    pub spec_fingerprint: String,
    pub runs_repository_code: bool,
    pub isolation_note: String,
    pub created_at_ms: u64,
    pub expires_at_ms: u64,
    pub approval: Option<TestApproval>,
    pub executed: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TestRunRecord {
    pub git_revision: Option<(String, String)>,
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
    pub stale: bool,
    pub stale_reason: Option<String>,
    pub isolation_note: String,
    pub started_at_ms: u64,
    pub ended_at_ms: Option<u64>,
    pub elapsed_ms: Option<u64>,
    pub exit_code: Option<i32>,
    pub cancel_requested: bool,
    pub timed_out: bool,
    pub run_status: RunStatus,
    pub test_status: TestStatus,
    pub status_reason: String,
    pub result_source: ResultSource,
    pub report: Option<TestReportSummary>,
    pub report_error: Option<String>,
    pub stdout: String,
    pub stderr: String,
    pub output_truncated: bool,
}

/// Evaluates separate `(run_status, test_status, status_reason, result_source)` per PRD 12.4 & DEV-20.
pub fn evaluate_verdict(
    exit_code: Option<i32>,
    cancel_requested: bool,
    timed_out: bool,
    report: Option<&TestReportSummary>,
    report_error: Option<&DomainError>,
) -> (RunStatus, TestStatus, String, ResultSource) {
    if cancel_requested {
        return (
            RunStatus::Cancelled,
            TestStatus::Cancelled,
            "cancelled_by_user".to_string(),
            ResultSource::None,
        );
    }
    if timed_out {
        return (
            RunStatus::TimedOut,
            TestStatus::TimedOut,
            "timeout_exceeded".to_string(),
            ResultSource::None,
        );
    }
    let run_status = match exit_code {
        Some(0) => RunStatus::Succeeded,
        Some(_) => RunStatus::Failed,
        None => RunStatus::Unknown,
    };
    if let Some(rep) = report {
        let executed = rep.total.saturating_sub(rep.skipped);
        if rep.total == 0 {
            return (
                run_status,
                TestStatus::Unknown,
                "zero_tests_executed".to_string(),
                ResultSource::ControlledReport,
            );
        }
        if rep.failed > 0 || rep.errors > 0 || exit_code != Some(0) {
            return (
                run_status,
                TestStatus::Failed,
                "test_failures_or_nonzero_exit".to_string(),
                ResultSource::ControlledReport,
            );
        }
        if executed == 0 {
            return (
                run_status,
                TestStatus::Unknown,
                "all_tests_skipped".to_string(),
                ResultSource::ControlledReport,
            );
        }
        return (
            RunStatus::Succeeded,
            TestStatus::Passed,
            "verified_controlled_report".to_string(),
            ResultSource::ControlledReport,
        );
    }
    let reason = report_error
        .map(|e| format!("invalid_or_missing_report: {}", e.message))
        .unwrap_or_else(|| "missing_verified_test_report".to_string());
    let invalid_report = report_error
        .is_some_and(|error| matches!(error.code, ErrorCode::InvalidArgument | ErrorCode::PermissionDenied));
    let test_status = match exit_code {
        _ if invalid_report => TestStatus::Unknown,
        Some(0) => TestStatus::Unknown,
        Some(_) => TestStatus::Failed,
        None => TestStatus::Unknown,
    };
    (run_status, test_status, reason, ResultSource::ControlledExitOnly)
}

/// Self-reported CLI/Agent claims NEVER map to `TestStatus::Passed` (PRD 12.4 / V-12).
pub fn classify_self_reported(claim_text: &str) -> (TestStatus, ResultSource, String) {
    let preview: String = claim_text.chars().take(80).collect();
    (
        TestStatus::Unknown,
        ResultSource::SelfReported,
        format!("unverified_self_report_not_passed: {preview}"),
    )
}
