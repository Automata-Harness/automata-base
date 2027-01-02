//! Tree-sitter extraction, the approximate tier.
//!
//! # What this crate is for
//!
//! Every symbol the graph knows about that SCIP cannot resolve comes from here.
//! SCIP needs a working build and a working indexer, so it covers the languages
//! whose toolchains are installed and the projects that compile; the approximate
//! tier covers everything else, quickly, by reading the syntax. What it produces
//! is always labelled as approximate - [`crate::replen_graph::Provenance::TreeSitter`],
//! [`crate::replen_graph::ApproximateConfidence::Heuristic`] or
//! [`crate::replen_graph::ApproximateConfidence::Unresolved`] - because a name match is
//! not a compiler's answer and the graph must never present it as one.
//!
//! # The boundary with the precise tier (SPEC section 3, D6)
//!
//! The precise tier answers "what does this name mean", with a compiler's
//! authority. This tier answers "what does this file say", with no authority at
//! all: a definition, its byte range, the names it mentions, the paths it
//! imports. It does not resolve across files. `Counter::new` is recorded as the
//! text `Counter::new` at a byte offset, and which `new` that is in another
//! file belongs to K3.6.
//!
//! # What counts as an identity here
//!
//! A reference becomes an edge in this tier exactly when the target is a
//! definition in the same file and its name matches once: the qualified name is
//! then spelled by the outline itself, so
//! [`local_key`](crate::replen_graph::local_key) needs no resolver. That is enough for
//! the question the graph's test reader asks - which tests can see a change -
//! because a test and the code it exercises usually sit in one file, and a name
//! with two candidates or none stays a reference rather than becoming a guess.
//! Cross-file resolution is the resolver's, and until it runs the reader names
//! the gap as a blind spot.
//!
//! # The eight languages
//!
//! Rust, C++, Luau, Python, TypeScript, Bash, JSON and GLSL, in the order they
//! were built. Each has a grammar crate and a query file under `queries/`; none
//! is a hand-written parser, because a hand-written parser for Rust would be a
//! second, worse implementation of something the ecosystem already has.
//!
//! # What is pinned
//!
//! A grammar decides which node kinds exist, so a grammar bump changes every
//! golden outline. Each grammar is pinned in `Cargo.toml`, its version is
//! recorded in [`Language::grammar`], and `tests/versions.rs` holds the record to
//! `Cargo.lock` and to the ABI the compiled grammar reports.
//!
//! # Example
//!
//! ```
//! use replen_base::replen_extract::{Language, extract};
//!
//! let outline = extract(Language::Rust, "src/a.rs", "pub fn open() {}\n")?;
//! assert_eq!(outline.symbols.len(), 1);
//! assert_eq!(outline.symbols[0].qualified, "open");
//! assert_eq!(outline.errors, 0);
//! # Ok::<(), replen_base::replen_extract::ExtractError>(())
//! ```

pub mod error;
pub mod language;
pub mod outline;
pub mod span;

mod extract;
mod hints;
mod query;

pub use error::ExtractError;
pub use extract::{extract, extract_path};
pub use language::{Grammar, Language, TREE_SITTER_ABI, TREE_SITTER_VERSION};
pub use outline::{Drafts, ImportOut, Outline, ReferenceOut, SymbolOut};
pub use span::{LineIndex, Span};
