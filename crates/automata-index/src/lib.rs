//! Discovery, watching and incremental indexing.
//!
//! This crate is the loop that keeps the graph within a bounded delay of the
//! tree. It does three things and nothing else:
//!
//! 1. **Discovery** walks every project root with the [`ignore`] crate, so
//!    `.gitignore` means what it means to ripgrep rather than what it means to
//!    a hand-written matcher. The project registry ([`automata_workspace`]) supplies
//!    the roots, the declared languages and the workspace ignore list; a nested
//!    project's files belong to the inner project, which is the registry's
//!    longest-prefix rule applied while walking.
//! 2. **Hashing** decides what changed. Every file's bytes are hashed with
//!    `blake3` and compared against the hash the last pass recorded, so an
//!    unchanged file costs one read and no parse. A watcher event is a hint, not
//!    a fact: the hash is the fact.
//! 3. **Incremental invalidation** applies the change. A changed file is
//!    re-parsed, its rows are written, and the files that import it are marked
//!    stale - not re-parsed. A deleted file's rows are pruned and the files that
//!    depended on it are marked stale for the same reason.
//!
//! # The extractor seam
//!
//! This crate parses through one seam. [`extract::Extractor`] takes a file's
//! bytes and returns its definitions, its raw references, the names it could
//! not resolve and its imports; the indexer wires the references whose target
//! it knows into edges, records the unresolved names for the reader and counts
//! the rest. The production implementation is [`extract::OutlineExtractor`],
//! which runs `automata-extract` over the bytes; the integration tests still carry a
//! line-oriented extractor so the loop is testable without a grammar, and one
//! test runs a full pass with the real one because a seam proven only by its
//! double is a seam nobody has wired. Resolution across files is
//! `automata-resolve`'s (K3.6) and is deliberately absent here: a reference this
//! crate cannot wire is reported, never guessed.
//!
//! # The graph seam
//!
//! [`pass::GraphSink`] is what the indexer is allowed to do to the graph: write
//! a batch, and prune the rows one file contributed. The second is
//! [`automata_graph::Graph::prune_file`], and it exists because an upsert cannot
//! express a removal: a file that stops defining a symbol would otherwise leave
//! the row behind and the graph would go on answering for a definition nobody
//! can find. It is scoped to one file rather than done by a rebuild, because a
//! rebuild clears the whole database including the notes, labels and coverage
//! claims that `automata-vault`, `automata-labels` and `automata-coverage` own.
//!
//! Two things follow, and both are visible rather than hidden:
//!
//! - a deletion removes the file's rows, its occurrences and its edges, and marks
//!   the claims that named its symbols `orphaned` (ADR-0006's word for "this
//!   claim names something the graph no longer holds");
//! - a change that deletes a definition from a file that still exists prunes that
//!   file's rows and writes them again, because an upsert would leave the old
//!   definition's row in place. The prune drops the edges other files drew to
//!   that file's symbols, which is why those files are marked stale: the graph
//!   says their edges may be out of date rather than claiming a dependency that
//!   is no longer there.
//!
//! # No polling
//!
//! Nothing here polls. The platform watcher is `notify`; the coalescer in front
//! of it is `notify-debouncer-full`, which turns a burst of filesystem events
//! into one batch per path. A caller waits for a batch with a deadline
//! ([`watch::Watcher::next_batch`]) rather than asking "any change yet" on a
//! timer.
//!
//! # What is state, and what is derived
//!
//! [`state::IndexState`] is the indexer's own memory of what it has written: a
//! file's hash, its symbol keys, its imports, and which files are stale. It is
//! derived from the tree and disposable, exactly like the graph (ADR-0006), and
//! it exists because the graph has no query that answers "which symbols does
//! this file hold" - the indexer must know what it wrote in order to know what
//! changed.

#![deny(missing_docs)]

pub mod discovery;
pub mod error;
pub mod extract;
pub mod hash;
pub mod pass;
pub mod state;
pub mod watch;
pub mod work;

pub use discovery::{Discovered, Discovery, DiscoverySettings, SkipCounts, SourceFile};
pub use error::IndexError;
pub use extract::{
    Extraction, Extractor, OutlineExtractor, RawReference, Source, UnresolvedReference,
    extraction_version,
};
pub use hash::content_hash;
pub use pass::{
    Cancel, Cost, FullReason, GraphSink, IndexSettings, Indexer, PassEvent, PassReport, Progress,
    Pruned, Silent,
};
pub use state::{FileState, IndexState};
pub use watch::{Coalescer, WatchSettings, Watcher};
pub use work::{Change, FileKey, WorkBatch, WorkUnit};
