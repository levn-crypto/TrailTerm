//! Spring MVC request mappings extracted from Java annotations (`DEV-30-02`).

use super::facts::{Annotation, AnnotationValue, JavaFacts, extract};
use super::indexer::is_java_source;
use super::parser::JavaParser;
use crate::fs::confined_index_source;
use crate::python::endpoints::{ExtractedEndpoint, join_route_prefix, normalize_route_path};
use crate::python::indexer::discover_source_files;
use ae_domain::sha256::sha256_prefixed;
use std::collections::BTreeSet;
use std::fs;
use std::path::Path;

const REQUEST_MAPPING: &str = "org.springframework.web.bind.annotation.RequestMapping";
const REQUEST_METHOD: &str = "org.springframework.web.bind.annotation.RequestMethod";
const MAPPINGS: &[(&str, &str)] = &[
    ("org.springframework.web.bind.annotation.GetMapping", "GET"),
    (
        "org.springframework.web.bind.annotation.PostMapping",
        "POST",
    ),
    ("org.springframework.web.bind.annotation.PutMapping", "PUT"),
    (
        "org.springframework.web.bind.annotation.DeleteMapping",
        "DELETE",
    ),
    (
        "org.springframework.web.bind.annotation.PatchMapping",
        "PATCH",
    ),
];

fn declared_values(value: &AnnotationValue) -> &[AnnotationValue] {
    match value {
        AnnotationValue::Array(items) => items,
        value => std::slice::from_ref(value),
    }
}

fn paths(annotation: Option<&Annotation>) -> (Vec<&str>, bool) {
    let Some(annotation) = annotation else {
        return (vec![""], false);
    };
    let Some(value) = annotation
        .args
        .get("path")
        .or_else(|| annotation.args.get("value"))
    else {
        return (vec![""], false);
    };
    let declared = declared_values(value);
    let mut paths: Vec<_> = declared
        .iter()
        .filter_map(|item| match item {
            AnnotationValue::String(value) if !value.chars().any(char::is_control) => {
                Some(value.as_str())
            }
            _ => None,
        })
        .collect();
    let partial = paths.len() != declared.len();
    if paths.is_empty() {
        paths.push("");
    }
    (paths, partial)
}

fn method_literal<'a>(facts: &JavaFacts, text: &'a str) -> Option<&'a str> {
    let method = if let Some((owner, name)) = text.rsplit_once('.') {
        if !matches!(owner, REQUEST_METHOD | "RequestMethod") {
            return None;
        }
        name
    } else {
        let imported = facts.imports.iter().any(|import| {
            import.is_static
                && ((import.wildcard && import.name == REQUEST_METHOD)
                    || import
                        .name
                        .rsplit_once('.')
                        .is_some_and(|(owner, name)| owner == REQUEST_METHOD && name == text))
        });
        if !imported {
            return None;
        }
        text
    };
    matches!(
        method,
        "GET" | "POST" | "PUT" | "PATCH" | "DELETE" | "HEAD" | "OPTIONS" | "TRACE"
    )
    .then_some(method)
}

fn request_methods<'a>(facts: &JavaFacts, annotation: &'a Annotation) -> (Vec<&'a str>, bool) {
    let Some(methods) = annotation.args.get("method") else {
        return (vec!["ANY"], false);
    };
    let values = declared_values(methods);
    let mut known: Vec<_> = values
        .iter()
        .filter_map(|value| match value {
            AnnotationValue::Name(name) => method_literal(facts, name),
            _ => None,
        })
        .collect();
    let partial = known.len() != values.len();
    if known.is_empty() {
        known.push("ANY");
    }
    (known, partial)
}

fn file_endpoints(path: &str, facts: &JavaFacts) -> Vec<ExtractedEndpoint> {
    let mut endpoints = Vec::new();
    let mut seen = BTreeSet::new();
    for class in &facts.classes {
        if !class.annotations.iter().any(|annotation| {
            facts.annotation_matches(
                annotation,
                "org.springframework.web.bind.annotation.RestController",
            ) || facts.annotation_matches(annotation, "org.springframework.stereotype.Controller")
        }) {
            continue;
        }
        let class_mapping = class
            .annotations
            .iter()
            .find(|annotation| facts.annotation_matches(annotation, REQUEST_MAPPING));
        let (prefixes, partial_prefixes) = paths(class_mapping);
        let (class_methods, partial_class_methods) = class_mapping
            .map_or((vec!["ANY"], false), |mapping| {
                request_methods(facts, mapping)
            });
        for method in &class.methods {
            if method.constructor || !method.has_body {
                continue;
            }
            let Some((mapping, verb)) = method.annotations.iter().find_map(|annotation| {
                if facts.annotation_matches(annotation, REQUEST_MAPPING) {
                    Some((annotation, None))
                } else {
                    MAPPINGS
                        .iter()
                        .find(|(expected, _)| facts.annotation_matches(annotation, expected))
                        .map(|(_, verb)| (annotation, Some(*verb)))
                }
            }) else {
                continue;
            };
            let (paths, partial_paths) = paths(Some(mapping));
            let (mut verbs, partial_methods) = verb.map_or_else(
                || request_methods(facts, mapping),
                |verb| (vec![verb], false),
            );
            if !class_methods.contains(&"ANY") {
                if verbs.contains(&"ANY") {
                    verbs = class_methods.clone();
                } else {
                    verbs.extend(class_methods.iter().copied());
                }
            }
            verbs.sort_unstable();
            verbs.dedup();
            for (prefix, route, verb) in prefixes
                .iter()
                .flat_map(|prefix| paths.iter().map(move |route| (*prefix, *route)))
                .flat_map(|(prefix, route)| verbs.iter().map(move |verb| (prefix, route, *verb)))
                .take(256)
            {
                let raw_path = join_route_prefix(prefix, route);
                let placeholder = raw_path.contains("${") || raw_path.contains("#{");
                let normalized_path = if placeholder {
                    raw_path.clone()
                } else {
                    normalize_route_path(&raw_path)
                };
                let status = if placeholder
                    || partial_prefixes
                    || partial_paths
                    || partial_class_methods
                    || partial_methods
                {
                    "partial"
                } else {
                    "resolved"
                };
                let seed = format!(
                    "spring:v1|{}|{}|{}|{}|{}",
                    path, class.qualified_name, method.name, verb, raw_path
                );
                let endpoint_id = sha256_prefixed(seed.as_bytes());
                if !seen.insert(endpoint_id.clone()) {
                    continue;
                }
                endpoints.push(ExtractedEndpoint {
                    endpoint_id,
                    framework: "spring-boot",
                    http_method: verb.into(),
                    raw_path,
                    normalized_path,
                    handler_name: method.name.clone(),
                    relative_path: path.into(),
                    start_byte: method.span.start,
                    end_byte: method.span.end,
                    resolution_status: status,
                    middlewares: Vec::new(),
                    middleware_sources: Vec::new(),
                    depends: Vec::new(),
                    tags: Vec::new(),
                });
            }
        }
    }
    endpoints
}

pub(crate) fn extract_workspace_spring_endpoints(root: &Path) -> Vec<ExtractedEndpoint> {
    let Ok(root) = root.canonicalize() else {
        return Vec::new();
    };
    let mut sources = Vec::new();
    if discover_source_files(&root, &root, &BTreeSet::new(), is_java_source, &mut sources).is_err()
        || sources.is_empty()
    {
        return Vec::new();
    }
    let Ok(mut parser) = JavaParser::new() else {
        return Vec::new();
    };
    sources
        .iter()
        .filter_map(|path| {
            let bytes = fs::read(confined_index_source(&root, path).ok()?).ok()?;
            if !bytes
                .windows(b"org.springframework".len())
                .any(|slice| slice == b"org.springframework")
            {
                return None;
            }
            let tree = parser.parse(&bytes).ok()?;
            Some(file_endpoints(path, &extract(&tree, &bytes)))
        })
        .flatten()
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::graph::{endpoints::extract_workspace_endpoints, impact::get_endpoint_chain_json};
    use crate::java::indexer::JavaIndexer;
    use crate::python::{PythonIndexOptions, PythonIndexer};
    use crate::storage::StorageDb;

    fn put(root: &Path, relative: &str, source: &str) {
        let path = root.join(relative);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, source).unwrap();
    }

    #[test]
    fn spring_routes_bind_controllers_to_services_and_preserve_warm_equivalence() {
        const CONTROLLER: &str = "src/main/java/demo/web/UserController.java";
        const SERVICE: &str = "src/main/java/demo/service/UserService.java";
        let root = std::env::temp_dir().join(format!("ae-spring-graph-{}", std::process::id()));
        put(
            &root,
            CONTROLLER,
            r#"
            package demo.web;
            import demo.service.UserService;
            import demo.service.Store;
            import static demo.service.Helpers.ping;
            import org.springframework.web.bind.annotation.*;

            @RestController
            @RequestMapping(path = {"/api/users", "/v2/users"})
            public class UserController {
                private final UserService service;
                private final Store store;
                public UserController(UserService service, Store store) { this.service = service; this.store = store; }
                @GetMapping("/{id}")
                public String read(long id) { return service.load(id); }
                @RequestMapping(path = "/alias", method = {RequestMethod.GET, RequestMethod.POST})
                public String alias(long id) { return ping(id); }
                @GetMapping("/ambiguity")
                public String ambiguity(long id) { return service.choose(id); }
                @GetMapping("/interface")
                public String port(long id) { return store.query(id); }
            }
        "#,
        );
        let service = r#"
            package demo.service;
            public class UserService {
                public String load(long id) { return format(id); }
                private String format(long id) { return "user"; }
                public String choose(long id) { return "long"; }
                public String choose(String id) { return "text"; }
            }
        "#;
        put(&root, SERVICE, service);
        put(
            &root,
            "src/main/java/demo/service/Store.java",
            "package demo.service; public interface Store { String query(long id); }",
        );
        put(
            &root,
            "src/main/java/demo/service/Helpers.java",
            "package demo.service; public class Helpers { public static String ping(long id) { return \"pong\"; } }",
        );
        put(
            &root,
            "src/main/java/demo/web/Health.java",
            "package demo.web; import org.springframework.stereotype.Controller; import org.springframework.web.bind.annotation.*; @Controller @RequestMapping(\"/${api.prefix}\") class Health { @GetMapping(\"/health\") String health() { return \"ready\"; } }",
        );
        put(
            &root,
            "src/main/java/demo/web/Lookalike.java",
            "package demo.web; import org.springframework.web.bind.annotation.RestController; import custom.GetMapping; @RestController class Lookalike { @GetMapping(\"/fake\") String wrong() { return \"x\"; } }",
        );
        put(
            &root,
            "src/main/java/demo/service/User.java",
            "package demo.service; public record User(long id) {}",
        );
        put(
            &root,
            ".env_private.java",
            "import org.springframework.web.bind.annotation.*; @RestController class Ignored { @GetMapping(\"/private\") String ignored() { return \"x\"; } }",
        );

        let endpoints = extract_workspace_endpoints(&root);
        let find = |method: &str, path: &str| {
            endpoints
                .iter()
                .find(|ep| ep.http_method == method && ep.normalized_path == path)
                .unwrap()
        };
        assert_eq!(endpoints.len(), 11, "{endpoints:?}");
        let read = find("GET", "/api/users/{param}");
        let alias = find("POST", "/v2/users/alias");
        assert_eq!(read.raw_path, "/api/users/{id}");
        assert_eq!(read.resolution_status, "resolved");
        assert_eq!(
            find("GET", "/${api.prefix}/health").resolution_status,
            "partial"
        );

        let options = PythonIndexOptions::default();
        let mut python = PythonIndexer::new().unwrap();
        let mut java = JavaIndexer::new().unwrap();
        java.set_source_roots(&["src/main/java".into()]).unwrap();
        let mut indexed = python.index_workspace(&root, &options).unwrap();
        java.extend_workspace(&root, &options, &mut indexed)
            .unwrap();
        assert_eq!(indexed.files.len(), 7);
        assert!(!indexed.has_syntax_errors());
        assert!(
            indexed
                .nodes
                .iter()
                .any(|node| node.qualified_name == "demo.service.User"
                    && node.kind == "Class"
                    && node.roles == ["record"])
        );
        assert!(indexed.nodes.iter().any(|node| node.qualified_name
            == "demo.web.UserController.UserController"
            && node.roles == ["constructor"]));
        let mut db = StorageDb::open_in_memory().unwrap();
        db.publish_snapshot(&indexed.to_publish_request(None, None, vec![], vec![]))
            .unwrap();
        let services = |endpoint: &ExtractedEndpoint| {
            let chain = get_endpoint_chain_json(
                &db,
                &options.workspace_id,
                &root,
                &endpoint.endpoint_id,
                6,
            )
            .unwrap();
            let steps = chain["steps"].as_array().unwrap();
            assert!(
                steps.iter().any(|step| step["stage"] == "handler"
                    && step["file"] == CONTROLLER
                    && step["id"].is_string()),
                "{chain}"
            );
            steps
                .iter()
                .filter(|step| step["stage"] == "service")
                .map(|step| step["label"].as_str().unwrap().to_string())
                .collect::<Vec<_>>()
        };
        assert_eq!(
            services(read),
            [
                "demo.service.UserService.load",
                "demo.service.UserService.format"
            ]
        );
        assert_eq!(services(alias), ["demo.service.Helpers.ping"]);
        assert!(services(find("GET", "/api/users/ambiguity")).is_empty());
        assert!(services(find("GET", "/api/users/interface")).is_empty());

        put(
            &root,
            SERVICE,
            &service.replace("format(id)", "format(id + 1)"),
        );
        let mut warm = python.index_workspace(&root, &options).unwrap();
        java.extend_workspace(&root, &options, &mut warm).unwrap();
        let mut cold = PythonIndexer::new()
            .unwrap()
            .index_workspace(&root, &options)
            .unwrap();
        JavaIndexer::new()
            .unwrap()
            .extend_workspace(&root, &options, &mut cold)
            .unwrap();
        assert_eq!(warm.stats.cached_files, 6);
        assert_ne!(warm.snapshot_id, indexed.snapshot_id);
        assert_eq!(warm.snapshot_id, cold.snapshot_id);
        assert_eq!(warm.nodes, cold.nodes);
        assert_eq!(warm.edges, cold.edges);
        fs::remove_dir_all(root).unwrap();
    }
}
