//! TypeScript static indexing inputs for Slice 3.

pub mod config;
pub mod express;
mod facts;
pub mod indexer;
mod nextjs;
pub mod parser;
pub(crate) mod requests;

use crate::python::endpoints::ExtractedEndpoint;
use crate::python::indexer::discover_source_files;
use crate::git_ops::history::FunctionSite;
use ae_domain::error::{DomainError, ErrorCode};
use std::collections::BTreeSet;
use std::path::Path;

/// Locate static requests touching the clicked line using the same rules as CALLS_API.
pub fn requests_at_byte(
    path: &str,
    text: &str,
    offset: usize,
) -> Result<Vec<serde_json::Value>, DomainError> {
    let Some(dialect) = parser::TypeScriptDialect::detect(path) else {
        return Ok(Vec::new());
    };
    if !text.is_char_boundary(offset) || crate::search::has_sensitive_segment(path) {
        return Ok(Vec::new());
    }
    let start = text[..offset].rfind('\n').map_or(0, |n| n + 1);
    let end = text[offset..].find('\n').map_or(text.len(), |n| offset + n);
    let mut parser = parser::TypeScriptParser::new()?;
    let mut sites = requests::extract_requests(&mut parser, dialect, text.as_bytes());
    let direct = sites.iter().any(|site| site.span.contains(&offset));
    sites.retain(|site| if direct {
        site.span.contains(&offset)
    } else {
        site.span.start < end && site.span.end > start
    });
    Ok(sites.into_iter().map(|site| serde_json::json!({
        "method": site.method, "path": site.path,
    })).collect())
}

#[test]
fn request_location_uses_utf8_offsets_and_rejects_dynamic_urls() {
    let text = "/* 中文 */ fetch('/one'); fetch('/two');\r\nfetch(url);";
    let sites = requests_at_byte("a.ts", text, text.find("/two").unwrap()).unwrap();
    assert_eq!(sites.len(), 1);
    assert_eq!(sites[0]["path"], "/two");
    assert!(requests_at_byte("a.ts", text, text.find("url").unwrap()).unwrap().is_empty());
    assert!(requests_at_byte(".env/a.ts", text, 0).unwrap().is_empty());
}

pub(crate) fn function_sites(path: &str, source: &[u8]) -> Result<Vec<FunctionSite>, DomainError> {
    let dialect = parser::TypeScriptDialect::detect(path)
        .ok_or_else(|| DomainError::new(ErrorCode::InvalidArgument, "unsupported source language"))?;
    let tree = parser::TypeScriptParser::new()?.parse(dialect, source)?;
    Ok(facts::extract(&tree, source).declarations.into_iter()
        .filter(|decl| decl.kind == "Function")
        .map(|decl| FunctionSite {
            name: decl.name,
            signature: decl.signature,
            span: decl.span,
        })
        .collect())
}

fn read_script(root: &Path, path: &str) -> Option<Vec<u8>> {
    std::fs::read(crate::fs::confined_index_source(root, path).ok()?).ok()
}

pub(crate) fn extract_workspace_script_endpoints(root: &Path) -> Vec<ExtractedEndpoint> {
    let Ok(root) = root.canonicalize() else {
        return Vec::new();
    };
    let mut sources = Vec::new();
    if discover_source_files(
        &root,
        &root,
        &BTreeSet::new(),
        indexer::is_script_source,
        &mut sources,
    )
    .is_err()
        || sources.is_empty()
    {
        return Vec::new();
    }
    let mut endpoints = express::extract_workspace_express_endpoints(&root, &sources);
    endpoints.extend(nextjs::extract_workspace_nextjs_endpoints(&root, &sources));
    endpoints
}
