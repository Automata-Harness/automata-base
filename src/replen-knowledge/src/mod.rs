//! Retrieval: fusion, budgets and provenance.
//!
//! The retrieval layer answers questions over the derived graph: which notes,
//! symbols and decisions match, in what order, within what budget, and with
//! what provenance. [`notes`] is its note leg - the full-text answers about
//! notes, and the control that proves those answers are live - and [`context`]
//! is its fusion: the note, decision, label, symbol, graph and code signals
//! ranked together by reciprocal rank fusion, filtered before ranking, and
//! returned with an envelope.
//!
//! V4.5 still owns the coverage signal on top of this fusion: section-level
//! note hits, coverage status, and freshness (`stale:*`, `uncovered`)
//! participating in the rank. [`fusion`] is that layer: it re-sums K3.8's
//! inclusions with the vault's section list through the same rule, tags every
//! answer with its kind and its freshness, and applies one budget. The
//! `ai.knowledge` namespace in [`tools`] answers both fused capabilities
//! through it ([`fusion::explain`] and [`fusion::explain_symbol`]), so an item
//! a caller receives carries the freshness and the coverage claims behind it.
//!
//! [`context::context_for_symbol`] is the same fusion anchored on one
//! definition, and it names the one signal neither call reads yet: a symbol's
//! notes are `replen-vault`'s `notes_for_symbol` (V4.3), merged but not wired into
//! this rank. That wiring is the next signal this fusion needs.
//!
//! [`absorb_corpus`] is the other end: the corpus `corpus.json` under the marker declares,
//! read into documents with their sections, their content hash and the
//! provenance a result carries. It is the first slice of the knowledge
//! absorption (X7.9a) and it adds no answer of its own - the index and the
//! retrieval above it are what turn a document into a hit.
//!
//! [`absorb_index`] is the index (X7.9b): the corpus built into a store keyed
//! by content hash, rendered canonically so two rebuilds are the same bytes,
//! stamped with the revision it was built at so a store from another tree is
//! refused rather than served, and asked which of its documents the corpus on
//! disk no longer holds. The store is derived and disposable: deleting it costs
//! a rebuild and no knowledge.
//!
//! [`absorb_retrieve`] is the retrieval (X7.9c): the store read back through
//! [`absorb_index::CorpusIndex::load`], the corpus's own words ranked against a
//! query, and the answer bounded by a token budget that names what it dropped.
//! Every excerpt carries the provenance the index recorded - path, anchor,
//! line, content hash - and an excerpt the store cannot place is marked stale
//! rather than served as if the index had seen it.
//!
//! [`absorb_graph`] is the document graph (X7.9d): the edges the corpus's
//! documents assert - a record that supersedes another, a section that names a
//! document, a document that names a crate, a section that claims something
//! about a symbol, and the coverage matrix's rows - each with the citing section
//! and a freshness computed by `replen-graph`'s rule. It adds no line number of its
//! own: a citation is read from the section that owns the anchor, at query time.
//!
//! [`absorb_tools`] is the capability surface over those four (X7.9e):
//! [`absorb_tools::DocumentTools`] answers `recall`, `related`, `subject`,
//! `coverage`, `get` and `index_status` as typed values a daemon can call
//! in-process, and [`absorb_tools::call`] is the one adapter that parses a
//! transport's arguments and renders the answer. The separation is the point: the
//! reference this epic absorbs built its wire payloads inside the functions that
//! ranked the answer, so a capability could only be exercised through a client.
//!
//! # Two surfaces, one answer
//!
//! [`tools`] is the `ai.knowledge` namespace: every capability
//! [`tools::schemas`] returns, each declared once and answered by one handler,
//! for a cell to call through the bridge. [`mcp`] is the same set an MCP client
//! discovers: `tools/list` is rendered from the same schemas and `tools/call`
//! goes through the same [`crate::replen_bridge::Bridge`], so the two surfaces cannot
//! answer differently and the parity test in [`mcp`] drives both over one
//! fixture to say so. The namespace is where a caller asks; the fusion and the
//! graph are where the answer comes from, and neither surface is a second
//! implementation of it.
//!
//! Nothing here owns a source of truth. The vault, the code and the decision
//! records do, and the graph is derived from them (ADR-0006): a retrieval
//! answer that disagrees with a source is a stale index, which is a rebuild.

mod build;

pub mod absorb_corpus;
pub mod absorb_graph;
pub mod absorb_index;
pub mod absorb_retrieve;
pub mod absorb_tools;
pub mod context;
pub mod fusion;
pub mod mcp;
pub mod notes;
pub mod tools;

pub use notes::{NoteHit, find_notes};
