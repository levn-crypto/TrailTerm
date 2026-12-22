//! Static HTTP request sites in indexed script sources.

use super::facts::{arguments, binding_names, children, extract, field, string_literal, text};
use super::parser::{TypeScriptDialect, TypeScriptParser};
use crate::python::endpoints::normalize_route_path;
use std::collections::{BTreeMap, BTreeSet};
use std::ops::Range;
use tree_sitter::Node;

pub(crate) struct RequestSite {
    pub api: &'static str,
    pub method: &'static str,
    pub path: String,
    pub span: Range<usize>,
}

fn method(value: &str) -> Option<&'static str> {
    match value.to_ascii_uppercase().as_str() {
        "GET" => Some("GET"),
        "POST" => Some("POST"),
        "PUT" => Some("PUT"),
        "DELETE" => Some("DELETE"),
        "PATCH" => Some("PATCH"),
        "HEAD" => Some("HEAD"),
        "OPTIONS" => Some("OPTIONS"),
        _ => None,
    }
}

fn request_path(node: Node<'_>, source: &[u8]) -> Option<String> {
    let mut path = String::new();
    if let Some(value) = string_literal(node, source) {
        path.push_str(value.split(['?', '#']).next()?);
        if path.contains(['{', '}']) {
            return None;
        }
    } else if node.kind() == "template_string" {
        for part in children(node) {
            match part.kind() {
                "string_fragment" => {
                    let chunk = text(part, source);
                    let prefix = chunk.split(['?', '#']).next()?;
                    if prefix.contains(['{', '}']) {
                        return None;
                    }
                    path.push_str(prefix);
                    if prefix.len() != chunk.len() {
                        break;
                    }
                }
                "template_substitution" if !path.is_empty() => path.push_str("{param}"),
                _ => return None,
            }
        }
    } else {
        return None;
    }

    if !path.starts_with('/')
        || path.starts_with("//")
        || path.contains(['\\', '%'])
        || path.chars().any(|ch| ch.is_control() || ch.is_whitespace())
        || path.split('/').any(|segment| {
            matches!(segment, "." | "..") || (segment.contains('{') && segment != "{param}")
        })
    {
        return None;
    }
    Some(normalize_route_path(&path))
}

fn read_options<'tree, 'src>(
    object: Node<'tree>,
    source: &'src [u8],
) -> Option<BTreeMap<&'src str, Node<'tree>>> {
    if object.kind() != "object" {
        return None;
    }
    let mut options = BTreeMap::new();
    for prop in children(object)
        .into_iter()
        .filter(|part| part.kind() != "comment")
    {
        let key = match prop.kind() {
            "pair" | "method_definition" => prop
                .child_by_field_name("key")
                .or_else(|| prop.child_by_field_name("name"))?,
            "shorthand_property_identifier" => prop,
            _ => return None,
        };
        let name = match key.kind() {
            "property_identifier" | "shorthand_property_identifier" | "number" => text(key, source),
            "string" => string_literal(key, source)?,
            _ => return None,
        };
        let value = prop.child_by_field_name("value").unwrap_or(prop);
        if name == "__proto__" || options.insert(name, value).is_some() {
            return None;
        }
    }
    Some(options)
}

fn configured_method(options: &BTreeMap<&str, Node<'_>>, source: &[u8]) -> Option<&'static str> {
    match options.get("method") {
        Some(&value) => method(string_literal(value, source)?),
        None => Some("GET"),
    }
}

fn is_function(node: Node<'_>) -> bool {
    matches!(
        node.kind(),
        "function_declaration"
            | "generator_function_declaration"
            | "function_expression"
            | "generator_function"
            | "arrow_function"
            | "method_definition"
    )
}

fn is_scope(node: Node<'_>) -> bool {
    is_function(node)
        || matches!(
            node.kind(),
            "statement_block"
                | "program"
                | "catch_clause"
                | "for_statement"
                | "for_in_statement"
                | "switch_body"
                | "class"
                | "class_declaration"
        )
}

fn parent_scope(mut node: Node<'_>, variable: bool) -> Option<Node<'_>> {
    while let Some(parent) = node.parent() {
        if parent.kind() == "program" || is_function(parent) || (!variable && is_scope(parent)) {
            return Some(parent);
        }
        node = parent;
    }
    None
}

fn binding_at(
    shadows: &mut BTreeMap<usize, BTreeSet<String>>,
    scope: Option<Node<'_>>,
    binding: Option<Node<'_>>,
    source: &[u8],
) {
    if let (Some(scope), Some(binding)) = (scope, binding) {
        binding_names(binding, source, shadows.entry(scope.id()).or_default());
    }
}

fn scope_bindings(
    node: Node<'_>,
    source: &[u8],
    axios_require: &BTreeSet<usize>,
    shadows: &mut BTreeMap<usize, BTreeSet<String>>,
) {
    match node.kind() {
        "variable_declarator"
            if !node
                .child_by_field_name("value")
                .is_some_and(|value| axios_require.contains(&value.start_byte())) =>
        {
            let var = node
                .parent()
                .is_some_and(|p| p.kind() == "variable_declaration");
            binding_at(
                shadows,
                parent_scope(node, var),
                node.child_by_field_name("name"),
                source,
            );
        }
        "for_in_statement" => {
            if let Some(kind) = node.child_by_field_name("kind") {
                let scope = if kind.kind() == "var" {
                    parent_scope(node, true)
                } else {
                    Some(node)
                };
                binding_at(shadows, scope, node.child_by_field_name("left"), source);
            }
        }
        "catch_clause" => binding_at(
            shadows,
            Some(node),
            node.child_by_field_name("parameter"),
            source,
        ),
        "class_declaration" | "enum_declaration" | "function_signature" => {
            binding_at(
                shadows,
                parent_scope(node, false),
                node.child_by_field_name("name"),
                source,
            );
        }
        "class" => binding_at(
            shadows,
            Some(node),
            node.child_by_field_name("name"),
            source,
        ),
        _ => {}
    }
    if is_function(node) {
        let name_scope = match node.kind() {
            "function_declaration" | "generator_function_declaration" => parent_scope(node, false),
            "function_expression" | "generator_function" => Some(node),
            _ => None,
        };
        binding_at(
            shadows,
            name_scope,
            node.child_by_field_name("name"),
            source,
        );
        if let Some(parameters) = node.child_by_field_name("parameters") {
            for parameter in children(parameters) {
                let pattern = match parameter.kind() {
                    "required_parameter" | "optional_parameter" => {
                        parameter.child_by_field_name("pattern")
                    }
                    _ => Some(parameter),
                };
                binding_at(shadows, Some(node), pattern, source);
            }
        }
        binding_at(
            shadows,
            Some(node),
            node.child_by_field_name("parameter"),
            source,
        );
    }
    for child in children(node) {
        scope_bindings(child, source, axios_require, shadows);
    }
}

fn shadowed(mut node: Node<'_>, name: &str, shadows: &BTreeMap<usize, BTreeSet<String>>) -> bool {
    while let Some(parent) = node.parent() {
        if shadows
            .get(&parent.id())
            .is_some_and(|bindings| bindings.contains(name))
        {
            return true;
        }
        node = parent;
    }
    false
}

fn request_at(
    call: Node<'_>,
    source: &[u8],
    aliases: &BTreeSet<&str>,
    shadows: &BTreeMap<usize, BTreeSet<String>>,
) -> Option<RequestSite> {
    let callee = call.child_by_field_name("function")?;
    let args = arguments(call);
    let (api, verb, url) = match callee.kind() {
        "identifier"
            if text(callee, source) == "fetch"
                && !aliases.contains("fetch")
                && !shadowed(call, "fetch", shadows) =>
        {
            let [url, rest @ ..] = args.as_slice() else {
                return None;
            };
            let verb = match rest {
                [] => "GET",
                [options] => configured_method(&read_options(*options, source)?, source)?,
                _ => return None,
            };
            ("fetch", verb, *url)
        }
        "identifier"
            if aliases.contains(text(callee, source))
                && !shadowed(call, text(callee, source), shadows) =>
        {
            let [config] = args.as_slice() else {
                return None;
            };
            let options = read_options(*config, source)?;
            if options.contains_key("baseURL") {
                return None;
            }
            (
                "axios",
                configured_method(&options, source)?,
                *options.get("url")?,
            )
        }
        "member_expression" => {
            let receiver = callee.child_by_field_name("object")?;
            let name = text(receiver, source);
            if receiver.kind() != "identifier"
                || !aliases.contains(name)
                || shadowed(call, name, shadows)
            {
                return None;
            }
            let property = field(callee, "property", source);
            if !matches!(
                property,
                "get" | "post" | "put" | "delete" | "patch" | "head" | "options"
            ) {
                return None;
            }
            let verb = method(property)?;
            let [url, rest @ ..] = args.as_slice() else {
                return None;
            };
            let config = match (verb, rest) {
                (_, []) | ("POST" | "PUT" | "PATCH", [_]) => None,
                ("POST" | "PUT" | "PATCH", [_, config]) | (_, [config]) => Some(config),
                _ => return None,
            };
            if let Some(config) = config {
                let options = read_options(*config, source)?;
                if ["baseURL", "url", "method"]
                    .iter()
                    .any(|key| options.contains_key(key))
                {
                    return None;
                }
            }
            ("axios", verb, *url)
        }
        _ => return None,
    };
    Some(RequestSite {
        api,
        method: verb,
        path: request_path(url, source)?,
        span: call.byte_range(),
    })
}

pub(crate) fn extract_requests(
    parser: &mut TypeScriptParser,
    dialect: TypeScriptDialect,
    source: &[u8],
) -> Vec<RequestSite> {
    let Ok(tree) = parser.parse(dialect, source) else {
        return Vec::new();
    };
    let facts = extract(&tree, source);
    if facts.syntax_error.is_some() {
        return Vec::new();
    }
    let aliases: BTreeSet<&str> = facts
        .imports
        .iter()
        .filter(|binding| {
            binding.module == "axios" && binding.name == "default" && !binding.type_only
        })
        .map(|binding| binding.local.as_str())
        .collect();
    let root = tree.root_node();
    let requires = facts
        .dependencies
        .iter()
        .filter(|(module, span)| module == "axios" && source[span.clone()].starts_with(b"require"))
        .map(|(_, span)| span.start)
        .collect();
    let mut shadows = BTreeMap::new();
    for binding in facts.imports.iter().filter(|binding| !binding.type_only) {
        if binding.module != "axios" || binding.name != "default" {
            shadows
                .entry(root.id())
                .or_insert_with(BTreeSet::new)
                .insert(binding.local.clone());
        }
    }
    scope_bindings(root, source, &requires, &mut shadows);
    let mut pending = vec![root];
    let mut requests = Vec::new();
    while let Some(node) = pending.pop() {
        if node.kind() == "call_expression"
            && let Some(site) = request_at(node, source, &aliases, &shadows)
        {
            requests.push(site);
        }
        pending.extend(children(node).into_iter().rev());
    }
    requests
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_static_requests_and_ignores_shadowed_or_dynamic_calls() {
        let mut parser = TypeScriptParser::new().unwrap();
        let source = br#"
            import client from 'axios';
            import other from './local';
            const Request = ({id}: {id: string}) => fetch(`/users/${id}?debug=${id}#top`);
            fetch("/users", { method: "post", body: data });
            client.patch('/users', data, { headers });
            client({ url: '/users#top', "method": 'delete' });
            other.get('/wrong');
            fetch('https://external.example/users');
            fetch('//external.example/users');
            fetch(`${url}/users`);
            fetch(`/users/id-${id}`);
            fetch('/users', { ...options });
            client.get('/users', { baseURL: other });
            client.GET('/users');
            function shadow(fetch: Function, client: any) {
                fetch('/wrong');
                client.get('/wrong');
            }
            function more() {
                if (false) { var fetch = other; }
                fetch('/wrong');
            }
            { const client = other; client('/wrong'); }
        "#;
        let sites = extract_requests(&mut parser, TypeScriptDialect::Tsx, source);
        let values: Vec<_> = sites
            .iter()
            .map(|s| (s.api, s.method, s.path.as_str()))
            .collect();
        assert_eq!(
            values,
            [
                ("fetch", "GET", "/users/{param}"),
                ("fetch", "POST", "/users"),
                ("axios", "PATCH", "/users"),
                ("axios", "DELETE", "/users"),
            ]
        );
        assert!(source[sites[0].span.clone()].starts_with(b"fetch("));

        let commonjs = b"const client = require('axios'); client.get('/users');";
        let sites = extract_requests(&mut parser, TypeScriptDialect::JavaScript, commonjs);
        assert_eq!(sites.len(), 1);
        assert_eq!(sites[0].api, "axios");
        let shadowed = b"import fetch from './client'; fetch('/users');";
        assert!(extract_requests(&mut parser, TypeScriptDialect::JavaScript, shadowed).is_empty());
    }
}
