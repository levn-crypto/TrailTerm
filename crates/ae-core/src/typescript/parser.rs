//! Pinned TypeScript and TSX grammars over the same Tree-sitter runtime as Python.

use ae_domain::error::{DomainError, ErrorCode};
use std::path::Path;
use tree_sitter::{Language, Parser, Tree};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TypeScriptDialect {
    TypeScript,
    Tsx,
    JavaScript,
    Jsx,
}

impl TypeScriptDialect {
    pub fn detect(path: &str) -> Option<Self> {
        match Path::new(path).extension()?.to_str()? {
            "ts" | "mts" | "cts" => Some(Self::TypeScript),
            "tsx" => Some(Self::Tsx),
            "js" | "mjs" | "cjs" => Some(Self::JavaScript),
            "jsx" => Some(Self::Jsx),
            _ => None,
        }
    }

    pub fn language_id(self) -> &'static str {
        match self {
            Self::TypeScript | Self::Tsx => "typescript",
            Self::JavaScript | Self::Jsx => "javascript",
        }
    }
}

pub struct TypeScriptParser {
    ts: Parser,
    tsx: Parser,
}

impl TypeScriptParser {
    pub fn new() -> Result<Self, DomainError> {
        fn configure(language: Language) -> Result<Parser, DomainError> {
            let mut parser = Parser::new();
            parser.set_language(&language).map_err(|err| {
                DomainError::new(
                    ErrorCode::InternalError,
                    format!("TypeScript grammar initialization failed: {err}"),
                )
            })?;
            Ok(parser)
        }

        Ok(Self {
            ts: configure(tree_sitter_typescript::LANGUAGE_TYPESCRIPT.into())?,
            tsx: configure(tree_sitter_typescript::LANGUAGE_TSX.into())?,
        })
    }

    pub fn parse(
        &mut self,
        dialect: TypeScriptDialect,
        source: &[u8],
    ) -> Result<Tree, DomainError> {
        let parser = match dialect {
            TypeScriptDialect::TypeScript | TypeScriptDialect::JavaScript => &mut self.ts,
            TypeScriptDialect::Tsx | TypeScriptDialect::Jsx => &mut self.tsx,
        };
        parser.parse(source, None).ok_or_else(|| {
            DomainError::new(
                ErrorCode::InternalError,
                "Tree-sitter returned no TypeScript syntax tree",
            )
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn verifies_both_locked_grammars_and_preserves_utf8_byte_ranges() {
        let mut parser = TypeScriptParser::new().unwrap();
        let cases: [(&str, &[u8], &str); 2] = [
            (
                "service.ts",
                "// 中文\nexport function twice(value: number): number { return value * 2; }"
                    .as_bytes(),
                "export_statement",
            ),
            (
                "Panel.tsx",
                b"export const Panel = () => <section>Ready</section>;",
                "export_statement",
            ),
        ];
        for (path, source, kind) in cases {
            let dialect = TypeScriptDialect::detect(path).unwrap();
            let tree = parser.parse(dialect, source).unwrap();
            let root = tree.root_node();
            assert!(!root.has_error(), "{path}: {}", root.to_sexp());
            let node = root.named_child(root.named_child_count() - 1).unwrap();
            assert_eq!(node.kind(), kind);
            assert!(source[node.byte_range()].starts_with(b"export"));
        }
        let jsx_as_ts = parser
            .parse(TypeScriptDialect::TypeScript, cases[1].1)
            .unwrap();
        assert!(jsx_as_ts.root_node().has_error());
        assert_eq!(
            TypeScriptDialect::detect("endpoint.js"),
            Some(TypeScriptDialect::JavaScript)
        );
    }
}
