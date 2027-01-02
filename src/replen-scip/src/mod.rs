//! SCIP indexes, the precise tier.
//!
//! # What this crate is for
//!
//! Every `exact` edge in the graph comes from here. `replen-graph`'s schema says so,
//! with `CHECK (confidence <> 'exact' OR provenance = 'scip')`, and its type
//! system says so twice more, because [`crate::replen_graph::EdgeSource::precise`] is the
//! only constructor that yields [`crate::replen_graph::Confidence::Exact`] and it needs an
//! [`crate::replen_graph::ScipOccurrence`]. An occurrence is evidence that a compiler ran:
//! a SCIP index records which definition every reference names, so an edge
//! derived from one is not a guess about a name. Nothing else in this system can
//! say that, which is why this crate is the only writer of the precise tier.
//!
//! # The three parts
//!
//! - [`ScipIndex`] decodes an index through the `scip` binding, validates it, and
//!   refuses what it cannot read: a truncated file, a protocol version this build
//!   does not know, a range that is not a range, a column in a unit it cannot
//!   convert. Parsing is defensive because the alternative is a partial import
//!   presented as a whole one.
//! - [`Importer`] turns an index into `symbols`, `occurrences` and `edges` rows,
//!   and resolves identity against the approximate tier so that one definition
//!   is one row whichever tiers saw it.
//! - [`IndexerJob`] runs the indexer, with a working directory, an output path, a
//!   deadline and a recorded version, and turns "the tool is not installed" into
//!   a typed degradation rather than an empty success.
//!
//! # The identity rule, in one paragraph
//!
//! The graph identifies a symbol by `(project, path#qualified_name)`, and a SCIP
//! symbol is stored beside it in `scip_id`. The precise tier must not invent a
//! key: it takes the approximate tier's key when it can match a definition to
//! one by position, name and innermost containment, and falls back to the SCIP
//! descriptor path only when the approximate tier never saw the definition. That
//! is what makes a definition one row and not two, and it is why the importer
//! takes the approximate tier's view as an input rather than looking it up.
//!
//! # What this crate will not do
//!
//! - It will not parse an indexer's text output. The protobuf is the format.
//! - It will not turn an external symbol into a definition. A reference to a
//!   package this index does not cover is counted, not invented.
//! - It will not report a heuristic edge as exact. It cannot: the type will not
//!   hold one without an occurrence.
//! - It will not index a dirty file and call the result precise. A dirty document
//!   falls back to the approximate tier and is named in
//!   [`ImportReport::dirty`].
//!
//! # Example
//!
//! A symbol string is the identity, and it is read rather than sliced:
//!
//! ```
//! use replen_base::replen_scip::ScipSymbol;
//!
//! let symbol = ScipSymbol::parse("rust-analyzer cargo replen-graph 0.1.0 Store#open().")?;
//! assert_eq!(symbol.name(), "open");
//! assert_eq!(symbol.qualified("::"), "Store::open");
//! assert!(!symbol.is_local());
//! # Ok::<(), replen_base::replen_scip::ScipError>(())
//! ```

#![deny(missing_docs)]

pub mod error;
pub mod import;
pub mod index;
pub mod indexer;
pub mod symbol;

pub use error::ScipError;
pub use import::{Approximate, ApproximateSymbol, ImportReport, Importer, ScipDrafts, separator};
pub use index::{
    Document, Encoding, KNOWN_VERSION, Occurrence, Roles, ScipIndex, SymbolInfo, ToolVersion,
};
pub use indexer::{Freshness, IndexRecord, Indexer, IndexerJob};
pub use symbol::{Descriptor, Package, ScipSymbol, Suffix};
