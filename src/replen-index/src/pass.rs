//! The pass: what the indexer does with a batch of work.
//!
//! A pass is the unit of change. It reads the files a batch names, parses the
//! ones whose hash moved, writes their rows, prunes the ones that are gone, and
//! marks the dependants of everything it touched stale. It is one function with
//! one shape, because the alternative - a write path per event kind - is how two
//! producers end up disagreeing about what the graph should hold.
//!
//! # Order, and why it is this order
//!
//! 1. **Prune first.** A file that is gone must not be in the graph while the
//!    files that replaced it are being written, and a prune that fails (the
//!    graph cannot do it yet) must fail before anything is written, so the graph
//!    and the state stay in step.
//! 2. **Symbols before edges.** An edge names two symbol rows, and the graph
//!    refuses an edge whose destination is not there. So every symbol of the
//!    pass is written in one batch, and every edge in a second. That is what
//!    makes a pass over two mutually-referencing files possible at all. The
//!    names no edge could name are recorded after the edges, so a reader that
//!    asks about them is never told of a name the file no longer writes.
//! 3. **State last.** The indexer's memory is updated only after the graph
//!    accepted the rows. A failed write leaves the state saying "not indexed
//!    yet", which makes the next pass retry - the right failure, because a state
//!    that claimed a write the graph refused would skip the file forever.
//! 4. **The stamp after the state.** A full pass that the caller gave a commit
//!    stamps it, and only then: the reader refuses a tree that moved by
//!    comparing that stamp, and a pass that did not read every file cannot say
//!    the rows it left are the commit's. The clock is the pass's own.
//!
//! # What a pass never does
//!
//! It never re-parses a file whose hash and parser version it already holds, and
//! it never re-parses a dependant. A dependant is marked stale, which is a claim
//! that its edges may be out of date, and the consumer that needs it decides
//! whether to pay for a re-parse. Silently keeping it fresh would be the lie the
//! item exists to prevent.
//!
//! # Progress and cancellation
//!
//! A pass over a real workspace is minutes long, so it reports progress through
//! [`Progress`] and stops when [`Cancel`] is set. Cancellation is checked between
//! files, not inside one: a parse is short enough that interrupting it would cost
//! more in bookkeeping than it saves. A cancelled pass keeps the rows it already
//! wrote and does not record the parser version, so a full pass that was
//! interrupted is run again rather than half-recorded.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use crate::replen_graph::{
    Confidence as GraphConfidence, Counts, Edge, EdgeSource, FileSpec, Graph, LabelProjector,
    NodeFacts, NodeRef, ProjectKey, Provenance, Snapshot, SymbolRef,
};
use crate::replen_workspace::{Project, ProjectId, Registry};

use crate::replen_index::discovery::{Discovery, DiscoverySettings, language_of};
use crate::replen_index::error::IndexError;
use crate::replen_index::extract::{Extraction, Extractor, Source, UnresolvedReference};
use crate::replen_index::hash::content_hash;
use crate::replen_index::state::{FileState, IndexState};
use crate::replen_index::work::{FileKey, WorkBatch, WorkUnit};

/// How a pass is configured.
#[derive(Clone, Debug, Default)]
pub struct IndexSettings {
    /// How discovery walks a project root.
    pub discovery: DiscoverySettings,
    /// The commit the workspace tree is at, when the caller can name one.
    ///
    /// The indexer does not run git: HEAD is the caller's fact, passed in here,
    /// and a full pass stamps it so `replen-graph::tests` can refuse a selection
    /// read from another tree. `None` means the caller cannot name a commit, and
    /// the graph keeps whatever stamp it had rather than receiving a guess.
    ///
    /// Only a full pass stamps. A pass that re-read some files cannot claim the
    /// rows it did not read are from this commit, and a stamp is read as exactly
    /// that claim - a stale answer is safe, a confidently wrong one is not.
    pub head: Option<String>,
}

/// Why a pass re-parsed everything.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum FullReason {
    /// Nothing is known yet: the first pass of a workspace.
    Startup,
    /// The extractor's rules changed, so rows produced by the old ones are not
    /// the rows this build would produce.
    ParserVersion {
        /// The version the recorded rows were produced with, when any were.
        from: Option<String>,
        /// The version now in force.
        to: String,
    },
    /// A caller asked for a full pass.
    Requested,
}

/// What a pass cost.
///
/// Counted rather than timed: a duration is a property of the machine, and this
/// is the number a budget is written against. `bytes_read` is the I/O a pass
/// paid for; `files_parsed` is the work it did.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Cost {
    /// Files whose bytes were read.
    pub files_read: usize,
    /// Bytes read.
    pub bytes_read: u64,
    /// Files handed to the extractor.
    pub files_parsed: usize,
    /// Symbols produced.
    pub symbols: usize,
    /// Edges produced.
    pub edges: usize,
}

impl Cost {
    /// Every row the pass wrote.
    #[must_use]
    pub const fn rows(&self) -> usize {
        self.symbols + self.edges
    }
}

/// One file the extractor refused.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileFailure {
    /// The file.
    pub key: FileKey,
    /// What the extractor said.
    pub reason: String,
}

/// What a pass did.
#[derive(Clone, Debug, Default)]
pub struct PassReport {
    /// The files re-parsed.
    pub parsed: Vec<FileKey>,
    /// The files whose hash matched, so nothing was parsed.
    pub skipped: Vec<FileKey>,
    /// The files pruned.
    pub pruned: Vec<FileKey>,
    /// The dependants marked stale.
    pub stale: Vec<FileKey>,
    /// The files the extractor refused.
    pub failed: Vec<FileFailure>,
    /// References this pass could not resolve.
    ///
    /// Two kinds, counted together: a raw reference whose target key the state
    /// does not know, and a name the extractor itself reported as unresolved
    /// (a call in another file). The second is also recorded in the graph's
    /// `meta` rows so the reader can name a `cross_file` blind spot.
    pub unresolved: usize,
    /// Coverage claims the prunes orphaned.
    pub claims_orphaned: usize,
    /// Node-label rows the projection wrote in this pass.
    ///
    /// Written in the same batch as the nodes' own rows: a node this pass
    /// parsed is labelled before the batch is committed, so there is no window
    /// in which it is in the graph unlabelled and no second walk to forget. On a
    /// re-index the node's previous projected rows are replaced - by term and by
    /// facet prefix - in the same transaction, so a changed column leaves no
    /// stale label and neither does a term retired from the vocabulary.
    pub labels: usize,
    /// Nodes whose columns this pass could not name, one line each.
    ///
    /// A vocabulary that does not cover a column value is a fact to report, not
    /// a guess to write and not a reason to fail the pass: the file is indexed
    /// and the gap is visible.
    pub unlabelled: Vec<String>,
    /// What the pass cost.
    pub cost: Cost,
    /// Whether the pass stopped because it was cancelled.
    pub cancelled: bool,
    /// The commit this pass stamped, when it walked the whole workspace.
    ///
    /// `None` when the caller named no commit, or when the pass was not a full
    /// walk. The graph's `meta` rows carry the same value; the report carries it
    /// so a caller can log the fact without opening the graph back up.
    pub commit: Option<String>,
    /// When the stamp was written, in epoch milliseconds.
    pub built_at_ms: Option<u64>,
    /// Why the pass was a full pass, when it was one.
    pub reason: Option<FullReason>,
    /// How many files discovery found, for a full pass.
    pub discovered: usize,
}

/// Something a pass reports while it runs.
#[derive(Clone, Debug)]
pub enum PassEvent<'a> {
    /// The pass started.
    Started {
        /// How many files the batch holds.
        total: usize,
        /// Why it is a full pass, when it is one.
        reason: Option<&'a FullReason>,
    },
    /// One file was handled.
    File {
        /// How many are done, counting this one.
        done: usize,
        /// How many the batch holds.
        total: usize,
        /// The file.
        path: &'a str,
    },
    /// The pass finished.
    Finished {
        /// What it cost.
        cost: Cost,
        /// How many files it parsed.
        parsed: usize,
        /// How many it skipped.
        skipped: usize,
    },
    /// The pass stopped early.
    Cancelled {
        /// How many files it handled.
        done: usize,
        /// How many the batch held.
        total: usize,
    },
}

/// Where a pass reports what it is doing.
///
/// A trait rather than a channel because the caller decides what a progress
/// report costs: the daemon turns it into events, a test collects it, and a
/// command-line run prints it.
pub trait Progress {
    /// Report one event.
    fn event(&self, event: PassEvent<'_>);
}

/// A pass that reports nothing.
#[derive(Clone, Copy, Debug, Default)]
pub struct Silent;

impl Progress for Silent {
    fn event(&self, _event: PassEvent<'_>) {}
}

/// The cancellation flag a long pass is checked against.
#[derive(Clone, Debug, Default)]
pub struct Cancel {
    flag: Arc<AtomicBool>,
}

impl Cancel {
    /// A flag that is not set.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Ask the pass to stop.
    pub fn cancel(&self) {
        self.flag.store(true, Ordering::Relaxed);
    }

    /// Whether the pass has been asked to stop.
    #[must_use]
    pub fn is_cancelled(&self) -> bool {
        self.flag.load(Ordering::Relaxed)
    }
}

/// What a prune removed.
///
/// Re-exported from [`crate::replen_graph::graph::Pruned`] rather than declared here: the
/// counts are what the graph's transaction actually removed, and a second type
/// with the same fields would be a second place for the two to disagree.
pub use crate::replen_graph::graph::Pruned;

/// What the indexer is allowed to do to the graph.
///
/// Four operations, because the indexer has exactly four reasons to touch the
/// graph: a file's rows changed, a file's rows are gone, a file wrote names no
/// edge could name, and the whole walk finished at a commit. The second cannot
/// be expressed as the first - an upsert cannot remove a row - and it must not
/// be expressed as a rebuild, which empties the whole database including the
/// notes, labels and coverage claims that `replen-vault`, `replen-labels` and
/// `replen-coverage` own. The third and fourth are facts about the file rather than
/// about the rows, which is why they are writes of their own and why the graph
/// keeps them in `meta`.
///
/// The trait exists rather than the indexer calling [`crate::replen_graph::Graph`]
/// directly, because it is the statement of what the indexer is allowed to do
/// to the graph, and because a test can implement it in twenty lines.
pub trait GraphSink {
    /// Apply a batch.
    ///
    /// # Errors
    ///
    /// Returns [`IndexError::Graph`] when the graph refuses the batch.
    fn write(&mut self, batch: &Snapshot) -> Result<Counts, IndexError>;

    /// Remove every row `path` contributed to `project`.
    ///
    /// # Errors
    ///
    /// Returns [`IndexError::PruneUnsupported`] when the sink cannot prune, and
    /// [`IndexError::Graph`] when the graph refuses the operation.
    fn prune_file(&mut self, project: &ProjectKey, path: &str) -> Result<Pruned, IndexError>;

    /// Record the names one file wrote and its extractor could not resolve.
    ///
    /// They are a fact about the file's unread names, not a row, so they go
    /// beside the commit stamp in `meta`. Replacing the set on every pass is
    /// what keeps a name that was resolved later from lingering as a blind
    /// spot, and an empty slice removes the file's entry rather than writing an
    /// empty claim.
    ///
    /// # Errors
    ///
    /// Returns [`IndexError::Graph`] when the graph refuses the write.
    fn record_unresolved(
        &mut self,
        project: &ProjectKey,
        path: &str,
        rows: &[UnresolvedReference],
    ) -> Result<(), IndexError>;

    /// Record the commit a full pass indexed, and when.
    ///
    /// A selection is only an answer about the tree the index saw, so the
    /// reader needs one fact this crate owns: the commit the walk was at. It
    /// goes in the graph's `meta` rows, which the canonical dump excludes, so
    /// two indexes of the same rows at different commits stay the same graph.
    ///
    /// # Errors
    ///
    /// Returns [`IndexError::Graph`] when the graph refuses the write.
    fn record_commit(&mut self, commit: &str, at_ms: u64) -> Result<(), IndexError>;
}

impl GraphSink for Graph {
    fn write(&mut self, batch: &Snapshot) -> Result<Counts, IndexError> {
        Ok(Self::write(self, batch)?)
    }

    fn prune_file(&mut self, project: &ProjectKey, path: &str) -> Result<Pruned, IndexError> {
        Ok(Self::prune_file(self, project, path)?)
    }

    fn record_unresolved(
        &mut self,
        project: &ProjectKey,
        path: &str,
        rows: &[UnresolvedReference],
    ) -> Result<(), IndexError> {
        let pairs: Vec<(String, String)> = rows
            .iter()
            .map(|row| (row.name.clone(), row.from.clone()))
            .collect();
        Ok(Self::record_unresolved(self, project, path, &pairs)?)
    }

    fn record_commit(&mut self, commit: &str, at_ms: u64) -> Result<(), IndexError> {
        Ok(Self::record_commit(self, commit, at_ms)?)
    }
}

/// The indexer: discovery, hashing, invalidation and the write.
///
/// A projector is part of the type, not an optional extra: every public
/// constructor takes one, so no caller can build an indexer that writes rows
/// without labels. The integration tests that assert rows only pass a projector
/// that labels nothing, which is a projector and not a bypass.
///
/// A caller looking for a constructor that skips the projector finds no method
/// rather than a hidden door:
///
/// ```compile_fail,E0599
/// use replen_base::replen_index::{Extractor, GraphSink, IndexSettings, Indexer};
/// use replen_base::replen_workspace::Registry;
///
/// fn without_a_projector<'a, S: GraphSink>(
///     registry: &'a Registry,
///     sink: S,
///     extractor: Box<dyn Extractor>,
/// ) -> Indexer<'a, S> {
///     Indexer::without_projector(registry, sink, extractor, IndexSettings::default())
/// }
/// ```
pub struct Indexer<'a, S> {
    registry: &'a Registry,
    discovery: Discovery<'a>,
    settings: IndexSettings,
    sink: S,
    extractor: Box<dyn Extractor>,
    state: IndexState,
    projector: Box<dyn LabelProjector>,
}

#[derive(Clone, Copy, Default)]
struct PassMode {
    whole: bool,
    force: bool,
}

impl PassMode {
    const fn reparse(self) -> ReparsePolicy {
        if self.force {
            ReparsePolicy::Always
        } else {
            ReparsePolicy::ChangedOnly
        }
    }
}

#[derive(Clone, Copy)]
enum ReparsePolicy {
    ChangedOnly,
    Always,
}

impl<'a, S: GraphSink> Indexer<'a, S> {
    /// An indexer over `registry`, writing through `sink`, parsing with
    /// `extractor`, and labelling each node through `projector`.
    ///
    /// The projector is required. A pass that wrote rows without labels would
    /// leave a node unlabelled in the graph, and "a node is never unlabelled" is
    /// a property of the writer, not of an optional extra: a caller that has no
    /// vocabulary should not be running the production indexer. There is no
    /// pipeline caller yet; when one lands it passes the registry's projector
    /// here.
    #[must_use]
    pub fn new(
        registry: &'a Registry,
        sink: S,
        extractor: Box<dyn Extractor>,
        projector: Box<dyn LabelProjector>,
        settings: IndexSettings,
    ) -> Self {
        Self::restore(
            registry,
            sink,
            extractor,
            projector,
            settings,
            IndexState::new(),
        )
    }

    /// An indexer that resumes from `state`.
    ///
    /// The state is what a daemon keeps across a restart: without it every
    /// start is a full pass, and with a state that was recorded by a different
    /// extractor version the first pass is a full re-parse. Neither is wrong;
    /// which one happens is the state's answer, not the caller's.
    #[must_use]
    pub fn restore(
        registry: &'a Registry,
        sink: S,
        extractor: Box<dyn Extractor>,
        projector: Box<dyn LabelProjector>,
        settings: IndexSettings,
        state: IndexState,
    ) -> Self {
        Self::assemble(registry, sink, extractor, projector, settings, state)
    }

    /// The shared constructor.
    fn assemble(
        registry: &'a Registry,
        sink: S,
        extractor: Box<dyn Extractor>,
        projector: Box<dyn LabelProjector>,
        settings: IndexSettings,
        state: IndexState,
    ) -> Self {
        Self {
            registry,
            discovery: Discovery::new(registry, settings.discovery.clone()),
            settings,
            sink,
            extractor,
            state,
            projector,
        }
    }

    /// The sink, taken out of the indexer.
    ///
    /// The indexer owns its sink, so this is how a caller gets the graph back to
    /// read it, and how a test builds a second indexer over the same graph.
    #[must_use]
    pub fn into_sink(self) -> S {
        self.sink
    }

    /// The indexer's memory.
    #[must_use]
    pub const fn state(&self) -> &IndexState {
        &self.state
    }

    /// The sink, for a caller that wants to read what was written.
    #[must_use]
    pub const fn sink(&self) -> &S {
        &self.sink
    }

    /// The sink, mutably.
    pub const fn sink_mut(&mut self) -> &mut S {
        &mut self.sink
    }

    /// The settings this indexer runs with.
    #[must_use]
    pub const fn settings(&self) -> &IndexSettings {
        &self.settings
    }

    /// The extractor's version, which decides whether a full re-parse is due.
    #[must_use]
    pub fn extractor_version(&self) -> &str {
        self.extractor.version()
    }

    /// Apply a batch of work.
    ///
    /// When the extractor's version differs from the one the recorded rows were
    /// produced with, the batch is ignored and a full pass runs instead, with
    /// [`FullReason::ParserVersion`] in its report. That is the one case where a
    /// hash cannot be trusted: the bytes did not change and the rows they should
    /// produce did.
    ///
    /// # Errors
    ///
    /// Returns [`IndexError::Io`] when a work unit's file cannot be read,
    /// [`IndexError::Walk`] when a full pass's walk refuses an entry or an
    /// ignore pattern, [`IndexError::Graph`] when the graph refuses a batch or
    /// a prune, [`IndexError::Projection`] when the projector cannot render its
    /// vocabulary, [`IndexError::PruneUnsupported`] when the sink cannot remove
    /// a file's rows, and [`IndexError::UnknownProject`] when a file key names
    /// a project the registry does not hold. [`IndexError::Extract`] is
    /// recorded in the report rather than returned; any other variant a custom
    /// [`Extractor`] returns is forwarded unchanged.
    pub fn apply(
        &mut self,
        batch: WorkBatch,
        cancel: &Cancel,
        progress: &mut dyn Progress,
    ) -> Result<PassReport, IndexError> {
        match self.state.parser_version() {
            Some(version) if version == self.extractor.version() => self.run(
                &batch.into_units(),
                PassMode::default(),
                None,
                cancel,
                progress,
            ),
            recorded => {
                let reason = FullReason::ParserVersion {
                    from: recorded.map(str::to_owned),
                    to: self.extractor.version().to_owned(),
                };
                self.full_pass(reason, cancel, progress)
            }
        }
    }

    /// Discover the whole workspace and re-parse what must be re-parsed.
    ///
    /// Files whose hash and parser version still match are skipped even here: a
    /// full pass is a full *walk*, not a full parse, except when the reason is a
    /// parser version, in which case every file is re-parsed because every file's
    /// rows were produced by rules that no longer apply.
    ///
    /// # Errors
    ///
    /// Returns the same refusals [`Indexer::apply`] names: [`IndexError::Walk`]
    /// for the discovery walk or an ignore pattern, [`IndexError::Io`] for a
    /// file that cannot be read, [`IndexError::Graph`] for a refused batch or
    /// prune, [`IndexError::Projection`] for a vocabulary the projector cannot
    /// render, [`IndexError::PruneUnsupported`] for a sink that cannot prune,
    /// and [`IndexError::UnknownProject`] for a key the registry cannot resolve.
    /// [`IndexError::Extract`] is recorded in the report as [`Indexer::apply`]
    /// records it, and any other variant a custom [`Extractor`] returns is
    /// forwarded unchanged.
    pub fn full_pass(
        &mut self,
        reason: FullReason,
        cancel: &Cancel,
        progress: &mut dyn Progress,
    ) -> Result<PassReport, IndexError> {
        let discovered = self.discovery.discover()?;
        let present: Vec<FileKey> = discovered
            .files
            .iter()
            .map(|file| file.key.clone())
            .collect();
        let mut units: Vec<WorkUnit> = present
            .iter()
            .map(|key| WorkUnit::Touched(key.clone()))
            .collect();
        let found: std::collections::BTreeSet<&FileKey> = present.iter().collect();
        units.extend(
            self.state
                .files()
                .map(|(key, _)| key.clone())
                .filter(|key| !found.contains(key))
                .map(WorkUnit::Deleted),
        );

        let force = matches!(reason, FullReason::ParserVersion { .. });
        let mode = PassMode { whole: true, force };
        let mut report = self.run(&units, mode, Some(reason), cancel, progress)?;
        report.discovered = present.len();
        Ok(report)
    }

    /// The pass itself.
    fn run(
        &mut self,
        units: &[WorkUnit],
        mode: PassMode,
        reason: Option<FullReason>,
        cancel: &Cancel,
        progress: &dyn Progress,
    ) -> Result<PassReport, IndexError> {
        let whole = mode.whole;
        let total = units.len();
        progress.event(PassEvent::Started {
            total,
            reason: reason.as_ref(),
        });

        let mut report = PassReport {
            reason,
            ..PassReport::default()
        };
        let mut parsed: Vec<Parsed> = Vec::new();
        let mut deletions: Vec<FileKey> = Vec::new();
        let mut done = 0;

        for unit in units {
            if cancel.is_cancelled() {
                report.cancelled = true;
                break;
            }
            done += 1;
            progress.event(PassEvent::File {
                done,
                total,
                path: unit.key().path(),
            });
            match unit {
                // Only a file the indexer wrote can be pruned. A removal the
                // state has never heard of - a directory, a file outside every
                // language, a file deleted before the first pass - is not a
                // deletion, and asking the graph to prune it would be a
                // statement about rows that do not exist.
                WorkUnit::Deleted(key) => {
                    if self.state.get(key).is_some() {
                        deletions.push(key.clone());
                    } else {
                        report.skipped.push(key.clone());
                    }
                }
                WorkUnit::Touched(key) => match self.read(key)? {
                    // The watcher said "touched" and the file is gone: the event
                    // and the tree disagree, and the tree wins.
                    Read::Gone => deletions.push(key.clone()),
                    Read::Directory => report.skipped.push(key.clone()),
                    Read::Bytes(bytes) => {
                        report.cost.files_read += 1;
                        report.cost.bytes_read += bytes.len() as u64;
                        let policy = mode.reparse();
                        if let Some(parsed_file) = self.reparse(key, &bytes, policy, &mut report)? {
                            parsed.push(parsed_file);
                        }
                    }
                },
            }
        }

        if report.cancelled {
            progress.event(PassEvent::Cancelled { done, total });
            return Ok(report);
        }

        // 1. Prune what is gone, before writing what replaced it.
        for key in &deletions {
            let pruned = self.sink.prune_file(key.project(), key.path())?;
            report.claims_orphaned += pruned.claims_orphaned;
            report.pruned.push(key.clone());
        }

        // 1b. A file that still exists but stopped defining something: an upsert
        // cannot remove a row, so its rows go first and it is written again
        // below. This drops the edges other files drew to its symbols, which is
        // why those files are marked stale in step 3 rather than left claiming a
        // dependency that is no longer there.
        for file in &parsed {
            if !file.prune_first {
                continue;
            }
            let pruned = self.sink.prune_file(file.key.project(), file.key.path())?;
            report.claims_orphaned += pruned.claims_orphaned;
            report.pruned.push(file.key.clone());
        }

        // 2. Symbols, then edges, then the names no edge could name.
        self.write_definitions(&parsed, &mut report)?;
        self.write_edges(&parsed, &mut report)?;
        self.write_unresolved(&parsed, &mut report)?;

        // 3. State, then the dependants that state can now answer for.
        let mut changed: Vec<FileKey> = Vec::with_capacity(parsed.len() + deletions.len());
        for file in &parsed {
            changed.push(file.key.clone());
            self.state.record(file.key.clone(), file.state.clone());
        }
        for key in &deletions {
            self.state.remove(key);
            changed.push(key.clone());
        }
        self.mark_dependants_stale(&changed, &parsed, &mut report);

        // The version is recorded only when the whole workspace was walked: a
        // partial pass that happened to parse a file proves nothing about the
        // rows of the files it did not look at.
        if whole {
            self.state.set_parser_version(self.extractor.version());
        }

        // The commit is stamped for the same reason and under the same rule: a
        // full walk is the only pass that can say "these rows are this tree". A
        // partial pass stamps nothing, because a reader that trusted its stamp
        // would be answering about a commit the graph only half saw. A pass that
        // lost a file to the extractor stamps nothing either: "successful" means
        // every file the walk claimed was read, and a stamp over a failure is a
        // fresh-looking answer for a tree the graph only partly holds.
        if whole
            && report.failed.is_empty()
            && let Some(head) = self.settings.head.clone()
        {
            let at_ms = now_ms();
            self.sink.record_commit(&head, at_ms)?;
            report.commit = Some(head);
            report.built_at_ms = Some(at_ms);
        }

        progress.event(PassEvent::Finished {
            cost: report.cost,
            parsed: report.parsed.len(),
            skipped: report.skipped.len(),
        });
        Ok(report)
    }

    /// Read a file, or report what it is instead.
    fn read(&self, key: &FileKey) -> Result<Read, IndexError> {
        let project = self.project(key.project())?;
        let absolute = project.root().join(key.path());
        match std::fs::metadata(&absolute) {
            Ok(metadata) if metadata.is_dir() => return Ok(Read::Directory),
            Ok(_) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Read::Gone),
            Err(source) => {
                return Err(IndexError::Io {
                    path: absolute,
                    source,
                });
            }
        }
        match std::fs::read(&absolute) {
            Ok(bytes) => Ok(Read::Bytes(bytes)),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Read::Gone),
            Err(source) => Err(IndexError::Io {
                path: absolute,
                source,
            }),
        }
    }

    /// The registry's project for a graph key.
    fn project(&self, key: &ProjectKey) -> Result<&'a Project, IndexError> {
        let id = ProjectId::new(key.as_str()).map_err(|_| IndexError::UnknownProject {
            project: key.to_string(),
        })?;
        self.registry
            .get(&id)
            .ok_or_else(|| IndexError::UnknownProject {
                project: key.to_string(),
            })
    }

    /// Decide whether `key` needs parsing, and parse it.
    ///
    /// # A skipped file is not a failed one, and the stamp does not see it
    ///
    /// Discovery admitted the file, and this method can still decide not to
    /// parse it: it grew past the size cap between the walk and the read, it
    /// began to look binary, or its extension has no grammar the extractor
    /// claims. Those cases are reported in `skipped`, not `failed`, so a full
    /// pass still stamps the commit. That is deliberate and it has a window: the
    /// graph keeps the rows of the last parse that did happen, which may be from
    /// an older tree, and the stamp says the walk was at this commit rather than
    /// that every discovered byte became a row. A file that shrinks or becomes
    /// text again is parsed on the next pass. Closing the window would need the
    /// reparse to fail the pass on a policy skip, which would make a single
    /// generated file able to stop the whole index from ever stamping.
    fn reparse(
        &self,
        key: &FileKey,
        bytes: &[u8],
        policy: ReparsePolicy,
        report: &mut PassReport,
    ) -> Result<Option<Parsed>, IndexError> {
        let hash = content_hash(bytes);
        if matches!(policy, ReparsePolicy::ChangedOnly)
            && let Some(recorded) = self.state.get(key)
            && recorded.hash == hash
        {
            report.skipped.push(key.clone());
            return Ok(None);
        }

        // The file may have become something discovery would have refused.
        if bytes.len() as u64 > self.settings.discovery.max_file_bytes {
            report.skipped.push(key.clone());
            return Ok(None);
        }
        let sniff = bytes
            .get(..self.settings.discovery.binary_sniff_bytes.min(bytes.len()))
            .unwrap_or(bytes);
        if sniff.contains(&0) {
            report.skipped.push(key.clone());
            return Ok(None);
        }

        let Some(language) = language_of(std::path::Path::new(key.path())) else {
            report.skipped.push(key.clone());
            return Ok(None);
        };

        let text = String::from_utf8_lossy(bytes);
        let extraction = match self.extractor.extract(&Source {
            project: key.project(),
            path: key.path(),
            language: language.as_str(),
            text: &text,
        }) {
            Ok(extraction) => extraction,
            Err(IndexError::Extract { reason, .. }) => {
                report.failed.push(FileFailure {
                    key: key.clone(),
                    reason,
                });
                return Ok(None);
            }
            Err(other) => return Err(other),
        };

        report.cost.files_parsed += 1;
        report.parsed.push(key.clone());
        let state = state_of(&extraction, hash, language.as_str(), bytes.len() as u64);
        // A file that stopped defining something. An upsert would leave the old
        // symbol's row behind and the graph would go on answering for a
        // definition that is no longer in the file, so this file's rows are
        // pruned before it is written again. The check is on the symbol set, not
        // on the hash: a change that only moved a range or a signature is an
        // upsert, and pruning for it would throw away inbound edges other files
        // drew for nothing.
        let prune_first = self
            .state
            .get(key)
            .is_some_and(|previous| !previous.symbols.is_subset(&state.symbols));
        Ok(Some(Parsed {
            key: key.clone(),
            state,
            extraction,
            prune_first,
        }))
    }

    /// Write the files, symbols and occurrences of a pass.
    ///
    /// The projects come first: the graph refuses a file whose project has no
    /// row, and the indexer is the only writer of the code tier, so it is the
    /// thing that declares them. The upsert makes repeating it free.
    fn write_definitions(
        &mut self,
        parsed: &[Parsed],
        report: &mut PassReport,
    ) -> Result<(), IndexError> {
        if parsed.is_empty() {
            return Ok(());
        }
        let mut batch = Snapshot::new();
        let mut declared: Vec<ProjectKey> = Vec::new();
        for file in parsed {
            if declared.contains(file.key.project()) {
                continue;
            }
            declared.push(file.key.project().clone());
            let project = self.project(file.key.project())?;
            let root = project
                .root()
                .strip_prefix(self.registry.root())
                .unwrap_or_else(|_| project.root())
                .to_string_lossy()
                .replace('\\', "/");
            // A project whose root *is* the workspace root leaves an empty
            // relative path, and the graph refuses an empty root. `"."` is the
            // spelling the graph accepts and the one this repository's own
            // `.replen/projects.toml` declares (`root = "."`); without this mapping
            // a full pass over the harness's own checkout died here after
            // parsing every file, so its stamp was unreachable.
            let root = if root.is_empty() {
                ".".to_owned()
            } else {
                root
            };
            batch.project(crate::replen_graph::ProjectSpec::new(
                file.key.project().clone(),
                project.name(),
                root,
            )?);
        }

        // The vocabulary is the same for every node, so it is written once per
        // pass, not once per file. The rows the terms name are the projection's
        // only source: this crate does not spell a label.
        //
        // The replacement scope is the projection's own facet set, not the terms
        // it holds today. A facet whose last term was retired has no name left in
        // the vocabulary, so a scope derived from the vocabulary would leave the
        // node's old rows under that facet behind on the next pass. The projector
        // still owns the facet and declares it; the batch expands it to the
        // prefix the writer matches. A facet another writer owns is not in the
        // set, so its terms survive the replacement.
        let projector = &self.projector;
        let vocabulary = projector.vocabulary()?;
        batch.label_scope(vocabulary.iter().map(|label| label.name().to_owned()));
        batch.label_facet_scope(projector.facets());
        for label in vocabulary {
            batch.label(label);
        }

        for file in parsed {
            let project = file.key.project().clone();
            let path = file.key.path().to_owned();
            batch.file(
                FileSpec::new(
                    file.key.project(),
                    path.clone(),
                    file.state.language.clone(),
                    file.state.hash.clone(),
                )?
                .sized(file.state.size)?,
            );

            // A file is a node, and its language column is the one it was
            // discovered under. The tier is this crate's own: the approximate
            // one, which may claim `heuristic` and nothing stronger.
            let facts = NodeFacts::new(
                NodeRef::File { project, path },
                Provenance::TreeSitter,
                GraphConfidence::Heuristic,
            )
            .with_language(file.state.language.clone());
            project_into(projector.as_ref(), &facts, &mut batch, report);

            for symbol in &file.extraction.symbols {
                let reference = batch.symbol(symbol.clone())?;
                // A symbol's language is its file's language: the symbol
                // row has no language column of its own, and the file it
                // lives in does.
                let facts = NodeFacts::new(
                    NodeRef::Symbol(reference),
                    Provenance::TreeSitter,
                    GraphConfidence::Heuristic,
                )
                .with_language(file.state.language.clone());
                project_into(projector.as_ref(), &facts, &mut batch, report);
            }
            for occurrence in &file.extraction.occurrences {
                batch.occurrence(occurrence.clone());
            }
        }
        let counts = self.sink.write(&batch)?;
        report.cost.symbols += counts.symbols;
        Ok(())
    }

    /// Write the edges of a pass.
    ///
    /// A reference is wired only when both ends are symbols the graph will hold:
    /// one this pass wrote, or one an earlier pass recorded. Everything else is
    /// counted as unresolved and dropped - a reference whose target this crate
    /// cannot name is not an edge, and inventing one would put a guess in the
    /// graph that no later pass could tell from a fact.
    fn write_edges(
        &mut self,
        parsed: &[Parsed],
        report: &mut PassReport,
    ) -> Result<(), IndexError> {
        if parsed.is_empty() {
            return Ok(());
        }
        let mut batch = Snapshot::new();
        for file in parsed {
            for reference in &file.extraction.references {
                let known = file.state.symbols.contains(&reference.src)
                    && self
                        .state
                        .knows_symbol(file.key.project(), &reference.target);
                let written_this_pass = parsed
                    .iter()
                    .any(|other| other.state.symbols.contains(&reference.target));
                if !known && !written_this_pass {
                    report.unresolved += 1;
                    continue;
                }
                let src = SymbolRef::new(file.key.project(), reference.src.clone())?;
                let dst = SymbolRef::new(file.key.project(), reference.target.clone())?;
                batch.edge(
                    Edge::new(
                        src,
                        dst,
                        reference.kind,
                        // The only confidence this crate may claim: a name
                        // matched and nothing confirmed it. `exact` needs a
                        // precise source, which is K3.5's.
                        EdgeSource::heuristic(Provenance::TreeSitter),
                    )
                    .at(file.key.path(), reference.line),
                );
            }
        }
        if batch.counts().edges == 0 {
            return Ok(());
        }
        let counts = self.sink.write(&batch)?;
        report.cost.edges += counts.edges;
        Ok(())
    }

    /// Record the names each parsed file could not resolve.
    ///
    /// Written for every parsed file, including the ones with no unresolved
    /// name: the sink removes the file's old entry when the slice is empty, so a
    /// name that was resolved later does not keep answering `cross_file` for the
    /// rest of the workspace's life. The line is not written - the reader only
    /// needs the writer and the name - so `RawReference`'s site and a future
    /// detail do not complicate the row.
    fn write_unresolved(
        &mut self,
        parsed: &[Parsed],
        report: &mut PassReport,
    ) -> Result<(), IndexError> {
        for file in parsed {
            let rows = &file.extraction.unresolved;
            report.unresolved += rows.len();
            self.sink
                .record_unresolved(file.key.project(), file.key.path(), rows)?;
        }
        Ok(())
    }

    /// Mark the dependants of everything that changed stale.
    fn mark_dependants_stale(
        &mut self,
        changed: &[FileKey],
        parsed: &[Parsed],
        report: &mut PassReport,
    ) {
        let fresh: std::collections::BTreeSet<&FileKey> =
            parsed.iter().map(|file| &file.key).collect();
        let mut stale: Vec<FileKey> = Vec::new();
        for key in changed {
            for dependant in self.state.dependants_of(key) {
                // A file parsed in this pass has rows from its current bytes; it
                // is not stale, whatever it imports.
                if fresh.contains(&dependant) {
                    continue;
                }
                self.state.mark_stale(dependant.clone());
                stale.push(dependant);
            }
        }
        stale.sort();
        stale.dedup();
        report.stale = stale;
    }
}

/// Add one node's projected labels to the batch being written.
///
/// A refusal is reported, not raised: the node is still written, and a
/// vocabulary gap must not cost the file its rows. The line names the node and
/// the facet, so the gap can be filled in `.replen/labels.toml` rather than
/// discovered by a query that returns nothing.
fn project_into(
    projector: &dyn LabelProjector,
    facts: &NodeFacts,
    batch: &mut Snapshot,
    report: &mut PassReport,
) {
    match projector.project(facts) {
        Ok(rows) => {
            report.labels += rows.len();
            batch.replace_node_labels(facts.node().clone(), rows);
        }
        Err(error) => {
            // The node is still written, and its old projected labels are
            // cleared: a stale label is worse than none, because it claims a
            // column value the row no longer has. The scope is the projection's
            // facets, not today's terms, so a term retired from the vocabulary is
            // cleared too. The line names the node and the reason so the
            // vocabulary gap can be filled.
            batch.replace_node_labels(facts.node().clone(), Vec::new());
            report
                .unlabelled
                .push(format!("{}: {error}", describe(facts.node())));
        }
    }
}

/// A node in one clause, for the unlabelled report.
fn describe(node: &NodeRef) -> String {
    match node {
        NodeRef::Symbol(symbol) => format!("symbol {symbol}"),
        NodeRef::File { project, path } => format!("file {project}:{path}"),
        NodeRef::Note { path } => format!("note {path}"),
    }
}

/// What a work unit's path turned out to be.
///
/// A watcher reports paths, and a path is not always a file: a directory event
/// says "something below this changed", and a file that was removed between the
/// event and the pass is gone. Each has a different answer, and collapsing them
/// into an `Option` would make a directory look like a deletion.
enum Read {
    /// The file's bytes.
    Bytes(Vec<u8>),
    /// The file is not there.
    Gone,
    /// The path is a directory.
    Directory,
}

/// One file parsed in a pass.
struct Parsed {
    key: FileKey,
    state: FileState,
    extraction: Extraction,
    /// Whether the file's rows must be pruned before it is written again,
    /// because it stopped defining a symbol an upsert cannot remove.
    prune_first: bool,
}

/// The clock the stamp carries, in epoch milliseconds.
///
/// Read here rather than passed in: the stamp is when the pass finished, and a
/// caller that supplied it could date the index to anything. A clock that has
/// gone backwards answers `0`, which reads as "unknown age" rather than as a
/// negative age no reader has a rule for.
fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .ok()
        .and_then(|since| u64::try_from(since.as_millis()).ok())
        .unwrap_or(0)
}

/// The state a parse implies.
fn state_of(extraction: &Extraction, hash: String, language: &str, size: u64) -> FileState {
    let mut state = FileState::new(hash, language, size);
    for symbol in &extraction.symbols {
        if let Ok(reference) = symbol.symbol_ref() {
            state.symbols.insert(reference.key().to_owned());
        }
    }
    for import in &extraction.imports {
        state.imports.insert(import.clone());
    }
    state
}
