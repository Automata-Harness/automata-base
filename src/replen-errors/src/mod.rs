//! The error taxonomy and its model-facing formatting.
//!
//! `docs/errors.md` is the contract; this crate is its Rust half. One refusal
//! shape, one closed set of codes, one place where "may this be retried?" is
//! decided, and one renderer, so that a tool result, a kernel call, a client
//! response and an event cannot each grow their own idea of what a failure is.
//!
//! # What a refusal has to do
//!
//! An error a model reads is not a log line. It has one job: tell the model what
//! to do next, and it has to do that job without the model reading English prose
//! and guessing.
//!
//! 1. **The code decides the reaction.** [`ErrorCode::class`] gives every code
//!    exactly one [`ErrorClass`], and `retryable` is `class == Retryable`. A code
//!    cannot be both retryable and permanent, because there is no second field to
//!    disagree with the first.
//! 2. **The hint names the fix.** [`Catalog`] holds one row per code: what it
//!    means, in terms of the thing that failed, and the steps to take. A refusal
//!    that says "denied" and nothing else is retried, which is the failure the
//!    hint exists to prevent.
//! 3. **`[]` is not a refusal.** "No results" is a successful call with an empty
//!    list; a refusal is a different status with a code. The two are never the
//!    same shape, because a model that confuses them retries the wrong thing.
//! 4. **The document and the set agree.** A test reads `docs/errors.md` and
//!    compares every code's spelling and class with it, so adding a code is a
//!    change to the document first and to a `match` arm second.
//!
//! # What it never does
//!
//! - It never lets a string become a code. [`ErrorCode`] is an enum, and
//!   [`ErrorCode::parse`] answers `None` for a spelling that is not a row; the
//!   document's first rule then says to report `internal.unexpected` and file the
//!   bug.
//! - It never stores `retryable`. It is derived, at the moment it is asked for.
//! - It never emits a credential. [`ErrorReport::render`] takes a [`Redact`] and
//!   writes through an [`ArtifactSink`], and the record, its `Detail` and its
//!   `Fact` have no `Display` and no `Serialize`: `Debug` prints field presence,
//!   not text, and `detail()` returns the filtered line rather than the facts.
//!   So there is no second formatter a surface could print the record through
//!   without the filter. The only way to the record's wire form is
//!   [`ErrorReport::to_redacted_json`], which takes the same filter, which is
//!   what `SPEC.md` 7.2 asks of every outbound string.
//! - It never emits a stack trace for an expected failure, and never emits one
//!   inline at all: a trace belongs to an internal bug and to an artifact.
//! - It never names an artifact it did not write. [`ErrorReport::render`] writes
//!   the full body through the [`ArtifactSink`] the surface hands it, so a
//!   rendering that names a path is one whose file exists; a write that fails is
//!   reported inline instead.
//!
//! # The inline cap
//!
//! A refusal renders within [`INLINE_TOKEN_CAP`] tokens. Past that the whole body
//! goes to an [`Artifact`] and the inline text names it, so a runaway detail costs
//! a read rather than a truncated fact.
//!
//! ```
//! use replen_base::replen_errors::{ArtifactSink, ErrorCode, ErrorReport, Fact};
//! use std::io;
//! use std::path::PathBuf;
//!
//! /// A store that keeps the body in memory, for this example.
//! struct Memory;
//! impl ArtifactSink for Memory {
//!     fn write(&self, name: &str, _body: &str) -> io::Result<PathBuf> {
//!         Ok(PathBuf::from(name))
//!     }
//! }
//!
//! let report = ErrorReport::new(ErrorCode::PathNotFound, "`a.txt` is not under the root")?
//!     .with_detail("path", Fact::text("a.txt")?)?
//!     .with_request_id("run-42")?;
//! let rendered = report.render(&|text: &str| text.to_owned(), &Memory);
//!
//! assert!(rendered.inline.contains("path.not_found: "));
//! assert!(rendered.inline.contains("next: "));
//! assert!(!report.retryable());
//! assert_eq!(report.docs_link(), "docs/errors.md#path");
//! # Ok::<(), replen_base::replen_errors::TaxonomyError>(())
//! ```

#![deny(missing_docs)]

pub mod catalog;
pub mod category;
pub mod class;
pub mod code;
pub mod redact;
pub mod report;

pub use catalog::{Catalog, CodeEntry};
pub use category::Category;
pub use class::ErrorClass;
pub use code::ErrorCode;
pub use redact::Redact;
pub use report::{
    Artifact, ArtifactSink, CHARS_PER_TOKEN, Detail, DirectorySink, ErrorReport, Fact,
    INLINE_CHAR_CAP, INLINE_TOKEN_CAP, MAX_MESSAGE_LEN, Rendered, TaxonomyError,
};
