//! Native Tier 2 Python indexer built on `tree-sitter` + `tree-sitter-python`.
//!
//! Produces Scheme v2 deterministic node/edge identities and content-addressed versions,
//! supports in-memory per-file incremental parse reuse, and converts directly into a
//! [`crate::storage::PublishRequest`] for atomic SQLite WAL publishing.

pub mod dependencies;
pub mod endpoints;
pub mod indexer;
pub mod parser;
#[cfg(test)]
mod tests;

use std::collections::BTreeSet;

use ae_domain::sha256::sha256_prefixed;

use crate::storage::{
    CapturedFile, DirtyScope, IndexedEdge as StorageEdge, IndexedEdgeEvidence,
    IndexedNode as StorageNode, PublishRequest,
};

pub use indexer::{PreparedIndexDelta, PythonIndexer};

/// Zero-based half-open original UTF-8 byte range `[start, end)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ByteRange {
    pub start: usize,
    pub end: usize,
}

/// Configuration for indexing a Python workspace.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PythonIndexOptions {
    pub workspace_id: String,
    /// Identity lineage namespace (e.g. `"workspace-lineage"` or `"fixture-lineage"`).
    pub lineage: String,
    /// Relative source root inside the workspace (`"."`, `"src"`, `"auto"`, etc.).
    pub source_root: String,
    /// Optional normalized relative paths (`/`-separated) to skip during indexing.
    pub skip_paths: BTreeSet<String>,
}

impl Default for PythonIndexOptions {
    fn default() -> Self {
        Self {
            workspace_id: "default-workspace".to_string(),
            lineage: "workspace-lineage".to_string(),
            source_root: "auto".to_string(),
            skip_paths: BTreeSet::new(),
        }
    }
}

/// Source-code evidence anchor bound to a specific file version and byte span.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceRef {
    pub relative_path: String,
    pub file_version_id: String,
    pub content_hash: String,
    pub byte_range: ByteRange,
}

impl SourceRef {
    /// Serializes to compact JSON in canonical contract field order for `edge_version`.
    pub fn to_canonical_json(&self) -> String {
        let p = serde_json::to_string(&self.relative_path).unwrap_or_else(|_| "\"\"".to_string());
        let fv = serde_json::to_string(&self.file_version_id).unwrap_or_else(|_| "\"\"".to_string());
        let ch = serde_json::to_string(&self.content_hash).unwrap_or_else(|_| "\"\"".to_string());
        format!(
            r#"{{"relative_path":{p},"file_version_id":{fv},"content_hash":{ch},"byte_range":{{"start":{},"end":{}}}}}"#,
            self.byte_range.start, self.byte_range.end
        )
    }
}

/// Indexed symbol or file node.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IndexedNode {
    pub identity_id: String,
    pub version_id: String,
    pub kind: String,
    pub qualified_name: String,
    pub roles: Vec<String>,
    pub signature_hash: String,
    pub content_hash: String,
    pub source: SourceRef,
}

/// Aggregated static relation edge between two nodes in the same snapshot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IndexedEdge {
    pub edge_key: String,
    pub edge_version_id: String,
    pub relation_type: String,
    pub source_identity: String,
    pub target_identity: String,
    pub source_version: String,
    pub target_version: String,
    pub assertion: String,
    pub evidence: Vec<SourceRef>,
}

/// Unresolved call or reference recorded without guessing a confirmed target.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnresolvedRelation {
    pub source_identity: String,
    pub relation_type: String,
    pub reason: String,
    pub source: SourceRef,
}

/// Static diagnostic (syntax error or arity mismatch) recorded during indexing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IndexDiagnostic {
    pub code: String,
    pub message: String,
    pub source_identity: Option<String>,
    pub target_identity: Option<String>,
    pub source: SourceRef,
}

/// Timing and reuse metrics for an indexing pass.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct IndexStats {
    pub total_files: usize,
    pub parsed_files: usize,
    pub cached_files: usize,
    pub total_nodes: usize,
    pub total_edges: usize,
    pub unresolved_count: usize,
    pub diagnostic_count: usize,
    pub discover_ms: u64,
    pub parse_ms: u64,
    pub resolve_ms: u64,
}

/// Complete deterministic output of a Tier 2 Python indexing run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IndexedWorkspace {
    pub schema_version: u32,
    pub workspace_id: String,
    pub snapshot_id: String,
    pub files: Vec<CapturedFile>,
    pub nodes: Vec<IndexedNode>,
    pub edges: Vec<IndexedEdge>,
    pub unresolved: Vec<UnresolvedRelation>,
    pub diagnostics: Vec<IndexDiagnostic>,
    pub stats: IndexStats,
}

impl IndexedWorkspace {
    pub(crate) fn extend_language(&mut self, other: Self) {
        debug_assert_eq!(self.workspace_id, other.workspace_id);
        let versions: Vec<_> = std::iter::once(self.snapshot_id.as_str())
            .chain(other.nodes.iter().map(|node| node.version_id.as_str()))
            .chain(other.edges.iter().map(|edge| edge.edge_version_id.as_str()))
            .collect();
        self.snapshot_id = ae_domain::identity::snapshot_id(&self.workspace_id, &versions);
        self.files.extend(other.files);
        self.files.sort_by(|a, b| a.relative_path.cmp(&b.relative_path));
        self.nodes.extend(other.nodes);
        self.nodes.sort_by(|a, b| a.identity_id.cmp(&b.identity_id));
        self.edges.extend(other.edges);
        self.edges.sort_by(|a, b| a.edge_key.cmp(&b.edge_key));
        self.diagnostics.extend(other.diagnostics);
        self.unresolved.extend(other.unresolved);
        self.stats.total_files = self.files.len();
        self.stats.total_nodes = self.nodes.len();
        self.stats.total_edges = self.edges.len();
        self.stats.diagnostic_count = self.diagnostics.len();
        self.stats.unresolved_count = self.unresolved.len();
        self.stats.cached_files += other.stats.cached_files;
        self.stats.parsed_files += other.stats.parsed_files;
    }

    /// Returns `true` if any file contained syntax errors (prevents false Ready claims).
    pub fn has_syntax_errors(&self) -> bool {
        self.diagnostics.iter().any(|d| d.code == "syntax_error")
    }

    /// Converts this indexed workspace into an atomic [`PublishRequest`] for `StorageDb`.
    pub fn to_publish_request(
        &self,
        expected_epoch: Option<i64>,
        expected_head: Option<String>,
        dirty_scopes: Vec<DirtyScope>,
        clear_dirty_paths: Vec<String>,
    ) -> PublishRequest {
        let mut manifest_lines = Vec::with_capacity(self.files.len());
        for f in &self.files {
            manifest_lines.push(format!("{} {} {}", f.relative_path, f.file_version_id, f.content_hash));
        }
        let source_manifest_hash = sha256_prefixed(manifest_lines.join("\n").as_bytes());

        let nodes = self
            .nodes
            .iter()
            .map(|n| StorageNode {
                identity_id: n.identity_id.clone(),
                version_id: n.version_id.clone(),
                node_type: n.kind.clone(),
                qualified_name: n.qualified_name.clone(),
                roles: n.roles.clone(),
                signature_hash: n.signature_hash.clone(),
                declaration_hash: n.content_hash.clone(),
                relative_path: n.source.relative_path.clone(),
                file_version_id: n.source.file_version_id.clone(),
                file_hash: n.source.content_hash.clone(),
                start_byte: n.source.byte_range.start,
                end_byte: n.source.byte_range.end,
            })
            .collect();

        let edges = self
            .edges
            .iter()
            .map(|e| StorageEdge {
                edge_key: e.edge_key.clone(),
                edge_version_id: e.edge_version_id.clone(),
                relation_type: e.relation_type.clone(),
                source_identity: e.source_identity.clone(),
                source_version: e.source_version.clone(),
                target_identity: e.target_identity.clone(),
                target_version: e.target_version.clone(),
                assertion: e.assertion.clone(),
                evidence: e
                    .evidence
                    .iter()
                    .map(|s| IndexedEdgeEvidence {
                        relative_path: s.relative_path.clone(),
                        file_version_id: s.file_version_id.clone(),
                        file_hash: s.content_hash.clone(),
                        start_byte: s.byte_range.start,
                        end_byte: s.byte_range.end,
                    })
                    .collect(),
            })
            .collect();

        PublishRequest {
            workspace_id: self.workspace_id.clone(),
            snapshot_id: self.snapshot_id.clone(),
            source_manifest_hash,
            expected_epoch,
            expected_head,
            files: self.files.clone(),
            nodes,
            edges,
            dirty_scopes,
            clear_dirty_paths,
        }
    }
}
