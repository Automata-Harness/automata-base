//! The typed refusals the extractor produces.
//!
//! There are only four ways an extraction can fail, and none of them is a
//! syntax error in the file being read: a file with a syntax error still
//! produces a tree, with `ERROR` nodes in it, and the outline that comes out is
//! partial rather than absent. These variants cover the cases where there is no
//! tree at all, or where this build cannot produce one.
//!
//! `Display` and `Error` are written out rather than derived, for the same
//! reason `automata-graph` writes them out: `thiserror` is not a dependency of this
//! crate.

use core::fmt;

use automata_graph::GraphError;

/// Why an extraction was refused.
#[derive(Debug)]
pub enum ExtractError {
    /// The path's extension names no language this build extracts.
    Unsupported {
        /// The path that was offered.
        path: String,
    },
    /// The grammar could not be loaded into a parser.
    ///
    /// This is a build defect - a grammar crate compiled against an
    /// incompatible tree-sitter - rather than a property of the file.
    Language {
        /// The language, as [`crate::Language::name`] spells it.
        language: &'static str,
        /// What tree-sitter said.
        detail: String,
    },
    /// A query file does not compile against its grammar.
    ///
    /// A query is a data file compiled at first use; one that has drifted from
    /// its grammar fails here rather than silently matching nothing.
    Query {
        /// The language whose query was refused.
        language: &'static str,
        /// What tree-sitter said.
        detail: String,
    },
    /// tree-sitter returned no tree at all.
    ///
    /// A syntax error is not this: it yields a tree with `ERROR` nodes. No tree
    /// means the parse was cancelled, which this crate never asks for.
    NoTree {
        /// The path that was offered.
        path: String,
    },
    /// A row the graph refused while a draft was being built.
    Graph(GraphError),
}

impl fmt::Display for ExtractError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ExtractError::Unsupported { path } => {
                write!(f, "`{path}` has an extension no extractor claims")
            }
            ExtractError::Language { language, detail } => {
                write!(f, "the {language} grammar could not be loaded: {detail}")
            }
            ExtractError::Query { language, detail } => {
                write!(f, "the {language} query does not compile: {detail}")
            }
            ExtractError::NoTree { path } => {
                write!(f, "`{path}` produced no syntax tree")
            }
            ExtractError::Graph(error) => write!(f, "the graph refused a row: {error}"),
        }
    }
}

impl std::error::Error for ExtractError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            ExtractError::Graph(error) => Some(error),
            _ => None,
        }
    }
}

impl From<GraphError> for ExtractError {
    fn from(error: GraphError) -> Self {
        ExtractError::Graph(error)
    }
}
