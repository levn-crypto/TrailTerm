//! E2E-07 in-process desktop/Core fault-injection smoke suite (isolated scratch only).

use crate::commands::{HostState, SaveInput, ScratchFileAccess, load_snapshot_graph};
use ae_core::fs::document_service::DocumentService;
use ae_core::runner::{RunStatus, TestStatus};
use ae_core::snapshot::SnapshotStore;
use ae_domain::app::SaveDocumentRequest;
use ae_domain::error::ErrorCode;
use ae_domain::sha256::sha256_prefixed;
use std::fs;
use std::path::PathBuf;

pub fn fault_injection_smoke(state: &HostState) -> Result<serde_json::Value, String> {
    let store = state.snapshot_store.as_ref().map_err(Clone::clone)?;

    // 1. Bridge SHA-256 tamper & missing DB rejected before execution
    let bridge_env = std::env::var_os("AE_SNAPSHOT_BRIDGE").ok_or("Missing AE_SNAPSHOT_BRIDGE")?;
    let db_env = std::env::var_os("AE_SNAPSHOT_DATABASE").ok_or("Missing AE_SNAPSHOT_DATABASE")?;
    let tamper_err = SnapshotStore::open(
        PathBuf::from(&bridge_env),
        PathBuf::from(&db_env),
        state.workspace_id.clone(),
        &"0".repeat(64),
    )
    .err()
    .ok_or("Tampered bridge hash was accepted")?;
    let missing_err = SnapshotStore::open(
        PathBuf::from(&bridge_env),
        state.scratch_root.join("no-such-snapshot.db"),
        state.workspace_id.clone(),
        &std::env::var("AE_SNAPSHOT_BRIDGE_SHA256").unwrap_or_default(),
    )
    .err()
    .ok_or("Missing database was accepted")?;
    if tamper_err.code != ErrorCode::SourceUnavailable || missing_err.code != ErrorCode::SourceUnavailable {
        return Err("Unexpected error code for bridge tamper or missing DB".into());
    }

    // 2. Path traversal blocked + read-only write failure preserves original source bytes
    let fa = ScratchFileAccess::new(state.scratch_root.clone());
    let svc = DocumentService::new(&fa);
    let traversal_rejected = svc.open_document(&state.workspace_id, "../outside.py").is_err()
        && svc.open_document(&state.workspace_id, r"C:\Windows\win.ini").is_err();
    let ro_rel = "pkg/__init__.py";
    let ro_path = state.scratch_root.join("pkg").join("__init__.py");
    let orig_bytes = fs::read(&ro_path).map_err(|e| e.to_string())?;
    let orig_hash = sha256_prefixed(&orig_bytes);
    let orig_perms = fs::metadata(&ro_path).map_err(|e| e.to_string())?.permissions();
    let mut ro_perms = orig_perms.clone();
    ro_perms.set_readonly(true);
    fs::set_permissions(&ro_path, ro_perms).map_err(|e| e.to_string())?;
    let write_err = svc.save_document(&SaveDocumentRequest {
        workspace_id: state.workspace_id.clone(),
        relative_path: ro_rel.into(),
        expected_hash: orig_hash.clone(),
        document_revision: 1,
        text: "# should fail on read-only target\n".into(),
    });
    let _ = fs::set_permissions(&ro_path, orig_perms);
    let after_bytes = fs::read(&ro_path).map_err(|e| e.to_string())?;
    let tmp_leftover = ro_path.with_extension("tmp.aeditor").exists();
    if !traversal_rejected || write_err.is_ok() || after_bytes != orig_bytes || tmp_leftover {
        return Err("Traversal rejection or failed-write source preservation failed".into());
    }

    // 3. Context DISPATCHING crash recovery -> UNKNOWN (crash_recovery), no auto-resend
    let graph = load_snapshot_graph(state)?;
    let snap1 = graph["snapshotId"].as_str().ok_or("Missing snapshotId")?.to_string();
    let node_id = graph["nodes"]
        .as_array()
        .and_then(|arr| arr.iter().find(|n| n["kind"] == "Function"))
        .and_then(|n| n["id"].as_str())
        .ok_or("Missing function node")?
        .to_string();
    let d1: serde_json::Value = serde_json::from_str(
        &store.context_operation("draft", &[&snap1, &node_id]).map_err(|e| e.to_envelope_json())?,
    )
    .map_err(|e| e.to_string())?;
    let id1 = d1["id"].as_str().ok_or("Missing draft id")?;
    let hash1 = d1["hash"].as_str().ok_or("Missing draft hash")?;
    let _ = store.context_operation("review", &[id1, hash1]).map_err(|e| e.to_envelope_json())?;
    let claimed = store.context_operation("claim", &[id1, hash1]).map_err(|e| e.to_envelope_json())?;
    if !claimed.starts_with('!') {
        return Err("Expected fresh claim bytes before simulated crash".into());
    }
    let rec_json: serde_json::Value = serde_json::from_str(
        &store.context_operation("recover", &[]).map_err(|e| e.to_envelope_json())?,
    )
    .map_err(|e| e.to_string())?;
    let status1: serde_json::Value = serde_json::from_str(
        &store.context_operation("status", &[id1, hash1]).map_err(|e| e.to_envelope_json())?,
    )
    .map_err(|e| e.to_string())?;
    let replay_claim = store.context_operation("claim", &[id1, hash1]).map_err(|e| e.to_envelope_json())?;
    if rec_json["recovered"].as_u64().unwrap_or(0) < 1
        || status1["state"] != "UNKNOWN"
        || replay_claim.starts_with('!')
    {
        return Err("Context crash recovery or no-resend guard failed".into());
    }

    // 4. Stale snapshot Context claim rejected after head advances via save_and_refresh
    let d2: serde_json::Value = serde_json::from_str(
        &store.context_operation("draft", &[&snap1, &node_id]).map_err(|e| e.to_envelope_json())?,
    )
    .map_err(|e| e.to_string())?;
    let id2 = d2["id"].as_str().ok_or("Missing second draft id")?;
    let hash2 = d2["hash"].as_str().ok_or("Missing second draft hash")?;
    let _ = store.context_operation("review", &[id2, hash2]).map_err(|e| e.to_envelope_json())?;

    let math_doc = svc.open_document(&state.workspace_id, "pkg/math_ops.py").map_err(|e| e.to_envelope_json())?;
    let updated_text = format!("{}\ndef fault_probe_fn(v):\n    return v + v\n", math_doc.text);
    let saved = crate::commands::save_and_refresh_for_faults(
        state,
        SaveInput {
            relative_path: "pkg/math_ops.py".into(),
            expected_hash: math_doc.base_hash,
            document_revision: math_doc.document_revision,
            text: updated_text,
        },
    )?;
    let snap2 = load_snapshot_graph(state)?["snapshotId"].as_str().unwrap_or("").to_string();
    let stale_claim_rejected = store.context_operation("claim", &[id2, hash2]).is_err();
    if snap2 == snap1 || !stale_claim_rejected || saved.refresh.is_none() {
        return Err("Stale snapshot context claim was not rejected after head advance".into());
    }

    // 5. Controlled test runner crash recovery (RUNNING intent -> UNKNOWN, not re-executed)
    let crash_dir = state.scratch_root.parent().unwrap().join("test-runs").join("run-fault-crash-1");
    fs::create_dir_all(&crash_dir).map_err(|e| e.to_string())?;
    fs::write(
        crash_dir.join("intent.state"),
        format!(
            "RUNNING\nworkspace_id={}\nworkspace_epoch=1\nsnapshot_id={snap2}\ninput_manifest_hash=sha256:0000\nstarted_at_ms=100\n",
            state.workspace_id
        ),
    )
    .map_err(|e| e.to_string())?;
    let recovered_runs = state
        .test_runner
        .lock()
        .map_err(|_| "runner lock unavailable")?
        .recover_unfinished_runs()
        .map_err(|e| e.to_envelope_json())?;
    let runner_recovered = recovered_runs.iter().any(|r| {
        r.run_id == "run-fault-crash-1"
            && r.run_status == RunStatus::Unknown
            && r.test_status == TestStatus::Unknown
            && r.status_reason == "crash_recovery"
            && r.stale
    });
    if !runner_recovered {
        return Err("Test runner crash recovery check failed".into());
    }

    Ok(serde_json::json!({
        "e2e07DesktopFaults": true,
        "tamperBridgeRejected": true,
        "missingDbRejected": true,
        "pathTraversalRejected": traversal_rejected,
        "readonlyWritePreservedSource": true,
        "contextCrashRecoveredCount": rec_json["recovered"],
        "contextRecoveredState": status1["state"],
        "contextUnknownNoAutoResend": !replay_claim.starts_with('!'),
        "staleSnapshotClaimRejected": stale_claim_rejected,
        "testRunnerCrashRecovered": runner_recovered,
        "oldHead": snap1,
        "newHead": snap2
    }))
}
