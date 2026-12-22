//! Single-process reusable Tree-sitter Python AST extractor.

use std::collections::{HashMap, HashSet};

use ae_domain::error::{DomainError, ErrorCode};
use tree_sitter::{Node, Parser, Tree};

/// Static parameter count bounds for a Python function.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AritySpec {
    pub min: usize,
    pub max: Option<usize>,
}

/// Extracted class or function declaration.
#[derive(Debug, Clone)]
pub struct ParsedDecl {
    pub kind: &'static str,
    pub name: String,
    pub decl_key: String,
    pub qualified_suffix: String,
    pub scope_path: Vec<String>,
    pub owner_decl_idx: Option<usize>,
    pub canonical_signature: String,
    pub params: Vec<String>,
    pub arity: AritySpec,
    pub is_test: bool,
    pub start: usize,
    pub end: usize,
}

/// Extracted Python import statement.
#[derive(Debug, Clone)]
pub enum ParsedImport {
    Module {
        module: String,
        alias: Option<String>,
        start: usize,
        end: usize,
    },
    From {
        relative_dots: usize,
        module: Option<String>,
        members: Vec<(String, Option<String>)>,
        start: usize,
        end: usize,
    },
}

/// Classification of a call expression's callee.
#[derive(Debug, Clone)]
pub enum CalleeKind {
    Direct(String),
    Attribute { object: String, attr: String },
    Dynamic,
    OtherAttribute,
}

/// Extracted call site owned by a function declaration.
#[derive(Debug, Clone)]
pub struct ParsedCall {
    pub owner_decl_idx: usize,
    pub callee: CalleeKind,
    pub arg_count: usize,
    pub has_star_or_kw: bool,
    pub start: usize,
    pub end: usize,
}

/// Extracted non-call function reference inside a conditional expression.
#[derive(Debug, Clone)]
pub struct ParsedRef {
    pub owner_decl_idx: usize,
    pub name: String,
    pub start: usize,
    pub end: usize,
}

/// Extracted syntax error span from Tree-sitter error recovery.
#[derive(Debug, Clone)]
pub struct ParsedSyntaxError {
    pub start: usize,
    pub end: usize,
    pub message: String,
}

/// Cached per-file parse result (independent of workspace_id and cross-file bindings).
#[derive(Debug, Clone)]
pub struct ParsedFile {
    pub relative_path: String,
    pub module_name: String,
    pub is_package_init: bool,
    pub decls: Vec<ParsedDecl>,
    pub imports: Vec<ParsedImport>,
    pub calls: Vec<ParsedCall>,
    pub refs: Vec<ParsedRef>,
    pub syntax_errors: Vec<ParsedSyntaxError>,
}

/// Reusable Tree-sitter parser configured once for Python.
pub struct PythonParser {
    parser: Parser,
}

impl PythonParser {
    pub fn new() -> Result<Self, DomainError> {
        let mut parser = Parser::new();
        let language = tree_sitter_python::LANGUAGE.into();
        parser.set_language(&language).map_err(|err| {
            DomainError::new(
                ErrorCode::InternalError,
                format!("failed to initialize tree-sitter-python grammar: {err}"),
            )
        })?;
        Ok(Self { parser })
    }

    pub fn parse(
        &mut self,
        relative_path: &str,
        module_name: &str,
        bytes: &[u8],
    ) -> Result<ParsedFile, DomainError> {
        self.parse_with_tree(relative_path, module_name, bytes).map(|(parsed, _)| parsed)
    }

    pub(crate) fn parse_with_tree(
        &mut self,
        relative_path: &str,
        module_name: &str,
        bytes: &[u8],
    ) -> Result<(ParsedFile, Tree), DomainError> {
        let tree = self.parser.parse(bytes, None).ok_or_else(|| {
            DomainError::new(
                ErrorCode::InternalError,
                format!("tree-sitter failed to parse '{relative_path}'"),
            )
        })?;
        let root = tree.root_node();
        let mut ctx = ExtractCtx {
            bytes,
            is_test_file: is_test_filename(relative_path),
            scope_path: Vec::new(),
            decl_stack: Vec::new(),
            decl_ordinals: HashMap::new(),
            call_head_starts: HashSet::new(),
            cond_exprs: Vec::new(),
            decls: Vec::new(),
            imports: Vec::new(),
            calls: Vec::new(),
            refs: Vec::new(),
            syntax_errors: Vec::new(),
        };
        ctx.visit(root);
        if root.has_error() && ctx.syntax_errors.is_empty() {
            ctx.syntax_errors.push(ParsedSyntaxError {
                start: root.start_byte(),
                end: root.end_byte(),
                message: "python syntax error".to_string(),
            });
        }
        ctx.extract_conditional_refs();
        Ok((ParsedFile {
            relative_path: relative_path.to_string(),
            module_name: module_name.to_string(),
            is_package_init: relative_path == "__init__.py"
                || relative_path.ends_with("/__init__.py"),
            decls: ctx.decls,
            imports: ctx.imports,
            calls: ctx.calls,
            refs: ctx.refs,
            syntax_errors: ctx.syntax_errors,
        }, tree))
    }
}

struct ExtractCtx<'a> {
    bytes: &'a [u8],
    is_test_file: bool,
    scope_path: Vec<String>,
    decl_stack: Vec<usize>,
    decl_ordinals: HashMap<(String, String), usize>,
    call_head_starts: HashSet<usize>,
    cond_exprs: Vec<(usize, Node<'a>)>,
    decls: Vec<ParsedDecl>,
    imports: Vec<ParsedImport>,
    calls: Vec<ParsedCall>,
    refs: Vec<ParsedRef>,
    syntax_errors: Vec<ParsedSyntaxError>,
}

impl<'a> ExtractCtx<'a> {
    fn slice(&self, node: Node<'a>) -> &'a str {
        std::str::from_utf8(&self.bytes[node.start_byte()..node.end_byte()]).unwrap_or("")
    }

    fn enclosing_function(&self) -> Option<usize> {
        self.decl_stack
            .iter()
            .rev()
            .copied()
            .find(|&idx| self.decls[idx].kind == "Function")
    }

    fn visit(&mut self, node: Node<'a>) {
        if node.is_error() || node.is_missing() {
            self.syntax_errors.push(ParsedSyntaxError {
                start: node.start_byte(),
                end: node.end_byte(),
                message: if node.is_missing() {
                    format!("missing syntax token '{}'", node.kind())
                } else {
                    "syntax error".to_string()
                },
            });
            return;
        }
        match node.kind() {
            "function_definition" => self.visit_function(node),
            "class_definition" => self.visit_class(node),
            "import_statement" => self.visit_import(node),
            "import_from_statement" => self.visit_import_from(node),
            "call" => self.visit_call(node),
            "conditional_expression" => {
                if let Some(owner) = self.enclosing_function() {
                    self.cond_exprs.push((owner, node));
                }
                self.visit_children(node);
            }
            _ => self.visit_children(node),
        }
    }

    fn visit_children(&mut self, node: Node<'a>) {
        let mut cursor = node.walk();
        for child in node.children(&mut cursor) {
            self.visit(child);
        }
    }

    fn alloc_decl_key(&mut self, kind: &str, base: &str) -> String {
        let entry = self
            .decl_ordinals
            .entry((kind.to_string(), base.to_string()))
            .or_insert(0);
        *entry += 1;
        if *entry == 1 {
            base.to_string()
        } else {
            format!("{base}#{}", *entry)
        }
    }

    fn visit_function(&mut self, node: Node<'a>) {
        if node.has_error() {
            self.visit_children(node);
            return;
        }
        let Some(name_node) = node.child_by_field_name("name") else {
            self.visit_children(node);
            return;
        };
        let name = self.slice(name_node).to_string();
        let params_node = node.child_by_field_name("parameters");
        let ret_node = node.child_by_field_name("return_type");
        let (canonical_signature, params, arity) =
            build_function_signature(self.bytes, &name, params_node, ret_node);

        let qualified_suffix = if self.scope_path.is_empty() {
            name.clone()
        } else {
            format!("{}.{name}", self.scope_path.join("."))
        };
        let decl_key = self.alloc_decl_key("Function", &qualified_suffix);
        let is_test = self.is_test_file && self.scope_path.is_empty() && name.starts_with("test_");
        let owner_decl_idx = self.decl_stack.last().copied();
        let idx = self.decls.len();
        self.decls.push(ParsedDecl {
            kind: "Function",
            name: name.clone(),
            decl_key,
            qualified_suffix,
            scope_path: self.scope_path.clone(),
            owner_decl_idx,
            canonical_signature,
            params,
            arity,
            is_test,
            start: node.start_byte(),
            end: node.end_byte(),
        });

        self.scope_path.push(name);
        self.decl_stack.push(idx);
        if let Some(body) = node.child_by_field_name("body") {
            self.visit(body);
        }
        self.decl_stack.pop();
        self.scope_path.pop();
    }

    fn visit_class(&mut self, node: Node<'a>) {
        if node.has_error() {
            self.visit_children(node);
            return;
        }
        let Some(name_node) = node.child_by_field_name("name") else {
            self.visit_children(node);
            return;
        };
        let name = self.slice(name_node).to_string();
        let bases = node
            .child_by_field_name("superclasses")
            .map(|n| compact_ws(self.slice(n)))
            .unwrap_or_default();
        let canonical_signature = if bases.is_empty() {
            format!("class {name}:")
        } else {
            format!("class {name}{bases}:")
        };
        let qualified_suffix = if self.scope_path.is_empty() {
            name.clone()
        } else {
            format!("{}.{name}", self.scope_path.join("."))
        };
        let decl_key = self.alloc_decl_key("Class", &qualified_suffix);
        let owner_decl_idx = self.decl_stack.last().copied();
        let idx = self.decls.len();
        self.decls.push(ParsedDecl {
            kind: "Class",
            name: name.clone(),
            decl_key,
            qualified_suffix,
            scope_path: self.scope_path.clone(),
            owner_decl_idx,
            canonical_signature,
            params: Vec::new(),
            arity: AritySpec { min: 0, max: None },
            is_test: false,
            start: node.start_byte(),
            end: node.end_byte(),
        });

        self.scope_path.push(name);
        self.decl_stack.push(idx);
        if let Some(body) = node.child_by_field_name("body") {
            self.visit(body);
        }
        self.decl_stack.pop();
        self.scope_path.pop();
    }

    fn visit_import(&mut self, node: Node<'a>) {
        if node.has_error() {
            self.visit_children(node);
            return;
        }
        let mut cursor = node.walk();
        for child in node.children_by_field_name("name", &mut cursor) {
            match child.kind() {
                "dotted_name" => {
                    self.imports.push(ParsedImport::Module {
                        module: self.slice(child).to_string(),
                        alias: None,
                        start: node.start_byte(),
                        end: node.end_byte(),
                    });
                }
                "aliased_import" => {
                    if let Some(name_node) = child.child_by_field_name("name") {
                        let alias = child
                            .child_by_field_name("alias")
                            .map(|a| self.slice(a).to_string());
                        self.imports.push(ParsedImport::Module {
                            module: self.slice(name_node).to_string(),
                            alias,
                            start: node.start_byte(),
                            end: node.end_byte(),
                        });
                    }
                }
                _ => {}
            }
        }
    }

    fn visit_import_from(&mut self, node: Node<'a>) {
        if node.has_error() {
            self.visit_children(node);
            return;
        }
        let mut relative_dots = 0usize;
        let mut module: Option<String> = None;
        if let Some(mod_node) = node.child_by_field_name("module_name") {
            match mod_node.kind() {
                "dotted_name" => {
                    module = Some(self.slice(mod_node).to_string());
                }
                "relative_import" => {
                    let mut c = mod_node.walk();
                    for part in mod_node.children(&mut c) {
                        match part.kind() {
                            "import_prefix" => {
                                relative_dots =
                                    self.slice(part).bytes().filter(|&b| b == b'.').count();
                            }
                            "dotted_name" => {
                                module = Some(self.slice(part).to_string());
                            }
                            _ => {}
                        }
                    }
                }
                _ => {}
            }
        }

        let mut members = Vec::new();
        let mut cursor = node.walk();
        for child in node.children_by_field_name("name", &mut cursor) {
            match child.kind() {
                "dotted_name" | "identifier" => {
                    members.push((self.slice(child).to_string(), None));
                }
                "aliased_import" => {
                    if let Some(orig) = child.child_by_field_name("name") {
                        let alias = child
                            .child_by_field_name("alias")
                            .map(|a| self.slice(a).to_string());
                        members.push((self.slice(orig).to_string(), alias));
                    }
                }
                _ => {}
            }
        }
        self.imports.push(ParsedImport::From {
            relative_dots,
            module,
            members,
            start: node.start_byte(),
            end: node.end_byte(),
        });
    }

    fn visit_call(&mut self, node: Node<'a>) {
        if let Some(owner_decl_idx) = self.enclosing_function()
            && let Some(func_node) = node.child_by_field_name("function")
        {
            let callee = match func_node.kind() {
                "identifier" => {
                    self.call_head_starts.insert(func_node.start_byte());
                    CalleeKind::Direct(self.slice(func_node).to_string())
                }
                "call" | "subscript" => CalleeKind::Dynamic,
                "attribute" => parse_attribute_callee(self.bytes, func_node),
                _ => CalleeKind::Dynamic,
            };
            let (arg_count, has_star_or_kw) =
                count_call_args(node.child_by_field_name("arguments"));
            self.calls.push(ParsedCall {
                owner_decl_idx,
                callee,
                arg_count,
                has_star_or_kw,
                start: node.start_byte(),
                end: node.end_byte(),
            });
        }
        self.visit_children(node);
    }

    fn extract_conditional_refs(&mut self) {
        let conds = std::mem::take(&mut self.cond_exprs);
        for (owner_decl_idx, expr) in conds {
            self.collect_identifiers(owner_decl_idx, expr);
        }
    }

    fn collect_identifiers(&mut self, owner_decl_idx: usize, node: Node<'a>) {
        if node.kind() == "identifier" {
            if !self.call_head_starts.contains(&node.start_byte()) {
                let is_attr_field = node
                    .parent()
                    .is_some_and(|p| p.kind() == "attribute" && p.child_by_field_name("attribute") == Some(node));
                if !is_attr_field {
                    self.refs.push(ParsedRef {
                        owner_decl_idx,
                        name: self.slice(node).to_string(),
                        start: node.start_byte(),
                        end: node.end_byte(),
                    });
                }
            }
            return;
        }
        let mut cursor = node.walk();
        for child in node.children(&mut cursor) {
            self.collect_identifiers(owner_decl_idx, child);
        }
    }
}

fn build_function_signature(
    bytes: &[u8],
    name: &str,
    params_node: Option<Node<'_>>,
    ret_node: Option<Node<'_>>,
) -> (String, Vec<String>, AritySpec) {
    let params_raw = params_node
        .and_then(|n| std::str::from_utf8(&bytes[n.start_byte()..n.end_byte()]).ok())
        .unwrap_or("()");
    let mut sig = format!("def {name}{}", compact_ws(params_raw));
    if let Some(ret) = ret_node
        && let Ok(ret_text) = std::str::from_utf8(&bytes[ret.start_byte()..ret.end_byte()])
    {
        sig.push_str("->");
        sig.push_str(&compact_ws(ret_text));
    }
    sig.push(':');

    let mut params = Vec::new();
    let mut min_args = 0usize;
    let mut max_args = Some(0usize);
    if let Some(pnode) = params_node {
        let mut cursor = pnode.walk();
        for child in pnode.named_children(&mut cursor) {
            match child.kind() {
                "identifier" => {
                    if let Ok(s) = std::str::from_utf8(&bytes[child.start_byte()..child.end_byte()]) {
                        params.push(s.to_string());
                    }
                    min_args += 1;
                    if let Some(m) = max_args.as_mut() {
                        *m += 1;
                    }
                }
                "typed_parameter" => {
                    if let Some(id) = first_identifier_text(bytes, child) {
                        params.push(id);
                    }
                    min_args += 1;
                    if let Some(m) = max_args.as_mut() {
                        *m += 1;
                    }
                }
                "default_parameter" | "typed_default_parameter" => {
                    if let Some(n) = child.child_by_field_name("name")
                        && let Ok(s) = std::str::from_utf8(&bytes[n.start_byte()..n.end_byte()])
                    {
                        params.push(s.to_string());
                    }
                    if let Some(m) = max_args.as_mut() {
                        *m += 1;
                    }
                }
                "list_splat_pattern" | "dictionary_splat_pattern" => {
                    if let Some(id) = first_identifier_text(bytes, child) {
                        params.push(id);
                    }
                    max_args = None;
                }
                _ => {}
            }
        }
    }
    (sig, params, AritySpec { min: min_args, max: max_args })
}

fn first_identifier_text(bytes: &[u8], node: Node<'_>) -> Option<String> {
    if node.kind() == "identifier" {
        return std::str::from_utf8(&bytes[node.start_byte()..node.end_byte()])
            .ok()
            .map(ToString::to_string);
    }
    let mut cursor = node.walk();
    for child in node.named_children(&mut cursor) {
        if let Some(found) = first_identifier_text(bytes, child) {
            return Some(found);
        }
    }
    None
}

fn parse_attribute_callee(bytes: &[u8], node: Node<'_>) -> CalleeKind {
    let Some(obj) = node.child_by_field_name("object") else {
        return CalleeKind::OtherAttribute;
    };
    let Some(attr) = node.child_by_field_name("attribute") else {
        return CalleeKind::OtherAttribute;
    };
    let Ok(attr_text) = std::str::from_utf8(&bytes[attr.start_byte()..attr.end_byte()]) else {
        return CalleeKind::OtherAttribute;
    };
    if is_dotted_ident_chain(obj)
        && let Ok(obj_text) = std::str::from_utf8(&bytes[obj.start_byte()..obj.end_byte()])
    {
        return CalleeKind::Attribute {
            object: obj_text.to_string(),
            attr: attr_text.to_string(),
        };
    }
    CalleeKind::OtherAttribute
}

fn is_dotted_ident_chain(node: Node<'_>) -> bool {
    match node.kind() {
        "identifier" => true,
        "attribute" => node
            .child_by_field_name("object")
            .is_some_and(is_dotted_ident_chain),
        _ => false,
    }
}

fn count_call_args(args_node: Option<Node<'_>>) -> (usize, bool) {
    let Some(node) = args_node else {
        return (0, false);
    };
    let mut count = 0usize;
    let mut has_star_or_kw = false;
    let mut cursor = node.walk();
    for child in node.named_children(&mut cursor) {
        match child.kind() {
            "comment" => {}
            "list_splat" | "dictionary_splat" | "keyword_argument" => {
                has_star_or_kw = true;
                count += 1;
            }
            _ => count += 1,
        }
    }
    (count, has_star_or_kw)
}

fn compact_ws(raw: &str) -> String {
    raw.chars().filter(|c| !c.is_ascii_whitespace()).collect()
}

fn is_test_filename(relative_path: &str) -> bool {
    let filename = relative_path.rsplit('/').next().unwrap_or(relative_path);
    filename.starts_with("test_") && filename.ends_with(".py")
}
