//! The derived code graph: schema, queries, labels.
//!
//! One SQLite database per workspace, at `<workspace>/<marker>/index/graph.db`,
//! holding files, symbols, occurrences, edges, notes, labels and coverage
//! claims. It is derived and disposable: the source tree and the vault are the
//! truth, and losing the graph costs a rebuild (ADR-0006).
//!
//! # The query model the surfaces share
//!
//! [`api`] is one filter over the graph - node kinds, symbol kinds, labels,
//! visibility and coverage, a depth budget and a row cap - and returns the
//! nodes it selects with the edges between them. The canvas exporter draws it
//! and the TUI receives it as a display fact; the per-symbol questions remain
//! [`queries`]' and are not re-implemented there.
//!
//! # The three decisions this crate makes
//!
//! **The graph has its own schema version.** `replen-store` owns the event log and
//! its `PRAGMA user_version`; this crate owns `index/graph.db` under the marker and a
//! version of its own, recorded both in the database header and in a
//! `migrations` table with a digest per migration. The two databases never
//! share a file, so neither can strand the other. Because the graph is derived,
//! a schema this build cannot migrate has a legitimate answer - rebuild - which
//! the event log does not have.
//!
//! **"Logically identical" is a canonical dump, not a byte comparison.**
//! Row order is not stable and row ids are not identity: a rebuild assigns
//! different integers to the same symbols, so `cmp` on the file would fail on a
//! correct rebuild. [`Graph::canonical_dump`] renders every table in a fixed
//! order with every foreign key resolved to the logical identity it points at,
//! one line per row; two graphs with the same dump hold the same facts, and
//! [`Graph::canonical_fingerprint`] is the same thing as one hash.
//!
//! **No edge is `exact` without a precise source, and the type says so.** An
//! [`Edge`] cannot be built with a hand-written confidence: it has private
//! fields and one constructor, which takes an [`EdgeSource`], and the only
//! `EdgeSource` that yields `Confidence::Exact` is the one carrying a
//! [`ScipOccurrence`]. [`ApproximateConfidence`] has three variants and `exact`
//! is not one of them. The table carries the same rule as a `CHECK`, so a
//! writer that bypasses the type still cannot store the claim.
//!
//! # The indices are the schema
//!
//! `edges(src, kind)` and `edges(dst, kind)` are not tuning: the second is what
//! makes `callers` a lookup instead of a scan of every edge in the graph, and
//! `tests/reverse_index.rs` asserts its query plan rather than its wall clock,
//! because a timing test passes on a fixture whether or not the index exists.
//! `symbols(scip_id)`, `symbols(project_id, key)` and `files(project_id, path)`
//! are the same kind of statement: they are the identities producers hand the
//! graph, and each one is unique, so an identity cannot be stored twice.
//!
//! # Example
//!
//! ```no_run
//! use replen_base::replen_graph::{Graph, ProjectKey, Snapshot, ProjectSpec};
//!
//! let project = ProjectKey::parse("core")?;
//! let mut batch = Snapshot::new();
//! batch.project(ProjectSpec::new(project, "Core", "crates/core")?);
//! let mut graph = Graph::open_in(".")?;
//! graph.write(&batch)?;
//! # Ok::<(), replen_base::replen_graph::GraphError>(())
//! ```

pub mod api;
pub mod error;
pub mod graph;
pub mod map;
pub mod model;
pub mod projection;
pub mod queries;
pub mod schema;
pub mod snapshot;
pub mod tests;

pub use api::{
    Closure, DISPLAY_KIND, DOCUMENTS, ERROR_TOPIC, EdgeRow, GraphQuery, NodeId, NodeIdent,
    NodeKind, NodeRow, ScopeClosure, Subgraph, Summary, TOO_LARGE_TOPIC, Target, WORKSPACE_LIMIT,
    is_empty, scope_subgraph, subgraph, workspace_subgraph,
};
pub use error::GraphError;
pub use graph::{
    BUILT_AT_KEY, COMMIT_KEY, EdgeRecord, GRAPH_FILE, Graph, NoteRecord, SymbolRecord,
    UNRESOLVED_LIMIT, UNRESOLVED_PREFIX, UNRESOLVED_TRUNCATED, fts_query, graph_dir, path_in,
    unresolved_key,
};

pub use crate::replen_core::WORKSPACE_MARKER;
pub use model::{
    ApproximateConfidence, ClaimKind, ClaimSpec, ClaimState, Confidence, CoverageStatus, Edge,
    EdgeKind, EdgeSource, FileSpec, LabelOrigin, LabelSpec, MAX_SLUG, NodeLabelSpec, NodeRef,
    NoteLink, NoteLinkKind, NoteSpec, OccurrenceDraft, OccurrenceRole, ProjectKey, ProjectSpec,
    Provenance, Range, ScipOccurrence, Site, SymbolDraft, SymbolKind, SymbolRef, Visibility,
    local_key,
};
pub use projection::{LabelProjector, NodeFacts, ProjectionError};
pub use schema::supported_version;
pub use snapshot::{Counts, Snapshot};
