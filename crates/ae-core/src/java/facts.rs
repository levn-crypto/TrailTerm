use std::collections::{BTreeMap, BTreeSet};
use std::ops::Range;
use tree_sitter::{Node, Tree};

#[derive(Clone, Debug)]
pub(super) struct Import {
    pub name: String,
    pub is_static: bool,
    pub wildcard: bool,
    pub span: Range<usize>,
}

#[derive(Clone, Debug)]
pub(super) enum AnnotationValue {
    String(String),
    Name(String),
    Array(Vec<Self>),
    Unknown,
}

#[derive(Clone, Debug)]
pub(super) struct Annotation {
    pub name: String,
    pub args: BTreeMap<String, AnnotationValue>,
}

#[derive(Clone, Debug)]
pub(super) enum Receiver {
    Own,
    Instance(String),
    Type(String),
    Unknown,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Access {
    Public,
    Package,
    Private,
}

#[derive(Clone, Debug)]
pub(super) struct Call {
    pub name: String,
    pub receiver: Receiver,
    pub arity: usize,
    pub span: Range<usize>,
}

#[derive(Clone, Debug)]
pub(super) struct Method {
    pub name: String,
    pub signature: String,
    pub span: Range<usize>,
    pub arity: usize,
    pub varargs: bool,
    pub is_static: bool,
    pub access: Access,
    pub constructor: bool,
    pub has_body: bool,
    pub annotations: Vec<Annotation>,
    pub calls: Vec<Call>,
}

#[derive(Clone, Debug)]
pub(super) struct Class {
    pub name: String,
    pub qualified_name: String,
    pub kind: &'static str,
    pub access: Access,
    pub span: Range<usize>,
    pub annotations: Vec<Annotation>,
    pub methods: Vec<Method>,
}

#[derive(Clone, Debug, Default)]
pub(super) struct JavaFacts {
    pub package: String,
    pub imports: Vec<Import>,
    pub classes: Vec<Class>,
    pub syntax_error: Option<Range<usize>>,
}

impl JavaFacts {
    pub fn annotation_matches(&self, annotation: &Annotation, expected: &str) -> bool {
        if annotation.name == expected {
            return true;
        }
        let Some((package, name)) = expected.rsplit_once('.') else {
            return false;
        };
        if annotation.name != name {
            return false;
        }
        let mut explicit = self.imports.iter().filter(|import| {
            !import.is_static && !import.wildcard && import.name.rsplit('.').next() == Some(name)
        });
        if let Some(import) = explicit.next() {
            return import.name == expected && explicit.next().is_none();
        }
        if self.classes.iter().any(|class| class.name == name) {
            return self.package == package;
        }
        self.package == package
            || self
                .imports
                .iter()
                .any(|import| !import.is_static && import.wildcard && import.name == package)
    }
}

fn children(node: Node<'_>) -> Vec<Node<'_>> {
    let mut cursor = node.walk();
    node.named_children(&mut cursor)
        .filter(|child| !matches!(child.kind(), "line_comment" | "block_comment"))
        .collect()
}

fn text<'a>(node: Node<'_>, source: &'a [u8]) -> &'a str {
    node.utf8_text(source).unwrap_or_default()
}

fn field<'a>(node: Node<'_>, name: &str, source: &'a [u8]) -> &'a str {
    node.child_by_field_name(name)
        .map_or("", |child| text(child, source))
}

fn has_token(node: Node<'_>, kind: &str) -> bool {
    (0..node.child_count()).any(|index| node.child(index).is_some_and(|child| child.kind() == kind))
}

fn modifiers(node: Node<'_>) -> Option<Node<'_>> {
    children(node)
        .into_iter()
        .find(|child| child.kind() == "modifiers")
}

fn access(node: Node<'_>) -> Access {
    let mods = modifiers(node);
    if mods.is_some_and(|m| has_token(m, "public")) {
        Access::Public
    } else if mods.is_some_and(|m| has_token(m, "private")) {
        Access::Private
    } else {
        Access::Package
    }
}

fn annotations(node: Node<'_>, source: &[u8]) -> Vec<Annotation> {
    let top_level = children(node);
    modifiers(node)
        .into_iter()
        .flat_map(children)
        .chain(top_level)
        .filter(|child| matches!(child.kind(), "annotation" | "marker_annotation"))
        .map(|child| {
            let mut args = BTreeMap::new();
            for argument in child
                .child_by_field_name("arguments")
                .into_iter()
                .flat_map(children)
            {
                if argument.kind() == "element_value_pair" {
                    if let Some(value) = argument.child_by_field_name("value") {
                        args.insert(
                            field(argument, "key", source).to_string(),
                            annotation_value(value, source),
                        );
                    }
                } else {
                    args.insert("value".into(), annotation_value(argument, source));
                }
            }
            Annotation {
                name: compact(field(child, "name", source)),
                args,
            }
        })
        .collect()
}

fn annotation_value(node: Node<'_>, source: &[u8]) -> AnnotationValue {
    match node.kind() {
        "string_literal" => serde_json::from_str::<String>(text(node, source))
            .map_or(AnnotationValue::Unknown, AnnotationValue::String),
        "identifier" | "field_access" | "scoped_identifier" => {
            AnnotationValue::Name(compact(text(node, source)))
        }
        "element_value_array_initializer" | "array_initializer" => AnnotationValue::Array(
            children(node)
                .into_iter()
                .map(|child| annotation_value(child, source))
                .collect(),
        ),
        _ => AnnotationValue::Unknown,
    }
}

fn compact(text: &str) -> String {
    text.split_whitespace().collect()
}

fn join_label(scope: &str, name: &str) -> String {
    if scope.is_empty() {
        name.to_string()
    } else {
        format!("{scope}.{name}")
    }
}

fn declaration_kind(node: Node<'_>) -> Option<&'static str> {
    match node.kind() {
        "class_declaration" => Some("class"),
        "interface_declaration" => Some("interface"),
        "enum_declaration" => Some("enum"),
        "record_declaration" => Some("record"),
        "annotation_type_declaration" => Some("annotation"),
        _ => None,
    }
}

fn member_nodes(body: Node<'_>) -> Vec<Node<'_>> {
    children(body)
        .into_iter()
        .flat_map(|child| {
            if child.kind() == "enum_body_declarations" {
                children(child)
            } else {
                vec![child]
            }
        })
        .collect()
}

fn parameter(node: Node<'_>, source: &[u8]) -> Option<(String, String, bool)> {
    match node.kind() {
        "formal_parameter" => Some((
            field(node, "name", source).into(),
            compact(&format!(
                "{}{}",
                field(node, "type", source),
                field(node, "dimensions", source)
            )),
            false,
        )),
        "spread_parameter" => {
            let pieces = children(node);
            let variable = pieces
                .iter()
                .find(|child| child.kind() == "variable_declarator")?;
            let ty = pieces.iter().find(|child| {
                !matches!(
                    child.kind(),
                    "variable_declarator" | "modifiers" | "annotation" | "marker_annotation"
                )
            })?;
            Some((
                field(*variable, "name", source).into(),
                format!("{}...", compact(text(*ty, source))),
                true,
            ))
        }
        _ => None,
    }
}

fn field_types(members: &[Node<'_>], source: &[u8]) -> BTreeMap<String, String> {
    let mut fields = BTreeMap::new();
    for member in members
        .iter()
        .filter(|member| matches!(member.kind(), "field_declaration" | "constant_declaration"))
    {
        let ty = field(*member, "type", source);
        for decl in children(*member)
            .into_iter()
            .filter(|node| node.kind() == "variable_declarator")
        {
            let value = compact(&format!("{ty}{}", field(decl, "dimensions", source)));
            fields.insert(field(decl, "name", source).to_string(), value);
        }
    }
    fields
}

fn read_class(node: Node<'_>, source: &[u8], scope: &str, classes: &mut Vec<Class>) {
    let Some(kind) = declaration_kind(node) else {
        return;
    };
    let name = field(node, "name", source);
    let qualified_name = join_label(scope, name);
    let Some(body) = node.child_by_field_name("body") else {
        return;
    };
    let members = member_nodes(body);
    let fields = field_types(&members, source);
    let record_parameters = node.child_by_field_name("parameters");
    let methods = members
        .iter()
        .filter_map(|method| read_method(*method, source, &fields, record_parameters))
        .collect();
    classes.push(Class {
        name: name.to_string(),
        qualified_name: qualified_name.clone(),
        kind,
        access: access(node),
        span: node.byte_range(),
        annotations: annotations(node, source),
        methods,
    });
    for child in members {
        read_class(child, source, &qualified_name, classes);
    }
}

fn read_method(
    node: Node<'_>,
    source: &[u8],
    fields: &BTreeMap<String, String>,
    record_parameters: Option<Node<'_>>,
) -> Option<Method> {
    let constructor = matches!(
        node.kind(),
        "constructor_declaration" | "compact_constructor_declaration"
    );
    if !constructor && node.kind() != "method_declaration" {
        return None;
    }
    let name = field(node, "name", source);
    if name.is_empty() {
        return None;
    }
    let params_node = if node.kind() == "compact_constructor_declaration" {
        record_parameters
    } else {
        node.child_by_field_name("parameters")
    };
    let params: Vec<_> = params_node
        .into_iter()
        .flat_map(children)
        .filter_map(|node| parameter(node, source))
        .collect();
    let args = params
        .iter()
        .map(|(_, ty, _)| ty.as_str())
        .collect::<Vec<_>>()
        .join(",");
    let signature = format!(
        "{}({args}):{}{}",
        compact(field(node, "type_parameters", source)),
        compact(field(node, "type", source)),
        compact(field(node, "dimensions", source))
    );
    let bindings = params
        .iter()
        .map(|(name, ty, _)| (name.as_str(), ty.as_str()))
        .collect();
    let body = node.child_by_field_name("body");
    let calls = body.map_or_else(Vec::new, |body| {
        method_calls(body, source, fields, &bindings)
    });
    Some(Method {
        name: name.into(),
        signature,
        span: node.byte_range(),
        arity: params.len(),
        varargs: params.last().is_some_and(|(_, _, varargs)| *varargs),
        is_static: modifiers(node).is_some_and(|m| has_token(m, "static")),
        access: access(node),
        constructor,
        has_body: body.is_some(),
        annotations: annotations(node, source),
        calls,
    })
}

fn method_calls(
    body: Node<'_>,
    source: &[u8],
    fields: &BTreeMap<String, String>,
    params: &BTreeMap<&str, &str>,
) -> Vec<Call> {
    let mut locals = BTreeSet::new();
    let mut invocations = Vec::new();
    let mut pending = vec![body];
    while let Some(node) = pending.pop() {
        match node.kind() {
            "class_body" | "lambda_expression" | "class_declaration" => continue,
            "local_variable_declaration" => {
                for decl in children(node)
                    .into_iter()
                    .filter(|child| child.kind() == "variable_declarator")
                {
                    locals.insert(field(decl, "name", source));
                }
            }
            "enhanced_for_statement" | "catch_formal_parameter" | "type_pattern" => {
                locals.insert(field(node, "name", source));
            }
            "method_invocation" => invocations.push(node),
            _ => {}
        }
        pending.extend(children(node).into_iter().rev());
    }
    invocations
        .into_iter()
        .filter_map(|node| {
            let name = node.child_by_field_name("name")?;
            let arguments = node.child_by_field_name("arguments")?;
            let receiver = call_receiver(node, source, fields, params, &locals);
            Some(Call {
                name: text(name, source).into(),
                receiver,
                arity: children(arguments).len(),
                span: name.byte_range(),
            })
        })
        .collect()
}

fn call_receiver(
    node: Node<'_>,
    source: &[u8],
    fields: &BTreeMap<String, String>,
    params: &BTreeMap<&str, &str>,
    locals: &BTreeSet<&str>,
) -> Receiver {
    let Some(object) = node.child_by_field_name("object") else {
        return if has_token(node, "super") {
            Receiver::Unknown
        } else {
            Receiver::Own
        };
    };
    match object.kind() {
        "this" => Receiver::Own,
        "identifier" => {
            let name = text(object, source);
            if locals.contains(name) {
                return Receiver::Unknown;
            }
            if let Some(ty) = params
                .get(name)
                .copied()
                .or_else(|| fields.get(name).map(String::as_str))
            {
                Receiver::Instance(ty.into())
            } else {
                Receiver::Type(name.into())
            }
        }
        "field_access" if field(object, "object", source) == "this" => fields
            .get(field(object, "field", source))
            .map_or(Receiver::Unknown, |ty| Receiver::Instance(ty.clone())),
        "scoped_identifier" | "field_access" => {
            let path = compact(text(object, source));
            let first = path.split('.').next().unwrap_or_default();
            if locals.contains(first)
                || params.contains_key(first)
                || fields.contains_key(first)
                || matches!(first, "this" | "super")
            {
                Receiver::Unknown
            } else {
                Receiver::Type(path)
            }
        }
        _ => Receiver::Unknown,
    }
}

pub(super) fn extract(tree: &Tree, source: &[u8]) -> JavaFacts {
    let mut facts = JavaFacts::default();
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
    let top = children(root);
    for node in &top {
        match node.kind() {
            "package_declaration" => {
                if let Some(name) = children(*node)
                    .into_iter()
                    .find(|child| matches!(child.kind(), "identifier" | "scoped_identifier"))
                {
                    facts.package = compact(text(name, source));
                }
            }
            "import_declaration" => {
                let parts = children(*node);
                if let Some(name) = parts
                    .iter()
                    .find(|child| matches!(child.kind(), "identifier" | "scoped_identifier"))
                {
                    facts.imports.push(Import {
                        name: compact(text(*name, source)),
                        is_static: has_token(*node, "static"),
                        wildcard: parts.iter().any(|child| child.kind() == "asterisk"),
                        span: node.byte_range(),
                    });
                }
            }
            _ => {}
        }
    }
    for node in top {
        read_class(node, source, &facts.package, &mut facts.classes);
    }
    facts
}
