//! The compiled queries, one per language, cached for the life of the process.
//!
//! A query is a data file compiled against a grammar, and compiling one is not
//! free, so each is compiled once and kept. It is compiled lazily rather than
//! at first use of the crate, because a binary that extracts Rust should not pay
//! for the GLSL query.
//!
//! A query that does not compile is a refusal, not an empty outline. The two
//! are very different failures: an empty outline over a real file looks like a
//! file with no symbols, and a query that has drifted from its grammar would
//! then hide behind every test that counts symbols. [`get`] returns the reason
//! instead.

use std::sync::OnceLock;

use tree_sitter::Query;

use crate::replen_extract::error::ExtractError;
use crate::replen_extract::language::Language;

/// One slot per language, in [`Language::index`] order.
static QUERIES: [OnceLock<Result<Query, String>>; 8] = [const { OnceLock::new() }; 8];

/// The compiled query for `language`.
pub fn get(language: Language) -> Result<&'static Query, ExtractError> {
    let compiled = QUERIES[language.index()].get_or_init(|| {
        Query::new(&language.tree_sitter(), language.query_source())
            .map_err(|error| error.to_string())
    });
    match compiled {
        Ok(query) => Ok(query),
        Err(detail) => Err(ExtractError::Query {
            language: language.name(),
            detail: detail.clone(),
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_query_compiles_against_its_grammar() -> Result<(), ExtractError> {
        for language in Language::ALL {
            let query = get(*language)?;
            assert!(
                query.capture_names().len() > 1,
                "{} has a query with no captures",
                language.name()
            );
        }
        Ok(())
    }

    #[test]
    fn the_second_call_returns_the_same_query() -> Result<(), ExtractError> {
        let first = get(Language::Rust)?;
        let second = get(Language::Rust)?;
        assert!(core::ptr::eq(first, second));
        Ok(())
    }
}
