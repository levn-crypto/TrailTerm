use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use serde_json::Value;

use super::{IndexedWorkspace, PythonIndexOptions, PythonIndexer};
use crate::storage::StorageDb;

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("workspace root")
        .to_path_buf()
}

fn copy_dir_recursive(src: &Path, dst: &Path) {
    fs::create_dir_all(dst).expect("mkdir");
    for entry in fs::read_dir(src).expect("read_dir") {
        let entry = entry.expect("entry");
        let ty = entry.file_type().expect("type");
        let target = dst.join(entry.file_name());
        if ty.is_dir() {
            copy_dir_recursive(&entry.path(), &target);
        } else if ty.is_file() {
            fs::copy(entry.path(), target).expect("copy");
        }
    }
}

#[test]
fn dirty_publish_preserves_history_and_matches_full_publish() {
    use crate::storage::StorageDb;

    let parent = std::env::temp_dir();
    let root = parent.join(format!("aeditor-dirty-publish-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(&root).expect("create isolated workspace");
    fs::write(root.join("provider.py"), "def add(x):\n    return x + 1\n").unwrap();
    fs::write(root.join("caller.py"), "from provider import add\n\ndef total(x):\n    return add(x)\n").unwrap();
    fs::write(root.join("other.py"), "def other(x):\n    return x\n").unwrap();

    let opts = PythonIndexOptions::default();
    let mut indexer = PythonIndexer::new().unwrap();
    let old = indexer.index_workspace(&root, &opts).unwrap();
    let mut db = StorageDb::open_in_memory().unwrap();
    let mut reference = StorageDb::open_in_memory().unwrap();
    let parent_request = old.to_publish_request(Some(1), None, vec![], vec![]);
    db.publish_snapshot(&parent_request).unwrap();
    reference.publish_snapshot(&parent_request).unwrap();

    let original_bytes = fs::read(root.join("provider.py")).unwrap();
    fs::write(root.join("provider.py"), "def add(x, y):\n    return x + y\n").unwrap();
    let delta = indexer.index_dirty(&root, &opts, 1, &old.snapshot_id, &["provider.py"]).unwrap().unwrap();
    assert_eq!((delta.reused_files, delta.parsed_files), (2, 1));
    // Failed publish (wrong epoch) must NOT advance or drop the warm baseline.
    let bad_epoch = indexer.index_dirty(&root, &opts, 99, &old.snapshot_id, &["provider.py"]).unwrap().unwrap();
    assert!(db.publish_index_delta(&bad_epoch).is_err(), "stale epoch was accepted");
    let next = db.publish_index_delta(&delta).unwrap();
    assert!(db.publish_index_delta(&delta).is_err(), "stale parent was accepted");
    indexer.commit_delta(delta);
    let cold = PythonIndexer::new().unwrap().index_workspace(&root, &opts).unwrap();
    reference.publish_snapshot(&cold.to_publish_request(Some(1), Some(old.snapshot_id.clone()), vec![], vec![])).unwrap();
    assert_eq!(next.snapshot_id, cold.snapshot_id);

    for table in ["snapshot_files", "snapshot_sources", "snapshot_nodes", "snapshot_edges", "snapshot_edge_evidence"] {
        let sql = format!("SELECT quote({}) FROM {table} WHERE snapshot_id=?1 ORDER BY 1",
            match table {
                "snapshot_files" => "relative_path || ':' || generation || ':' || content_hash",
                "snapshot_sources" => "relative_path || ':' || file_version_id || ':' || content_hash",
                "snapshot_nodes" => "identity_id || ':' || version_id || ':' || file_hash",
                "snapshot_edges" => "edge_key || ':' || edge_version_id",
                _ => "edge_key || ':' || relative_path || ':' || file_hash || ':' || start_byte || ':' || end_byte",
            });
        let rows = |store: &StorageDb| -> Vec<String> {
            store.conn.prepare(&sql).unwrap()
                .query_map([&next.snapshot_id], |row| row.get::<_, String>(0)).unwrap()
                .collect::<Result<Vec<_>, _>>().unwrap()
        };
        assert_eq!(rows(&db), rows(&reference), "{table}");
    }

    // Syntax error in dirty file must preserve warm baseline so subsequent fix still reuses unchanged files!
    fs::write(root.join("provider.py"), "def broken(\n    return 1\n").unwrap();
    let broken = indexer.index_dirty(&root, &opts, 1, &next.snapshot_id, &["provider.py"]).unwrap().unwrap();
    assert!(!broken.syntax_errors().is_empty());
    assert!(db.publish_index_delta(&broken).is_err());

    fs::write(root.join("provider.py"), original_bytes).unwrap();
    let revert = indexer.index_dirty(&root, &opts, 1, &next.snapshot_id, &["provider.py"]).unwrap().unwrap();
    assert_eq!((revert.reused_files, revert.parsed_files), (2, 1));
    assert!(db.publish_index_delta(&revert).unwrap().reused_existing_snapshot);
    indexer.commit_delta(revert);
    let _ = fs::remove_dir_all(root);
}

fn assert_full_incremental_equal(inc: &IndexedWorkspace, full: &IndexedWorkspace) {
    assert_eq!(inc.snapshot_id, full.snapshot_id, "snapshot_id mismatch");
    assert_eq!(inc.nodes, full.nodes, "nodes mismatch");
    assert_eq!(inc.edges, full.edges, "edges mismatch");
    assert_eq!(inc.unresolved, full.unresolved, "unresolved mismatch");
    assert_eq!(inc.diagnostics, full.diagnostics, "diagnostics mismatch");
}

#[test]
fn golden_minimal_baseline_body_and_signature_incremental_equivalence() {
    let root = repo_root();
    let fixture = root.join("tests/fixtures/python/minimal");
    let golden_raw = fs::read_to_string(root.join("tests/golden/python-minimal-v1.json"))
        .expect("read minimal golden");
    let golden: Value = serde_json::from_str(&golden_raw).expect("parse minimal golden");

    let opts = PythonIndexOptions {
        workspace_id: "fixture-workspace".to_string(),
        lineage: "fixture-lineage".to_string(),
        source_root: ".".to_string(),
        skip_paths: BTreeSet::new(),
    };
    let mut indexer = PythonIndexer::new().expect("indexer");
    let base = indexer.index_workspace(&fixture, &opts).expect("index minimal");

    // Verify exact Scheme v2 golden vector for pkg.math_ops.add
    let add_node = base
        .nodes
        .iter()
        .find(|n| n.qualified_name == "pkg.math_ops.add")
        .expect("add node");
    assert_eq!(
        add_node.signature_hash,
        "sha256:9d1d2fc158e4d8e23f51254b9516f599540990902c0998144db42e5421c6aa25"
    );
    assert_eq!(
        add_node.identity_id,
        "sha256:ed3d6a403fb4794ba20b87162a898fcab0d3970c76916e576d748d9f2f52eca0"
    );

    // Verify declarations & bind golden IDs
    let mut id_map: BTreeMap<String, String> = BTreeMap::new();
    for file_node in base.nodes.iter().filter(|n| n.kind == "File") {
        id_map.insert(file_node.qualified_name.clone(), file_node.identity_id.clone());
    }
    for decl in golden["declarations"].as_array().expect("declarations") {
        let qname = decl["qualified_name"].as_str().unwrap();
        let path = decl["path"].as_str().unwrap();
        let start = decl["range"][0].as_u64().unwrap() as usize;
        let end = decl["range"][1].as_u64().unwrap() as usize;
        let roles: Vec<String> = decl["roles"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| r.as_str().unwrap().to_string())
            .collect();
        let matched: Vec<_> = base
            .nodes
            .iter()
            .filter(|n| n.qualified_name == qname && n.source.relative_path == path)
            .collect();
        assert_eq!(matched.len(), 1, "unique match for {qname}");
        let n = matched[0];
        assert_eq!(n.source.byte_range.start, start);
        assert_eq!(n.source.byte_range.end, end);
        assert_eq!(n.roles, roles);
        id_map.insert(decl["id"].as_str().unwrap().to_string(), n.identity_id.clone());
    }

    // Verify expected edges
    for exp in golden["expected_edges"].as_array().unwrap() {
        let etype = exp["type"].as_str().unwrap();
        let src_id = &id_map[exp["source"].as_str().unwrap()];
        let dst_id = &id_map[exp["target"].as_str().unwrap()];
        let path = exp["path"].as_str().unwrap();
        let start = exp["range"][0].as_u64().unwrap() as usize;
        let end = exp["range"][1].as_u64().unwrap() as usize;
        let edge = base
            .edges
            .iter()
            .find(|e| {
                e.relation_type == etype
                    && &e.source_identity == src_id
                    && &e.target_identity == dst_id
            })
            .unwrap_or_else(|| panic!("missing expected edge {etype} {src_id} -> {dst_id}"));
        assert_eq!(edge.assertion, "observed_static");
        assert!(
            edge.evidence
                .iter()
                .any(|s| s.relative_path == path && s.byte_range.start == start && s.byte_range.end == end),
            "missing evidence site for {etype}"
        );
    }

    // Verify unresolved dynamic call and forbidden_edges
    let invoke_id = &id_map["invoke"];
    assert!(base.unresolved.iter().any(|u| {
        &u.source_identity == invoke_id
            && u.relation_type == "CALLS"
            && u.reason == "dynamic"
            && u.source.relative_path == "pkg/service.py"
            && u.source.byte_range.start == 118
            && u.source.byte_range.end == 139
    }));
    assert!(!base.edges.iter().any(|e| {
        e.relation_type == "CALLS"
            && &e.source_identity == invoke_id
            && e.evidence.iter().any(|s| s.byte_range.start == 118 && s.byte_range.end == 139)
    }));

    // Incremental case 1: body_change
    let tmp_base = std::env::temp_dir().join(format!(
        "ae_py_minimal_test_{}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&tmp_base);
    let body_dir = tmp_base.join("body");
    copy_dir_recursive(&fixture, &body_dir);
    let mut inc_body = PythonIndexer::new().expect("indexer");
    let before = inc_body.index_workspace(&body_dir, &opts).expect("before");
    let math_path = body_dir.join("pkg/math_ops.py");
    let math_src = fs::read_to_string(&math_path).unwrap();
    fs::write(&math_path, math_src.replace("return a + b", "return a + b + 1")).unwrap();
    let after_body = inc_body.index_workspace(&body_dir, &opts).expect("after body");
    assert_eq!(after_body.stats.parsed_files, 1);
    assert_eq!(after_body.stats.cached_files, 3);

    let add_before = before.nodes.iter().find(|n| n.qualified_name == "pkg.math_ops.add").unwrap();
    let add_after = after_body.nodes.iter().find(|n| n.qualified_name == "pkg.math_ops.add").unwrap();
    let tot_before = before.nodes.iter().find(|n| n.qualified_name == "pkg.service.total").unwrap();
    let tot_after = after_body.nodes.iter().find(|n| n.qualified_name == "pkg.service.total").unwrap();
    assert_eq!(add_before.identity_id, add_after.identity_id);
    assert_ne!(add_before.version_id, add_after.version_id);
    assert_eq!(tot_before.version_id, tot_after.version_id);
    let calls_edge = after_body
        .edges
        .iter()
        .find(|e| e.relation_type == "CALLS" && e.source_identity == tot_after.identity_id)
        .unwrap();
    assert_eq!(calls_edge.target_version, add_after.version_id);

    let mut fresh_body = PythonIndexer::new().expect("fresh");
    let full_body = fresh_body.index_workspace(&body_dir, &opts).expect("full body");
    assert_full_incremental_equal(&after_body, &full_body);

    // Incremental case 2: signature_change
    let sig_dir = tmp_base.join("sig");
    copy_dir_recursive(&fixture, &sig_dir);
    let mut inc_sig = PythonIndexer::new().expect("indexer");
    let before_sig = inc_sig.index_workspace(&sig_dir, &opts).expect("before sig");
    let sig_math_path = sig_dir.join("pkg/math_ops.py");
    let sig_src = fs::read_to_string(&sig_math_path).unwrap();
    fs::write(
        &sig_math_path,
        sig_src.replace(
            "def add(a: int, b: int) -> int:",
            "def add(a: int, b: int, c: int) -> int:",
        ),
    )
    .unwrap();
    let after_sig = inc_sig.index_workspace(&sig_dir, &opts).expect("after sig");
    let old_add = before_sig.nodes.iter().find(|n| n.qualified_name == "pkg.math_ops.add").unwrap();
    let new_add = after_sig.nodes.iter().find(|n| n.qualified_name == "pkg.math_ops.add").unwrap();
    let total_node = after_sig.nodes.iter().find(|n| n.qualified_name == "pkg.service.total").unwrap();
    assert_ne!(old_add.identity_id, new_add.identity_id);
    assert!(!after_sig.nodes.iter().any(|n| n.identity_id == old_add.identity_id));
    assert!(after_sig.diagnostics.iter().any(|d| {
        d.code == "argument_count_mismatch"
            && d.source_identity.as_deref() == Some(total_node.identity_id.as_str())
            && d.target_identity.as_deref() == Some(new_add.identity_id.as_str())
            && d.source.relative_path == "pkg/service.py"
            && d.source.byte_range.start == 72
            && d.source.byte_range.end == 82
    }));
    assert!(!after_sig.edges.iter().any(|e| {
        e.relation_type == "CALLS" && e.source_identity == total_node.identity_id
    }));

    let mut fresh_sig = PythonIndexer::new().expect("fresh");
    let full_sig = fresh_sig.index_workspace(&sig_dir, &opts).expect("full sig");
    assert_full_incremental_equal(&after_sig, &full_sig);

    let _ = fs::remove_dir_all(&tmp_base);
}

#[test]
fn golden_p0_01_inventory_and_telemetry_precision_recall() {
    let root = repo_root();
    let golden_raw = fs::read_to_string(root.join("tests/golden/python-p0-01-v1.json"))
        .expect("read p0-01 golden");
    let golden: Value = serde_json::from_str(&golden_raw).expect("parse p0-01 golden");

    let mut total_fn = 0usize;
    let mut total_imp = 0usize;
    let mut total_calls = 0usize;
    let mut total_refs = 0usize;
    let mut total_tests = 0usize;

    for project in golden["projects"].as_array().expect("projects") {
        let fixture_root = project["fixture_root"].as_str().unwrap();
        let source_root = project["source_root"].as_str().unwrap();
        let skip_paths: BTreeSet<String> = project["supplemental_cases"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|c| c["path"].as_str().map(ToString::to_string))
            .collect();

        let opts = PythonIndexOptions {
            workspace_id: format!("ws-{fixture_root}"),
            lineage: "fixture-lineage".to_string(),
            source_root: source_root.to_string(),
            skip_paths,
        };
        let mut indexer = PythonIndexer::new().expect("indexer");
        let res = indexer
            .index_workspace(&root.join(fixture_root), &opts)
            .expect("index project");

        let mut actual_fns: BTreeSet<String> = BTreeSet::new();
        let mut id_to_qname: BTreeMap<String, String> = BTreeMap::new();
        for n in &res.nodes {
            id_to_qname.insert(n.identity_id.clone(), n.qualified_name.clone());
            if n.kind == "Function" {
                let key = format!(
                    "{}|Function|{}|{}|{}|{}",
                    n.source.relative_path,
                    n.qualified_name,
                    n.source.byte_range.start,
                    n.source.byte_range.end,
                    n.roles.join(",")
                );
                assert!(actual_fns.insert(key), "duplicate function key");
            }
        }
        let mut expected_fns: BTreeSet<String> = BTreeSet::new();
        for d in project["declarations"].as_array().unwrap() {
            let roles: Vec<&str> = d["roles"]
                .as_array()
                .unwrap()
                .iter()
                .map(|r| r.as_str().unwrap())
                .collect();
            let key = format!(
                "{}|{}|{}|{}|{}|{}",
                d["path"].as_str().unwrap(),
                d["type"].as_str().unwrap(),
                d["qualified_name"].as_str().unwrap(),
                d["range"][0].as_u64().unwrap(),
                d["range"][1].as_u64().unwrap(),
                roles.join(",")
            );
            expected_fns.insert(key);
        }
        assert_eq!(actual_fns, expected_fns, "Function mismatch in {fixture_root}");
        total_fn += expected_fns.len();

        let mut actual_edges: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        for e in &res.edges {
            let src = &id_to_qname[&e.source_identity];
            let dst = &id_to_qname[&e.target_identity];
            let key = format!("{}|{}|{}", e.relation_type, src, dst);
            let sites = actual_edges.entry(key).or_default();
            for s in &e.evidence {
                sites.insert(format!("{}|{}|{}", s.relative_path, s.byte_range.start, s.byte_range.end));
            }
        }
        let mut expected_edges: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        for e in project["expected_edges"].as_array().unwrap() {
            let key = format!(
                "{}|{}|{}",
                e["type"].as_str().unwrap(),
                e["source"].as_str().unwrap(),
                e["target"].as_str().unwrap()
            );
            let site = format!(
                "{}|{}|{}",
                e["path"].as_str().unwrap(),
                e["range"][0].as_u64().unwrap(),
                e["range"][1].as_u64().unwrap()
            );
            expected_edges.entry(key).or_default().insert(site);
        }
        assert_eq!(actual_edges, expected_edges, "Edge mismatch in {fixture_root}");

        for k in expected_edges.keys() {
            if k.starts_with("IMPORTS|") {
                total_imp += 1;
            } else if k.starts_with("CALLS|") {
                total_calls += 1;
            } else if k.starts_with("REFERENCES|") {
                total_refs += 1;
            } else if k.starts_with("TESTS|") {
                total_tests += 1;
            }
        }
    }

    assert_eq!(total_fn, 224);
    assert_eq!(total_imp, 56);
    assert_eq!(total_calls, 168);
    assert_eq!(total_refs, 56);
    assert_eq!(total_tests, 56);
}

#[test]
fn supplemental_cases_identity_unicode_delete_move_malformed_and_storage_roundtrip() {
    let root = repo_root();

    // 1. inventory/identity_cases.py
    let inv_opts = PythonIndexOptions {
        workspace_id: "ws-inv".to_string(),
        lineage: "fixture-lineage".to_string(),
        source_root: ".".to_string(),
        skip_paths: BTreeSet::new(),
    };
    let mut indexer = PythonIndexer::new().expect("indexer");
    let inv = indexer
        .index_workspace(&root.join("tests/fixtures/python/inventory"), &inv_opts)
        .expect("index inv");
    let id_nodes: Vec<_> = inv
        .nodes
        .iter()
        .filter(|n| n.source.relative_path == "inventory/identity_cases.py" && n.kind == "Function")
        .collect();
    let code_upper = id_nodes.iter().find(|n| n.qualified_name == "inventory.identity_cases.Code").unwrap();
    let code_lower = id_nodes.iter().find(|n| n.qualified_name == "inventory.identity_cases.code").unwrap();
    assert_ne!(code_upper.identity_id, code_lower.identity_id);
    assert!(id_nodes.iter().any(|n| n.qualified_name == "inventory.identity_cases.code.nested"));
    let base_label = id_nodes.iter().find(|n| n.qualified_name == "inventory.identity_cases.Base.label").unwrap();
    let item_label = id_nodes.iter().find(|n| n.qualified_name == "inventory.identity_cases.Item.label").unwrap();
    assert_ne!(base_label.identity_id, item_label.identity_id);
    let dups: Vec<_> = id_nodes.iter().filter(|n| n.qualified_name == "inventory.identity_cases.duplicate").collect();
    assert_eq!(dups.len(), 2);
    assert_ne!(dups[0].identity_id, dups[1].identity_id);
    assert_ne!(dups[0].source.byte_range, dups[1].source.byte_range);
    let dyn_fn = id_nodes.iter().find(|n| n.qualified_name == "inventory.identity_cases.dynamic").unwrap();
    assert!(inv.unresolved.iter().any(|u| {
        u.source_identity == dyn_fn.identity_id
            && u.reason == "dynamic"
            && u.source.byte_range.start == 335
            && u.source.byte_range.end == 355
    }));
    assert!(!inv.edges.iter().any(|e| e.source_identity == dyn_fn.identity_id && e.relation_type == "CALLS"));

    // 2. telemetry unicode_case.py (UTF-8 + emoji + CRLF), delete/move, malformed_python
    let tmp = crate::test_temp_dir().join(format!("ae_py_supp_test_{}", std::process::id()));
    let _ = fs::remove_dir_all(&tmp);
    let tel_opts = PythonIndexOptions {
        workspace_id: "ws-tel".to_string(),
        lineage: "fixture-lineage".to_string(),
        source_root: "src".to_string(),
        skip_paths: BTreeSet::new(),
    };
    let tel_base = tmp.join("tel_move");
    copy_dir_recursive(&root.join("tests/fixtures/python/telemetry"), &tel_base);
    let mut tel_idx = PythonIndexer::new().expect("indexer");
    let before = tel_idx.index_workspace(&tel_base, &tel_opts).expect("before");
    let preview = before.nodes.iter().find(|n| n.qualified_name == "telemetry.unicode_case.preview").unwrap();
    let greeting = before.nodes.iter().find(|n| n.qualified_name == "telemetry.unicode_case.greeting").unwrap();
    assert!(before.edges.iter().any(|e| {
        e.relation_type == "CALLS"
            && e.source_identity == preview.identity_id
            && e.target_identity == greeting.identity_id
            && e.evidence.iter().any(|s| s.byte_range.start == 73 && s.byte_range.end == 83)
    }));

    // Move unicode_case.py -> relocated.py
    let src_u = tel_base.join("src/telemetry/unicode_case.py");
    let dst_u = tel_base.join("src/telemetry/relocated.py");
    fs::rename(&src_u, &dst_u).unwrap();
    let after_move = tel_idx.index_workspace(&tel_base, &tel_opts).expect("after move");
    assert!(!after_move.nodes.iter().any(|n| n.source.relative_path == "src/telemetry/unicode_case.py"));
    assert!(after_move.nodes.iter().any(|n| n.qualified_name == "telemetry.relocated.preview"));
    let mut fresh_move = PythonIndexer::new().expect("fresh");
    assert_full_incremental_equal(&after_move, &fresh_move.index_workspace(&tel_base, &tel_opts).unwrap());

    // Malformed python -> syntax_error diagnostic, no confirmed Function `broken`
    fs::copy(
        tel_base.join("scenario_inputs/broken.py.txt"),
        tel_base.join("src/telemetry/broken.py"),
    )
    .unwrap();
    let with_broken = tel_idx.index_workspace(&tel_base, &tel_opts).expect("broken");
    assert!(with_broken.has_syntax_errors());
    assert!(!with_broken.nodes.iter().any(|n| n.qualified_name == "telemetry.broken.broken"));

    // 3. End-to-end PythonIndexer + StorageDb WAL publish, mutate, revert reuse & restart recovery
    let db_path = tmp.join("state.sqlite");
    let mini_dir = tmp.join("mini_ws");
    copy_dir_recursive(&root.join("tests/fixtures/python/minimal"), &mini_dir);
    let mini_opts = PythonIndexOptions {
        workspace_id: "ws-mini-e2e".to_string(),
        lineage: "workspace-lineage".to_string(),
        source_root: ".".to_string(),
        skip_paths: BTreeSet::new(),
    };
    let mut mini_idx = PythonIndexer::new().expect("mini indexer");
    let s1 = mini_idx.index_workspace(&mini_dir, &mini_opts).expect("s1");
    let mut db = StorageDb::open_read_write(&db_path).expect("open db");
    let p1 = db.publish_snapshot(&s1.to_publish_request(None, None, vec![], vec![])).expect("p1");
    assert!(!p1.reused_existing_snapshot);

    let mp = mini_dir.join("pkg/math_ops.py");
    let orig_bytes = fs::read(&mp).unwrap();
    fs::write(&mp, b"def add(a: int, b: int) -> int:\n    return a + b + 42\n").unwrap();
    let s2 = mini_idx.index_workspace(&mini_dir, &mini_opts).expect("s2");
    let p2 = db
        .publish_snapshot(&s2.to_publish_request(
            Some(p1.epoch),
            Some(p1.snapshot_id.clone()),
            vec![],
            vec![],
        ))
        .expect("p2");
    assert_ne!(p2.snapshot_id, p1.snapshot_id);

    // Revert bytes -> snapshot_id matches s1 and StorageDb reuses immutable snapshot!
    fs::write(&mp, &orig_bytes).unwrap();
    let s3 = mini_idx.index_workspace(&mini_dir, &mini_opts).expect("s3");
    assert_eq!(s3.snapshot_id, s1.snapshot_id);
    let p3 = db
        .publish_snapshot(&s3.to_publish_request(
            Some(p2.epoch),
            Some(p2.snapshot_id.clone()),
            vec![],
            vec![],
        ))
        .expect("p3");
    assert!(p3.reused_existing_snapshot);
    drop(db);

    // Reopen from disk and verify intact graph + historical source retrieval
    let db2 = StorageDb::open_read_only(&db_path).expect("reopen");
    let graph: Value =
        serde_json::from_str(&db2.query_head_graph_json("ws-mini-e2e").expect("head graph"))
            .expect("parse graph");
    assert_eq!(graph["snapshotId"].as_str(), Some(s1.snapshot_id.as_str()));
    assert!(graph["nodes"].as_array().unwrap().len() >= 4);
    let add_id = &s1
        .nodes
        .iter()
        .find(|n| n.qualified_name == "pkg.math_ops.add")
        .unwrap()
        .identity_id;
    let old_src: Value = serde_json::from_str(
        &db2.query_snapshot_source_json("ws-mini-e2e", &p2.snapshot_id, add_id)
            .expect("s2 src"),
    )
    .expect("parse s2 src");
    assert!(old_src["text"].as_str().unwrap().contains("+ 42"));
    let cur_src: Value = serde_json::from_str(
        &db2.query_snapshot_source_json("ws-mini-e2e", &p1.snapshot_id, add_id)
            .expect("s1 src"),
    )
    .expect("parse s1 src");
    assert!(!cur_src["text"].as_str().unwrap().contains("+ 42"));

    let _ = fs::remove_dir_all(&tmp);
}

#[test]
fn sparse_delta_matches_full_across_graph_source_context_mcp_and_compaction() {
    use crate::semantic::{SemanticEngine, SessionManager};
    use serde_json::json;

    let root = std::env::temp_dir().join(format!("aeditor-sparse-delta-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(&root).unwrap();
    fs::write(root.join("provider.py"), "def add(x):\n    return x + 1\n").unwrap();
    fs::write(root.join("caller.py"), "from provider import add\n\ndef total(x):\n    return add(x)\n").unwrap();
    fs::write(root.join("other.py"), "def other(x):\n    return x\n").unwrap();

    let opts = PythonIndexOptions::default();
    let mut indexer = PythonIndexer::new().unwrap();
    let s0 = indexer.index_workspace(&root, &opts).unwrap();
    let mut sparse_db = StorageDb::open_in_memory().unwrap();
    let mut full_db = StorageDb::open_in_memory().unwrap();
    let p0 = s0.to_publish_request(Some(1), None, vec![], vec![]);
    sparse_db.publish_snapshot(&p0).unwrap();
    full_db.publish_snapshot(&p0).unwrap();

    // 1. Body change -> sparse delta S1 (base = S0, depth = 1)
    let orig_provider = fs::read(root.join("provider.py")).unwrap();
    fs::write(root.join("provider.py"), "def add(x):\n    return x + 10\n").unwrap();
    let d1 = indexer.index_dirty(&root, &opts, 1, &s0.snapshot_id, &["provider.py"]).unwrap().unwrap();
    let r1 = sparse_db.publish_index_delta_sparse(&d1).unwrap();
    indexer.commit_delta(d1);
    let cold1 = PythonIndexer::new().unwrap().index_workspace(&root, &opts).unwrap();
    full_db.publish_snapshot(&cold1.to_publish_request(Some(1), Some(s0.snapshot_id.clone()), vec![], vec![])).unwrap();
    assert_eq!(r1.snapshot_id, cold1.snapshot_id);
    assert_eq!(sparse_db.snapshot_base(&opts.workspace_id, &r1.snapshot_id).unwrap().as_deref(), Some(s0.snapshot_id.as_str()));

    // Verify head graph JSON, source JSON, Context draft, and all 7 MCP tools match full_db!
    assert_eq!(
        sparse_db.query_head_graph_json(&opts.workspace_id).unwrap(),
        full_db.query_head_graph_json(&opts.workspace_id).unwrap(),
        "head graph mismatch on sparse delta"
    );
    let add_id = &cold1.nodes.iter().find(|n| n.qualified_name == "provider.add").unwrap().identity_id;
    let total_id = &cold1.nodes.iter().find(|n| n.qualified_name == "caller.total").unwrap().identity_id;
    let other_id = &cold1.nodes.iter().find(|n| n.qualified_name == "other.other").unwrap().identity_id;
    assert_eq!(
        sparse_db.query_snapshot_source_json(&opts.workspace_id, &r1.snapshot_id, add_id).unwrap(),
        full_db.query_snapshot_source_json(&opts.workspace_id, &r1.snapshot_id, add_id).unwrap()
    );
    assert_eq!(
        sparse_db.query_snapshot_source_json(&opts.workspace_id, &r1.snapshot_id, other_id).unwrap(),
        full_db.query_snapshot_source_json(&opts.workspace_id, &r1.snapshot_id, other_id).unwrap()
    );
    let cd_sparse = sparse_db.context_draft(&opts.workspace_id, &r1.snapshot_id, add_id).unwrap();
    let cd_full = full_db.context_draft(&opts.workspace_id, &r1.snapshot_id, add_id).unwrap();
    assert_eq!(cd_sparse["hash"], cd_full["hash"]);
    assert_eq!(cd_sparse["payload"], cd_full["payload"]);

    let mut s_sess = SessionManager::new();
    let (_, tok) = s_sess.create_session(&opts.workspace_id).unwrap();
    let mut f_sess = SessionManager::new();
    let (_, ftok) = f_sess.create_session(&opts.workspace_id).unwrap();
    for (tool, args) in [
        ("get_project_overview", json!({})),
        ("get_index_status", json!({})),
        ("search_symbols", json!({"query": "add", "limit": 4})),
        ("get_symbol", json!({"identity_id": add_id})),
        ("get_symbol_source", json!({"identity_id": add_id})),
        ("get_callers", json!({"identity_id": add_id, "hops": 1})),
        ("get_callees", json!({"identity_id": total_id, "hops": 1})),
    ] {
        let a = SemanticEngine::call_tool(&sparse_db, &mut s_sess, None, &tok, "r", tool, &args).unwrap();
        let b = SemanticEngine::call_tool(&full_db, &mut f_sess, None, &ftok, "r", tool, &args).unwrap();
        assert_eq!(a, b, "MCP tool '{tool}' diverged on sparse delta");
    }

    // 2. Push 32 more sparse edits -> triggers automatic checkpoint compaction at depth > 32!
    let mut cur_head = r1.snapshot_id.clone();
    for step in 2..=34usize {
        fs::write(root.join("other.py"), format!("def other(x):\n    return x + {step}\n")).unwrap();
        let d = indexer.index_dirty(&root, &opts, 1, &cur_head, &["other.py"]).unwrap().unwrap();
        let rcpt = sparse_db.publish_index_delta_sparse(&d).unwrap();
        indexer.commit_delta(d);
        cur_head = rcpt.snapshot_id;
    }
    // Step 33 hit depth=33 > MAX_DELTA_DEPTH(32) -> compacted to checkpoint (no snapshot_deltas row),
    // Step 34 started fresh depth=1 relative to Step 33!
    let d34_depth: i64 = sparse_db.conn.query_row(
        "SELECT delta_depth FROM snapshot_deltas WHERE workspace_id=?1 AND snapshot_id=?2",
        [&opts.workspace_id, &cur_head],
        |r| r.get(0),
    ).unwrap();
    assert_eq!(d34_depth, 1, "auto-compaction did not reset delta_depth");
    sparse_db.verify_integrity().expect("integrity after compaction");

    // 3. Historical S0 and S1 remain readable and revert reuse works
    assert!(sparse_db.query_snapshot_source_json(&opts.workspace_id, &s0.snapshot_id, add_id).unwrap().contains("x + 1"));
    assert!(sparse_db.query_snapshot_source_json(&opts.workspace_id, &r1.snapshot_id, add_id).unwrap().contains("x + 10"));
    fs::write(root.join("provider.py"), orig_provider).unwrap();
    fs::write(root.join("other.py"), "def other(x):\n    return x\n").unwrap();
    let rev = indexer.index_dirty(&root, &opts, 1, &cur_head, &["provider.py", "other.py"]).unwrap().unwrap();
    assert!(sparse_db.publish_index_delta_sparse(&rev).unwrap().reused_existing_snapshot);

    let _ = fs::remove_dir_all(&root);
}
