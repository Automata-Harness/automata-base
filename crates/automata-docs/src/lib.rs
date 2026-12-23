//! Dependency documentation: the lockfile, the ingester and versioned staleness.
//!
//! ADR-0010 fixes this crate's boundary. External documentation is **derived and
//! disposable**: it lives under the marker's `index/`, which is gitignored, and it is
//! fetched at the version the lockfile pins, used, and thrown away. Nothing
//! third-party enters git. `scripts/gates/deps.py` fails when any path under
//! the marker's `index/` is tracked, so the rule is a checker rather than an agreement.
//!
//! # What this crate produces
//!
//! One row per documented item, carrying the four facts that make it useful:
//!
//! ```text
//! symbol:     nix::sys::signal::kill
//! signature:  fn kill(pid: Pid, signal: Signal) -> Result<()>
//! version:    0.31.4            (from Cargo.lock; the doc is for 0.31.4)
//! used_at:    crates/automata-kernel/src/process.rs:272
//! status:     current | version-mismatch | symbol-absent
//! ```
//!
//! `used_at` is read out of the existing code graph through
//! [`usage::GraphUsage`], never from a second walk of the source tree. The
//! reader is a trait ([`usage::UsageLookup`]) so a test can supply a fixture,
//! and the graph adapter is the only implementation that ships.
//!
//! # Versioned staleness is a comparison, not a clock
//!
//! Two rules, both deterministic:
//!
//! 1. **A cached document is reused only at the exact pinned identity.** The
//!    cache entry is keyed by `(name, version)` from the lockfile. On a new
//!    ingest the cache entry for that exact identity is reused without a fetch.
//!    An entry for the same name at a different version is stale: it is dropped
//!    and the new version is fetched. If that fetch fails the stale document is
//!    still dropped and the package is recorded `unavailable` with the reason -
//!    a document for a version the lock no longer pins is never served as
//!    current. No modification time is read anywhere.
//! 2. **A document that claims a version other than the pin is
//!    `version-mismatch`**, and the row carries both versions. This is the
//!    refusal ADR-0010 decision 5 demands: a signature presented as
//!    authoritative for a version it did not come from is worse than none.
//!
//! The three staleness states are the coverage compiler's vocabulary:
//! [`status::Status::Current`] (`current`), [`status::Status::VersionMismatch`]
//! (`version-mismatch`) and [`status::Status::SymbolAbsent`] (`symbol-absent`),
//! plus `unavailable` for a package with no document at all.
//!
//! # The ingester is total
//!
//! [`ingest::Ingester::run`] walks **every** package in the lockfile exactly
//! once. Each one becomes an [`ingest::Account`]: documented, unavailable with
//! a reason, or skipped with a typed reason (a workspace member, or a
//! transitive dependency). A package the reader cannot resolve is refused while
//! the lockfile is parsed, so there is no third outcome where a package is
//! silently missing.
//!
//! # What this crate does not do, and says so
//!
//! - It holds no second HTTP path. [`source::DocumentSource`] is the fetch seam;
//!   [`source::DocsRs`] builds the docs.rs endpoint and parses the answer, and
//!   [`net::NetTransport`] carries the bytes over `automata-net`'s one client (R2.7).
//!   The caller supplies that client's policy, mode and artifact directory; a
//!   refusal from it is reported as `unavailable` with the reason, never as an
//!   empty index.
//! - It does not restate a dependency's surface in the vault. That refusal
//!   belongs to the coverage compiler (`automata-coverage`); at this commit that
//!   crate is a one-line stub, so the rule is stated here and enforced nowhere
//!   until the compiler implements ADR-0010 decision 3.
//! - It renders the signature the document states, and only that. A function's
//!   structured `inner.function.sig` is rendered from its inputs and output; a
//!   type tree the renderer does not understand yields `None` for that function
//!   rather than text guessed from half of it. A row with no signature says
//!   `None`; it never invents a declaration the document does not contain.
//! - `used_at` reads what the graph holds. K3.5's SCIP importer currently counts
//!   an external reference and drops it, so a registry dependency's symbols
//!   have no precise occurrence until that importer records them. The row says
//!   `None` **and** `used_at_status: not-measured`, because an absent use site
//!   the graph cannot see is not the same fact as a measured absence. A second
//!   source scan is not the answer.

#![deny(missing_docs)]

pub mod document;
pub mod error;
pub mod index;
pub mod ingest;
pub mod lockfile;
pub mod net;
pub mod source;
pub mod status;
pub mod usage;

pub use document::{DocEntry, Document, content_hash, extract_rustdoc_json};
pub use error::{DocError, IndexError, IngestError, LockError, SourceError, UsageError};
pub use index::{
    DocIndex, DocRow, DocumentedPackage, INDEX_FILE, SCHEMA, UnavailablePackage, index_dir,
    index_path,
};
pub use ingest::{Account, IngestReport, IngestedDocument, Ingester, SkipReason};
pub use lockfile::{CargoLock, LockEdge, Lockfile, LockfileReader, Package, PackageId, SourceKind};
pub use net::NetTransport;
pub use source::{DocsRs, DocsTransport, DocumentSource, TransportError, docs_rs_endpoint};
pub use status::Status;
pub use usage::{GraphUsage, UsageLookup, UsageStatus, UseSite, UsedSymbol};
