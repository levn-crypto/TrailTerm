//! Derive API call edges for the selected route from the published frontend sources.

use super::{GraphEdge, GraphNode, HeadGraph};
use crate::python::endpoints::ExtractedEndpoint;
use crate::search::has_sensitive_segment;
use crate::storage::{StorageDb, storage_err};
use crate::typescript::parser::{TypeScriptDialect, TypeScriptParser};
use crate::typescript::requests::{RequestSite, extract_requests};
use ae_domain::error::DomainError;
use ae_domain::sha256::sha256_prefixed;
use rusqlite::{OptionalExtension, params};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

const SNAPSHOT_SOURCE: &str = "
SELECT b.source_bytes FROM snapshot_delta_files f
JOIN source_blobs b ON b.content_hash=f.content_hash
WHERE f.workspace_id=?1 AND f.snapshot_id=?2 AND f.relative_path=?4
UNION ALL
SELECT b.source_bytes FROM snapshot_sources s
JOIN source_blobs b ON b.content_hash=s.content_hash
WHERE s.workspace_id=?1 AND s.snapshot_id=?3 AND s.relative_path=?4
AND NOT EXISTS (
    SELECT 1 FROM snapshot_delta_superseded_files f
    WHERE f.workspace_id=?1 AND f.snapshot_id=?2 AND f.relative_path=?4
)";

fn site_owner<'a>(nodes: &[&'a GraphNode], site: &RequestSite) -> Option<&'a GraphNode> {
    let start = site.span.start as i64;
    let end = site.span.end as i64;
    nodes
        .iter()
        .copied()
        .filter(|node| node.byte_start <= start && node.byte_end >= end)
        .min_by_key(|node| {
            (
                node.kind == "File",
                node.byte_end - node.byte_start,
                &node.id,
            )
        })
        .or_else(|| nodes.iter().copied().find(|node| node.kind == "File"))
}

fn make_edge(relation: &str, source: &str, target: &str) -> GraphEdge {
    GraphEdge {
        id: sha256_prefixed(format!("{relation}\0{source}\0{target}").as_bytes()),
        relation: relation.to_string(),
        source: source.to_string(),
        target: target.to_string(),
    }
}

pub(super) fn add_frontend_calls(
    db: &StorageDb,
    workspace_id: &str,
    graph: &mut HeadGraph,
    endpoints: &[ExtractedEndpoint],
    selected: &ExtractedEndpoint,
    handler_id: Option<&str>,
    selected_ids: &mut BTreeSet<String>,
) -> Result<(Vec<Value>, Option<String>), DomainError> {
    if selected.resolution_status != "resolved" {
        return Ok((Vec::new(), None));
    }

    let mut routes = BTreeMap::<&str, Vec<&ExtractedEndpoint>>::new();
    for endpoint in endpoints.iter().filter(|ep| {
        ep.resolution_status == "resolved" && ep.normalized_path == selected.normalized_path
    }) {
        routes
            .entry(endpoint.http_method.as_str())
            .or_default()
            .push(endpoint);
    }
    let mut files = BTreeMap::<&str, Vec<&GraphNode>>::new();
    for node in graph.nodes.values().filter(|node| {
        TypeScriptDialect::detect(&node.file).is_some() && !has_sensitive_segment(&node.file)
    }) {
        files.entry(&node.file).or_default().push(node);
    }
    if files.is_empty() {
        return Ok((Vec::new(), None));
    }
    let base = db
        .snapshot_base(workspace_id, &graph.snapshot_id)?
        .unwrap_or_else(|| graph.snapshot_id.clone());
    let mut read = db.conn.prepare(SNAPSHOT_SOURCE).map_err(storage_err)?;
    let mut parser = TypeScriptParser::new()?;
    let endpoint_id = format!("api-endpoint:{}", selected.endpoint_id);
    let mut rows = Vec::new();
    let mut nodes = Vec::new();
    let mut edges = Vec::new();
    for (path, symbols) in files {
        let Some(dialect) = TypeScriptDialect::detect(path) else {
            continue;
        };
        let Some(bytes) = read
            .query_row(
                params![workspace_id, graph.snapshot_id, base, path],
                |row| row.get::<_, Vec<u8>>(0),
            )
            .optional()
            .map_err(storage_err)?
        else {
            continue;
        };
        if !bytes
            .windows(5)
            .any(|chunk| matches!(chunk, b"fetch" | b"axios"))
        {
            continue;
        }
        for site in extract_requests(&mut parser, dialect, &bytes)
            .into_iter()
            .filter(|site| site.path == selected.normalized_path)
        {
            let Some(candidates) = routes.get(site.method).or_else(|| routes.get("ANY")) else {
                continue;
            };
            if !candidates
                .iter()
                .any(|ep| ep.endpoint_id == selected.endpoint_id)
            {
                continue;
            }
            let owner = site_owner(&symbols, &site);
            let ambiguous = candidates.len() > 1;
            rows.push(json!({
                "api": site.api,
                "httpMethod": site.method,
                "normalizedPath": site.path,
                "relativePath": path,
                "startByte": site.span.start,
                "endByte": site.span.end,
                "callerLabel": owner.map(|node| &node.label),
                "status": if ambiguous { "ambiguous" } else { "inferred" },
                "candidates": if ambiguous { candidates.iter().map(|ep| ep.to_json()).collect::<Vec<_>>() }
                    else { Vec::new() },
            }));
            if ambiguous {
                continue;
            }
            let key = format!("{path}\0{}\0{}", site.span.start, site.span.end);
            let site_id = format!("api-request:{}", sha256_prefixed(key.as_bytes()));
            if let Some(owner) = owner {
                selected_ids.insert(owner.id.clone());
                edges.push(make_edge("CALLS", &owner.id, &site_id));
            }
            edges.push(make_edge("CALLS_API", &site_id, &endpoint_id));
            nodes.push(GraphNode {
                id: site_id,
                label: format!("{} · {} {}", site.api, site.method, site.path),
                kind: "ApiCall".to_string(),
                file: path.to_string(),
                byte_start: site.span.start as i64,
                byte_end: site.span.end as i64,
            });
        }
    }
    if nodes.is_empty() {
        return Ok((rows, None));
    }
    if let Some(handler) = handler_id {
        edges.push(make_edge("HANDLED_BY", &endpoint_id, handler));
    }
    nodes.push(GraphNode {
        id: endpoint_id.clone(),
        label: format!("{} {}", selected.http_method, selected.raw_path),
        kind: "HttpEndpoint".to_string(),
        file: selected.relative_path.clone(),
        byte_start: selected.start_byte as i64,
        byte_end: selected.end_byte as i64,
    });
    for node in nodes {
        selected_ids.insert(node.id.clone());
        graph.nodes.insert(node.id.clone(), node);
    }
    graph.edges.extend(edges);
    Ok((rows, Some(endpoint_id)))
}

#[cfg(test)]
mod tests {
    use crate::graph::{endpoints::extract_workspace_endpoints, impact::get_endpoint_chain_json};
    use crate::java::indexer::JavaIndexer;
    use crate::python::{PythonIndexOptions, PythonIndexer};
    use crate::storage::StorageDb;
    use crate::typescript::indexer::TypeScriptIndexer;
    use std::fs;

    #[test]
    fn connects_snapshot_frontend_requests_to_spring_and_reports_ambiguous_routes() {
        let root =
            std::env::temp_dir().join(format!("ae-frontend-api-calls-{}", std::process::id()));
        fs::create_dir_all(&root).unwrap();
        let frontend = r#"
            import axios from "axios";
            export function UserPanel(id: string) {
                fetch(`/api/users/${id}?token=source-only`);
                fetch("/api/ambiguous");
                fetch("/api/fallback");
                axios.post("/api/fallback");
                return <main />;
            }
        "#;
        fs::write(root.join("UserPanel.tsx"), frontend).unwrap();
        fs::write(root.join(".env_hidden.ts"), "fetch('/api/fallback');").unwrap();
        fs::write(
            root.join("UserController.java"),
            r#"
            package demo;
            import org.springframework.web.bind.annotation.*;
            @RestController
            @RequestMapping("/api")
            public class UserController {
                private final UserService service;
                UserController(UserService service) { this.service = service; }
                @GetMapping("/users/{id}")
                public String read(String id) { return service.load(id); }
                @GetMapping("/ambiguous") public void first() {}
                @GetMapping("/ambiguous") public void second() {}
                @RequestMapping("/fallback") public void fallback() {}
                @GetMapping("/fallback") public void exact() {}
            }
        "#,
        )
        .unwrap();
        fs::write(root.join("UserService.java"),
            "package demo; public class UserService { public String load(String id) { return id; } }").unwrap();

        let options = PythonIndexOptions::default();
        let mut indexed = PythonIndexer::new()
            .unwrap()
            .index_workspace(&root, &options)
            .unwrap();
        TypeScriptIndexer::new()
            .unwrap()
            .extend_workspace(&root, &options, &mut indexed)
            .unwrap();
        JavaIndexer::new()
            .unwrap()
            .extend_workspace(&root, &options, &mut indexed)
            .unwrap();
        let mut db = StorageDb::open_in_memory().unwrap();
        db.publish_snapshot(&indexed.to_publish_request(None, None, vec![], vec![]))
            .unwrap();
        // Queried call-site ranges must still refer to the published frontend snapshot.
        fs::write(
            root.join("UserPanel.tsx"),
            "// editor changed after publish",
        )
        .unwrap();

        let chain = |query: &str| {
            get_endpoint_chain_json(&db, &options.workspace_id, &root, query, 6).unwrap()
        };
        let read = chain("GET /api/users/{param}");
        let calls = read["frontendCalls"].as_array().unwrap();
        assert_eq!(calls.len(), 1);
        let call = &calls[0];
        assert_eq!(call["callerLabel"], "UserPanel.UserPanel");
        assert_eq!(call["status"], "inferred");
        let span = call["startByte"].as_u64().unwrap() as usize
            ..call["endByte"].as_u64().unwrap() as usize;
        assert!(frontend[span].starts_with("fetch("));
        assert!(!read.to_string().contains("source-only"));
        assert_eq!(read["subgraph"]["mode"], "api");
        let graph = &read["subgraph"];
        let edges = graph["edges"].as_array().unwrap();
        let nodes = graph["nodes"].as_array().unwrap();
        let find_node = |kind: &str| &nodes.iter().find(|node| node["kind"] == kind).unwrap()["id"];
        let focus = find_node("HttpEndpoint");
        assert_eq!(&graph["focusNodeId"], focus);
        assert!(edges.iter().any(|edge| edge["relation"] == "CALLS_API"
            && edge["assertion"] == "inferred"
            && &edge["source"] == find_node("ApiCall")
            && &edge["target"] == focus));
        assert!(
            edges
                .iter()
                .any(|edge| edge["relation"] == "HANDLED_BY" && &edge["source"] == focus)
        );
        assert!(
            read["steps"]
                .as_array()
                .unwrap()
                .iter()
                .any(|step| step["label"] == "demo.UserService.load")
        );

        let endpoints = extract_workspace_endpoints(&root);
        for endpoint in endpoints
            .iter()
            .filter(|ep| ep.normalized_path == "/api/ambiguous")
        {
            let graph = chain(&endpoint.endpoint_id);
            assert_eq!(graph["frontendCalls"][0]["status"], "ambiguous");
            assert_eq!(
                graph["frontendCalls"][0]["candidates"]
                    .as_array()
                    .unwrap()
                    .len(),
                2
            );
            assert!(
                graph["subgraph"]["edges"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .all(|edge| edge["relation"] != "CALLS_API")
            );
        }
        assert_eq!(
            chain("ANY /api/fallback")["frontendCalls"][0]["httpMethod"],
            "POST"
        );
        let exact = chain("GET /api/fallback");
        assert_eq!(exact["frontendCalls"][0]["httpMethod"], "GET");
        assert_eq!(exact["frontendCalls"].as_array().unwrap().len(), 1);
        drop(db);
        fs::remove_dir_all(root).unwrap();
    }
}
