//! Endpoint chain assembly (`get_endpoint_chain`) and reverse impact radius (`get_impact_radius`)
//! (`DEV-27-04..05`). Outputs both structured JSON for MCP and a Sigma-ready `subgraph` payload.

use super::api_calls::add_frontend_calls;
use super::endpoints::extract_workspace_endpoints;
use super::{GraphNode, HeadGraph, load_head_graph, model_endpoints::endpoint_model_edges};
use crate::python::endpoints::ExtractedEndpoint;
use crate::storage::StorageDb;
use ae_domain::error::{DomainError, ErrorCode};
use ae_domain::sha256::sha256_prefixed;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::path::Path;

fn is_model_like(node: &GraphNode) -> bool {
    if node.kind != "Class" {
        return false;
    }
    let lower = node.label.to_ascii_lowercase();
    lower.contains("model") || lower.contains("schema") || lower.contains("entity") || lower.contains("table")
}

fn find_symbol_by_short_name<'a>(g: &'a HeadGraph, rel_hint: Option<&str>, name: &str) -> Option<&'a GraphNode> {
    if let Some(rel) = rel_hint
        && let Some(exact) = g
            .nodes
            .values()
            .find(|n| n.file == rel && (n.label == name || n.label.ends_with(&format!(".{name}"))))
    {
        return Some(exact);
    }
    g.nodes
        .values()
        .find(|n| n.kind != "File" && (n.label == name || n.label.ends_with(&format!(".{name}"))))
}

fn find_function_at<'a>(g: &'a HeadGraph, file: &str, start: usize, end: usize) -> Option<&'a GraphNode> {
    g.nodes.values().find(|node| node.kind == "Function" && node.file == file
        && node.byte_start == start as i64 && node.byte_end == end as i64)
}

fn chain_step(stage: &str, node: &GraphNode) -> Value {
    json!({ "stage": stage, "id": node.id, "label": node.label, "file": node.file,
        "byteStart": node.byte_start, "byteEnd": node.byte_end })
}

fn build_subgraph_payload(
    g: &HeadGraph,
    focus_id: Option<&str>,
    selected_ids: &BTreeSet<String>,
    mode: &str,
) -> Value {
    let mut nodes_vec: Vec<&GraphNode> = selected_ids
        .iter()
        .filter_map(|id| g.nodes.get(id))
        .collect();
    nodes_vec.sort_by(|a, b| a.id.cmp(&b.id));

    let edges_vec: Vec<Value> = g
        .edges
        .iter()
        .filter(|e| e.source != e.target && selected_ids.contains(&e.source) && selected_ids.contains(&e.target))
        .map(|e| {
            let mut edge = json!({
                "id": e.id,
                "source": e.source,
                "target": e.target,
                "relation": e.relation,
            });
            if e.relation == "CALLS_API" {
                edge["assertion"] = json!("inferred");
            }
            edge
        })
        .collect();

    let topo_seed = format!(
        "{}:{}:{}",
        g.snapshot_id,
        mode,
        nodes_vec.iter().map(|n| n.id.as_str()).collect::<Vec<_>>().join(",")
    );
    let topo_hash = sha256_prefixed(topo_seed.as_bytes());
    let golden_angle = std::f64::consts::PI * (3.0 - 5.0_f64.sqrt());
    let nodes_json: Vec<Value> = nodes_vec
        .iter()
        .enumerate()
        .map(|(i, n)| {
            let r = 20.0 * ((i + 1) as f64).sqrt();
            let a = (i as f64) * golden_angle;
            json!({
                "id": n.id,
                "label": n.label,
                "kind": n.kind,
                "file": n.file,
                "byteStart": n.byte_start,
                "byteEnd": n.byte_end,
                "x": a.cos() * r,
                "y": a.sin() * r,
                "size": if focus_id == Some(n.id.as_str()) { 12 } else { 7 },
                "color": if focus_id == Some(n.id.as_str()) { "#d97706" } else { "#2563eb" },
            })
        })
        .collect();

    json!({
        "source": "real",
        "mode": mode,
        "hops": 2,
        "focusNodeId": focus_id,
        "snapshotId": g.snapshot_id,
        "topologyHash": topo_hash,
        "truncated": false,
        "nodes": nodes_json,
        "edges": edges_vec,
    })
}

fn match_endpoint<'a>(endpoints: &'a [ExtractedEndpoint], query: &str) -> Option<&'a ExtractedEndpoint> {
    let q = query.trim();
    if let Some(by_id) = endpoints.iter().find(|e| e.endpoint_id == q) {
        return Some(by_id);
    }
    let ql = q.to_ascii_lowercase();
    endpoints.iter().find(|e| {
        let full = format!("{} {}", e.http_method, e.raw_path).to_ascii_lowercase();
        let norm = format!("{} {}", e.http_method, e.normalized_path).to_ascii_lowercase();
        full == ql
            || norm == ql
            || e.raw_path.to_ascii_lowercase().contains(&ql)
            || e.normalized_path.to_ascii_lowercase().contains(&ql)
            || e.handler_name.to_ascii_lowercase() == ql
    })
}

pub fn get_endpoint_chain_json(
    db: &StorageDb,
    workspace_id: &str,
    workspace_root: &Path,
    endpoint_query: &str,
    max_depth: usize,
) -> Result<Value, DomainError> {
    let mut g = load_head_graph(db, workspace_id)?;
    let endpoints = extract_workspace_endpoints(workspace_root);
    let ep = match_endpoint(&endpoints, endpoint_query).ok_or_else(|| {
        DomainError::new(
            ErrorCode::NotFound,
            format!("no endpoint matching '{endpoint_query}'"),
        )
    })?;
    let exact_location = matches!(ep.framework, "express" | "nextjs" | "spring-boot");

    let depth_cap = max_depth.clamp(1, 12);
    let mut out_calls: HashMap<&str, Vec<&str>> = HashMap::new();
    let mut test_edges: HashMap<&str, Vec<&str>> = HashMap::new();
    for e in &g.edges {
        if e.relation == "CALLS" || e.relation == "REFERENCES" {
            out_calls.entry(e.source.as_str()).or_default().push(e.target.as_str());
        } else if e.relation == "TESTS" {
            test_edges.entry(e.target.as_str()).or_default().push(e.source.as_str());
        }
    }

    let mut steps: Vec<Value> = Vec::new();
    let mut selected_ids: BTreeSet<String> = BTreeSet::new();
    let mut unknown_gaps: Vec<String> = Vec::new();
    let mut visited: BTreeSet<String> = BTreeSet::new();

    for (index, mw) in ep.middlewares.iter().enumerate() {
        let resolved = if exact_location {
            ep.middleware_sources.get(index).and_then(Option::as_ref)
                .and_then(|site| find_function_at(&g, &site.relative_path, site.start_byte, site.end_byte))
        } else { find_symbol_by_short_name(&g, None, mw) };
        if let Some(n) = resolved {
            selected_ids.insert(n.id.clone());
            steps.push(chain_step("middleware", n));
        } else {
            steps.push(json!({ "stage": "middleware", "id": null, "label": mw, "file": null }));
        }
    }
    for dep in &ep.depends {
        if let Some(n) = find_symbol_by_short_name(&g, Some(&ep.relative_path), dep) {
            selected_ids.insert(n.id.clone());
            steps.push(chain_step("depends", n));
        } else {
            unknown_gaps.push(format!("unresolved dependency '{dep}'"));
        }
    }

    let handler_node = if exact_location {
        find_function_at(&g, &ep.relative_path, ep.start_byte, ep.end_byte)
    } else {
        find_symbol_by_short_name(&g, Some(&ep.relative_path), &ep.handler_name)
    };
    let focus_id = handler_node.map(|n| n.id.clone());
    if let Some(hn) = handler_node {
        selected_ids.insert(hn.id.clone());
        visited.extend(selected_ids.iter().cloned());
        steps.push(chain_step("handler", hn));

        let mut queue: VecDeque<(String, usize)> = VecDeque::new();
        queue.extend(selected_ids.iter().cloned().map(|id| (id, 0)));
        while let Some((cur, d)) = queue.pop_front() {
            if d >= depth_cap {
                continue;
            }
            if let Some(callees) = out_calls.get(cur.as_str()) {
                for &nxt in callees {
                    if visited.insert(nxt.to_string())
                        && let Some(nn) = g.nodes.get(nxt)
                    {
                        selected_ids.insert(nn.id.clone());
                        let stage = if is_model_like(nn) { "model" } else { "service" };
                        steps.push(chain_step(stage, nn));
                        queue.push_back((nn.id.clone(), d + 1));
                    }
                }
            }
        }
    } else {
        unknown_gaps.push(format!("handler symbol '{}' not found in snapshot", ep.handler_name));
        if exact_location {
            steps.push(json!({ "stage": "handler", "id": null, "label": ep.handler_name, "file": ep.relative_path,
                "byteStart": ep.start_byte, "byteEnd": ep.end_byte }));
        }
    }

    let model_edges = if exact_location { Vec::new() }
        else { endpoint_model_edges(db, workspace_id, &g, &selected_ids)? };
    for edge in &model_edges {
        if selected_ids.insert(edge.target.clone()) && let Some(model) = g.nodes.get(&edge.target) {
            steps.push(chain_step("model", model));
        }
    }

    // Collect tests touching any node in the chain
    let mut test_files: BTreeSet<String> = BTreeSet::new();
    let chain_ids: Vec<String> = selected_ids.iter().cloned().collect();
    for id in &chain_ids {
        if let Some(ts) = test_edges.get(id.as_str()) {
            for &tid in ts {
                if let Some(tn) = g.nodes.get(tid) {
                    selected_ids.insert(tn.id.clone());
                    test_files.insert(tn.file.clone());
                    steps.push(chain_step("test", tn));
                }
            }
        }
    }

    g.edges.extend(model_edges);
    let (frontend_calls, endpoint_focus) = add_frontend_calls(
        db, workspace_id, &mut g, &endpoints, ep, focus_id.as_deref(), &mut selected_ids,
    )?;
    let mode = if endpoint_focus.is_some() { "api" } else { "neighborhood" };
    let subgraph = build_subgraph_payload(
        &g, endpoint_focus.as_deref().or(focus_id.as_deref()), &selected_ids, mode,
    );
    Ok(json!({
        "snapshotId": g.snapshot_id,
        "endpoint": ep.to_json(),
        "steps": steps,
        "frontendCalls": frontend_calls,
        "recommendedTests": test_files.into_iter().collect::<Vec<_>>(),
        "unknownGaps": unknown_gaps,
        "subgraph": subgraph,
    }))
}

pub fn get_impact_radius_json(
    db: &StorageDb,
    workspace_id: &str,
    workspace_root: &Path,
    changed_files: &[String],
    identity_ids: &[String],
) -> Result<Value, DomainError> {
    let g = load_head_graph(db, workspace_id)?;
    let endpoints = extract_workspace_endpoints(workspace_root);

    let mut rev_adj: HashMap<&str, Vec<&str>> = HashMap::new();
    for e in &g.edges {
        if matches!(e.relation.as_str(), "CALLS" | "REFERENCES" | "IMPORTS" | "TESTS") {
            rev_adj.entry(e.target.as_str()).or_default().push(e.source.as_str());
        }
    }

    let file_set: BTreeSet<String> = changed_files
        .iter()
        .map(|f| f.trim().replace('\\', "/"))
        .filter(|s| !s.is_empty())
        .collect();

    let mut seeds: BTreeSet<String> = BTreeSet::new();
    for id in identity_ids {
        if g.nodes.contains_key(id) {
            seeds.insert(id.clone());
        }
    }
    for n in g.nodes.values() {
        if file_set.contains(&n.file) {
            seeds.insert(n.id.clone());
        }
    }

    let mut hop_map: BTreeMap<String, usize> = BTreeMap::new();
    let mut queue: VecDeque<(String, usize)> = VecDeque::new();
    for s in &seeds {
        hop_map.insert(s.clone(), 0);
        queue.push_back((s.clone(), 0));
    }
    while let Some((cur, d)) = queue.pop_front() {
        if d >= 2 {
            continue;
        }
        if let Some(callers) = rev_adj.get(cur.as_str()) {
            for &prev in callers {
                if !hop_map.contains_key(prev) {
                    hop_map.insert(prev.to_string(), d + 1);
                    queue.push_back((prev.to_string(), d + 1));
                }
            }
        }
    }

    let selected_ids: BTreeSet<String> = hop_map.keys().cloned().collect();
    let mut affected_symbols: Vec<Value> = Vec::new();
    let mut test_scores: BTreeMap<String, usize> = BTreeMap::new();
    let mut hit_handlers = BTreeSet::new();

    for (id, hop) in &hop_map {
        if let Some(n) = g.nodes.get(id) {
            let short = n.label.rsplit('.').next().unwrap_or(&n.label);
            hit_handlers.insert((n.file.as_str(), short));
            if n.kind == "Test" || n.file.to_ascii_lowercase().contains("test") {
                test_scores.entry(n.file.clone()).and_modify(|h| *h = (*h).min(*hop)).or_insert(*hop);
            }
            affected_symbols.push(json!({
                "id": n.id,
                "label": n.label,
                "kind": n.kind,
                "file": n.file,
                "hop": hop,
            }));
        }
    }

    let affected_endpoints: Vec<Value> = endpoints
        .iter()
        .filter(|ep| file_set.contains(&ep.relative_path)
            || hit_handlers.contains(&(ep.relative_path.as_str(), ep.handler_name.as_str())))
        .map(|ep| ep.to_json())
        .collect();

    let mut rec_tests: Vec<(String, usize)> = test_scores.into_iter().collect();
    rec_tests.sort_by(|a, b| a.1.cmp(&b.1).then_with(|| a.0.cmp(&b.0)));

    let focus = seeds.iter().next().map(String::as_str);
    let subgraph = build_subgraph_payload(&g, focus, &selected_ids, "neighborhood");
    Ok(json!({
        "snapshotId": g.snapshot_id,
        "changedNodeIds": seeds.into_iter().collect::<Vec<_>>(),
        "affectedSymbols": affected_symbols,
        "affectedEndpoints": affected_endpoints,
        "recommendedTests": rec_tests.into_iter().map(|(f, _)| f).collect::<Vec<_>>(),
        "subgraph": subgraph,
    }))
}
