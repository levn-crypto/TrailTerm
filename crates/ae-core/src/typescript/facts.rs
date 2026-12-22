use std::collections::{BTreeMap, BTreeSet};
use std::ops::Range;
use tree_sitter::{Node, Tree};

#[derive(Clone, Debug)]
pub(super) struct Declaration {
    pub name: String,
    pub kind: &'static str,
    pub signature: String,
    pub span: Range<usize>,
    pub calls: Vec<(String, Range<usize>)>,
    pub dynamic_callable: bool,
}

#[derive(Clone, Debug)]
pub(super) struct Import {
    pub module: String,
    pub name: String,
    pub local: String,
    pub type_only: bool,
}

#[derive(Clone, Debug)]
pub(super) enum Export {
    Local(String),
    ReExport { module: String, name: String },
}

#[derive(Clone, Debug, Default)]
pub(super) struct ModuleFacts {
    pub declarations: Vec<Declaration>,
    pub imports: Vec<Import>,
    pub exports: BTreeMap<String, Export>,
    pub dependencies: Vec<(String, Range<usize>)>,
    pub syntax_error: Option<Range<usize>>,
}

pub(super) fn children(node: Node<'_>) -> Vec<Node<'_>> {
    let mut cursor = node.walk();
    node.named_children(&mut cursor).collect()
}

fn has_token(node: Node<'_>, kind: &str) -> bool {
    (0..node.child_count()).any(|index| node.child(index).is_some_and(|child| child.kind() == kind))
}

pub(super) fn text<'a>(node: Node<'_>, source: &'a [u8]) -> &'a str {
    node.utf8_text(source).unwrap_or_default()
}

pub(super) fn field<'a>(node: Node<'_>, name: &str, source: &'a [u8]) -> &'a str {
    node.child_by_field_name(name)
        .map_or("", |child| text(child, source))
}

fn module_name(node: Node<'_>, source: &[u8]) -> Option<String> {
    string_literal(node.child_by_field_name("source")?, source)
        .filter(|name| !name.is_empty())
        .map(str::to_string)
}

pub(super) fn string_literal<'a>(node: Node<'_>, source: &'a [u8]) -> Option<&'a str> {
    if node.kind() != "string" {
        return None;
    }
    let address = text(node, source);
    let quote = address.chars().next()?;
    if !matches!(quote, '\'' | '"') {
        return None;
    }
    let path = address.strip_prefix(quote)?.strip_suffix(quote)?;
    (!path.contains('\\')).then_some(path)
}

pub(super) fn arguments(call: Node<'_>) -> Vec<Node<'_>> {
    call.child_by_field_name("arguments")
        .map_or_else(Vec::new, |args| {
            children(args)
                .into_iter()
                .filter(|node| node.kind() != "comment")
                .collect()
        })
}

fn require_binding(declarator: Node<'_>, source: &[u8], facts: &mut ModuleFacts) {
    let Some(name) = declarator.child_by_field_name("name") else {
        return;
    };
    let Some(call) = declarator
        .child_by_field_name("value")
        .filter(|node| node.kind() == "call_expression")
    else {
        return;
    };
    if field(call, "function", source) != "require" {
        return;
    }
    let args = arguments(call);
    let [module] = args.as_slice() else { return };
    let Some(module) = string_literal(*module, source).filter(|module| !module.is_empty()) else {
        return;
    };
    facts.dependencies.push((module.into(), call.byte_range()));
    match name.kind() {
        "identifier" => facts.imports.push(Import {
            module: module.into(),
            name: "default".into(),
            local: text(name, source).into(),
            type_only: false,
        }),
        "object_pattern" => {
            for binding in children(name) {
                let (member, local) = match binding.kind() {
                    "shorthand_property_identifier_pattern" => {
                        (text(binding, source), text(binding, source))
                    }
                    "pair_pattern" => {
                        let Some(local) = binding
                            .child_by_field_name("value")
                            .filter(|node| node.kind() == "identifier")
                        else {
                            continue;
                        };
                        (field(binding, "key", source), text(local, source))
                    }
                    _ => continue,
                };
                facts.imports.push(Import {
                    module: module.into(),
                    name: member.into(),
                    local: local.into(),
                    type_only: false,
                });
            }
        }
        _ => {}
    }
}

fn read_commonjs_export(statement: Node<'_>, source: &[u8], facts: &mut ModuleFacts) {
    let Some(assign) = statement
        .named_child(0)
        .filter(|node| node.kind() == "assignment_expression")
    else {
        return;
    };
    let Some(left) = assign
        .child_by_field_name("left")
        .filter(|node| node.kind() == "member_expression")
    else {
        return;
    };
    let Some(right) = assign
        .child_by_field_name("right")
        .filter(|node| node.kind() == "identifier")
    else {
        return;
    };
    let target = field(left, "object", source);
    let name = field(left, "property", source);
    let exported = match (target, name) {
        ("module", "exports") => "default",
        ("exports" | "module.exports", name) if !name.is_empty() => name,
        _ => return,
    };
    facts
        .exports
        .insert(exported.into(), Export::Local(text(right, source).into()));
}

fn read_import(node: Node<'_>, source: &[u8], facts: &mut ModuleFacts) {
    let Some(module) = module_name(node, source) else {
        return;
    };
    facts.dependencies.push((module.clone(), node.byte_range()));
    let type_only = has_token(node, "type");
    let Some(clause) = children(node)
        .into_iter()
        .find(|child| child.kind() == "import_clause")
    else {
        return;
    };
    for binding in children(clause) {
        match binding.kind() {
            "identifier" => facts.imports.push(Import {
                module: module.clone(),
                name: "default".into(),
                local: text(binding, source).into(),
                type_only,
            }),
            "namespace_import" => {
                if let Some(id) = children(binding)
                    .into_iter()
                    .find(|child| child.kind() == "identifier")
                {
                    facts.imports.push(Import {
                        module: module.clone(),
                        name: "*".into(),
                        local: text(id, source).into(),
                        type_only,
                    });
                }
            }
            "named_imports" => {
                for spec in children(binding)
                    .into_iter()
                    .filter(|n| n.kind() == "import_specifier")
                {
                    let name = field(spec, "name", source);
                    let alias = field(spec, "alias", source);
                    facts.imports.push(Import {
                        module: module.clone(),
                        name: name.into(),
                        local: if alias.is_empty() { name } else { alias }.into(),
                        type_only: type_only || has_token(spec, "type"),
                    });
                }
            }
            _ => {}
        }
    }
}

fn visit_calls(
    node: Node<'_>,
    source: &[u8],
    bindings: &mut BTreeSet<String>,
    calls: &mut Vec<(String, Range<usize>)>,
) {
    match node.kind() {
        "function_declaration"
        | "function_expression"
        | "generator_function_declaration"
        | "arrow_function"
        | "class_declaration"
        | "method_definition" => {
            let name = field(node, "name", source);
            if !name.is_empty() {
                bindings.insert(name.into());
            }
            return;
        }
        "variable_declarator" | "catch_clause" | "for_in_statement" => {
            if let Some(pattern) = node
                .child_by_field_name("name")
                .or_else(|| node.child_by_field_name("parameter"))
                .or_else(|| node.child_by_field_name("left"))
            {
                binding_names(pattern, source, bindings);
            }
        }
        "call_expression" => {
            if let Some(callee) = node
                .child_by_field_name("function")
                .filter(|callee| callee.kind() == "identifier")
            {
                calls.push((text(callee, source).to_string(), callee.byte_range()));
            }
        }
        _ => {}
    }
    for child in children(node) {
        visit_calls(child, source, bindings, calls);
    }
}

pub(super) fn binding_names(node: Node<'_>, source: &[u8], bindings: &mut BTreeSet<String>) {
    if matches!(
        node.kind(),
        "identifier" | "shorthand_property_identifier_pattern"
    ) {
        bindings.insert(text(node, source).into());
    }
    for child in children(node) {
        binding_names(child, source, bindings);
    }
}

pub(super) fn own_calls(node: Node<'_>, source: &[u8]) -> Vec<(String, Range<usize>)> {
    let Some(body) = node.child_by_field_name("body") else {
        return Vec::new();
    };
    let mut bindings = BTreeSet::new();
    for key in ["parameters", "parameter"] {
        if let Some(params) = node.child_by_field_name(key) {
            binding_names(params, source, &mut bindings);
        }
    }
    let mut calls = Vec::new();
    visit_calls(body, source, &mut bindings, &mut calls);
    calls.retain(|(callee, _)| !bindings.contains(callee));
    calls
}

fn declaration(node: Node<'_>, source: &[u8], facts: &mut ModuleFacts) {
    let kind = match node.kind() {
        "function_declaration" | "generator_function_declaration" | "function_signature" => {
            "Function"
        }
        "class_declaration" | "abstract_class_declaration" => "Class",
        "interface_declaration" => "Interface",
        "internal_module" => "Namespace",
        "lexical_declaration" | "variable_declaration" => {
            for variable in children(node)
                .into_iter()
                .filter(|child| child.kind() == "variable_declarator")
            {
                let name = variable
                    .child_by_field_name("name")
                    .filter(|name| name.kind() == "identifier");
                let Some(name) = name else { continue };
                let value = variable.child_by_field_name("value").map(unwrap_expression);
                let function = value.filter(|value| is_function(*value));
                let signature = function.map_or_else(
                    || field(variable, "type", source).into(),
                    |node| signature(node, source),
                );
                facts.declarations.push(Declaration {
                    name: text(name, source).into(),
                    kind: if function.is_some() {
                        "Function"
                    } else {
                        "Variable"
                    },
                    signature,
                    span: variable.byte_range(),
                    calls: function.map_or_else(Vec::new, |fun| own_calls(fun, source)),
                    dynamic_callable: value.is_some_and(may_return_function),
                });
            }
            return;
        }
        _ => return,
    };
    let name = field(node, "name", source);
    if name.is_empty() {
        return;
    }
    facts.declarations.push(Declaration {
        name: name.into(),
        kind,
        signature: signature(node, source),
        span: node.byte_range(),
        calls: own_calls(node, source),
        dynamic_callable: false,
    });
    if kind == "Class"
        && let Some(body) = node.child_by_field_name("body")
    {
        for method in children(body)
            .into_iter()
            .filter(|node| node.kind() == "method_definition")
        {
            let method_name = field(method, "name", source);
            if !method_name.is_empty() {
                facts.declarations.push(Declaration {
                    name: format!("{name}.{method_name}"),
                    kind: "Function",
                    signature: signature(method, source),
                    span: method.byte_range(),
                    calls: own_calls(method, source),
                    dynamic_callable: false,
                });
            }
        }
    }
}

fn unwrap_expression(mut node: Node<'_>) -> Node<'_> {
    while matches!(
        node.kind(),
        "parenthesized_expression"
            | "as_expression"
            | "satisfies_expression"
            | "non_null_expression"
    ) {
        let Some(value) = children(node)
            .into_iter()
            .find(|child| child.kind() != "comment")
        else {
            break;
        };
        node = value;
    }
    node
}

fn is_function(node: Node<'_>) -> bool {
    matches!(
        node.kind(),
        "function_declaration"
            | "function_expression"
            | "arrow_function"
            | "generator_function"
            | "generator_function_declaration"
    )
}

fn may_return_function(node: Node<'_>) -> bool {
    matches!(
        node.kind(),
        "call_expression"
            | "identifier"
            | "member_expression"
            | "subscript_expression"
            | "ternary_expression"
            | "await_expression"
    )
}

fn read_default_value(node: Node<'_>, source: &[u8], facts: &mut ModuleFacts) {
    let value = unwrap_expression(node);
    if value.kind() == "identifier" {
        facts
            .exports
            .insert("default".into(), Export::Local(text(value, source).into()));
        return;
    }
    let function = is_function(value);
    let dynamic_callable = may_return_function(value);
    if function || dynamic_callable {
        facts.declarations.push(Declaration {
            name: "default".into(),
            kind: if function { "Function" } else { "Variable" },
            signature: signature(value, source),
            span: value.byte_range(),
            calls: own_calls(value, source),
            dynamic_callable,
        });
        facts
            .exports
            .insert("default".into(), Export::Local("default".into()));
    }
}

pub(super) fn signature(node: Node<'_>, source: &[u8]) -> String {
    ["type_parameters", "parameters", "parameter", "return_type"]
        .into_iter()
        .map(|key| field(node, key, source))
        .collect::<Vec<_>>()
        .join(" ")
}

fn read_export(node: Node<'_>, source: &[u8], facts: &mut ModuleFacts) {
    let module = module_name(node, source);
    if let Some(module) = &module {
        facts.dependencies.push((module.clone(), node.byte_range()));
    }
    let default = has_token(node, "default");
    if let Some(decl) = node.child_by_field_name("declaration") {
        let start = facts.declarations.len();
        declaration(decl, source, facts);
        if default && facts.declarations.len() == start {
            read_default_value(decl, source, facts);
            return;
        }
        for decl in facts.declarations[start..]
            .iter()
            .filter(|decl| !decl.name.contains('.'))
        {
            facts.exports.insert(
                if default {
                    "default".into()
                } else {
                    decl.name.clone()
                },
                Export::Local(decl.name.clone()),
            );
        }
    } else if default && let Some(value) = node.child_by_field_name("value") {
        read_default_value(value, source, facts);
    }
    if has_token(node, "type") {
        return;
    }
    if let Some(clause) = children(node)
        .into_iter()
        .find(|child| child.kind() == "export_clause")
    {
        for spec in children(clause)
            .into_iter()
            .filter(|n| n.kind() == "export_specifier" && !has_token(*n, "type"))
        {
            let name = field(spec, "name", source);
            let alias = field(spec, "alias", source);
            let exported = if alias.is_empty() { name } else { alias };
            let origin = match &module {
                Some(module) => Export::ReExport {
                    module: module.clone(),
                    name: name.into(),
                },
                None => Export::Local(name.into()),
            };
            facts.exports.insert(exported.into(), origin);
        }
    }
}

pub(super) fn extract(tree: &Tree, source: &[u8]) -> ModuleFacts {
    let mut facts = ModuleFacts::default();
    let root = tree.root_node();
    if root.has_error() {
        let mut first = root;
        while let Some(child) = children(first)
            .into_iter()
            .find(|child| child.has_error() || child.is_missing())
        {
            first = child;
        }
        facts.syntax_error = Some(first.byte_range());
        return facts;
    }
    for node in children(root) {
        match node.kind() {
            "import_statement" => read_import(node, source, &mut facts),
            "export_statement" => read_export(node, source, &mut facts),
            _ => declaration(node, source, &mut facts),
        }
    }
    let shadows = |name: &str| {
        facts.declarations.iter().any(|decl| decl.name == name)
            || facts.imports.iter().any(|binding| binding.local == name)
    };
    let require_shadowed = shadows("require");
    let exports_shadowed = shadows("module") || shadows("exports");
    for node in children(root) {
        if !require_shadowed
            && matches!(node.kind(), "lexical_declaration" | "variable_declaration")
        {
            for declarator in children(node) {
                require_binding(declarator, source, &mut facts);
            }
        }
        if !exports_shadowed && node.kind() == "expression_statement" {
            read_commonjs_export(node, source, &mut facts);
        }
    }
    facts
}
