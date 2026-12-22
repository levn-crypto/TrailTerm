//! Workspace HTTP endpoints from the supported language extractors.

use crate::python::endpoints::ExtractedEndpoint;
use std::path::Path;

pub fn extract_workspace_endpoints(root: &Path) -> Vec<ExtractedEndpoint> {
    let mut endpoints = crate::python::endpoints::extract_workspace_endpoints(root);
    endpoints.extend(crate::typescript::extract_workspace_script_endpoints(root));
    endpoints.extend(crate::java::spring::extract_workspace_spring_endpoints(root));
    endpoints.sort_by(|a, b| {
        (
            &a.normalized_path,
            &a.http_method,
            &a.relative_path,
            &a.endpoint_id,
        )
            .cmp(&(
                &b.normalized_path,
                &b.http_method,
                &b.relative_path,
                &b.endpoint_id,
            ))
    });
    endpoints
}
