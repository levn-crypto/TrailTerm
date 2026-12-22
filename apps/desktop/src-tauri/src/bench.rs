//! P0-11 fixed-environment Release performance benchmark harness (--bench-p11).
//! Measures 100-sample open_document, head graph query (8/5 and 500/1500), 100x save_and_refresh
//! with DB/WAL disk deltas, and 3x cold 50k LOC (3,691 files) manifest discovery/hashing.

use crate::commands::{HostState, SaveInput, ScratchFileAccess, SnapshotRefresh, load_snapshot_graph, save_and_refresh_for_faults};
use ae_core::fs::document_service::DocumentService;
use ae_core::runner::manifest::compute_input_manifest;
use ae_core::snapshot::SnapshotStore;
use ae_domain::text::byte_range_to_utf16;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Instant;

fn ms(elapsed: std::time::Duration) -> f64 {
    (elapsed.as_secs_f64() * 1000.0 * 1000.0).round() / 1000.0
}

fn file_size(path: &Path) -> u64 {
    fs::metadata(path).map(|m| m.len()).unwrap_or(0)
}

fn stats(samples: &[f64]) -> serde_json::Value {
    let mut sorted = samples.to_vec();
    sorted.sort_by(|a, b| a.total_cmp(b));
    let n = sorted.len();
    let pct = |p: f64| -> f64 {
        if n == 0 {
            return 0.0;
        }
        let idx = ((p * (n as f64)).ceil() as usize).saturating_sub(1).min(n - 1);
        sorted[idx]
    };
    serde_json::json!({
        "count": n,
        "minMs": sorted.first().copied().unwrap_or(0.0),
        "p50Ms": pct(0.50),
        "p95Ms": pct(0.95),
        "maxMs": sorted.last().copied().unwrap_or(0.0),
    })
}

pub fn run_p11_bench(
    state: &HostState,
    big_db_path: &Path,
    opsperf_dir: &Path,
) -> Result<serde_json::Value, String> {
    let fa = ScratchFileAccess::new(state.scratch_root.clone());
    let svc = DocumentService::new(&fa);

    // Prepare 2,000 LOC (~76 KiB) and ~900 KiB files inside isolated scratch workspace
    let mut text_2000 = String::with_capacity(90_000);
    for i in 0..1000 {
        text_2000.push_str(&format!("def fn_{i:04}(a, b):\n    return a + b\n"));
    }
    let mut text_900k = String::with_capacity(950_000);
    while text_900k.len() < 900_000 {
        text_900k.push_str("def large_block_sample(x: int, y: int) -> int:\n    return x + y\n");
    }
    fs::write(state.scratch_root.join("bench_2000loc.py"), &text_2000).map_err(|e| e.to_string())?;
    fs::write(state.scratch_root.join("bench_900kb.py"), &text_900k).map_err(|e| e.to_string())?;

    // 1. 100 samples: open_document + UTF-16 range resolution on 2,000 LOC and ~900 KiB files
    let mut open_2000 = Vec::with_capacity(100);
    let mut open_900k = Vec::with_capacity(100);
    for _ in 0..100 {
        let t0 = Instant::now();
        let doc = svc.open_document(&state.workspace_id, "bench_2000loc.py").map_err(|e| e.to_envelope_json())?;
        let _ = byte_range_to_utf16(&doc.text, 0, 24).map_err(|e| e.to_envelope_json())?;
        open_2000.push(ms(t0.elapsed()));

        let t1 = Instant::now();
        let doc2 = svc.open_document(&state.workspace_id, "bench_900kb.py").map_err(|e| e.to_envelope_json())?;
        let _ = byte_range_to_utf16(&doc2.text, 0, 32).map_err(|e| e.to_envelope_json())?;
        open_900k.push(ms(t1.elapsed()));
    }

    // 2. 100 samples: head graph query via SnapshotStore bridge on minimal (8/5) and full-cap (500/1500)
    let mut graph_minimal = Vec::with_capacity(100);
    for _ in 0..100 {
        let t0 = Instant::now();
        let g = load_snapshot_graph(state)?;
        if g["nodes"].as_array().map(Vec::len) != Some(8) {
            return Err("Unexpected minimal graph node count".into());
        }
        graph_minimal.push(ms(t0.elapsed()));
    }
    let bridge = PathBuf::from(std::env::var_os("AE_SNAPSHOT_BRIDGE").ok_or("Missing bridge env")?);
    let bridge_hash = std::env::var("AE_SNAPSHOT_BRIDGE_SHA256").map_err(|_| "Missing bridge hash")?;
    let big_store = SnapshotStore::open(bridge, big_db_path.to_path_buf(), state.workspace_id.clone(), &bridge_hash)
        .map_err(|e| e.to_envelope_json())?;
    let mut big_state = state.clone();
    big_state.snapshot_store = Ok(big_store);
    let mut graph_500 = Vec::with_capacity(100);
    for _ in 0..100 {
        let t0 = Instant::now();
        let g = load_snapshot_graph(&big_state)?;
        if g["nodes"].as_array().map(Vec::len) != Some(500) || g["edges"].as_array().map(Vec::len) != Some(1500) {
            return Err("Unexpected 500x1500 graph size".into());
        }
        graph_500.push(ms(t0.elapsed()));
    }

    // 3. 100 consecutive save_and_refresh cycles + DB/WAL growth tracking
    let db_path = PathBuf::from(std::env::var_os("AE_SNAPSHOT_DATABASE").ok_or("Missing db env")?);
    let wal_path = PathBuf::from(format!("{}-wal", db_path.display()));
    let math_init = svc.open_document(&state.workspace_id, "pkg/math_ops.py").map_err(|e| e.to_envelope_json())?;
    let base_text = math_init.text.clone();
    let mut expected_hash = math_init.base_hash;
    let mut doc_rev = math_init.document_revision;
    let mut save_refresh_ms = Vec::with_capacity(100);
    let mut save_failures: usize = 0;
    let mut first_save_error: Option<String> = None;
    let mut disk_samples = Vec::new();
    disk_samples.push(serde_json::json!({
        "iter": 0, "dbBytes": file_size(&db_path), "walBytes": file_size(&wal_path)
    }));

    for i in 1..=100usize {
        let next_text = format!("{base_text}\ndef step_{i:03}(x):\n    return x + x\n");
        let t0 = Instant::now();
        let res = save_and_refresh_for_faults(
            state,
            SaveInput {
                relative_path: "pkg/math_ops.py".into(),
                expected_hash: expected_hash.clone(),
                document_revision: doc_rev,
                text: next_text,
            },
        )?;
        let elapsed = ms(t0.elapsed());
        expected_hash = res.new_hash;
        doc_rev = res.document_revision;
        match res.refresh {
            Some(SnapshotRefresh::Published { .. }) => save_refresh_ms.push(elapsed),
            Some(SnapshotRefresh::Failed { message }) => {
                save_failures += 1;
                if first_save_error.is_none() {
                    first_save_error = Some(format!("iter {i}: {message}"));
                }
            }
            None => save_failures += 1,
        }
        if matches!(i, 1 | 25 | 50 | 75 | 100) {
            disk_samples.push(serde_json::json!({
                "iter": i, "dbBytes": file_size(&db_path), "walBytes": file_size(&wal_path)
            }));
        }
    }

    // 4. 3 cold runs: 50k LOC (opsperf-v1, 3,691 files) discovery + full read + SHA-256 manifest
    let mut opsperf_manifest_ms = Vec::with_capacity(3);
    let mut opsperf_files = 0usize;
    let mut opsperf_hash = String::new();
    for _ in 0..3 {
        let t0 = Instant::now();
        let m = compute_input_manifest(opsperf_dir).map_err(|e| e.to_envelope_json())?;
        opsperf_manifest_ms.push(ms(t0.elapsed()));
        opsperf_files = m.file_count;
        opsperf_hash = m.manifest_hash;
    }

    Ok(serde_json::json!({
        "open2000LocBytes": text_2000.len(),
        "open2000Loc": stats(&open_2000),
        "open2000LocSamples": open_2000,
        "open900KbBytes": text_900k.len(),
        "open900Kb": stats(&open_900k),
        "open900KbSamples": open_900k,
        "headGraphMinimal": stats(&graph_minimal),
        "headGraphMinimalSamples": graph_minimal,
        "headGraph500x1500": stats(&graph_500),
        "headGraph500x1500Samples": graph_500,
        "saveRefresh": stats(&save_refresh_ms),
        "saveRefreshColdFirstMs": save_refresh_ms.first().copied().unwrap_or(0.0),
        "saveRefreshWarm99": stats(&save_refresh_ms[1.min(save_refresh_ms.len())..]),
        "saveRefreshSamples": save_refresh_ms,
        "saveRefreshFailures": save_failures,
        "saveRefreshFirstError": first_save_error,
        "diskGrowth": disk_samples,
        "opsperfManifest": {
            "fileCount": opsperf_files,
            "manifestHash": opsperf_hash,
            "stats": stats(&opsperf_manifest_ms),
            "samplesMs": opsperf_manifest_ms,
        }
    }))
}

/// S1-02 real end-to-end 50k LOC (`opsperf-v1`) Tier 2 Ready indexing + SQLite WAL publish benchmark.
/// Runs 3 cold full passes (fresh `PythonIndexer` + fresh SQLite WAL DB per run) and reports
/// discovery, Tree-sitter parse, static resolution, SQLite WAL publish, head graph query, and total time.
pub fn run_s1_02_50k_bench(opsperf_dir: &Path) -> Result<serde_json::Value, String> {
    use ae_core::python::{PythonIndexOptions, PythonIndexer};
    use ae_core::storage::StorageDb;

    if !opsperf_dir.is_dir() {
        return Err(format!("opsperf directory not found: {}", opsperf_dir.display()));
    }
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let bench_dir = std::env::temp_dir().join(format!("aeditor-s1-02-bench-{}-{nonce}", std::process::id()));
    fs::create_dir_all(&bench_dir).map_err(|e| e.to_string())?;

    let opts = PythonIndexOptions {
        workspace_id: "opsperf-v1".to_string(),
        lineage: "workspace-lineage".to_string(),
        source_root: "auto".to_string(),
        skip_paths: std::collections::BTreeSet::new(),
    };

    let mut runs = Vec::with_capacity(3);
    let mut totals = Vec::with_capacity(3);
    for run_idx in 1..=3usize {
        let db_path = bench_dir.join(format!("opsperf_run{run_idx}.sqlite"));
        let wal_path = PathBuf::from(format!("{}-wal", db_path.display()));
        let t_total = Instant::now();
        let mut indexer = PythonIndexer::new().map_err(|e| e.to_envelope_json())?;
        let indexed = indexer.index_workspace(opsperf_dir, &opts).map_err(|e| e.to_envelope_json())?;
        let t_pub = Instant::now();
        let mut db = StorageDb::open_read_write(&db_path).map_err(|e| e.to_envelope_json())?;
        let req = indexed.to_publish_request(Some(1), None, vec![], vec![]);
        let receipt = db.publish_snapshot(&req).map_err(|e| e.to_envelope_json())?;
        let publish_ms = ms(t_pub.elapsed());
        let t_query = Instant::now();
        let graph_json = db.query_head_graph_json("opsperf-v1").map_err(|e| e.to_envelope_json())?;
        let query_ms = ms(t_query.elapsed());
        let total_ms = ms(t_total.elapsed());
        let graph: serde_json::Value = serde_json::from_str(&graph_json).map_err(|e| e.to_string())?;
        let db_bytes = file_size(&db_path);
        let wal_bytes = file_size(&wal_path);
        drop(db);
        totals.push(total_ms);
        runs.push(serde_json::json!({
            "run": run_idx,
            "snapshotId": receipt.snapshot_id,
            "files": indexed.stats.total_files,
            "nodes": indexed.stats.total_nodes,
            "edges": indexed.stats.total_edges,
            "unresolved": indexed.stats.unresolved_count,
            "diagnostics": indexed.stats.diagnostic_count,
            "discoverMs": indexed.stats.discover_ms,
            "parseMs": indexed.stats.parse_ms,
            "resolveMs": indexed.stats.resolve_ms,
            "publishMs": publish_ms,
            "headQueryMs": query_ms,
            "totalMs": total_ms,
            "headGraphTruncated": graph["truncated"],
            "headGraphNodes": graph["nodes"].as_array().map(Vec::len),
            "headGraphEdges": graph["edges"].as_array().map(Vec::len),
            "dbBytes": db_bytes,
            "walBytes": wal_bytes,
        }));
    }

    let _ = fs::remove_dir_all(&bench_dir);
    Ok(serde_json::json!({
        "corpus": opsperf_dir.display().to_string(),
        "runs": runs,
        "totalStats": stats(&totals),
        "targetBudgetMs": 30000.0,
        "withinTarget": totals.iter().all(|&t| t <= 30000.0),
    }))
}

/// S1-04 comprehensive Release benchmark (`--bench-s1-04 <opsperf_dir> <big_db_path>`):
/// - 5x cold 50k LOC (`opsperf-v1`, 3,691 files) full Tier 2 Ready + WAL checkpoint disk sizes
/// - 10x warm 1-file incremental re-index + SQLite WAL publish on 50k LOC (3,690 cached parses)
/// - 100x in-process bounded head graph query on 50k LOC DB and dense 500/1500 DB
/// - 100x native in-process save_and_refresh (Tree-sitter + SQLite WAL, zero pwsh/bridge) + DB/WAL growth
/// - 100x open_document (2,000 LOC & ~900 KiB)
pub fn run_s1_04_bench(opsperf_dir: &Path, big_db_path: &Path) -> Result<serde_json::Value, String> {
    use ae_core::python::{PythonIndexOptions, PythonIndexer};
    use ae_core::storage::StorageDb;
    use ae_domain::app::SaveDocumentRequest;

    if !opsperf_dir.is_dir() {
        return Err(format!("opsperf directory not found: {}", opsperf_dir.display()));
    }
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let bench_dir = std::env::temp_dir().join(format!("aeditor-s1-04-{}-{nonce}", std::process::id()));
    fs::create_dir_all(&bench_dir).map_err(|e| e.to_string())?;

    // 1. 5x cold 50k LOC (`opsperf-v1`) end-to-end Tier 2 Ready + WAL checkpoint measurement
    let opts = PythonIndexOptions {
        workspace_id: "opsperf-v1".to_string(),
        lineage: "workspace-lineage".to_string(),
        source_root: "auto".to_string(),
        skip_paths: std::collections::BTreeSet::new(),
    };
    let mut cold_runs = Vec::with_capacity(5);
    let mut cold_totals = Vec::with_capacity(5);
    let mut cold_disc = Vec::with_capacity(5);
    let mut cold_parse = Vec::with_capacity(5);
    let mut cold_resolve = Vec::with_capacity(5);
    let mut cold_pub = Vec::with_capacity(5);
    let mut cold_query = Vec::with_capacity(5);
    let mut last_ops_db = PathBuf::new();
    let mut last_indexer: Option<PythonIndexer> = None;
    let mut last_head = String::new();
    let mut last_epoch = 1i64;
    let mut sample_ops_rel = String::new();

    for run_idx in 1..=5usize {
        let db_path = bench_dir.join(format!("opsperf_cold_{run_idx}.sqlite"));
        let wal_path = PathBuf::from(format!("{}-wal", db_path.display()));
        let t_total = Instant::now();
        let mut indexer = PythonIndexer::new().map_err(|e| e.to_envelope_json())?;
        let indexed = indexer.index_workspace(opsperf_dir, &opts).map_err(|e| e.to_envelope_json())?;
        let t_pub = Instant::now();
        let mut db = StorageDb::open_read_write(&db_path).map_err(|e| e.to_envelope_json())?;
        let req = indexed.to_publish_request(Some(1), None, vec![], vec![]);
        let receipt = db.publish_snapshot(&req).map_err(|e| e.to_envelope_json())?;
        let publish_ms = ms(t_pub.elapsed());
        let t_q = Instant::now();
        let graph_json = db.query_head_graph_json("opsperf-v1").map_err(|e| e.to_envelope_json())?;
        let query_ms = ms(t_q.elapsed());
        let total_ms = ms(t_total.elapsed());
        let db_pre = file_size(&db_path);
        let wal_pre = file_size(&wal_path);
        let _ = db.checkpoint_truncate();
        let db_post = file_size(&db_path);
        let wal_post = file_size(&wal_path);
        let g: serde_json::Value = serde_json::from_str(&graph_json).map_err(|e| e.to_string())?;
        drop(db);

        cold_totals.push(total_ms);
        cold_disc.push(indexed.stats.discover_ms as f64);
        cold_parse.push(indexed.stats.parse_ms as f64);
        cold_resolve.push(indexed.stats.resolve_ms as f64);
        cold_pub.push(publish_ms);
        cold_query.push(query_ms);
        cold_runs.push(serde_json::json!({
            "run": run_idx,
            "snapshotId": receipt.snapshot_id,
            "files": indexed.stats.total_files,
            "nodes": indexed.stats.total_nodes,
            "edges": indexed.stats.total_edges,
            "unresolved": indexed.stats.unresolved_count,
            "diagnostics": indexed.stats.diagnostic_count,
            "discoverMs": indexed.stats.discover_ms,
            "parseMs": indexed.stats.parse_ms,
            "resolveMs": indexed.stats.resolve_ms,
            "publishMs": publish_ms,
            "headQueryMs": query_ms,
            "totalMs": total_ms,
            "headNodes": g["nodes"].as_array().map(Vec::len),
            "headEdges": g["edges"].as_array().map(Vec::len),
            "headTruncated": g["truncated"],
            "dbBytesBeforeCkpt": db_pre,
            "walBytesBeforeCkpt": wal_pre,
            "dbBytesAfterCkpt": db_post,
            "walBytesAfterCkpt": wal_post,
        }));
        if run_idx == 5 {
            last_ops_db = db_path;
            last_indexer = Some(indexer);
            last_head = receipt.snapshot_id;
            last_epoch = receipt.epoch;
            if let Some(f) = indexed.files.iter().find(|f| !f.relative_path.ends_with("__init__.py")) {
                sample_ops_rel = f.relative_path.clone();
            }
        } else {
            let _ = fs::remove_file(&db_path);
            let _ = fs::remove_file(&wal_path);
        }
    }

    // 2. 10x warm 1-file incremental on 50k LOC: both worst-case root hub (opsperf/common.py)
    //    and typical leaf/partition module (opsperf/site_001/pipeline.py).
    let mut ops_inc_ms = Vec::with_capacity(10);
    let mut ops_inc_index_ms = Vec::with_capacity(10);
    let mut ops_inc_pub_ms = Vec::with_capacity(10);
    let mut ops_leaf_ms = Vec::with_capacity(10);
    let mut ops_leaf_index_ms = Vec::with_capacity(10);
    let mut ops_leaf_pub_ms = Vec::with_capacity(10);
    let leaf_rel = "opsperf/site_001/pipeline.py";
    let target_ops_file = opsperf_dir.join(&sample_ops_rel);
    let leaf_ops_file = opsperf_dir.join(leaf_rel);
    let orig_ops_bytes = if sample_ops_rel.is_empty() { None } else { fs::read(&target_ops_file).ok() };
    let orig_leaf_bytes = fs::read(&leaf_ops_file).ok();
    if let (Some(orig), Some(mut idx_warm)) = (orig_ops_bytes.as_ref(), last_indexer) {
        let mut ops_db = StorageDb::open_read_write(&last_ops_db).map_err(|e| e.to_envelope_json())?;
        let run_incremental = (|| -> Result<(), String> {
            // 2a. Typical partition module (opsperf/site_001/pipeline.py)
            if let Some(orig_leaf) = orig_leaf_bytes.as_ref() {
                let leaf_text = String::from_utf8_lossy(orig_leaf).into_owned();
                for step in 1..=10usize {
                    let next_text = format!("{leaf_text}\ndef s104_leaf_{step:02}(x):\n    return x + {step}\n");
                    fs::write(&leaf_ops_file, next_text.as_bytes()).map_err(|e| e.to_string())?;
                    let t0 = Instant::now();
                    let delta = idx_warm.index_dirty(opsperf_dir, &opts, last_epoch, &last_head, &[leaf_rel])
                        .map_err(|e| e.to_envelope_json())?.ok_or("Expected a warm leaf dirty-path index")?;
                    if delta.parsed_files != 1 || delta.reused_files != 3690 {
                        return Err("50k LOC leaf benchmark did not reuse 3,690 files".into());
                    }
                    let idx_elapsed = ms(t0.elapsed());
                    let t_p = Instant::now();
                    let rcpt = ops_db.publish_index_delta(&delta).map_err(|e| e.to_envelope_json())?;
                    idx_warm.commit_delta(delta);
                    let pub_elapsed = ms(t_p.elapsed());
                    let graph = ops_db.query_head_graph_json("opsperf-v1").map_err(|e| e.to_envelope_json())?;
                    let graph: serde_json::Value = serde_json::from_str(&graph).map_err(|e| e.to_string())?;
                    if graph["snapshotId"] != rcpt.snapshot_id { return Err("Leaf incremental head not visible".into()); }
                    ops_leaf_ms.push(ms(t0.elapsed()));
                    ops_leaf_index_ms.push(idx_elapsed);
                    ops_leaf_pub_ms.push(pub_elapsed);
                    last_head = rcpt.snapshot_id;
                    last_epoch = rcpt.epoch;
                }
            }
            // 2b. Worst-case root hub module (opsperf/common.py, imported across all partitions)
            let orig_text = String::from_utf8_lossy(orig).into_owned();
            for step in 1..=10usize {
                let next_text = format!("{orig_text}\ndef s104_inc_{step:02}(x):\n    return x + {step}\n");
                fs::write(&target_ops_file, next_text.as_bytes()).map_err(|e| e.to_string())?;
                let t0 = Instant::now();
                let delta = idx_warm.index_dirty(opsperf_dir, &opts, last_epoch, &last_head, &[&sample_ops_rel])
                    .map_err(|e| e.to_envelope_json())?.ok_or("Expected a warm dirty-path index")?;
                if delta.parsed_files != 1 || delta.reused_files != 3690 {
                    return Err("50k LOC benchmark did not reuse 3,690 files".into());
                }
                let idx_elapsed = ms(t0.elapsed());
                let t_p = Instant::now();
                let rcpt = ops_db.publish_index_delta(&delta).map_err(|e| e.to_envelope_json())?;
                idx_warm.commit_delta(delta);
                let pub_elapsed = ms(t_p.elapsed());
                let graph = ops_db.query_head_graph_json("opsperf-v1").map_err(|e| e.to_envelope_json())?;
                let graph: serde_json::Value = serde_json::from_str(&graph).map_err(|e| e.to_string())?;
                if graph["snapshotId"] != rcpt.snapshot_id { return Err("Incremental head was not visible".into()); }
                ops_inc_ms.push(ms(t0.elapsed()));
                ops_inc_index_ms.push(idx_elapsed);
                ops_inc_pub_ms.push(pub_elapsed);
                last_head = rcpt.snapshot_id;
                last_epoch = rcpt.epoch;
            }
            Ok(())
        })();
        if let Some(orig_leaf) = orig_leaf_bytes.as_ref() {
            let _ = fs::write(&leaf_ops_file, orig_leaf);
        }
        fs::write(&target_ops_file, orig).map_err(|e| e.to_string())?;
        run_incremental?;
    }

    // 3. 100x in-process head graph query on real 50k LOC DB and on dense 500/1500 DB
    let ops_ro = StorageDb::open_read_only(&last_ops_db).map_err(|e| e.to_envelope_json())?;
    let mut query_ops50k = Vec::with_capacity(100);
    for _ in 0..100 {
        let t0 = Instant::now();
        let g = ops_ro.query_head_graph_json("opsperf-v1").map_err(|e| e.to_envelope_json())?;
        if g.is_empty() { return Err("empty ops50k graph".into()); }
        query_ops50k.push(ms(t0.elapsed()));
    }
    drop(ops_ro);

    let big_ro = StorageDb::open_read_only(big_db_path).map_err(|e| e.to_envelope_json())?;
    let mut query_dense500 = Vec::with_capacity(100);
    for _ in 0..100 {
        let t0 = Instant::now();
        let g = big_ro.query_head_graph_json("fixture-workspace").map_err(|e| e.to_envelope_json())?;
        if g.is_empty() { return Err("empty 500x1500 graph".into()); }
        query_dense500.push(ms(t0.elapsed()));
    }
    drop(big_ro);

    // 4. 100x native in-process save_and_refresh (Tree-sitter + StorageDb WAL, zero pwsh/bridge)
    let mini_ws = bench_dir.join("mini_ws");
    fs::create_dir_all(mini_ws.join("pkg")).map_err(|e| e.to_string())?;
    fs::create_dir_all(mini_ws.join("tests")).map_err(|e| e.to_string())?;
    fs::write(mini_ws.join("pkg/__init__.py"), "\n").map_err(|e| e.to_string())?;
    let base_math = "def add(a: int, b: int) -> int:\n    return a + b\n";
    fs::write(mini_ws.join("pkg/math_ops.py"), base_math).map_err(|e| e.to_string())?;
    fs::write(mini_ws.join("pkg/service.py"), "from .math_ops import add as plus\n\ndef total(x: int) -> int:\n    return plus(x, 1)\n").map_err(|e| e.to_string())?;
    fs::write(mini_ws.join("tests/test_service.py"), "from pkg.service import total\n\ndef test_total():\n    assert total(2) == 3\n").map_err(|e| e.to_string())?;
    let mini_db_path = bench_dir.join("mini_native.sqlite");
    let mini_wal_path = PathBuf::from(format!("{}-wal", mini_db_path.display()));
    let mini_opts = PythonIndexOptions {
        workspace_id: "fixture-workspace".into(),
        lineage: "fixture-lineage".into(),
        source_root: ".".into(),
        skip_paths: std::collections::BTreeSet::new(),
    };
    let mut mini_idx = PythonIndexer::new().map_err(|e| e.to_envelope_json())?;
    let mut mini_db = StorageDb::open_read_write(&mini_db_path).map_err(|e| e.to_envelope_json())?;
    let s0 = mini_idx.index_workspace(&mini_ws, &mini_opts).map_err(|e| e.to_envelope_json())?;
    let p0 = mini_db.publish_snapshot(&s0.to_publish_request(Some(1), None, vec![], vec![])).map_err(|e| e.to_envelope_json())?;
    let mut cur_head = p0.snapshot_id;
    let mut cur_epoch = p0.epoch;

    let fa = ScratchFileAccess::new(mini_ws.clone());
    let svc = DocumentService::new(&fa);
    let init_doc = svc.open_document("fixture-workspace", "pkg/math_ops.py").map_err(|e| e.to_envelope_json())?;
    let mut exp_hash = init_doc.base_hash;
    let mut doc_rev = init_doc.document_revision;
    let mut native_save_ms = Vec::with_capacity(100);
    let mut disk_growth = vec![serde_json::json!({ "iter": 0, "dbBytes": file_size(&mini_db_path), "walBytes": file_size(&mini_wal_path) })];
    for i in 1..=100usize {
        let next_text = format!("{base_math}\ndef step_{i:03}(x):\n    return x + x\n");
        let t0 = Instant::now();
        let saved = svc
            .save_document(&SaveDocumentRequest {
                workspace_id: "fixture-workspace".into(),
                relative_path: "pkg/math_ops.py".into(),
                expected_hash: exp_hash.clone(),
                document_revision: doc_rev,
                text: next_text,
            })
            .map_err(|e| e.to_envelope_json())?;
        let indexed = mini_idx.index_workspace(&mini_ws, &mini_opts).map_err(|e| e.to_envelope_json())?;
        let rcpt = mini_db
            .publish_snapshot(&indexed.to_publish_request(Some(cur_epoch), Some(cur_head.clone()), vec![], vec![]))
            .map_err(|e| e.to_envelope_json())?;
        let _ = mini_db.query_head_graph_json("fixture-workspace").map_err(|e| e.to_envelope_json())?;
        native_save_ms.push(ms(t0.elapsed()));
        exp_hash = saved.new_hash;
        doc_rev = saved.document_revision;
        cur_head = rcpt.snapshot_id;
        cur_epoch = rcpt.epoch;
        if matches!(i, 1 | 25 | 50 | 75 | 100) {
            disk_growth.push(serde_json::json!({ "iter": i, "dbBytes": file_size(&mini_db_path), "walBytes": file_size(&mini_wal_path) }));
        }
    }
    let _ = mini_db.checkpoint_truncate();
    disk_growth.push(serde_json::json!({ "iter": "post_checkpoint", "dbBytes": file_size(&mini_db_path), "walBytes": file_size(&mini_wal_path) }));
    drop(mini_db);

    // 5. 100x open_document (2,000 LOC & ~900 KiB)
    let mut text_2000 = String::with_capacity(90_000);
    for i in 0..1000 { text_2000.push_str(&format!("def fn_{i:04}(a, b):\n    return a + b\n")); }
    let mut text_900k = String::with_capacity(950_000);
    while text_900k.len() < 900_000 { text_900k.push_str("def large_block_sample(x: int, y: int) -> int:\n    return x + y\n"); }
    fs::write(mini_ws.join("bench_2000loc.py"), &text_2000).map_err(|e| e.to_string())?;
    fs::write(mini_ws.join("bench_900kb.py"), &text_900k).map_err(|e| e.to_string())?;
    let mut open_2000 = Vec::with_capacity(100);
    let mut open_900k = Vec::with_capacity(100);
    for _ in 0..100 {
        let t0 = Instant::now();
        let d1 = svc.open_document("fixture-workspace", "bench_2000loc.py").map_err(|e| e.to_envelope_json())?;
        let _ = byte_range_to_utf16(&d1.text, 0, 24).map_err(|e| e.to_envelope_json())?;
        open_2000.push(ms(t0.elapsed()));
        let t1 = Instant::now();
        let d2 = svc.open_document("fixture-workspace", "bench_900kb.py").map_err(|e| e.to_envelope_json())?;
        let _ = byte_range_to_utf16(&d2.text, 0, 32).map_err(|e| e.to_envelope_json())?;
        open_900k.push(ms(t1.elapsed()));
    }

    let _ = fs::remove_dir_all(&bench_dir);
    Ok(serde_json::json!({
        "opsperfCold50k": {
            "runs": cold_runs,
            "discoverStats": stats(&cold_disc),
            "parseStats": stats(&cold_parse),
            "resolveStats": stats(&cold_resolve),
            "publishStats": stats(&cold_pub),
            "headQueryStats": stats(&cold_query),
            "totalStats": stats(&cold_totals),
            "targetBudgetMs": 30000.0,
            "withinTarget": cold_totals.iter().all(|&t| t <= 30000.0),
        },
        "opsperfIncremental50k": {
            "targetFile": sample_ops_rel,
            "samplesMs": ops_inc_ms,
            "indexOnlyMs": ops_inc_index_ms,
            "publishOnlyMs": ops_inc_pub_ms,
            "stats": stats(&ops_inc_ms),
            "indexStats": stats(&ops_inc_index_ms),
            "publishStats": stats(&ops_inc_pub_ms),
        },
        "opsperfIncremental50kLeaf": {
            "targetFile": leaf_rel,
            "samplesMs": ops_leaf_ms,
            "indexOnlyMs": ops_leaf_index_ms,
            "publishOnlyMs": ops_leaf_pub_ms,
            "stats": stats(&ops_leaf_ms),
            "indexStats": stats(&ops_leaf_index_ms),
            "publishStats": stats(&ops_leaf_pub_ms),
        },
        "inProcessHeadQueryOps50k": { "stats": stats(&query_ops50k), "samplesMs": query_ops50k },
        "inProcessHeadQueryDense500x1500": { "stats": stats(&query_dense500), "samplesMs": query_dense500 },
        "nativeSaveRefresh100": {
            "stats": stats(&native_save_ms),
            "coldFirstMs": native_save_ms.first().copied().unwrap_or(0.0),
            "warm99Stats": stats(&native_save_ms[1.min(native_save_ms.len())..]),
            "samplesMs": native_save_ms,
            "diskGrowth": disk_growth,
        },
        "open2000Loc": { "bytes": text_2000.len(), "stats": stats(&open_2000), "samplesMs": open_2000 },
        "open900Kb": { "bytes": text_900k.len(), "stats": stats(&open_900k), "samplesMs": open_900k },
    }))
}
