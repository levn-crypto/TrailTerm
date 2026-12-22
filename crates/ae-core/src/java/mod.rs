//! Native Java syntax and static workspace analysis.

mod facts;
pub mod indexer;
pub mod parser;
pub(crate) mod spring;

use crate::git_ops::history::FunctionSite;
use ae_domain::error::DomainError;

pub(crate) fn function_sites(source: &[u8]) -> Result<Vec<FunctionSite>, DomainError> {
    let tree = parser::JavaParser::new()?.parse(source)?;
    Ok(facts::extract(&tree, source).classes.into_iter().flat_map(|class| {
        class.methods.into_iter().map(move |method| FunctionSite {
            name: format!("{}.{}", class.qualified_name, method.name),
            signature: method.signature,
            span: method.span,
        })
    }).collect())
}
