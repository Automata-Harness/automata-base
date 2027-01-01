//! The typed refusals the precise tier produces.
//!
//! Every variant names what was refused in terms the caller can act on: the
//! document, the range, the symbol, the indexer, the path. A refusal is never a
//! bare string, because a caller that has to match on prose is a caller that
//! will one day match the wrong prose.
//!
//! # Three kinds of refusal, and they are not interchangeable
//!
//! - **The index is unusable.** [`ScipError::Decode`],
//!   [`ScipError::UnsupportedVersion`], [`ScipError::Range`],
//!   [`ScipError::Column`] and [`ScipError::Encoding`]. A truncated or
//!   malformed index, or one written by a protocol version this build does not
//!   know, produces one of these instead of a partial import: half an index
//!   read as if it were whole is a graph that claims precision it does not
//!   have.
//! - **The identity cannot be written.** [`ScipError::Collision`] is two
//!   definitions in one document claiming one project-local key, which is the
//!   approximate tier's overload collapse (K3.4b) reaching the precise tier.
//!   It is reported rather than worked around.
//! - **The tool is not there.** [`ScipError::MissingTool`],
//!   [`ScipError::Indexer`], [`ScipError::Timeout`] and
//!   [`ScipError::NoOutput`] are the degradation. A missing indexer means the
//!   approximate tier's rows are what the graph has, and the caller says so;
//!   it never means an empty success.
//!
//! `Display` and `Error` are written out rather than derived, following
//! `replen-graph` and `replen-index`: this crate does not depend on a derive macro
//! for its error type.

use core::fmt;
use std::io;
use std::path::PathBuf;

use crate::replen_graph::GraphError;

/// Why a precise-tier operation was refused.
#[derive(Debug)]
pub enum ScipError {
    /// A file could not be read.
    Io {
        /// The path the operation named.
        path: PathBuf,
        /// What the filesystem said.
        source: io::Error,
    },
    /// The bytes are not a SCIP index, or are an index this build cannot read.
    ///
    /// A truncated file lands here: protobuf decodes until it runs out of bytes
    /// and refuses the message, which is exactly the answer a caller wants
    /// rather than a half-filled index.
    Decode {
        /// What the decoder said, and what it was decoding.
        reason: String,
    },
    /// The index declares a protocol version this build does not know.
    ///
    /// Refused rather than read optimistically: a newer protocol may have
    /// moved a field, and reading it under the old meaning is how a range ends
    /// up pointing at the wrong token.
    UnsupportedVersion {
        /// The version the index declared.
        found: i32,
    },
    /// A document's positions are in units this build cannot convert.
    Encoding {
        /// The project-relative path of the document.
        document: String,
        /// Why the conversion is not available.
        detail: String,
    },
    /// An occurrence's range is not a range.
    Range {
        /// The project-relative path of the document.
        document: String,
        /// What was wrong with it.
        detail: String,
    },
    /// A position falls outside the line it names.
    Column {
        /// The project-relative path of the document.
        document: String,
        /// The zero-based line.
        line: u32,
        /// The column, in the document's own unit.
        column: u32,
        /// Why it could not be placed.
        detail: String,
    },
    /// A SCIP symbol string does not parse, or names no node.
    Symbol {
        /// The symbol string that was refused.
        symbol: String,
        /// Why.
        reason: String,
    },
    /// Two definitions in one document claim one project-local key.
    ///
    /// The project-local key is what the graph stores as a symbol's identity,
    /// and the approximate tier derives it from a name within a file. Two
    /// overloads of one name therefore collapse to one key, and the precise
    /// tier cannot give them two rows without breaking the agreement that lets
    /// one definition be one row. That is K3.4b's item; this error is how the
    /// precise tier reports it instead of picking a winner.
    Collision {
        /// The project-relative path of the document.
        document: String,
        /// The key both definitions claim.
        key: String,
        /// The SCIP symbol of the definition that was seen first.
        first: String,
        /// The SCIP symbol of the definition that claimed the same key.
        second: String,
    },
    /// A document in the index has no source text to convert its positions
    /// against, or none to match its names against.
    MissingSource {
        /// The project-relative path of the document.
        document: String,
    },
    /// The graph refused a row built from the index.
    Graph(GraphError),
    /// The indexer a job names is not installed.
    ///
    /// The typed degradation the item asks for: the caller records that this
    /// project's rows are approximate, and the graph never claims otherwise.
    MissingTool {
        /// The indexer, as [`crate::replen_scip::Indexer::name`] spells it.
        indexer: &'static str,
        /// The program that was looked for.
        program: String,
    },
    /// The indexer ran and failed.
    Indexer {
        /// The indexer, as [`crate::replen_scip::Indexer::name`] spells it.
        indexer: &'static str,
        /// What it said, or that it said nothing.
        detail: String,
    },
    /// The indexer did not finish inside the job's deadline.
    Timeout {
        /// The indexer, as [`crate::replen_scip::Indexer::name`] spells it.
        indexer: &'static str,
        /// The deadline, in seconds.
        seconds: u64,
    },
    /// The indexer exited cleanly and wrote no index.
    NoOutput {
        /// The indexer, as [`crate::replen_scip::Indexer::name`] spells it.
        indexer: &'static str,
        /// The path it was told to write.
        path: PathBuf,
    },
}

impl fmt::Display for ScipError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io { path, source } => {
                write!(f, "{} could not be read: {source}", path.display())
            }
            Self::Decode { reason } => write!(f, "the index is not readable: {reason}"),
            Self::UnsupportedVersion { found } => write!(
                f,
                "the index declares protocol version {found}, and this build knows \
                 only version {}",
                crate::replen_scip::index::KNOWN_VERSION
            ),
            Self::Encoding { document, detail } => {
                write!(f, "{document}: positions cannot be converted: {detail}")
            }
            Self::Range { document, detail } => {
                write!(
                    f,
                    "{document}: an occurrence range is not a range: {detail}"
                )
            }
            Self::Column {
                document,
                line,
                column,
                detail,
            } => write!(
                f,
                "{document}:{line}:{column} is not a position in that line: {detail}"
            ),
            Self::Symbol { symbol, reason } => {
                write!(f, "`{symbol}` is not a SCIP symbol: {reason}")
            }
            Self::Collision {
                document,
                key,
                first,
                second,
            } => write!(
                f,
                "{document}: `{first}` and `{second}` both claim the key `{key}`, \
                 which is the approximate tier's overload collapse (K3.4b)"
            ),
            Self::MissingSource { document } => write!(
                f,
                "{document} is in the index and has no source text, so its positions \
                 cannot be placed"
            ),
            Self::Graph(error) => write!(f, "the graph refused a row: {error}"),
            Self::MissingTool { indexer, program } => write!(
                f,
                "the {indexer} indexer is not installed: `{program}` is not on PATH, so \
                 this project stays on the approximate tier"
            ),
            Self::Indexer { indexer, detail } => {
                write!(f, "the {indexer} indexer failed: {detail}")
            }
            Self::Timeout { indexer, seconds } => {
                write!(f, "the {indexer} indexer did not finish within {seconds}s")
            }
            Self::NoOutput { indexer, path } => write!(
                f,
                "the {indexer} indexer exited cleanly and wrote no index to {}",
                path.display()
            ),
        }
    }
}

impl std::error::Error for ScipError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io { source, .. } => Some(source),
            Self::Graph(error) => Some(error),
            Self::Decode { .. }
            | Self::UnsupportedVersion { .. }
            | Self::Encoding { .. }
            | Self::Range { .. }
            | Self::Column { .. }
            | Self::Symbol { .. }
            | Self::Collision { .. }
            | Self::MissingSource { .. }
            | Self::MissingTool { .. }
            | Self::Indexer { .. }
            | Self::Timeout { .. }
            | Self::NoOutput { .. } => None,
        }
    }
}

impl From<GraphError> for ScipError {
    fn from(error: GraphError) -> Self {
        Self::Graph(error)
    }
}
