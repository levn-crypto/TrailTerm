use ae_domain::error::{DomainError, ErrorCode};
use tree_sitter::{Parser, Tree};

pub struct JavaParser(Parser);

impl JavaParser {
    pub fn new() -> Result<Self, DomainError> {
        let mut parser = Parser::new();
        parser
            .set_language(&tree_sitter_java::LANGUAGE.into())
            .map_err(|err| {
                DomainError::new(
                    ErrorCode::InternalError,
                    format!("Java grammar initialization failed: {err}"),
                )
            })?;
        Ok(Self(parser))
    }

    pub fn parse(&mut self, source: &[u8]) -> Result<Tree, DomainError> {
        self.0.parse(source, None).ok_or_else(|| {
            DomainError::new(
                ErrorCode::InternalError,
                "Tree-sitter returned no Java syntax tree",
            )
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn locked_java_grammar_parses_records_and_preserves_utf8_ranges() {
        let mut parser = JavaParser::new().unwrap();
        let source = "package example;\n// 中文\npublic record Person(long id) {}";
        let tree = parser.parse(source.as_bytes()).unwrap();
        let root = tree.root_node();
        assert!(!root.has_error(), "{}", root.to_sexp());
        let record = root.named_child(root.named_child_count() - 1).unwrap();
        assert_eq!(record.kind(), "record_declaration");
        assert_eq!(
            &source[record.byte_range()],
            "public record Person(long id) {}"
        );
        assert!(
            parser
                .parse(b"class Broken { void oops( }")
                .unwrap()
                .root_node()
                .has_error()
        );
    }
}
