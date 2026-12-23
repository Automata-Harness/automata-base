//! Native capabilities behind the `ai` bridge.
//!
//! A capability is a thing a caller can ask for - search the tree, diff two
//! texts, query a syntax tree, read markup, lay out a graph - and a backend is
//! the implementation that does it. This crate owns the indirection between
//! them: [`Registry`] resolves a capability to a backend by name, the name
//! comes from `tools.toml` under the marker, and no capability in the harness names a
//! backend type. That is what makes "switch the searcher" a one-line config
//! change and never a rebuild (SPEC.md section 5, layer 1; ADR-0003).
//!
//! ```text
//! <marker>/tools.toml      Registry                capability
//! [tools.backends]   ->   search -> ripgrep   ->  fs.grep, graph retrieval
//! search = "ugrep"        diff   -> imara
//!                         ...
//! ```
//!
//! Three facts hold the design together, and each is a test:
//!
//! 1. **A capability never sees a backend name.** It asks the registry, and the
//!    registry answers with a trait object whose methods are the seam. Nothing
//!    in the tree calls `ripgrep` directly, so nothing in the tree has to be
//!    found and edited when the answer changes.
//! 2. **A name the build does not know is a typed refusal.** [`ToolError`]
//!    carries the code (`tool.unknown`), the configuration key
//!    (`tools.backends.search`), the name that was asked for, the names that
//!    exist, and the fallback the registry would have used. It never panics and
//!    never substitutes the default, because a silent default turns a
//!    configuration file into a suggestion.
//! 3. **Every choice is explainable.** [`Registry::explain`] answers with the
//!    backend in force, whether `tools.toml` under the marker or the compiled-in defaults
//!    chose it, the alternatives, and the backend's health - the same shape as
//!    `automata-config`'s `explain`, so "why is this on" is a lookup everywhere.
//!
//! # What is not here yet
//!
//! The backends themselves. Every name in the compiled-in catalogue reports
//! [`Health::Missing`] and says why; R2.5 and R2.6 own the implementations, and
//! the trait deliberately carries no search, diff or render method until they
//! do. What exists is the resolution path and its failure mode, which is what
//! the rest of the tree has to be written against.
//!
//! # Reading the file
//!
//! [`config`] reads `tools.toml` under the marker here rather than through `automata-config`, and
//! its module documentation says exactly why: the two shapes fight, and this
//! crate may not take a new dependency to resolve it. The chosen shape is the
//! one whose key `automata-config` already knows, so the day that value type is
//! widened the file parses with no edit.

#![deny(missing_docs)]

pub mod backend;
pub mod capability;
pub mod config;
/// The language server's check of what a write just broke (X7.7b).
///
/// `fs.write`, `fs.edit` and `fs.multi_edit` call
/// [`diagnose::after_write`] once their bytes and the formatter are on disk,
/// and merge the answer into the write's own result.
pub mod diagnose;
pub mod error;
pub mod fmt;
/// Formatting on the write path: `after_write`, its checks, and the report.
///
/// The formatter table stays [`fmt`]'s (R2.6); this module reads it, so
/// `ai.fmt` and the write path agree on what formats what.
pub mod format;
pub mod fs;
pub mod git;
pub mod http;
pub mod mcp;
pub mod proc;
pub mod registry;
pub mod search;
pub mod search_ast;

pub use automata_errors::{ErrorClass, ErrorCode};
pub use backend::{Backend, Health};
pub use capability::Capability;
pub use config::Backends;
pub use error::{BAD_CONFIG, ToolError, UNKNOWN_BACKEND};
pub use fs::{Containment, Encoding, LineEnding, Refusal, Workspace};
pub use http::{Answer, Http, HttpError};
pub use registry::{Explanation, Registry, Source};
