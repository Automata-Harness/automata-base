//! Resuming a session: folding its log, and continuing it.
//!
//! # What a session is
//!
//! `SPEC.md` section 3 makes the daemon the owner of state and the log its only
//! source of truth. A session is therefore not an object that lives in a
//! process: it is a directory holding an append-only log, and everything a
//! process believed about it - the transcript, the plan, the budget, which turn
//! was running - is a fold over that log. A process that dies loses nothing but
//! its own memory, and a process that starts again rebuilds the rest.
//!
//! [`Session::resume`] is that rebuild. It reads the log, folds it exactly as
//! `replen replay` folds it, and reports what it could not restore. It takes no
//! clock, opens no socket, calls no model and starts no kernel: a resume that
//! re-ran the work would be a re-run, not a resume, and the log exists so that
//! it does not have to. This crate does not depend on `replen-provider` at all, so
//! "a resume asks no model" is a property of the manifest before it is a
//! property of the code.
//!
//! # The cursor is the whole of the continuation
//!
//! A resumed session holds the position of the last event it folded. That
//! position is the cause of the next append, and [`Session::append`] refuses to
//! write unless the log still ends where the fold did: a second writer that
//! appended in between would otherwise be skipped, and a resume that silently
//! skipped facts is worse than one that refused. The log the resumed process
//! writes to is the same file the dead one wrote to, not a new one, so
//! `replen replay` over the result still folds one session's whole history.
//!
//! # Refusals
//!
//! A log that cannot be folded is a typed refusal from the store, carried whole
//! by [`ResumeError::Log`]. That covers the shapes that exist: a file that is
//! not a database or whose bytes were cut, a row whose body does not decode, and
//! a log that could not have been produced - a fact naming a session nobody
//! created, a transition leaving a state the item was not in.
//!
//! What the log cannot show is a process killed inside a turn: the rows that
//! landed are whole, so the log is a shorter log rather than a broken one, and
//! the call that never finished is reported as a [`Notice`] rather than guessed
//! at. That is the honest limit of a file with no length header, and it is the
//! reason a resume reports rather than asserts.

use std::path::{Path, PathBuf};

use crate::replen_core::SessionId;
use crate::replen_events::{Actor, EventDraft, Payload, Seq, Timestamp};
use crate::replen_session::error::ResumeError;
use crate::replen_session::namespace::Namespace;
use crate::replen_session::notice::Notice;
use crate::replen_session::transcript::{Entry, Fold, Open};
use crate::replen_store::{
    AppendReceipt, BudgetSummary, LogIdentity, PlanProjection, Projections, SessionSummary, Store,
    StoreError,
};

/// The log's file name inside a session's directory.
///
/// `SPEC.md` section 3 puts the event logs under `<workspace>/<marker>/sessions/`,
/// one directory per session. `replen run` and `replen replay` spell the same name;
/// this constant is what a caller of this crate uses instead of a literal.
pub const LOG_FILE: &str = "events.sqlite";

/// How a resumed session reaches its log after the fold.
enum Log {
    /// The caller supplied the store. It is both the read view and the writer,
    /// and this crate did not resolve or verify the name.
    Supplied(Store),
    /// The log was verified and folded through a read-only copy. The first
    /// append opens a writer through [`Store::open_verified`], which verifies
    /// the log and the `-wal`/`-shm` siblings against the inode the fold read
    /// before SQLite is handed a name.
    Verified {
        /// The inode the verified read pinned.
        identity: LogIdentity,
        /// The writer, opened on the first append.
        writer: Option<Store>,
    },
}

/// A session whose log is open, folded, and ready for the next fact.
pub struct Session {
    id: SessionId,
    log: PathBuf,
    log_handle: Log,
    cursor: Seq,
    projections: Projections,
    fold: Fold,
    namespace: Namespace,
    notices: Vec<Notice>,
}

impl Session {
    /// Resume the session whose log is at `directory/events.sqlite`.
    ///
    /// A directory with no log is [`ResumeError::NoLog`] rather than an empty
    /// session. The distinction is the point: a writer's open creates a log,
    /// and a resume that created one would turn a typo in a session name into
    /// a session that silently exists and has done nothing.
    ///
    /// The fold reads a verified, read-only copy of the log, and nothing beside
    /// it is written: no migration, no WAL, no shared-memory file. The session
    /// directory is pinned with `O_NOFOLLOW`, so a symlink at it is refused with
    /// the writer's own refusal rather than followed here and refused on the
    /// first append. The copy lives under the parent of `directory` **after**
    /// that directory is resolved to its canonical absolute form: a relative
    /// path is resolved once for this choice, so `.`, `..` and the empty path
    /// (the current directory, as the store spells the log relative to it) put
    /// the copy beside the directory rather than inside it. The log keeps the
    /// caller's spelling, so the `O_NOFOLLOW` pin above still sees a symlink at
    /// it. A directory that resolves to the filesystem root has no parent to
    /// hold the copy and is refused, as is one that cannot be resolved. A
    /// session that appends afterwards opens the writer on
    /// [`Session::append`], through [`Store::open_verified`]: the log and the
    /// siblings SQLite derives from its name are verified against the inode
    /// that was folded before the writer exists.
    ///
    /// # Errors
    ///
    /// Returns [`ResumeError::NoLog`] when the directory or its log does not
    /// exist, [`ResumeError::Log`] when the session directory cannot be
    /// resolved or the store refuses to open or fold the log, and
    /// [`ResumeError::UnknownSession`] when the log holds no creation for
    /// `session`.
    pub fn resume(directory: impl AsRef<Path>, session: SessionId) -> Result<Self, ResumeError> {
        let directory = directory.as_ref();
        let log = directory.join(LOG_FILE);
        let scratch = scratch_root(directory)?;

        let reader = match Store::open_verified_read_only(&log, &scratch) {
            Ok(reader) => reader,
            Err(error) => {
                if let StoreError::Io { error: cause, .. } = &error
                    && cause.kind() == std::io::ErrorKind::NotFound
                {
                    return Err(ResumeError::NoLog { path: log });
                }
                return Err(ResumeError::log(&log, error));
            }
        };
        let identity = reader.source_identity().ok_or_else(|| ResumeError::Log {
            path: log.clone(),
            error: StoreError::Integrity {
                detail: String::from("the verified open recorded no identity"),
            },
        })?;
        let (projections, cursor, fold, namespace, notices) =
            fold(&reader, directory, session, &log)?;
        if let Err(error) = reader.close() {
            eprintln!("replen-session: {error}");
        }

        Ok(Self {
            id: session,
            log,
            log_handle: Log::Verified {
                identity,
                writer: None,
            },
            cursor,
            projections,
            fold,
            namespace,
            notices,
        })
    }

    /// Resume a log that is already open.
    ///
    /// `directory` is where the session's other files are: the kernel snapshot
    /// sits beside the log, and an in-memory log has no file of its own, so a
    /// caller that opened one - a test, or a daemon that already holds the
    /// store - names the directory it would have been in.
    ///
    /// This is the caller-supplied form: the store was opened by the caller,
    /// so the name was resolved by the caller and is not verified here. A
    /// reader that starts from a path uses [`Session::resume`].
    ///
    /// # Errors
    ///
    /// Returns [`ResumeError::Log`] when the store refuses to read or fold the
    /// log, and [`ResumeError::UnknownSession`] when the log holds no creation
    /// for `session`.
    pub fn resume_open(
        store: Store,
        directory: impl AsRef<Path>,
        session: SessionId,
    ) -> Result<Self, ResumeError> {
        let directory = directory.as_ref();
        let log = directory.join(LOG_FILE);
        let (projections, cursor, fold, namespace, notices) =
            fold(&store, directory, session, &log)?;
        Ok(Self {
            id: session,
            log,
            log_handle: Log::Supplied(store),
            cursor,
            projections,
            fold,
            namespace,
            notices,
        })
    }

    /// The session this is.
    #[must_use]
    pub const fn id(&self) -> SessionId {
        self.id
    }

    /// The log, as a path.
    #[must_use]
    pub fn log(&self) -> &Path {
        &self.log
    }

    /// The last position folded, which is also the next append's cause.
    #[must_use]
    pub const fn cursor(&self) -> Seq {
        self.cursor
    }

    /// The state the log implies.
    ///
    /// The same value `Store::replay` produces for the same log: a resumed
    /// session and a replay are one fold, not two implementations of one.
    #[must_use]
    pub const fn projections(&self) -> &Projections {
        &self.projections
    }

    /// The transcript: every fact that said something, in log order.
    #[must_use]
    pub fn transcript(&self) -> &[Entry] {
        &self.fold.entries
    }

    /// The plan the log describes.
    #[must_use]
    pub const fn plan(&self) -> &PlanProjection {
        &self.projections.plan
    }

    /// What this session reserved and spent, when it has a budget at all.
    #[must_use]
    pub fn budget(&self) -> Option<&BudgetSummary> {
        self.projections.budget.session(self.id)
    }

    /// This session's own row in the session projection.
    #[must_use]
    pub fn summary(&self) -> Option<&SessionSummary> {
        self.projections.sessions.get(self.id)
    }

    /// The kernel namespace, or the reason there is none.
    #[must_use]
    pub const fn namespace(&self) -> &Namespace {
        &self.namespace
    }

    /// Everything the resume could not restore, in the order it was noticed.
    #[must_use]
    pub fn notices(&self) -> &[Notice] {
        &self.notices
    }

    /// Append one fact to the same log, caused by the cursor.
    ///
    /// Three refusals, and each one protects a property the log has:
    ///
    /// - a fact about another session is [`ResumeError::Foreign`], because one
    ///   directory holds one session;
    /// - a log that moved past the cursor is [`ResumeError::Stale`], because
    ///   appending from a stale fold would skip what arrived;
    /// - a fact the projection would refuse is [`ResumeError::Refused`], and it
    ///   is refused **before** the write, because a log that holds a fact
    ///   replay refuses is a log that can no longer be resumed.
    ///
    /// # Errors
    ///
    /// Returns [`ResumeError::Foreign`] for a fact about another session,
    /// [`ResumeError::Log`] when the writer cannot be opened, the head cannot
    /// be read, or the write fails, [`ResumeError::Stale`] when the log's head
    /// is not the cursor, and [`ResumeError::Refused`] when the projection
    /// refuses the fact.
    pub fn append(
        &mut self,
        actor: Actor,
        ts: Timestamp,
        payload: Payload,
    ) -> Result<AppendReceipt, ResumeError> {
        if let Some(session) = payload.session()
            && session != self.id
        {
            return Err(ResumeError::Foreign {
                session,
                log: self.id,
            });
        }
        let head = self
            .writer()?
            .head()
            .map_err(|error| ResumeError::log(&self.log, error))?;
        if head != Some(self.cursor) {
            return Err(ResumeError::Stale {
                cursor: self.cursor,
                head,
            });
        }
        let seq = self
            .cursor
            .next()
            .map_err(|error| ResumeError::log(&self.log, StoreError::from(error)))?;
        let draft = EventDraft::new(ts, actor, payload).caused_by(self.cursor);
        let event = draft.clone().at(seq);

        // Fold first, write second. The clone is the cost of the rule that a
        // log never holds a fact its own projections refuse.
        let mut projections = self.projections.clone();
        projections
            .apply(&event)
            .map_err(|error| ResumeError::Refused { error })?;

        let receipt = self
            .writer()?
            .append(&draft)
            .map_err(|error| ResumeError::log(&self.log, error))?;
        if !receipt.duplicate {
            self.projections = projections;
            self.cursor = receipt.seq;
            self.fold.apply(&event);
            self.notices = self.notices_now();
        }
        Ok(receipt)
    }

    /// The store an append writes through.
    ///
    /// A caller-supplied store is used as it is. A log folded through the
    /// verified read-only open is reopened here, on the first append, by
    /// [`Store::open_verified`]: it resolves the log and the `-wal`/`-shm`
    /// siblings SQLite derives from its name once, through a descriptor on the
    /// session directory, and refuses a link at any of them before SQLite is
    /// handed anything. The write lands on the inode this session folded, or it
    /// does not happen.
    fn writer(&mut self) -> Result<&mut Store, ResumeError> {
        match &mut self.log_handle {
            Log::Supplied(store) => Ok(store),
            Log::Verified { identity, writer } => {
                if writer.is_none() {
                    let path = self.log.clone();
                    let opened = Store::open_verified(&path, *identity)
                        .map_err(|error| ResumeError::log(&path, error))?;
                    *writer = Some(opened);
                }
                writer.as_mut().ok_or_else(|| ResumeError::Log {
                    path: self.log.clone(),
                    error: StoreError::Moved {
                        path: self.log.clone(),
                    },
                })
            }
        }
    }

    /// Rebuild the notice list from the fold and the namespace.
    ///
    /// The kernel's loss does not change when a fact is appended, and the open
    /// calls do, so the list is rebuilt rather than patched: a list with one
    /// half updated is how a notice goes missing.
    fn notices_now(&self) -> Vec<Notice> {
        let mut notices = kernel_notice(self.id, &self.namespace);
        notices.extend(unfinished(&self.fold));
        notices
    }
}

/// Fold one log into the state a session resumes.
///
/// One read of the log, then two folds over the same rows: the projections,
/// which are what `Store::replay` produces, and the transcript, which is what a
/// resume restores. Reading twice would let a writer in between make the two
/// disagree.
fn fold(
    store: &Store,
    directory: &Path,
    session: SessionId,
    log: &Path,
) -> Result<(Projections, Seq, Fold, Namespace, Vec<Notice>), ResumeError> {
    let events = store
        .read_all()
        .map_err(|error| ResumeError::log(log, error))?;
    let projections = Projections::rebuild(&events)
        .map_err(|error| ResumeError::log(log, StoreError::from(error)))?;
    let cursor = projections
        .head()
        .ok_or(ResumeError::UnknownSession { session })?;
    if projections.sessions.get(session).is_none() {
        return Err(ResumeError::UnknownSession { session });
    }

    let mut fold = Fold::default();
    for event in &events {
        fold.apply(event);
    }
    let namespace = Namespace::read(directory);
    let mut notices = kernel_notice(session, &namespace);
    notices.extend(unfinished(&fold));
    Ok((projections, cursor, fold, namespace, notices))
}

/// The scratch root a session's verified read lives under.
///
/// A session directory is `<state>/sessions/<id>`, so its parent is the state
/// directory the caller already chose for the session. The store is handed that
/// root and resolves nothing from the environment. The parent is taken from the
/// directory's **canonical absolute form**, never from its relative spelling:
/// `.`, `..` and the empty path all have an empty or inside parent when read
/// lexically, and the old `.` fallback put the read-only copy inside the
/// directory being read. The empty path names the current directory exactly as
/// the log's own relative name does, so it resolves like `.`.
///
/// A relative path therefore resolves to its canonical form or is refused with
/// it named: a path that is not there is [`ResumeError::NoLog`] (the log it
/// names is not there either), and any other resolution failure is a
/// [`ResumeError::Log`] naming the directory and the host's error. The
/// filesystem root is refused as well: it has no parent, and every copy would
/// be inside the directory being read.
fn scratch_root(directory: &Path) -> Result<PathBuf, ResumeError> {
    let log = directory.join(LOG_FILE);
    // `Path::new("")` is not a directory to `canonicalize`, but the store sees
    // it as one: `directory.join(LOG_FILE)` is a relative name, so the session
    // it reads is the current directory. Resolve that directory rather than
    // invent a parent for a name that has none.
    let named = if directory.as_os_str().is_empty() {
        Path::new(".")
    } else {
        directory
    };
    let resolved = std::fs::canonicalize(named).map_err(|error| {
        if error.kind() == std::io::ErrorKind::NotFound {
            ResumeError::NoLog { path: log.clone() }
        } else {
            ResumeError::Log {
                path: log.clone(),
                error: StoreError::Io {
                    path: directory.to_path_buf(),
                    error,
                },
            }
        }
    })?;
    match resolved.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => Ok(parent.to_path_buf()),
        _ => Err(ResumeError::Log {
            path: log,
            error: StoreError::Io {
                path: directory.to_path_buf(),
                error: std::io::Error::new(
                    std::io::ErrorKind::InvalidInput,
                    "the session directory is the filesystem root: every path, \
                     including a private copy, is inside it",
                ),
            },
        }),
    }
}

/// The kernel's loss as a notice, when it is lost.
fn kernel_notice(session: SessionId, namespace: &Namespace) -> Vec<Notice> {
    match namespace {
        Namespace::Lost { why } => vec![Notice::KernelLost {
            session,
            why: why.clone(),
        }],
        Namespace::Snapshot { .. } => Vec::new(),
    }
}

/// The calls that started and never finished.
fn unfinished(fold: &Fold) -> Vec<Notice> {
    fold.open
        .iter()
        .map(|open| match open {
            Open::Model { seq, run } => Notice::ModelCallUnfinished {
                seq: *seq,
                run: *run,
            },
            Open::Tool { seq, run, tool } => Notice::ToolCallUnfinished {
                seq: *seq,
                run: *run,
                tool: tool.clone(),
            },
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::replen_core::RunId;
    use crate::replen_events::kinds;
    use crate::replen_session::fixture::Fixture;
    use crate::replen_session::namespace::SNAPSHOT_FILE;
    use std::os::unix::fs::MetadataExt as _;

    type Fallible = Result<(), Box<dyn std::error::Error>>;

    /// A relative path some test computes from the working directory.
    type Relative = Result<PathBuf, Box<dyn std::error::Error>>;

    fn session() -> Result<SessionId, Box<dyn std::error::Error>> {
        Ok(SessionId::parse("sess_0000000000000000000000000a")?)
    }

    fn other_session() -> Result<SessionId, Box<dyn std::error::Error>> {
        Ok(SessionId::parse("sess_0000000000000000000000000b")?)
    }

    fn run() -> Result<RunId, Box<dyn std::error::Error>> {
        Ok(RunId::parse("run_0000000000000000000000000a")?)
    }

    fn ts() -> Timestamp {
        Timestamp::from_millis(1_700_000_000_000)
    }

    fn append(
        store: &mut Store,
        actor: Actor,
        payload: Payload,
        cause: Option<Seq>,
    ) -> Result<Seq, Box<dyn std::error::Error>> {
        let mut draft = EventDraft::new(ts(), actor, payload);
        if let Some(cause) = cause {
            draft = draft.caused_by(cause);
        }
        Ok(store.append(&draft)?.seq)
    }

    /// A session that was working when the process died.
    ///
    /// The last fact is a `model_call.started` with no finish, which is exactly
    /// what a kill inside a turn leaves behind: the rows that landed are whole,
    /// and the call they belong to never returned.
    fn died_mid_turn(store: &mut Store) -> Result<SessionId, Box<dyn std::error::Error>> {
        let session = session()?;
        let run = run()?;
        let mut cause = Some(append(
            store,
            Actor::User,
            Payload::SessionCreated {
                session,
                title: String::from("first light"),
            },
            None,
        )?);
        for (actor, payload) in [
            (
                Actor::User,
                Payload::PromptSubmitted {
                    session,
                    run,
                    text: String::from("list the files"),
                },
            ),
            (
                Actor::Model {
                    model: String::from("mock-model"),
                },
                Payload::ModelCallStarted {
                    run,
                    provider: String::from("mock"),
                    model: String::from("mock-model"),
                },
            ),
        ] {
            cause = Some(append(store, actor, payload, cause)?);
        }
        Ok(session)
    }

    #[test]
    fn kill_and_resume_rebuilds_the_transcript_and_the_namespace() -> Fallible {
        let fixture = Fixture::new("kill-and-resume")?;
        let directory = fixture.path();
        let session = {
            let mut store = Store::open(directory.join(LOG_FILE))?;
            let session = died_mid_turn(&mut store)?;
            // The turn finishes, so this session lost nothing: it is the case
            // the other tests are contrasted with.
            let head = store.head()?.ok_or("the log has a head")?;
            append(
                &mut store,
                Actor::Model {
                    model: String::from("mock-model"),
                },
                Payload::ModelCallFinished {
                    run: run()?,
                    provider: String::from("mock"),
                    model: String::from("mock-model"),
                    input_tokens: 120,
                    output_tokens: 30,
                    stop_reason: String::from("stop"),
                },
                Some(head),
            )?;
            // The process goes away here. Nothing is flushed by hand: the store
            // commits each append, which is the property `replen-store`'s crash
            // test holds and the reason a resume can trust what it finds.
            session
        };
        std::fs::write(directory.join(SNAPSHOT_FILE), b"pickled names")?;

        let resumed = Session::resume(directory, session)?;
        assert_eq!(resumed.id(), session);
        assert_eq!(resumed.log(), directory.join(LOG_FILE));
        assert_eq!(resumed.cursor(), Seq::new(4)?);
        assert_eq!(
            resumed
                .transcript()
                .iter()
                .map(Entry::kind)
                .collect::<Vec<_>>(),
            [kinds::PROMPT_SUBMITTED, kinds::MODEL_CALL_FINISHED]
        );
        assert!(
            resumed.namespace().is_snapshot(),
            "the snapshot beside the log is the one the next run restores"
        );
        assert!(
            resumed.notices().is_empty(),
            "nothing was lost, so nothing is reported: {:?}",
            resumed.notices()
        );
        Ok(())
    }

    #[test]
    fn kill_and_resume_continues_the_same_log() -> Fallible {
        let fixture = Fixture::new("kill-and-continue")?;
        let directory = fixture.path();
        let session = {
            let mut store = Store::open(directory.join(LOG_FILE))?;
            died_mid_turn(&mut store)?
        };

        let mut resumed = Session::resume(directory, session)?;
        let cursor = resumed.cursor();
        let receipt = resumed.append(Actor::System, ts(), Payload::SessionResumed { session })?;
        assert_eq!(
            receipt.seq,
            cursor.next()?,
            "the next append follows the cursor"
        );
        assert!(!receipt.duplicate);
        assert_eq!(resumed.cursor(), receipt.seq);
        let fingerprint = resumed.projections().fingerprint();
        drop(resumed);

        // Same file, not a new one: a second process reads the whole history.
        let store = Store::open(directory.join(LOG_FILE))?;
        let events = store.read_all()?;
        assert_eq!(events.len(), 4);
        let last = events.last().ok_or("the log holds the append")?;
        assert_eq!(last.seq, receipt.seq);
        assert_eq!(last.kind(), kinds::SESSION_RESUMED);
        assert_eq!(
            last.causation,
            Some(cursor),
            "the appended fact is caused by the position it followed"
        );
        assert_eq!(store.replay()?.fingerprint(), fingerprint);
        Ok(())
    }

    #[test]
    fn kill_and_resume_names_the_call_the_process_died_inside() -> Fallible {
        let fixture = Fixture::new("kill-and-name")?;
        let directory = fixture.path();
        let session = {
            let mut store = Store::open(directory.join(LOG_FILE))?;
            died_mid_turn(&mut store)?
        };

        let resumed = Session::resume(directory, session)?;
        let notices = resumed.notices();
        assert_eq!(notices.len(), 2, "unexpected: {notices:?}");
        let unfinished = notices
            .iter()
            .find(|notice| matches!(notice, Notice::ModelCallUnfinished { .. }))
            .ok_or("the call that never finished must be named")?;
        assert!(
            unfinished.to_string().contains(kinds::MODEL_CALL_STARTED),
            "{unfinished}"
        );
        assert!(
            unfinished.to_string().contains(&run()?.to_string()),
            "{unfinished}"
        );
        Ok(())
    }

    #[test]
    fn a_directory_with_no_log_is_refused_and_nothing_is_created() -> Fallible {
        let fixture = Fixture::new("no-log")?;
        let refused = Session::resume(fixture.path(), session()?);
        assert!(
            matches!(refused, Err(ResumeError::NoLog { .. })),
            "unexpected: {:?}",
            refused.err()
        );
        assert!(
            !fixture.path().join(LOG_FILE).exists(),
            "a resume must not create the log it was looking for"
        );
        Ok(())
    }

    #[test]
    fn a_session_directory_of_dot_resolves_the_copy_outside_it() -> Fallible {
        // `.` used to take the `_ => "."` fallback, which is the directory
        // being read. It is resolved to its canonical form first, so the parent
        // is a real directory beside it rather than the session itself.
        let dot = std::fs::canonicalize(".")?;
        let scratch = scratch_root(Path::new("."))?;
        let parent = dot.parent().ok_or("the test's working directory is /")?;
        assert_eq!(scratch, parent);
        assert!(scratch.is_absolute(), "{}", scratch.display());
        assert!(
            !scratch.starts_with(&dot),
            "the copy would land inside the session: {}",
            scratch.display()
        );
        Ok(())
    }

    #[test]
    fn a_session_directory_of_dotdot_resolves_the_copy_outside_it() -> Fallible {
        // `..` is the shape the lexical fallback got subtly wrong: `.` is
        // inside `..`, so the copy landed in the directory being read.
        let parent = std::fs::canonicalize("..")?;
        let scratch = scratch_root(Path::new(".."))?;
        let grandparent = parent.parent().ok_or("the test's parent is /")?;
        assert_eq!(scratch, grandparent);
        assert!(scratch.is_absolute(), "{}", scratch.display());
        assert!(
            !scratch.starts_with(&parent),
            "the copy would land inside the session: {}",
            scratch.display()
        );
        Ok(())
    }

    #[test]
    fn an_empty_session_directory_resolves_the_copy_outside_the_current_directory() -> Fallible {
        // The empty path is how a relative log name spells the current
        // directory: `"".join(LOG_FILE)` is `events.sqlite`. It must resolve
        // like `.`, not fall back to a `.` that is the directory being read.
        let cwd = std::fs::canonicalize(".")?;
        let scratch = scratch_root(Path::new(""))?;
        let parent = cwd.parent().ok_or("the test's working directory is /")?;
        assert_eq!(scratch, parent);
        assert!(scratch.is_absolute(), "{}", scratch.display());
        assert!(
            !scratch.starts_with(&cwd),
            "the copy would land inside the session: {}",
            scratch.display()
        );
        Ok(())
    }

    #[test]
    fn a_session_directory_at_the_filesystem_root_is_refused() {
        // There is no directory beside `/`, and every copy would be inside the
        // session. The refusal is typed and names the directory it refused.
        let refused = scratch_root(Path::new("/"));
        let Err(ResumeError::Log { path, error }) = refused else {
            panic!("the root must be refused: {refused:?}");
        };
        assert_eq!(path, Path::new("/").join(LOG_FILE));
        assert!(
            matches!(&error, StoreError::Io { path: named, .. } if named == Path::new("/")),
            "unexpected: {error:?}"
        );
    }

    /// The relative path from the process's working directory to `path`.
    ///
    /// The test does not change the working directory: a `chdir` is
    /// process-wide, and other tests run on other threads. The fixture lives
    /// outside the checkout, so the path walks up from the crate directory and
    /// down into the fixture's root.
    fn relative_to_current_dir(path: &Path) -> Relative {
        let cwd = std::env::current_dir()?;
        let mut from = cwd.components().peekable();
        let mut to = path.components().peekable();
        while from.peek().is_some() && from.peek() == to.peek() {
            from.next();
            to.next();
        }
        let mut relative = PathBuf::new();
        for _ in from {
            relative.push("..");
        }
        for component in to {
            relative.push(component);
        }
        Ok(relative)
    }

    #[test]
    fn a_relative_session_directory_is_resolved_before_the_copy_is_placed() -> Fallible {
        // A relative session path is resolved to its canonical form for the
        // scratch choice; a lexical parent is not enough, because `..` and an
        // intermediate symlink can put that parent inside the directory read.
        let fixture = Fixture::new("relative-session")?;
        let directory = fixture.path();
        let session = {
            let mut store = Store::open(directory.join(LOG_FILE))?;
            died_mid_turn(&mut store)?
        };
        let canonical = std::fs::canonicalize(directory)?;
        let relative = relative_to_current_dir(directory)?;
        assert!(
            !relative.is_absolute(),
            "the probe must be relative: {}",
            relative.display()
        );

        let scratch = scratch_root(&relative)?;
        assert_eq!(
            scratch,
            canonical.parent().ok_or("the fixture's parent is /")?
        );
        assert!(
            !scratch.starts_with(&canonical),
            "the copy would land inside the session: {}",
            scratch.display()
        );

        let mut before: Vec<_> = std::fs::read_dir(directory)?
            .map(|entry| Ok(entry?.file_name()))
            .collect::<Result<Vec<_>, std::io::Error>>()?;
        before.sort();
        let resumed = Session::resume(&relative, session)?;
        assert_eq!(
            resumed.log(),
            relative.join(LOG_FILE),
            "the log keeps the caller's spelling, so the store still pins it"
        );
        assert_eq!(resumed.cursor(), Seq::new(3)?, "the log was folded");
        drop(resumed);
        let mut after: Vec<_> = std::fs::read_dir(directory)?
            .map(|entry| Ok(entry?.file_name()))
            .collect::<Result<Vec<_>, std::io::Error>>()?;
        after.sort();
        assert_eq!(after, before, "the copy landed inside the session");
        Ok(())
    }

    #[test]
    fn the_scratch_root_is_the_directory_beside_the_session() -> Fallible {
        let fixture = Fixture::new("scratch-absolute")?;
        let directory = fixture.path().join("sessions").join("one");
        std::fs::create_dir_all(&directory)?;
        let canonical = std::fs::canonicalize(&directory)?;
        assert_eq!(
            scratch_root(&directory)?,
            canonical.parent().ok_or("the fixture's parent is /")?
        );
        Ok(())
    }

    #[test]
    fn a_session_directory_that_is_not_there_is_still_no_log() -> Fallible {
        // Resolution must not turn the friendly `NoLog` of a missing directory
        // into a different refusal: the log it names is missing for the same
        // reason.
        let fixture = Fixture::new("scratch-missing")?;
        let missing = fixture.path().join("sessions").join("gone");
        let refused = scratch_root(&missing);
        assert!(
            matches!(&refused, Err(ResumeError::NoLog { path }) if path == &missing.join(LOG_FILE)),
            "unexpected: {refused:?}"
        );
        Ok(())
    }

    #[test]
    fn a_resume_leaves_the_log_and_its_siblings_untouched() -> Fallible {
        // A resume reads; it does not migrate, create a WAL, or touch the log.
        // The directory is compared by name as well as the log by bytes, so a
        // `-wal` or `-shm` SQLite would have created shows up as a failure.
        let fixture = Fixture::new("resume-quiet")?;
        let directory = fixture.path();
        let session = {
            let mut store = Store::open(directory.join(LOG_FILE))?;
            died_mid_turn(&mut store)?
        };
        let log = directory.join(LOG_FILE);
        let before = std::fs::read(&log)?;
        let mut names: Vec<_> = std::fs::read_dir(directory)?
            .map(|entry| Ok(entry?.file_name()))
            .collect::<Result<Vec<_>, std::io::Error>>()?;
        names.sort();

        let resumed = Session::resume(directory, session)?;
        assert_eq!(resumed.cursor(), Seq::new(3)?);
        drop(resumed);

        assert_eq!(std::fs::read(&log)?, before, "the log was written");
        let mut after: Vec<_> = std::fs::read_dir(directory)?
            .map(|entry| Ok(entry?.file_name()))
            .collect::<Result<Vec<_>, std::io::Error>>()?;
        after.sort();
        assert_eq!(after, names, "a resume created a file beside the log");
        Ok(())
    }

    #[test]
    fn a_resume_sees_a_committed_row_still_in_the_wal() -> Fallible {
        // A process that died inside a turn leaves committed rows in the WAL.
        // The verified read copies the `-wal` bytes, because a pinned
        // descriptor cannot see them and a resume that missed them would fold
        // a stale log.
        let fixture = Fixture::new("resume-wal")?;
        let directory = fixture.path();
        let mut writer = Store::open(directory.join(LOG_FILE))?;
        let session = died_mid_turn(&mut writer)?;
        let wal = directory.join(format!("{LOG_FILE}-wal"));
        assert!(
            std::fs::metadata(&wal)?.len() > 0,
            "the rows are in the WAL"
        );

        let resumed = Session::resume(directory, session)?;
        assert_eq!(resumed.cursor(), Seq::new(3)?, "the WAL rows were folded");
        assert_eq!(
            resumed.summary().map(|summary| summary.title.as_str()),
            Some("first light")
        );
        drop(resumed);
        drop(writer);
        Ok(())
    }

    #[test]
    fn a_symlink_at_the_log_is_refused_and_the_decoy_is_untouched() -> Fallible {
        let fixture = Fixture::new("resume-symlink")?;
        let directory = fixture.path();
        let log = directory.join(LOG_FILE);
        {
            let mut store = Store::open(&log)?;
            died_mid_turn(&mut store)?;
        }
        let decoy = decoy_log(&directory.join("decoy.sqlite"))?;
        let before = std::fs::read(&decoy)?;
        std::fs::remove_file(&log)?;
        std::os::unix::fs::symlink(&decoy, &log)?;

        let refused = Session::resume(directory, session()?);
        let Err(ResumeError::Log { path, error }) = refused else {
            return Err("a symlinked log must be refused".into());
        };
        assert_eq!(path, log);
        assert!(
            matches!(&error, StoreError::Symlink { path: named } if *named == log),
            "unexpected: {error}"
        );
        assert!(
            error.to_string().contains(&log.display().to_string()),
            "the refusal names the path: {error}"
        );
        assert_eq!(std::fs::read(&decoy)?, before, "the decoy was written");
        Ok(())
    }

    #[test]
    fn a_hardlink_at_the_log_is_refused_and_the_decoy_is_untouched() -> Fallible {
        let fixture = Fixture::new("resume-hardlink")?;
        let directory = fixture.path();
        let log = directory.join(LOG_FILE);
        {
            let mut store = Store::open(&log)?;
            died_mid_turn(&mut store)?;
        }
        let decoy = decoy_log(&directory.join("decoy.sqlite"))?;
        let before = std::fs::read(&decoy)?;
        std::fs::remove_file(&log)?;
        std::fs::hard_link(&decoy, &log)?;

        let refused = Session::resume(directory, session()?);
        let Err(ResumeError::Log { path, error }) = refused else {
            return Err("a hardlinked log must be refused".into());
        };
        assert_eq!(path, log);
        assert!(
            matches!(&error, StoreError::Linked { path: named, links } if *named == log && *links == 2),
            "unexpected: {error}"
        );
        assert_eq!(std::fs::read(&decoy)?, before, "the decoy was written");
        Ok(())
    }

    #[test]
    fn a_fifo_at_the_log_is_refused() -> Fallible {
        let fixture = Fixture::new("resume-fifo")?;
        let directory = fixture.path();
        let log = directory.join(LOG_FILE);
        let status = std::process::Command::new("mkfifo").arg(&log).status()?;
        assert!(status.success(), "mkfifo is coreutils");

        let refused = Session::resume(directory, session()?);
        let Err(ResumeError::Log { path, error }) = refused else {
            return Err("a FIFO at the log must be refused".into());
        };
        assert_eq!(path, log);
        assert!(
            matches!(&error, StoreError::NotAFile { path: named } if *named == log),
            "unexpected: {error}"
        );
        Ok(())
    }

    #[test]
    fn a_symlink_at_the_wal_is_refused_before_the_log_is_read() -> Fallible {
        // The main name is the host's own regular file; the sibling is the
        // plant. A reader that verified only the log would follow this.
        let fixture = Fixture::new("resume-wal-symlink")?;
        let directory = fixture.path();
        let log = directory.join(LOG_FILE);
        let session = {
            let mut store = Store::open(&log)?;
            died_mid_turn(&mut store)?
        };
        let decoy = decoy_log(&directory.join("decoy.sqlite"))?;
        let before = std::fs::read(&decoy)?;
        let wal = directory.join(format!("{LOG_FILE}-wal"));
        std::os::unix::fs::symlink(&decoy, &wal)?;

        let refused = Session::resume(directory, session);
        let Err(ResumeError::Log { path, error }) = refused else {
            return Err("a symlinked WAL must be refused".into());
        };
        assert_eq!(path, log);
        assert!(
            matches!(&error, StoreError::Symlink { path: named } if *named == wal),
            "unexpected: {error}"
        );
        assert!(
            error.to_string().contains(&wal.display().to_string()),
            "the refusal names the sibling: {error}"
        );
        assert_eq!(std::fs::read(&decoy)?, before, "the decoy was written");
        Ok(())
    }

    /// One of the three shapes a cell can leave at a name in a session
    /// directory.
    #[derive(Clone, Copy, Debug)]
    enum Plant {
        Symlink,
        Hardlink,
        Fifo,
    }

    impl Plant {
        fn name(self) -> &'static str {
            match self {
                Self::Symlink => "symlink",
                Self::Hardlink => "hardlink",
                Self::Fifo => "fifo",
            }
        }

        fn plant(self, at: &Path, decoy: &Path) -> Fallible {
            match self {
                Self::Symlink => std::os::unix::fs::symlink(decoy, at)?,
                Self::Hardlink => {
                    std::fs::hard_link(decoy, at)?;
                }
                Self::Fifo => {
                    let status = std::process::Command::new("mkfifo").arg(at).status()?;
                    assert!(status.success(), "mkfifo is coreutils");
                }
            }
            Ok(())
        }

        fn offered(self, error: &StoreError, at: &Path) -> bool {
            match (self, error) {
                (Self::Symlink, StoreError::Symlink { path: named })
                | (Self::Fifo, StoreError::NotAFile { path: named }) => named == at,
                (Self::Hardlink, StoreError::Linked { path: named, links }) => {
                    named == at && *links == 2
                }
                _ => false,
            }
        }
    }

    #[test]
    fn a_link_at_a_sibling_is_refused_on_the_first_append() -> Fallible {
        // The fold reads a copy, so the host's `-wal` and `-shm` are not the
        // names SQLite opened; the first append is when it opens them. A link
        // planted between the resume and that append aims the write at the
        // decoy, and the writer has to refuse before SQLite is handed a name.
        for suffix in ["-wal", "-shm"] {
            for plant in [Plant::Symlink, Plant::Hardlink, Plant::Fifo] {
                let fixture = Fixture::new(&format!("append{suffix}-{}", plant.name()))?;
                let directory = fixture.path();
                let log = directory.join(LOG_FILE);
                let session = {
                    let mut store = Store::open(&log)?;
                    died_mid_turn(&mut store)?
                };
                let mut resumed = Session::resume(directory, session)?;
                let sibling = directory.join(format!("{LOG_FILE}{suffix}"));
                assert!(
                    std::fs::symlink_metadata(&sibling).is_err(),
                    "{suffix} exists before the plant, so this probe would prove nothing"
                );
                let decoy = decoy_log(&directory.join("decoy.sqlite"))?;
                let before = std::fs::read(&decoy)?;
                let folded = std::fs::metadata(&log)?;
                plant.plant(&sibling, &decoy)?;

                let refused =
                    resumed.append(Actor::System, ts(), Payload::SessionResumed { session });
                let label = format!("{suffix} {}", plant.name());
                let Err(ResumeError::Log { path, error }) = refused else {
                    return Err(format!("{label}: the append was not refused").into());
                };
                assert_eq!(path, log, "{label}");
                assert!(
                    plant.offered(&error, &sibling),
                    "{label}: unexpected {error}"
                );
                assert!(
                    error.to_string().contains(&sibling.display().to_string()),
                    "{label}: the refusal names the sibling: {error}"
                );
                assert_eq!(
                    std::fs::read(&decoy)?,
                    before,
                    "{label}: the write landed on the decoy"
                );

                // The host's log is the inode this session folded, and it did
                // not grow: the refusal came before the write. The plant is
                // removed first because SQLite opens `-wal`/`-shm` by name on
                // the next open, and a FIFO there is not a reason to skip the
                // assertion.
                let after = std::fs::metadata(&log)?;
                assert_eq!(
                    (after.dev(), after.ino()),
                    (folded.dev(), folded.ino()),
                    "{label}: the append replaced the log"
                );
                drop(resumed);
                std::fs::remove_file(&sibling)?;
                assert_eq!(
                    Store::open(&log)?.len()?,
                    3,
                    "{label}: the refused fact reached the log"
                );
            }
        }
        Ok(())
    }

    #[test]
    fn the_first_append_lands_in_the_log_the_fold_read() -> Fallible {
        // The fold reads a copy of the log, and the copy is deleted. The append
        // must not write it or a new file: the host's inode is the one written,
        // and the row is visible to a second connection while the writer is
        // still open, which is only true if the `-wal` SQLite wrote is the one
        // beside the host's log.
        let fixture = Fixture::new("append-host-inode")?;
        let directory = fixture.path();
        let log = directory.join(LOG_FILE);
        let session = {
            let mut store = Store::open(&log)?;
            died_mid_turn(&mut store)?
        };
        let folded = std::fs::metadata(&log)?;
        let mut resumed = Session::resume(directory, session)?;

        let receipt = resumed.append(Actor::System, ts(), Payload::SessionResumed { session })?;
        assert!(!receipt.duplicate);
        let after = std::fs::metadata(&log)?;
        assert_eq!(
            (after.dev(), after.ino()),
            (folded.dev(), folded.ino()),
            "the append wrote a different inode"
        );

        let reader = Store::open(&log)?;
        assert_eq!(
            reader.len()?,
            4,
            "the appended fact is not in the host's log"
        );
        assert_eq!(reader.head()?, Some(receipt.seq));
        Ok(())
    }

    /// A valid log holding one session creation, for a probe to aim at.
    fn decoy_log(path: &Path) -> Result<PathBuf, Box<dyn std::error::Error>> {
        let mut store = Store::open(path)?;
        let draft = EventDraft::new(
            ts(),
            Actor::User,
            Payload::SessionCreated {
                session: session()?,
                title: String::from("the decoy"),
            },
        );
        store.append(&draft)?;
        Ok(path.to_path_buf())
    }

    #[test]
    fn a_resume_writes_nothing_to_the_log() -> Fallible {
        // The literal form of "a resume asks no model": the log is byte for
        // byte the same rows afterwards, so no call was recorded either.
        let fixture = Fixture::new("resume-writes-nothing")?;
        let directory = fixture.path();
        let session = {
            let mut store = Store::open(directory.join(LOG_FILE))?;
            died_mid_turn(&mut store)?
        };
        let before = Store::open(directory.join(LOG_FILE))?.read_all()?;

        let resumed = Session::resume(directory, session)?;
        assert_eq!(resumed.projections().audit.len(), before.len());
        drop(resumed);

        let after = Store::open(directory.join(LOG_FILE))?.read_all()?;
        assert_eq!(after, before, "a resume appended nothing");
        Ok(())
    }

    #[test]
    fn a_log_truncated_on_disk_is_a_typed_refusal() -> Fallible {
        // Not a kill inside a turn - that leaves whole rows and is named as an
        // unfinished call - but a file whose bytes were cut: the database is
        // unreadable, and the refusal has to say which file rather than
        // panicking or folding half a log.
        let fixture = Fixture::new("truncated")?;
        let directory = fixture.path();
        let session = {
            let mut store = Store::open(directory.join(LOG_FILE))?;
            died_mid_turn(&mut store)?
        };
        let log = directory.join(LOG_FILE);
        let length = std::fs::metadata(&log)?.len();
        assert!(length > 2_048, "the log is {length} bytes");
        let file = std::fs::OpenOptions::new().write(true).open(&log)?;
        file.set_len(length / 2)?;
        drop(file);

        let refused = Session::resume(directory, session);
        let Err(ResumeError::Log { path, .. }) = refused else {
            return Err("a truncated log must be refused".into());
        };
        assert_eq!(path, log);
        Ok(())
    }

    #[test]
    fn a_log_that_is_not_a_database_is_a_typed_refusal() -> Fallible {
        let fixture = Fixture::new("corrupt")?;
        let log = fixture.path().join(LOG_FILE);
        std::fs::write(&log, b"this is not a database")?;

        let refused = Session::resume(fixture.path(), session()?);
        let Err(ResumeError::Log { path, error }) = refused else {
            return Err("a corrupt log must be refused".into());
        };
        assert_eq!(path, log);
        assert!(
            !error.to_string().is_empty(),
            "the store's refusal is carried whole"
        );
        let message = ResumeError::log(&path, error).to_string();
        assert!(message.contains(&log.display().to_string()), "{message}");
        Ok(())
    }

    #[test]
    fn a_log_that_could_not_have_been_produced_is_refused() -> Fallible {
        // A fact naming a session nobody created. The store accepts the append
        // - causation is all it checks - so this is a log that exists and does
        // not project, which is the shape a resume has to refuse rather than
        // fold into a plausible state.
        let fixture = Fixture::new("unprojectable")?;
        let directory = fixture.path();
        {
            let mut store = Store::open(directory.join(LOG_FILE))?;
            let cause = append(
                &mut store,
                Actor::User,
                Payload::SessionCreated {
                    session: session()?,
                    title: String::from("t"),
                },
                None,
            )?;
            append(
                &mut store,
                Actor::User,
                Payload::SessionResumed {
                    session: other_session()?,
                },
                Some(cause),
            )?;
        }

        let refused = Session::resume(directory, session()?);
        let Err(ResumeError::Log { error, .. }) = refused else {
            return Err("an unprojectable log must be refused".into());
        };
        let message = error.to_string();
        assert!(
            message.contains("was never created"),
            "the store names what failed: {message}"
        );
        Ok(())
    }

    #[test]
    fn a_fact_the_log_would_not_project_is_refused_before_the_write() -> Fallible {
        let fixture = Fixture::new("refused-append")?;
        let directory = fixture.path();
        let session = {
            let mut store = Store::open(directory.join(LOG_FILE))?;
            died_mid_turn(&mut store)?
        };
        let mut resumed = Session::resume(directory, session)?;
        let cursor = resumed.cursor();
        let plan = crate::replen_core::PlanId::parse("plan_0000000000000000000000000a")?;
        let node = crate::replen_core::NodeId::parse("node_0000000000000000000000000a")?;

        let refused = resumed.append(
            Actor::System,
            ts(),
            Payload::PlanItemTransitioned {
                plan,
                node,
                from: crate::replen_events::ItemState::Open,
                to: crate::replen_events::ItemState::InProgress,
            },
        );
        assert!(
            matches!(refused, Err(ResumeError::Refused { .. })),
            "unexpected: {:?}",
            refused.err()
        );
        assert_eq!(resumed.cursor(), cursor, "the cursor did not move");
        let store = Store::open(directory.join(LOG_FILE))?;
        assert_eq!(
            store.len()?,
            3,
            "the fact was refused before it reached the log"
        );
        Ok(())
    }

    #[test]
    fn a_second_writer_makes_the_fold_stale() -> Fallible {
        let fixture = Fixture::new("stale")?;
        let directory = fixture.path();
        let session = {
            let mut store = Store::open(directory.join(LOG_FILE))?;
            died_mid_turn(&mut store)?
        };
        let mut resumed = Session::resume(directory, session)?;
        let cursor = resumed.cursor();

        // A second process appends to the same log while this fold is open.
        {
            let mut other = Store::open(directory.join(LOG_FILE))?;
            let head = other.head()?.ok_or("the log has a head")?;
            append(
                &mut other,
                Actor::System,
                Payload::SessionResumed { session },
                Some(head),
            )?;
        }

        let refused = resumed.append(Actor::System, ts(), Payload::SessionResumed { session });
        let Err(ResumeError::Stale { cursor: at, head }) = refused else {
            return Err("a stale fold must refuse".into());
        };
        assert_eq!(at, cursor);
        assert_eq!(head, Some(cursor.next()?));
        Ok(())
    }
}
