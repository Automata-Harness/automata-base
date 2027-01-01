//! The watcher: coalescing, not polling.
//!
//! # Why there is no timer here
//!
//! The tempting design is a thread that asks the filesystem "anything new?"
//! every second. It is wrong three ways: it burns a core, it has a window in
//! which a change is invisible, and it cannot say *what* changed, so every tick
//! has to re-walk or re-stat the tree. `notify` gives the platform's own
//! notification (inotify, `FSEvents`, kqueue, `ReadDirectoryChangesW`) and
//! `notify-debouncer-full` collects a burst into one delivery per path. Nothing
//! in this crate asks a question on a schedule.
//!
//! # Why debouncing is not optional
//!
//! Saving a file in an editor is not one event. It is a temporary file, a
//! rename, a truncate, a write, a close, sometimes a permission change, and the
//! count varies by editor and by filesystem. A build writes thousands of files
//! and then deletes them. So events are coalesced two ways:
//!
//! - **by the debouncer**, which holds events for a short window and delivers
//!   the batch when the window closes;
//! - **by [`Coalescer`]**, which keys the batch by file and keeps one unit per
//!   file. Two hundred events for one file become one work unit, and one batch
//!   holds at most [`WatchSettings::max_pending`] units.
//!
//! The queue is bounded at both ends, and the two bounds are different things. A
//! batch is capped by the coalescer; the number of waiting batches is capped by
//! the channel, which is bounded rather than unbounded, so a batch that arrives
//! while the indexer is already `BATCHES` batches behind is dropped rather
//! than queued. Neither cap alone bounds the queue: a capped batch on an
//! unbounded channel is still an unbounded number of units.
//!
//! A dropped unit is not a lost change: the next pass over the file discovers it
//! by hash, and a full pass discovers everything. The caps are what make that
//! trade available, because an unbounded queue under a storm is a process that
//! dies of memory rather than a process that catches up.
//!
//! # Waiting
//!
//! [`Watcher::next_batch`] blocks until a batch arrives or a deadline passes. A
//! caller that wants to do other work in the meantime holds the receiver and
//! checks it when it has something else to do; a caller that is waiting for the
//! indexer to catch up waits here, with a deadline it chose and can name.
//!
//! # What a watcher cannot promise
//!
//! Two gaps, both of them the platform's rather than this crate's, and both
//! recovered by a pass rather than papered over:
//!
//! - **A file created inside a directory created in the same instant can be
//!   missed.** A recursive watch is added to a new directory a moment after the
//!   directory appears, and a file that arrives before that moment produces no
//!   event. The next full pass discovers it.
//! - **An event is a hint, never a fact.** A save that wrote identical bytes, a
//!   `chmod`, an editor's temporary file: all produce events and none of them
//!   changes what the graph should hold. The pass hashes, and the hash decides.
//!
//! That is why the coalescer's cap can drop units safely: the unit is a reason
//! to look, and a pass that looks at everything is the fallback the design
//! already has.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, SyncSender, TrySendError, sync_channel};
use std::time::Duration;

use crate::replen_core::WORKSPACE_MARKER;
use crate::replen_graph::ProjectKey;
use crate::replen_workspace::Registry;
use notify::RecursiveMode;
use notify_debouncer_full::{
    DebounceEventHandler, DebounceEventResult, DebouncedEvent, Debouncer, RecommendedCache,
    new_debouncer,
};

use crate::replen_index::error::IndexError;
use crate::replen_index::work::{Change, FileKey, WorkBatch, WorkUnit};

/// How many batches may wait for the indexer before one is dropped.
///
/// [`Coalescer`] caps one batch; this caps how many batches are waiting. The
/// product bounds the queue: at the defaults, 16 batches of at most 4096 units
/// is 65 536 file keys - a few megabytes - instead of a channel that grows for
/// as long as the consumer is behind. Sixteen is chosen to be several seconds of
/// work for a pass, so a burst is absorbed rather than dropped, and small enough
/// that the worst case is a bounded allocation rather than a kill.
const BATCHES: usize = 16;

/// How the watcher is configured.
#[derive(Clone, Debug)]
pub struct WatchSettings {
    /// How long the debouncer holds events before delivering them.
    pub debounce: Duration,
    /// The most work units one batch may carry.
    ///
    /// A storm that names more files than this drops the excess, which the next
    /// pass or a full pass recovers. Unbounded is the one setting that turns a
    /// burst into an out-of-memory kill.
    ///
    /// This bounds **one batch**. The number of batches waiting for the indexer
    /// is bounded separately, by `BATCHES`, so the queue is their product.
    pub max_pending: usize,
}

impl Default for WatchSettings {
    fn default() -> Self {
        Self {
            // 250 ms: long enough to swallow an editor's save dance, short enough
            // that a save is indexed before a human looks.
            debounce: Duration::from_millis(250),
            // 4096: a large but finite batch. A monorepo build that rewrites
            // 50 000 files drops 45 904 units and the next full pass picks them
            // up, which is the right trade against a queue that never drains.
            max_pending: 4096,
        }
    }
}

/// Coalesces raw changes into bounded work units.
///
/// Pure: no filesystem, no clock, no thread. That is what lets a test fire five
/// hundred events at it and assert what comes out, without a sleep and without a
/// real watcher.
#[derive(Clone, Debug)]
pub struct Coalescer {
    max_pending: usize,
    pending: BTreeMap<FileKey, Change>,
    dropped: usize,
}

impl Coalescer {
    /// A coalescer that holds at most `max_pending` units.
    #[must_use]
    pub fn new(max_pending: usize) -> Self {
        Self {
            max_pending: max_pending.max(1),
            pending: BTreeMap::new(),
            dropped: 0,
        }
    }

    /// Record one change.
    ///
    /// Returns `false` when the unit was dropped because the queue was full.
    /// Touched wins over Deleted for one file, for the reason
    /// [`WorkBatch::from_units`] gives: re-reading is always safe, and a file
    /// that is really gone is discovered as a deletion by the pass.
    pub fn push(&mut self, key: FileKey, change: Change) -> bool {
        if let Some(decided) = self.pending.get_mut(&key) {
            if change == Change::Touched {
                *decided = Change::Touched;
            }
            return true;
        }
        if self.pending.len() >= self.max_pending {
            self.dropped += 1;
            return false;
        }
        self.pending.insert(key, change);
        true
    }

    /// How many units are waiting.
    #[must_use]
    pub fn len(&self) -> usize {
        self.pending.len()
    }

    /// Whether nothing is waiting.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.pending.is_empty()
    }

    /// How many units have been dropped because the queue was full.
    #[must_use]
    pub const fn dropped(&self) -> usize {
        self.dropped
    }

    /// Take everything that is waiting, as one batch.
    #[must_use]
    pub fn take(&mut self) -> WorkBatch {
        let units =
            std::mem::take(&mut self.pending)
                .into_iter()
                .map(|(key, change)| match change {
                    Change::Touched => WorkUnit::Touched(key),
                    Change::Deleted => WorkUnit::Deleted(key),
                });
        WorkBatch::from_units(units)
    }
}

/// A running watcher over every project root of a workspace.
pub struct Watcher {
    debouncer: Debouncer<notify::RecommendedWatcher, RecommendedCache>,
    batches: Receiver<WorkBatch>,
    roots: Vec<PathBuf>,
    dropped_batches: Arc<AtomicUsize>,
}

impl Watcher {
    /// Watch every project root of `registry`.
    ///
    /// A root is watched, not a fixed list of directories: the projects decide
    /// what is watched exactly as they decide what is walked. A project whose
    /// root is the workspace root - `root = "."`, which this repository's own
    /// `.replen/projects.toml` declares - therefore brings `.replen/` inside a watched
    /// tree, and that is handled per path in `Handler::attribute` rather than
    /// by narrowing the watch. Dropping the path is the right place: the
    /// decision is about what a path *means*, and it is the same decision the
    /// discovery walk makes.
    ///
    /// # Errors
    ///
    /// Returns [`IndexError::Io`] when the platform watcher cannot be created or
    /// a root cannot be watched.
    pub fn start(registry: &Registry, settings: &WatchSettings) -> Result<Self, IndexError> {
        let (sender, batches) = sync_channel(BATCHES);
        let max_pending = settings.max_pending;
        let dropped_batches = Arc::new(AtomicUsize::new(0));
        let handler = Handler {
            projects: registry
                .projects()
                .filter_map(|project| {
                    // The registry's slug rule and the graph's are the same rule
                    // written twice, so a project that loaded always converts.
                    // The `filter_map` is what keeps that a fact rather than an
                    // `unwrap`: a project that somehow did not convert is simply
                    // not watched, and the next full pass indexes it.
                    let key = ProjectKey::parse(project.id().as_str()).ok()?;
                    Some((project.root().to_path_buf(), key))
                })
                .collect(),
            coalescer: Coalescer::new(max_pending),
            sender,
            dropped_batches: Arc::clone(&dropped_batches),
        };
        let mut debouncer =
            new_debouncer(settings.debounce, None, handler).map_err(|error| IndexError::Io {
                path: registry.root().to_path_buf(),
                source: std::io::Error::other(error.to_string()),
            })?;

        let mut roots = Vec::new();
        for project in registry.projects() {
            debouncer
                .watch(project.root(), RecursiveMode::Recursive)
                .map_err(|error| IndexError::Io {
                    path: project.root().to_path_buf(),
                    source: std::io::Error::other(error.to_string()),
                })?;
            roots.push(project.root().to_path_buf());
        }
        Ok(Self {
            debouncer,
            batches,
            roots,
            dropped_batches,
        })
    }

    /// The roots being watched.
    #[must_use]
    pub fn roots(&self) -> &[PathBuf] {
        &self.roots
    }

    /// How many batches were dropped because the queue was full.
    ///
    /// A batch dropped here is not a lost change - the next pass finds it by
    /// hash - but it is a number worth being able to read rather than a silence:
    /// a count that climbs says the indexer is behind by more than `BATCHES`
    /// batches of work, which is a fact about the machine, not about the tree.
    #[must_use]
    pub fn dropped_batches(&self) -> usize {
        self.dropped_batches.load(Ordering::Relaxed)
    }

    /// Wait for the next batch, or give up after `deadline`.
    ///
    /// A blocking wait with a deadline, not a poll: the thread is parked in the
    /// channel until a batch arrives or the deadline expires, so a quiet
    /// workspace costs nothing.
    ///
    /// Three answers are all `None`: an empty batch, a deadline that passes
    /// with no batch, and a disconnected channel. A disconnect means the
    /// debouncer's sender went with the watcher, and a stopped watcher has
    /// nothing to deliver; a timeout means there is nothing to index now.
    /// Nothing on this path can fail, so there is no `Result` around the
    /// answer.
    #[must_use]
    pub fn next_batch(&self, deadline: Duration) -> Option<WorkBatch> {
        match self.batches.recv_timeout(deadline) {
            Ok(batch) if batch.is_empty() => None,
            Ok(batch) => Some(batch),
            Err(RecvTimeoutError::Timeout | RecvTimeoutError::Disconnected) => None,
        }
    }

    /// Stop watching.
    pub fn stop(self) {
        self.debouncer.stop();
    }
}

/// The debouncer's handler: events in, batches out.
struct Handler {
    projects: Vec<(PathBuf, ProjectKey)>,
    coalescer: Coalescer,
    sender: SyncSender<WorkBatch>,
    dropped_batches: Arc<AtomicUsize>,
}

impl DebounceEventHandler for Handler {
    fn handle_event(&mut self, result: DebounceEventResult) {
        let Ok(events) = result else {
            // A watcher error is not a change. The next pass over the tree
            // discovers whatever the error hid, and a full pass discovers
            // everything, so there is nothing to invent here.
            return;
        };
        for event in events {
            self.absorb(&event);
        }
        if self.coalescer.is_empty() {
            return;
        }
        let batch = self.coalescer.take();
        // The channel is bounded, so this is `try_send` rather than `send`: a
        // batch that arrives while the indexer is already `BATCHES` behind is
        // dropped and counted. Dropping is the documented trade - the next pass
        // finds the change by hash - and it is the only alternative to a handler
        // thread that blocks, which would stop draining the platform watcher and
        // hand the backpressure to the kernel's event queue instead.
        match self.sender.try_send(batch) {
            Err(TrySendError::Full(_)) => {
                self.dropped_batches.fetch_add(1, Ordering::Relaxed);
            }
            // A closed receiver means the indexer is gone; the debouncer keeps
            // running until it is dropped, and there is nothing useful to do
            // with a send that fails. A successful send needs no follow-up
            // either.
            Ok(()) | Err(TrySendError::Disconnected(_)) => {}
        }
    }
}

impl Handler {
    /// Fold one debounced event into the coalescer.
    ///
    /// Directory paths are dropped. A directory event says "something changed
    /// below this path", which is not a file the graph can hold: indexing it
    /// would try to read a directory, and a *removed* directory would look like a
    /// removed file. The files inside it produce their own events, and a full
    /// pass is what recovers anything a rename hid.
    fn absorb(&mut self, event: &DebouncedEvent) {
        let change = match event.kind {
            notify::EventKind::Remove(_) => Change::Deleted,
            // `Any` is the platform saying "something happened here" without
            // saying what. Re-reading is the only safe reading of it.
            notify::EventKind::Create(_)
            | notify::EventKind::Modify(_)
            | notify::EventKind::Any
            | notify::EventKind::Access(_) => Change::Touched,
            notify::EventKind::Other => return,
        };
        for path in &event.paths {
            if path.is_dir() {
                continue;
            }
            let Some((key, _)) = self.attribute(path) else {
                continue;
            };
            self.coalescer.push(key, change);
        }
    }

    /// The project and project-relative path a watched path belongs to.
    ///
    /// The longest matching root wins, which is the registry's rule: a file in a
    /// nested project belongs to the inner project, not to its parent.
    ///
    /// # Why a `.replen` component is dropped
    ///
    /// A project may declare `root = "."`, and this workspace's own
    /// `.replen/projects.toml` does. Then the workspace's `.replen/` is not outside
    /// every root: it is *inside* the watched tree, and a graph write under
    /// `.replen/index/` would become a work unit. The indexer would wake because it
    /// had just written, re-index, write again, and never settle - the feedback
    /// loop this whole crate exists to avoid.
    ///
    /// The test is on a **component**, never on a string prefix, and on a
    /// component in **any** position, not only the first. `foo.replen` and
    /// `src/a.replen.rs` are ordinary files and stay. `src/.replen/x.rs` is dropped, and
    /// that is deliberate: discovery walks with `hidden(true)`, so a directory
    /// named `.replen` is never descended into at any depth, and a watcher that
    /// named a file the walk would never yield would hand the pass a path it
    /// cannot reconcile with what it finds. The watcher and the walk agree on
    /// what is project content; `.replen` is derived state in both.
    fn attribute(&self, path: &Path) -> Option<(FileKey, ProjectKey)> {
        let (root, project) = self
            .projects
            .iter()
            .filter(|(root, _)| path.starts_with(root))
            .max_by_key(|(root, _)| root.components().count())?;
        let relative = path.strip_prefix(root).ok()?;
        let mut parts = Vec::new();
        for component in relative.components() {
            match component {
                std::path::Component::Normal(part) => {
                    let part = part.to_str()?;
                    // The workspace's derived-state directory holds the graph,
                    // the session logs and the worktrees, and a project whose
                    // root is the workspace root contains it. Dropping the
                    // component is what stops the graph's own writes from
                    // waking the indexer that made them.
                    if part == WORKSPACE_MARKER {
                        return None;
                    }
                    parts.push(part);
                }
                std::path::Component::CurDir => {}
                _ => return None,
            }
        }
        if parts.is_empty() {
            return None;
        }
        Some((
            FileKey::new(project.clone(), parts.join("/")),
            project.clone(),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(path: &str) -> Result<FileKey, Box<dyn std::error::Error>> {
        Ok(FileKey::new(ProjectKey::parse("core")?, path))
    }

    #[test]
    fn a_storm_for_one_file_is_one_unit() -> Result<(), Box<dyn std::error::Error>> {
        let mut coalescer = Coalescer::new(4096);
        for _ in 0..500 {
            assert!(coalescer.push(key("src/a.rs")?, Change::Touched));
        }
        assert_eq!(coalescer.len(), 1);
        assert_eq!(coalescer.dropped(), 0);
        let batch = coalescer.take();
        assert_eq!(batch.len(), 1);
        assert!(coalescer.is_empty());
        Ok(())
    }

    #[test]
    fn a_storm_across_files_is_capped_and_counted() -> Result<(), Box<dyn std::error::Error>> {
        let mut coalescer = Coalescer::new(64);
        for index in 0..500 {
            coalescer.push(key(&format!("src/{index}.rs"))?, Change::Touched);
        }
        assert_eq!(coalescer.len(), 64);
        assert_eq!(coalescer.dropped(), 436);
        assert_eq!(coalescer.take().len(), 64);
        Ok(())
    }

    #[test]
    fn a_deletion_followed_by_a_write_is_a_write() -> Result<(), Box<dyn std::error::Error>> {
        let mut coalescer = Coalescer::new(16);
        coalescer.push(key("src/a.rs")?, Change::Deleted);
        coalescer.push(key("src/a.rs")?, Change::Touched);
        let batch = coalescer.take();
        assert_eq!(batch.len(), 1);
        assert_eq!(batch.units()[0].change(), Change::Touched);
        Ok(())
    }

    /// The `.replen` rule, without a filesystem: the predicate is a path question,
    /// so a handler built over a fake root answers it directly.
    #[test]
    fn the_workspace_directory_is_not_attributed() -> Result<(), Box<dyn std::error::Error>> {
        let (sender, _batches) = sync_channel(1);
        let handler = Handler {
            projects: vec![(PathBuf::from("/w"), ProjectKey::parse("self")?)],
            coalescer: Coalescer::new(16),
            sender,
            dropped_batches: Arc::new(AtomicUsize::new(0)),
        };
        assert!(
            handler.attribute(Path::new("/w/src/a.rs")).is_some(),
            "project content is attributed"
        );
        assert!(
            handler
                .attribute(
                    &Path::new("/w")
                        .join(WORKSPACE_MARKER)
                        .join("index/graph.db")
                )
                .is_none(),
            "the graph's own write is not work"
        );
        assert!(
            handler
                .attribute(&Path::new("/w/src").join(WORKSPACE_MARKER).join("x.rs"))
                .is_none(),
            "a `.replen` component is dropped at any depth, as the walk drops it"
        );
        assert!(
            handler
                .attribute(Path::new(&format!("/w/foo{WORKSPACE_MARKER}")))
                .is_some(),
            "`.replen` is a component, not a suffix"
        );
        assert!(
            handler
                .attribute(Path::new(&format!("/w/src/a{WORKSPACE_MARKER}.rs")))
                .is_some(),
            "`.replen` is a component, not a substring"
        );
        Ok(())
    }

    /// One debounced event naming `path`.
    fn event(path: &str) -> DebouncedEvent {
        DebouncedEvent::new(
            notify::Event::new(notify::EventKind::Modify(notify::event::ModifyKind::Any))
                .add_path(PathBuf::from(path)),
            std::time::Instant::now(),
        )
    }

    /// The caps, through the handler that applies them.
    ///
    /// This is the real storm guard, and it is here rather than in
    /// `tests/watching.rs` for a measured reason: `notify-debouncer-full`
    /// delivers one event per path inside a window, so a coalescer that kept one
    /// unit per event would look identical from the outside. Driving
    /// [`Handler::handle_event`] directly - no debouncer, no filesystem, no
    /// waiting - is the only way to assert that a storm is capped rather than
    /// queued, and that both caps are counted when they bite.
    #[test]
    fn a_storm_is_capped_at_the_batch_and_at_the_queue() -> Result<(), Box<dyn std::error::Error>> {
        let (sender, batches) = sync_channel(1);
        let dropped_batches = Arc::new(AtomicUsize::new(0));
        let mut handler = Handler {
            projects: vec![(PathBuf::from("/w"), ProjectKey::parse("self")?)],
            coalescer: Coalescer::new(2),
            sender,
            dropped_batches: Arc::clone(&dropped_batches),
        };

        // Five files in one delivery, into a coalescer that holds two: three
        // units are dropped by the batch cap and counted there.
        handler.handle_event(Ok((0..5)
            .map(|index| event(&format!("/w/src/{index}.rs")))
            .collect()));
        assert_eq!(handler.coalescer.dropped(), 3);

        // The first batch of two went into the channel, which holds one. A
        // second batch finds it full and is dropped by the queue cap.
        handler.handle_event(Ok(vec![event("/w/src/x.rs"), event("/w/src/y.rs")]));
        assert_eq!(dropped_batches.load(Ordering::Relaxed), 1);

        // What survived is the first batch, and it is the batch the batch cap
        // allowed: two units, not five.
        let batch = batches.try_recv()?;
        assert_eq!(batch.len(), 2);
        assert!(batches.try_recv().is_err(), "the queue cap held one batch");
        Ok(())
    }
}
