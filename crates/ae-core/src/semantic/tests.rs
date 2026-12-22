use std::collections::BTreeSet;
use std::fs;
use std::path::Path;

use serde_json::json;

use super::{AuditLogger, SemanticEngine, SessionManager};
use crate::python::{PythonIndexOptions, PythonIndexer};
use crate::storage::StorageDb;

fn repo_root() -> std::path::PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("repo root")
        .to_path_buf()
}

fn copy_dir(src: &Path, dst: &Path) {
    fs::create_dir_all(dst).unwrap();
    for entry in fs::read_dir(src).unwrap() {
        let entry = entry.unwrap();
        let to = dst.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_dir(&entry.path(), &to);
        } else {
            fs::copy(entry.path(), to).unwrap();
        }
    }
}

#[test]
fn seven_tools_pagination_isolation_revocation_audit_and_native_context_work_end_to_end() {
    let tmp = std::env::temp_dir().join(format!("ae_semantic_s103_{}", std::process::id()));
    let _ = fs::remove_dir_all(&tmp);
    let ws_a = tmp.join("ws_a");
    let ws_b = tmp.join("ws_b");
    copy_dir(&repo_root().join("tests/fixtures/python/minimal"), &ws_a);
    copy_dir(&repo_root().join("tests/fixtures/python/inventory"), &ws_b);

    let mut db = StorageDb::open_in_memory().expect("db");
    let mut idx = PythonIndexer::new().expect("idx");

    let opts_a = PythonIndexOptions {
        workspace_id: "ws-alpha".into(),
        lineage: "workspace-lineage".into(),
        source_root: ".".into(),
        skip_paths: BTreeSet::new(),
    };
    let snap_a1 = idx.index_workspace(&ws_a, &opts_a).expect("index a1");
    let p_a1 = db.publish_snapshot(&snap_a1.to_publish_request(None, None, vec![], vec![])).expect("pub a1");

    let opts_b = PythonIndexOptions {
        workspace_id: "ws-beta".into(),
        lineage: "workspace-lineage".into(),
        source_root: ".".into(),
        skip_paths: BTreeSet::new(),
    };
    let snap_b1 = idx.index_workspace(&ws_b, &opts_b).expect("index b1");
    let _p_b1 = db.publish_snapshot(&snap_b1.to_publish_request(None, None, vec![], vec![])).expect("pub b1");

    let mut sessions = SessionManager::new();
    let (sess_a, tok_a) = sessions.create_session("ws-alpha").expect("sess a");
    let (_sess_b, tok_b) = sessions.create_session("ws-beta").expect("sess b");
    let audit_path = tmp.join("audit.ndjson");
    let audit = AuditLogger::new(audit_path.clone());

    // 1. get_project_overview & get_index_status
    let ov = SemanticEngine::call_tool(&db, &mut sessions, Some(&audit), &tok_a, "req-1", "get_project_overview", &json!({})).expect("overview");
    assert_eq!(ov["snapshot_id"].as_str(), Some(p_a1.snapshot_id.as_str()));
    assert_eq!(ov["data"]["files"].as_u64(), Some(4));
    assert_eq!(ov["data"]["symbols"].as_u64(), Some(4));

    let st = SemanticEngine::call_tool(&db, &mut sessions, Some(&audit), &tok_a, "req-2", "get_index_status", &json!({"snapshot_id": p_a1.snapshot_id})).expect("status");
    assert_eq!(st["freshness"]["head"].as_str(), Some("current"));

    // 2. search_symbols S1 page 1 (limit=2), then publish S2, then read S1 page 2 with original cursor!
    let p1 = SemanticEngine::call_tool(&db, &mut sessions, Some(&audit), &tok_a, "req-3", "search_symbols", &json!({"query": "pkg", "limit": 2})).expect("search p1");
    assert_eq!(p1["truncated"].as_bool(), Some(true));
    let cursor = p1["next_cursor"].as_str().expect("next_cursor").to_string();

    // Mutate pkg/math_ops.py body and publish S2
    let math_path = ws_a.join("pkg/math_ops.py");
    fs::write(&math_path, "def add(a: int, b: int) -> int:\n    return a + b + 1\n").unwrap();
    let snap_a2 = idx.index_workspace(&ws_a, &opts_a).expect("index a2");
    let p_a2 = db.publish_snapshot(&snap_a2.to_publish_request(Some(p_a1.epoch), Some(p_a1.snapshot_id.clone()), vec![], vec![])).expect("pub a2");
    assert_ne!(p_a2.snapshot_id, p_a1.snapshot_id);

    // S1 cursor MUST still read S1 page 2 with freshness.head == "stale"
    let p2 = SemanticEngine::call_tool(&db, &mut sessions, Some(&audit), &tok_a, "req-4", "search_symbols", &json!({"query": "pkg", "limit": 2, "cursor": cursor})).expect("search p2");
    assert_eq!(p2["snapshot_id"].as_str(), Some(p_a1.snapshot_id.as_str()));
    assert_eq!(p2["freshness"]["head"].as_str(), Some("stale"));

    // Cross-workspace cursor reuse by Session B MUST be rejected with PERMISSION_DENIED
    let cross_cur = SemanticEngine::call_tool(&db, &mut sessions, Some(&audit), &tok_b, "req-5", "search_symbols", &json!({"query": "pkg", "limit": 2, "cursor": cursor})).expect_err("cross cursor");
    assert_eq!(cross_cur["code"].as_str(), Some("PERMISSION_DENIED"));

    // Cross-workspace explicit request by Session A targeting ws-beta MUST be rejected
    let cross_ws = SemanticEngine::call_tool(&db, &mut sessions, Some(&audit), &tok_a, "req-6", "get_project_overview", &json!({"workspace_id": "ws-beta"})).expect_err("cross ws");
    assert_eq!(cross_ws["code"].as_str(), Some("PERMISSION_DENIED"));

    // 3. get_symbol, get_symbol_source, get_callers, get_callees on S2
    let add_node = snap_a2.nodes.iter().find(|n| n.qualified_name == "pkg.math_ops.add").unwrap();
    let total_node = snap_a2.nodes.iter().find(|n| n.qualified_name == "pkg.service.total").unwrap();

    let sym = SemanticEngine::call_tool(&db, &mut sessions, Some(&audit), &tok_a, "req-7", "get_symbol", &json!({"identity_id": add_node.identity_id})).expect("get_symbol");
    assert_eq!(sym["data"]["qualified_name"].as_str(), Some("pkg.math_ops.add"));
    assert_eq!(sym["data"]["language"].as_str(), Some("python"));

    let src = SemanticEngine::call_tool(&db, &mut sessions, Some(&audit), &tok_a, "req-8", "get_symbol_source", &json!({"identity_id": add_node.identity_id, "max_bytes": 64})).expect("get_symbol_source");
    assert!(src["data"]["text"].as_str().unwrap().contains("return a + b + 1"));
    assert_eq!(src["truncated"].as_bool(), Some(false));

    let callers = SemanticEngine::call_tool(&db, &mut sessions, Some(&audit), &tok_a, "req-9", "get_callers", &json!({"identity_id": add_node.identity_id, "hops": 2})).expect("get_callers");
    let caller_names: Vec<&str> = callers["data"]["nodes"].as_array().unwrap().iter().map(|n| n["qualified_name"].as_str().unwrap()).collect();
    assert!(caller_names.contains(&"pkg.service.total"));
    assert!(caller_names.contains(&"tests.test_service.test_total"));

    let callees = SemanticEngine::call_tool(&db, &mut sessions, Some(&audit), &tok_a, "req-10", "get_callees", &json!({"identity_id": total_node.identity_id, "hops": 1})).expect("get_callees");
    let callee_names: Vec<&str> = callees["data"]["nodes"].as_array().unwrap().iter().map(|n| n["qualified_name"].as_str().unwrap()).collect();
    assert!(callee_names.contains(&"pkg.math_ops.add"));

    // 4. Native StorageDb Context delivery state machine (draft -> review -> claim -> crash recovery -> no resend + stale reject)
    let draft = db.context_draft("ws-alpha", &p_a2.snapshot_id, &add_node.identity_id).expect("draft");
    let cid = draft["id"].as_str().unwrap().to_string();
    let chash = draft["hash"].as_str().unwrap().to_string();
    assert_eq!(draft["state"].as_str(), Some("DRAFT"));
    assert!(db.context_claim("ws-alpha", &cid, &chash, Some(&sess_a.session_id)).is_err(), "unreviewed claim must fail");
    assert!(db.context_review("ws-alpha", &cid, "sha256:0000").is_err(), "wrong hash review must fail");
    let reviewed = db.context_review("ws-alpha", &cid, &chash).expect("review");
    assert_eq!(reviewed["state"].as_str(), Some("REVIEWED"));
    let claimed = db.context_claim("ws-alpha", &cid, &chash, Some(&sess_a.session_id)).expect("claim");
    assert!(claimed.is_some());
    assert_eq!(db.context_recover_on_startup("ws-alpha").expect("recover"), 1);
    let after_rec = db.context_status("ws-alpha", &cid, &chash).expect("status");
    assert_eq!(after_rec["state"].as_str(), Some("UNKNOWN"));
    // Unknown delivery must NOT resend automatically!
    assert!(db.context_claim("ws-alpha", &cid, &chash, Some(&sess_a.session_id)).expect("no resend").is_none());

    // Stale snapshot claim rejected
    let stale_draft = db.context_draft("ws-alpha", &p_a1.snapshot_id, &add_node.identity_id).expect("stale draft");
    let scid = stale_draft["id"].as_str().unwrap().to_string();
    let schash = stale_draft["hash"].as_str().unwrap().to_string();
    db.context_review("ws-alpha", &scid, &schash).expect("review stale");
    let stale_err = db.context_claim("ws-alpha", &scid, &schash, Some(&sess_a.session_id)).expect_err("stale reject");
    assert_eq!(stale_err.code, ae_domain::error::ErrorCode::SourceStale);

    // 5. Revoke Session A -> Session A fails immediately while Session B stays unaffected!
    sessions.revoke_session(&sess_a.session_id).expect("revoke a");
    let after_rev = SemanticEngine::call_tool(&db, &mut sessions, Some(&audit), &tok_a, "req-11", "get_project_overview", &json!({})).expect_err("revoked");
    assert_eq!(after_rev["code"].as_str(), Some("PERMISSION_DENIED"));
    let b_ok = SemanticEngine::call_tool(&db, &mut sessions, Some(&audit), &tok_b, "req-12", "get_project_overview", &json!({})).expect("b still ok");
    assert_eq!(b_ok["workspace_id"].as_str(), Some("ws-beta"));

    // 6. Verify desensitized NDJSON audit log contains ZERO bearer tokens, ZERO queries, ZERO source text!
    let audit_raw = fs::read_to_string(&audit_path).expect("read audit");
    assert!(audit_raw.lines().count() >= 12);
    assert!(!audit_raw.contains(&tok_a), "audit leaked tok_a");
    assert!(!audit_raw.contains(&tok_b), "audit leaked tok_b");
    assert!(!audit_raw.contains("return a + b"), "audit leaked source code");
    assert!(!audit_raw.contains("\"query\""), "audit leaked query string");

    let _ = fs::remove_dir_all(&tmp);
}
