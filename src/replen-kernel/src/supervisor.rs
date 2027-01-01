//! The supervisor: one runtime process, one frame stream, one cell at a time.
//!
//! A [`Kernel`] owns five things.
//!
//! - **The process.** Spawned into its own group with an allowlisted
//!   environment, recorded in the orphan journal before it serves, and torn down
//!   by signalling the group so a cell's `bash()` children go with it.
//! - **The stream.** [`crate::replen_kernel::protocol`] is the frame set and this file is the
//!   loop that reads it: one request in flight at a time (the runtime serves one
//!   at a time), a bounded frame, and a malformed event refused by name rather
//!   than silently skipped - it may be the frame the request is waiting for.
//! - **The artifacts.** `execute` creates `out/<n>/` and passes the two paths in
//!   the frame, so the runtime's fd redirect has a file to land in and the host
//!   never sees the bytes. The reply carries a bounded tail of the cell's stdout
//!   rather than the bytes, [`Kernel::out`] names the files for a caller that
//!   wants more, and the tree is collected once per cell so a long session does
//!   not fill a disk with output nobody read.
//! - **The deadline.** Every wait has one, named at the call site, and a wait
//!   that runs out tears the kernel down rather than leaving a cell running with
//!   nobody reading it.
//! - **The namespace's survival.** [`Kernel::snapshot`] and [`Kernel::restore`]
//!   are one frame each, and their reports say which names travelled and which
//!   did not, so a restore that lost a binding is a fact the caller reads rather
//!   than a `NameError` three cells later.
//! - **The capability route.** A cell that calls a native capability blocks on a
//!   `call` frame, and this loop asks its [`CallHost`] and writes the `return`
//!   before it reads anything else. The host is a trait because the kernel does
//!   not own the capabilities: `crate::replen_bridge::Bridge` does, and it is the only
//!   thing in the tree that calls `CapabilityRegistry::invoke`. A kernel with no
//!   host refuses every call with a typed envelope rather than panicking, which
//!   is what [`Kernel::execute`] is.
//! - **The display facts.** A cell emits a typed fact rather than a drawing, and
//!   a capability that changed a file states so itself; both land in
//!   [`CellOutcome::displays`] and neither involves the model (`ADR-0009`). This
//!   loop collects them and bounds their number; rendering is the client's.
//!
//! # What a cancelled cell leaves behind
//!
//! An interrupt is a frame, not a signal: the host writes `interrupt`, and the
//! runtime decides how to stop the cell (R2.2 owns the mechanism - it signals the
//! interpreter's main thread, because a trace hook cannot stop a cell blocked in
//! a syscall). Three things follow from that, and all three are documented rather
//! than implied.
//!
//! 1. **The cell's files stay.** `out/<n>/stdout.txt` and `stderr.txt` hold
//!    whatever the cell wrote before it stopped, and the `done` frame names them
//!    with their lengths, so a half-printed line is a file the model can read
//!    rather than a value that vanished.
//! 2. **The namespace keeps what the cell bound.** A cell interrupted halfway
//!    has executed some statements; those bindings are live, because undoing
//!    them would be a second interpreter. The snapshot names what is there
//!    (R2.2), and nothing pretends the cell did not run.
//! 3. **The kernel survives.** Interruption is not teardown: the next cell runs
//!    in the same interpreter with the same names. Only a deadline, an exit or
//!    an explicit [`Kernel::shutdown`] ends the process.
//!
//! # Blocking, and where it belongs
//!
//! Every method is synchronous. A spawn may start an interpreter and a cell may
//! run for minutes: none of that belongs on a reactor worker. The caller runs
//! these from a blocking task, and [`CancelHandle`] exists so an interrupt does
//! not queue behind the cell it is interrupting.
//!
//! # When the kernel is torn down
//!
//! A frame that breaks the frame set leaves the stream out of step with the
//! requests in flight, so it ends the kernel: a deadline, an unexpected id, a
//! second `ready`, a malformed event, more repairs than the budget allows, or
//! the runtime closing its stream. An *artifact* refusal is the exception: the
//! `done` frame was consumed and the stream is still in step, so the kernel
//! stays usable and the cell is the thing that failed.
//!
//! # The launcher in front, and what it is for
//!
//! A [`SpawnSpec`] may carry a [`Launcher`] in front of the runtime, and
//! `replen-sandbox-exec` is that launcher: it applies a landlock ruleset to itself
//! and then execs the interpreter. That is where containment lives. This crate
//! confines nothing and no comment here may be read as claiming it does - the
//! import policy and the interpreter's own restrictions are guardrails against
//! accident, and `SPEC.md` section 13 says so in the same words.
//!
//! What the supervisor does is refuse to pretend. A launcher that cannot confine
//! exits 2 and never execs, so `ready` never arrives, and
//! [`KernelError::LauncherRefused`] is what the caller gets: a sentence naming
//! the launcher and its exit code, and no kernel. There is no fallback path from
//! a refused launcher to a session that runs without one, because the alternative
//! to a kernel that cannot be confined is a kernel that does not start.
//!
//! Attribution needs more than the code. A launcher that *did* hand over is
//! replaced by the runtime, and the runtime can exit 2 on its own; so exit 2 is
//! not evidence about which process failed. The evidence is the launcher's own
//! `replen-sandbox-exec: sandbox.*` line on the kernel's stderr log. Without it the
//! error the handshake saw travels unchanged, and a runtime that crashed keeps
//! its own answer.

use std::collections::BTreeSet;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::Child;
use std::sync::Arc;
use std::time::Instant;

use crate::replen_kernel::artifact::{
    ArtifactRef, ArtifactStore, CellArtifacts, CellPaths, Collected, Tail,
};
use crate::replen_kernel::capability::{CallCancels, CallContext, CallHost, JobShutdown};
use crate::replen_kernel::deadline::{DEFAULT_READY_TIMEOUT, DEFAULT_SHUTDOWN_GRACE, Deadline};
use crate::replen_kernel::display::{self, DisplayFact};
use crate::replen_kernel::inventory::ReplInventory;
use crate::replen_kernel::journal::{KernelIdentity, OrphanJournal};
use crate::replen_kernel::process::{self, Launcher, ProcessError, SpawnSpec};
use crate::replen_kernel::protocol::{
    self, CallEvent, CallId, CallStatus, CapabilityErrorObject, CellError, CellId, CellStatus,
    DisplayEvent, Done, Event, ExecuteRequest, ExitStatus, InterruptRequest, KERNEL_PROTOCOL,
    NamespaceDelta, NamespaceReport, NamespaceStatus, ProtocolError, RESULT_INLINE_CAP_CHARS,
    Ready, Request, RestoreRequest, ReturnRequest, ShutdownRequest, SnapshotErrorKind,
    SnapshotRequest, StderrEvent, WaitEvent,
};
use crate::replen_kernel::transport::{PipeTransport, Transport, TransportError};

use crate::replen_core::{Version, VersionMismatch};

/// How many stderr notices one cell may contribute.
///
/// A cell that writes a line per iteration would otherwise fill the host's
/// memory with text the model will never read; past the cap the host counts
/// what it dropped and says so in the outcome.
pub const MAX_STDERR_NOTICES: usize = 256;

/// The most of a dead runtime's stderr an [`KernelError::Exited`] carries.
///
/// The tail, not the head: a Python traceback ends with the exception that
/// says why the runtime died. The bound is here so a runtime that logged for
/// its whole life cannot turn one error into a copy of its log.
pub const STDERR_TAIL_BYTES: usize = 4096;

/// How many `protocol_error` events one cell may produce before the kernel is
/// called broken.
///
/// One repair is the protocol working: the runtime could not read a request and
/// said so. Sixteen is a runtime that does not speak the protocol, and
/// continuing to read it is a way to spend a session's budget on noise.
pub const MAX_REPAIRS: usize = 16;

/// The exit code `replen-sandbox-exec` uses for a refusal it decided on.
///
/// `replen-sandbox-exec/src/main.rs` maps every refusal to it, and
/// `docs/errors.md` gives "could not run" the same code. It is the only exit code
/// the launcher produces: after `exec` the code belongs to the runtime.
const LAUNCHER_REFUSED: i32 = 2;

/// How many display facts one cell may contribute.
///
/// A cell that emits a fact per line of a diff would otherwise fill the host's
/// memory with drawings nobody asked for. Past the cap the host counts what it
/// dropped and says so in the outcome, which is the same bargain
/// [`MAX_STDERR_NOTICES`] makes: a bound is fine, a silent bound is not.
pub const MAX_DISPLAY_FACTS: usize = 256;

/// How a cell ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CellOutcome {
    /// The request id.
    pub id: CellId,
    /// How it ended.
    pub status: CellStatus,
    /// The value it produced, if any.
    pub result: CellResult,
    /// What went wrong, if anything.
    pub error: Option<CellError>,
    /// The file fd 1 was redirected onto.
    pub stdout: ArtifactRef,
    /// The file fd 2 was redirected onto.
    pub stderr: ArtifactRef,
    /// The bounded end of the cell's stdout, which is what a model reads instead
    /// of the file.
    ///
    /// [`crate::replen_kernel::artifact::TAIL_CAP_BYTES`] bytes at most, whatever the cell
    /// printed: a cell that writes forty megabytes costs a transcript four
    /// kilobytes, and `bytes` here is the file's real length so the reader knows
    /// how much it is not seeing. stderr's bounded form is `stderr_notices`,
    /// which is what the runtime chose to report; the file is the rest.
    pub tail: Tail,
    /// What the cell wrote to stderr, as the runtime reported it.
    pub stderr_notices: Vec<StderrNotice>,
    /// How many notices the cap dropped.
    pub notices_dropped: u64,
    /// How many `protocol_error` events the runtime sent and the host counted.
    pub repairs: u64,
    /// How many capability calls the cell made and the host answered.
    pub calls: u64,
    /// How many of those the cell stopped waiting for.
    ///
    /// An abandoned call was answered or is being answered by a handler that
    /// cannot be preempted; the count is how a caller learns that a result it
    /// paid for was never read.
    pub abandoned_calls: u64,
    /// The display facts the cell produced, in the order they happened.
    ///
    /// Two producers feed this list and neither is the model: the runtime, when
    /// a cell calls `ui.*`, and a capability whose result states what it changed
    /// ([`crate::replen_kernel::display::facts_for_call`]). A client draws them; nothing in
    /// this crate renders one.
    pub displays: Vec<DisplayFact>,
    /// How many display facts were not drawn.
    ///
    /// Two ways to land here, and the count does not distinguish them because a
    /// caller can do nothing different about either: the per-cell
    /// [`MAX_DISPLAY_FACTS`] cap, and a fact past
    /// [`MAX_DISPLAY_CHARS`](crate::replen_kernel::protocol::MAX_DISPLAY_CHARS), which is
    /// refused rather than clipped because a truncated diff draws a line that
    /// was never in the file.
    pub displays_dropped: u64,
    /// What the cell did to the namespace, when the runtime reported it.
    ///
    /// The one fact about a cell that only the interpreter can observe: the
    /// names it added (each with the kind of the binding that survived) and the
    /// earlier names it read. `None` means the runtime said nothing, which is a
    /// different fact from an empty delta - that one says the cell ran and bound
    /// nothing - and a caller that reports the two the same way is reporting a
    /// measurement it does not have.
    pub namespace: Option<NamespaceDelta>,
    /// How long the cell took, as the runtime measured it.
    pub duration_ms: u64,
}

/// A cell's value, and where it went.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CellResult {
    /// The cell produced nothing.
    Empty,
    /// The value travelled inside the frame.
    Inline(String),
    /// The value was too large, and the frame named a file instead.
    Spilled(ArtifactRef),
}

/// One line of a cell's stderr, as the runtime reported it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StderrNotice {
    /// The text.
    pub text: String,
    /// Whether the runtime clipped it.
    pub truncated: bool,
}

/// How a kernel's shutdown went.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Shutdown {
    /// Whether the runtime drained on its own or had to be killed.
    pub how: DrainHow,
    /// What the runtime's `exit` frame said, when it sent one.
    pub reported: Option<ExitStatus>,
    /// The runtime's exit code, when it was reaped.
    pub exit_code: Option<i32>,
    /// What the host's bounded job teardown did before the drain began.
    pub jobs: JobShutdown,
}

/// Whether a shutdown drained.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DrainHow {
    /// The runtime answered `exit` within its grace and left on its own.
    Drained,
    /// The grace passed and the process group was killed.
    Killed,
    /// The kernel was already closed.
    AlreadyClosed,
}

/// A handle that interrupts the running cell from another thread.
///
/// Cheap to clone, and deliberately not the [`Kernel`] itself: an interrupt that
/// needed `&mut Kernel` would have to wait for the cell it is interrupting.
#[derive(Clone)]
pub struct CancelHandle {
    transport: Arc<dyn Transport>,
    cancels: Arc<CallCancels>,
}

impl std::fmt::Debug for CancelHandle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("CancelHandle")
    }
}

impl CancelHandle {
    /// Ask the runtime to stop the running cell, or the one named.
    ///
    /// The flag is raised before the frame is written, so a handler that is
    /// already running sees the cancellation through its [`CallContext`] even
    /// though the host is not reading the stream while it runs. The frame is
    /// what stops the *cell*; the flag is what tells the *handler*.
    ///
    /// # Errors
    ///
    /// Returns [`KernelError::Protocol`] when the interrupt frame cannot be
    /// encoded, and [`KernelError::Transport`] when the write fails because the
    /// stream is closed or the write itself fails.
    pub fn cancel(&self, id: Option<&CellId>) -> Result<(), KernelError> {
        self.cancels.cancel();
        let request = Request::Interrupt(InterruptRequest { id: id.cloned() });
        let frame = protocol::encode_request(&request)?;
        self.transport.send(&frame)?;
        Ok(())
    }
}

/// The host a kernel without a bridge answers calls with.
///
/// A kernel started for a test that runs no capabilities still has to answer a
/// cell that asks for one, and the honest answer is that nothing is wired: the
/// envelope's code is `internal.unexpected` because the wiring is the harness's
/// fault, not the cell's, and a cell that retried it would be retrying a bug.
///
/// The correlation id is left empty on purpose. `Kernel::answer` is the one
/// writer on this wire and fills it from the call frame it is answering; a host
/// that filled it too would be the second source the rule forbids, even when
/// the two happened to agree.
pub struct NoCapabilities;

impl CallHost for NoCapabilities {
    fn call(
        &mut self,
        call: &CallEvent,
        _context: &CallContext,
    ) -> Result<serde_json::Value, CapabilityErrorObject> {
        Err(CapabilityErrorObject {
            code: "internal.unexpected".to_owned(),
            message: format!(
                "`{}` is not reachable: this kernel was started without a capability host",
                call.capability
            ),
            details: serde_json::json!({"capability": call.capability}),
            retryable: false,
            correlation_id: String::new(),
        })
    }
}

/// What a cell produced besides its value, gathered for the frame that settles
/// it.
///
/// One struct rather than six parameters, because the six travel together: they
/// are all counted while the cell runs and all reported when it stops, and a
/// signature that named them one by one was a signature where adding a seventh
/// meant touching every call site.
#[derive(Debug, Default)]
struct Accounting {
    /// What the cell wrote to stderr, as the runtime reported it.
    notices: Vec<StderrNotice>,
    /// How many notices the cap dropped.
    notices_dropped: u64,
    /// How many repairs the runtime needed.
    repairs: u64,
    /// How many capability calls the host answered.
    calls: u64,
    /// How many of those the cell stopped waiting for.
    abandoned_calls: u64,
    /// The display facts the cell produced.
    displays: Vec<DisplayFact>,
    /// How many display facts the cap dropped.
    displays_dropped: u64,
}

impl Accounting {
    /// Record one `stderr` notice, or count what the cap dropped.
    fn notice(&mut self, stderr: StderrEvent) {
        if self.notices.len() < MAX_STDERR_NOTICES {
            self.notices.push(StderrNotice {
                text: stderr.text,
                truncated: stderr.truncated,
            });
        } else {
            self.notices_dropped += 1;
        }
    }

    /// Record one display fact the runtime emitted, or count what the cap
    /// dropped.
    fn display(&mut self, display: DisplayEvent) {
        // A display fact is a notification, not a round trip: the decoder
        // already held it to its shape and its cap, so nothing here
        // re-validates it.
        if self.displays.len() < MAX_DISPLAY_FACTS {
            self.displays.push(DisplayFact::from_checked_frame(display));
        } else {
            self.displays_dropped += 1;
        }
    }

    /// Record one fact a capability's result stated about itself.
    fn add_display(&mut self, fact: DisplayFact) {
        if self.displays.len() < MAX_DISPLAY_FACTS {
            self.displays.push(fact);
        } else {
            self.displays_dropped += 1;
        }
    }
}

/// The process-group registry the kernel reads at teardown.
///
/// The runtime registers a `bash()` command's group in a file beside the cell
/// directories, and the host reads it after the runtime is gone to signal the
/// groups the kernel's own group signal did not reach. That file is in a
/// directory the cell can write, so the **path is not the subject**: the kernel
/// creates the inode here, before the runtime starts, and keeps this descriptor
/// for its life. The runtime opens the same inode at the first cell (the
/// `(st_dev, st_ino)` pair travels in `REPLEN_GROUPS_ID`) and unlinks the name, so
/// a cell has no path to swap and neither side ever reads one.
struct GroupsRegistry {
    path: PathBuf,
    file: File,
}

impl GroupsRegistry {
    /// Create the registry fresh, unlink any entry a previous run left, and pin
    /// the inode this kernel will read.
    fn create(root: &Path) -> Result<Self, KernelError> {
        let path = root.join(crate::replen_kernel::artifact::GROUPS_FILE);
        // `remove_file` drops the entry, never the target: a symlink or a
        // hardlink left by a previous cell loses its name and its victim is
        // untouched. A directory at the name is removed recursively by
        // `remove_dir_all`, which also unlinks entries and never follows a
        // symlink; it is not a typed refusal. The typed error is reserved for a
        // removal that fails, because starting a kernel with a registry it
        // cannot create is a teardown that cannot work.
        match std::fs::symlink_metadata(&path) {
            Ok(metadata) if metadata.is_dir() => {
                std::fs::remove_dir_all(&path).map_err(|source| KernelError::GroupsRegistry {
                    path: path.clone(),
                    source,
                })?;
            }
            Ok(_) => std::fs::remove_file(&path).map_err(|source| KernelError::GroupsRegistry {
                path: path.clone(),
                source,
            })?,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(source) => {
                return Err(KernelError::GroupsRegistry { path, source });
            }
        }
        let file = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create_new(true)
            .mode(0o600)
            .custom_flags(nix::libc::O_NOFOLLOW | nix::libc::O_CLOEXEC)
            .open(&path)
            .map_err(|source| KernelError::GroupsRegistry {
                path: path.clone(),
                source,
            })?;
        Ok(Self { path, file })
    }

    /// The identity the runtime must open, as `dev:ino`.
    fn identity(&self) -> Result<(u64, u64), KernelError> {
        let metadata = self
            .file
            .metadata()
            .map_err(|source| KernelError::GroupsRegistry {
                path: self.path.clone(),
                source,
            })?;
        Ok((metadata.dev(), metadata.ino()))
    }

    /// Every byte the registry holds, read through the descriptor.
    ///
    /// A regular file this kernel created cannot block, grow without a writer,
    /// or be replaced by a FIFO: the cell has no name for it because the runtime
    /// unlinked it, and even a name that still pointed here would be irrelevant
    /// to this read.
    fn text(&self) -> Option<String> {
        let mut file = &self.file;
        file.seek(SeekFrom::Start(0)).ok()?;
        let mut bytes = Vec::new();
        file.read_to_end(&mut bytes).ok()?;
        Some(String::from_utf8_lossy(&bytes).into_owned())
    }
}

/// One runtime process and the frames it sends.
pub struct Kernel {
    transport: Arc<dyn Transport>,
    child: Option<Child>,
    journal: Option<OrphanJournal>,
    out: ArtifactStore,
    groups: Option<GroupsRegistry>,
    retention: usize,
    ready: Ready,
    cells: u64,
    namespaces: u64,
    cancels: Arc<CallCancels>,
    /// The `(device, inode)` each snapshot this kernel wrote has, by the path
    /// the host named.
    ///
    /// A snapshot and its restore are two requests, and the name between them
    /// is the cell's: without this the restore would read whatever the path
    /// means now. Recorded when the runtime reports it and sent back on the
    /// restore, where the runtime compares it with the descriptor it opened.
    snapshots: std::collections::HashMap<PathBuf, String>,
    /// The stderr log the spawn spec named, when this kernel owns a child.
    ///
    /// Kept so [`KernelError::Exited`] can carry the tail rather than a path.
    /// The file usually lives in a test fixture that is removed as the error
    /// unwinds, and a CI log keeps the panic message, not the fixture; the
    /// text is the only part of the witness that survives both.
    stderr_log: Option<PathBuf>,
    /// The names this session has bound, folded from each cell's `done` report.
    ///
    /// The interpreter is the only thing that knows a namespace, and the `done`
    /// frame is its one report of it. The inventory is cumulative and bounded;
    /// [`Kernel::inventory_fact`] states the display fact the rail draws, and
    /// only when a cell changed it (`A6.27`).
    inventory: ReplInventory,
    closed: bool,
}

impl std::fmt::Debug for Kernel {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Kernel")
            .field("python", &self.ready.python)
            .field("runtime", &self.ready.runtime)
            .field("cells", &self.cells)
            .field("closed", &self.closed)
            .finish_non_exhaustive()
    }
}

impl Kernel {
    /// Start a runtime and wait for its `ready` frame.
    ///
    /// A spec may carry a [`Launcher`] in front of the runtime, and
    /// `replen-sandbox-exec` is that launcher: it applies a landlock ruleset and
    /// then execs. The supervisor confines nothing itself and nothing here may be
    /// read as saying it does; what it does is refuse to pretend. A launcher that
    /// cannot confine exits 2 and never execs, so `ready` never arrives, and the
    /// failure is reported as [`KernelError::LauncherRefused`] rather than as a
    /// runtime that died: the difference is the sentence an operator reads, and
    /// "the sandbox refused to start" is one they can act on. The attribution
    /// needs the launcher's `replen-sandbox-exec: sandbox.*` stderr line, because
    /// the runtime can exit 2 too; a runtime that did start and then crashed
    /// keeps its own error, because blaming the sandbox for the interpreter
    /// sends the reader to the wrong file.
    ///
    /// # Errors
    ///
    /// [`KernelError::Process`] when the process cannot be started,
    /// [`KernelError::LauncherRefused`] when a launcher stands in front, exited
    /// 2, and left its own refusal on the stderr log without handing a runtime
    /// over, [`KernelError::Journal`] when the journal refuses to record the
    /// kernel (the child and its registry are torn down first, so a failed spawn
    /// leaves neither), and every error `Kernel::handshake` can produce
    /// otherwise.
    pub fn spawn(
        spec: &SpawnSpec,
        out: ArtifactStore,
        journal: Option<&OrphanJournal>,
        deadline: Deadline,
    ) -> Result<Self, KernelError> {
        // A `PYTHONPATH` entry inside the workspace is a directory the cell's own
        // `bash()` can write, and Python consults it before the standard library:
        // a module the cell drops there would run inside this process, before the
        // first cell. The same rule reaches the interpreter itself: the program is
        // started by name, and a workspace `bin/python3` on the effective `PATH`
        // would run before any runtime code could notice. The kernel refuses to
        // start rather than hoping the runtime notices, because the runtime cannot
        // see the process that launched it. This is the same rule as the group
        // registry: the cell must not be able to name what the runtime loads, reads
        // or is.
        ensure_runtime_outside_workspace(spec)?;
        // And the orphan journal is a record of processes, so its bytes are the
        // subject as much as its name: the descriptor pins the inode and the name,
        // and a cell that can write the file through the session directory changes
        // what the next daemon reconciles. No journal under the workspace.
        if let Some(journal) = journal {
            ensure_journal_outside_workspace(spec, journal)?;
        }
        let groups = GroupsRegistry::create(out.root())?;
        let (device, inode) = groups.identity()?;
        let mut prepared = spec.clone();
        prepared.env_set.push((
            std::ffi::OsString::from("REPLEN_GROUPS_ID"),
            std::ffi::OsString::from(format!("{device}:{inode}")),
        ));
        let spawned = match process::spawn(&prepared) {
            Ok(spawned) => spawned,
            Err(error) => {
                let _ = std::fs::remove_file(&groups.path);
                return Err(error.into());
            }
        };
        let identity = KernelIdentity::of(spawned.pgid);
        if let Some(Err(error)) = journal.map(|journal| journal.record(identity)) {
            // A kernel that serves and is not in the journal is a kernel that
            // outlives its daemon with nobody knowing, so a record that fails is
            // a spawn that failed. Returning here with `?` would leave the child
            // running and the registry named: dropping a `Child` neither kills
            // nor reaps it, and the caller is getting an error rather than a
            // handle, so this function is the last place that can end what it
            // started. The group goes first, as at every other teardown, so a
            // child that already forked leaves nothing behind; the wait reaps it
            // so no zombie is left; and the registry loses its name because the
            // `Kernel` that would remove it never exists. The journal's error is
            // what the caller gets, because it is why the spawn failed.
            let mut child = spawned.child;
            let _ = process::kill_group(spawned.pgid);
            let _ = child.wait();
            let _ = std::fs::remove_file(&groups.path);
            return Err(error.into());
        }
        let transport: Arc<dyn Transport> =
            Arc::new(PipeTransport::new(spawned.stdin, spawned.stdout));
        let mut kernel = Self {
            transport,
            child: Some(spawned.child),
            journal: journal.cloned(),
            out,
            groups: Some(groups),
            retention: crate::replen_kernel::artifact::RETAINED_CELLS,
            ready: Ready {
                protocol: KERNEL_PROTOCOL,
                runtime: String::new(),
                python: String::new(),
            },
            cells: 0,
            namespaces: 0,
            cancels: Arc::new(CallCancels::new()),
            snapshots: std::collections::HashMap::new(),
            stderr_log: Some(spec.stderr_log.clone()),
            inventory: ReplInventory::new(),
            closed: false,
        };
        if let Err(error) = kernel.handshake(deadline) {
            // EOF can arrive before the child is reaped, so `try_wait` may still
            // answer `None`. The teardown's wait is the authoritative code; the
            // earlier answer is kept when it has one, because a reaped child
            // cannot be waited on again.
            let observed = kernel
                .child
                .as_mut()
                .and_then(|child| child.try_wait().ok().flatten())
                .and_then(|status| status.code());
            let reaped = kernel.teardown();
            let status = observed.or(reaped);
            // A bare 2 is not evidence: the launcher exits 2, but so can the
            // runtime it execs. The launcher's own line is the evidence, and it
            // is on the stderr log the spec named. The log is read for every
            // failed handshake, not only a code 2: a runtime that died before
            // `ready` leaves its own traceback there, and that is the witness
            // `Exited` must carry. The read is after the teardown, so the last
            // bytes are on disk before the witness is taken.
            let stderr = kernel.stderr_tail();
            // EOF before `ready` is a runtime that died, not a transport that
            // failed: it gets the same typed `Exited` (and the same witness) as
            // one that dies mid-cell.
            let error = match error {
                KernelError::Transport(TransportError::Eof) => KernelError::Exited {
                    status,
                    stderr: stderr.clone(),
                },
                other => other,
            };
            return Err(handshake_failure(
                spec.launcher.as_ref(),
                status,
                &stderr,
                error,
            ));
        }
        Ok(kernel)
    }

    /// Attach to a transport that already exists, and wait for `ready`.
    ///
    /// This is the seam the conformance suite uses: the same supervisor, the
    /// same frame loop, a peer that is a test instead of an interpreter.
    ///
    /// # Errors
    ///
    /// Returns every error `Kernel::handshake` can produce: a
    /// [`KernelError::Transport`] read failure, a [`KernelError::Protocol`]
    /// refusal, [`KernelError::UnexpectedFrame`] when the first frame is not
    /// `ready`, and [`KernelError::Version`] when the runtime speaks a
    /// different protocol version.
    pub fn attach(
        transport: Arc<dyn Transport>,
        out: ArtifactStore,
        deadline: Deadline,
    ) -> Result<Self, KernelError> {
        let mut kernel = Self {
            transport,
            child: None,
            journal: None,
            out,
            groups: None,
            retention: crate::replen_kernel::artifact::RETAINED_CELLS,
            ready: Ready {
                protocol: KERNEL_PROTOCOL,
                runtime: String::new(),
                python: String::new(),
            },
            cells: 0,
            namespaces: 0,
            cancels: Arc::new(CallCancels::new()),
            snapshots: std::collections::HashMap::new(),
            stderr_log: None,
            inventory: ReplInventory::new(),
            closed: false,
        };
        kernel.handshake(deadline)?;
        Ok(kernel)
    }

    /// What the runtime said it is.
    #[must_use]
    pub const fn ready(&self) -> &Ready {
        &self.ready
    }

    /// The artifact tree this kernel writes into.
    #[must_use]
    pub const fn artifacts(&self) -> &ArtifactStore {
        &self.out
    }

    /// The names this session has bound, in the order it bound them.
    ///
    /// Folded from each cell's `done` report: the names and kinds the rail and
    /// the `/repl` overlay draw, and never a value. Empty until a cell binds a
    /// name, which is not the same fact as a session whose kernel has not run.
    #[must_use]
    pub const fn inventory(&self) -> &ReplInventory {
        &self.inventory
    }

    /// The `repl` display fact, when the last cell changed the inventory.
    ///
    /// The one door the daemon publishes through: `None` means "nothing
    /// changed", so a cell that prints a number does not add a row to the log.
    /// The fact carries names and kinds only - see
    /// [`crate::replen_kernel::inventory`] for why a value cannot travel.
    pub fn inventory_fact(&mut self) -> Option<DisplayFact> {
        self.inventory.fact()
    }

    /// Whether the kernel has been torn down.
    ///
    /// An interrupt leaves it false: interruption is not teardown, and a test
    /// that checks this is checking the documented behaviour rather than the
    /// absence of a bug.
    #[must_use]
    pub const fn is_closed(&self) -> bool {
        self.closed
    }

    /// The child process id, when this kernel owns one.
    #[must_use]
    pub fn pid(&self) -> Option<u32> {
        self.child.as_ref().map(std::process::Child::id)
    }

    /// Whether the runtime process is still alive.
    ///
    /// A process that exited is reaped and the stream released here, so a
    /// caller that polls for a crash learns the exit code and the stderr tail
    /// without running another cell.
    ///
    /// # Errors
    /// Returns `KernelError::Exited` with the status and stderr tail when the
    /// child exited, or `KernelError::Closed` when the kernel is already
    /// closed.
    pub fn check_alive(&mut self) -> Result<(), KernelError> {
        if self.closed {
            return Err(KernelError::Closed);
        }
        let status = self
            .child
            .as_mut()
            .and_then(|child| match child.try_wait() {
                Ok(Some(status)) => Some(status),
                _ => None,
            });
        let Some(status) = status else {
            return Ok(());
        };
        let stderr = self.stderr_tail();
        let pid = self.child.as_ref().map(std::process::Child::id);
        self.child = None;
        self.kill_background_groups();
        if let Some(pid) = pid {
            self.release(pid);
        } else {
            self.closed = true;
        }
        Err(KernelError::Exited {
            status: status.code(),
            stderr,
        })
    }

    /// A handle that can interrupt the running cell from another thread.
    #[must_use]
    pub fn cancel_handle(&self) -> CancelHandle {
        CancelHandle {
            transport: Arc::clone(&self.transport),
            cancels: Arc::clone(&self.cancels),
        }
    }

    /// How many cells this kernel keeps artifacts for.
    #[must_use]
    pub const fn retention(&self) -> usize {
        self.retention
    }

    /// How many cells this kernel has started.
    ///
    /// A host that replaces a timed-out kernel uses this to continue the
    /// session's cell numbering rather than reusing `cell-1` and overwriting
    /// the artifacts of the cells that already ran.
    #[must_use]
    pub const fn cell_count(&self) -> u64 {
        self.cells
    }

    /// Continue cell numbering from a previous kernel's count.
    ///
    /// Used only when a host restores a session's namespace into a fresh
    /// kernel after a timeout or crash; an ordinary kernel starts at zero.
    pub const fn set_cell_count(&mut self, cells: u64) {
        self.cells = cells;
    }

    /// Keep artifacts for the newest `keep` cells instead of the default.
    ///
    /// The value is applied at the start of the next cell: that is when
    /// [`Kernel::execute`] collects, and collecting there means the cell that is
    /// about to run is never the one removed.
    #[must_use]
    pub const fn retain(mut self, keep: usize) -> Self {
        self.retention = keep;
        self
    }

    /// `out(n)`: the artifacts cell `n` produced.
    ///
    /// The accessor behind a digest: a model that read the tail of cell 3 asks
    /// for `out(3)` and gets the files, their lengths, and the spilled result if
    /// there was one. A cell whose directory has been collected is a typed
    /// refusal rather than an empty answer.
    ///
    /// # Errors
    ///
    /// Returns [`KernelError::Artifact`] when the store refuses: the cell has
    /// no artifacts, or one of its files cannot be read.
    pub fn out(&self, n: u64) -> Result<CellArtifacts, KernelError> {
        Ok(self.out.out(n)?)
    }

    /// A bounded slice of one of cell `n`'s files.
    ///
    /// Delegates to [`ArtifactStore::read_range`], which refuses a path outside
    /// the cell and a slice larger than
    /// [`TAIL_CAP_BYTES`](crate::replen_kernel::artifact::TAIL_CAP_BYTES).
    ///
    /// # Errors
    ///
    /// Returns [`KernelError::Artifact`] when the slice is past the cap, the
    /// file is outside the cell, the cell has no artifacts, or the file cannot
    /// be read.
    pub fn read_out(
        &self,
        n: u64,
        file: &std::path::Path,
        offset: u64,
        len: usize,
    ) -> Result<Vec<u8>, KernelError> {
        Ok(self.out.read_range(n, file, offset, len)?)
    }

    /// Collect the artifact tree now, keeping the newest [`Kernel::retention`]
    /// cells.
    ///
    /// [`Kernel::execute`] already collects once per cell; this is for a caller
    /// whose schedule is its own, such as a session that wants a collection
    /// between turns as well.
    ///
    /// # Errors
    ///
    /// Returns [`KernelError::Artifact`] when the root's name no longer names
    /// the pinned directory, or a cell directory cannot be walked or removed.
    pub fn collect_artifacts(&self) -> Result<Collected, KernelError> {
        Ok(self.out.collect(self.retention)?)
    }

    /// Run one cell and wait for it to settle.
    ///
    /// A cell that calls a native capability is refused: this is the kernel
    /// without a bridge, and a call has no handler to reach. The refusal is a
    /// typed envelope rather than a panic, because a cell is allowed to ask; what
    /// it is not allowed to do is reach a capability that nobody proved
    /// deterministic. A caller with capabilities passes a host to
    /// [`Kernel::execute_with`].
    ///
    /// # Errors
    ///
    /// Returns every error [`Kernel::execute_with`] returns.
    pub fn execute(&mut self, code: &str, deadline: Deadline) -> Result<CellOutcome, KernelError> {
        self.execute_with(code, deadline, &mut NoCapabilities)
    }

    /// Run one cell, answering its capability calls with `host`.
    ///
    /// `host` is asked once per `call` event and the answer is written back
    /// before the next frame is read, because the cell is blocked on it: there is
    /// one call in flight at a time and no queue. `crate::replen_bridge::Bridge` is the
    /// implementation the daemon passes; the trait is here so the kernel does not
    /// depend on the crate that owns the capabilities.
    ///
    /// # Errors
    ///
    /// Returns [`KernelError::Closed`] when the kernel has already been torn
    /// down; [`KernelError::Artifact`] when the artifact tree cannot be
    /// collected, prepared or read back; [`KernelError::Protocol`] when a frame
    /// cannot be encoded, an event is malformed, a `return` the host built
    /// contradicts its shape, or an `abandon` names a call that was never
    /// answered; [`KernelError::Transport`] when the stream fails;
    /// [`KernelError::Deadline`] when the cell outlives `deadline`;
    /// [`KernelError::Exited`] when the runtime dies mid-cell;
    /// [`KernelError::UnexpectedFrame`] or [`KernelError::UnexpectedId`] when a
    /// frame settles something else; [`KernelError::TooManyRepairs`] when the
    /// runtime exceeds [`MAX_REPAIRS`]; and [`KernelError::ResultTooLarge`] when
    /// the `done` frame carries an inline result past the cap.
    pub fn execute_with(
        &mut self,
        code: &str,
        deadline: Deadline,
        host: &mut dyn CallHost,
    ) -> Result<CellOutcome, KernelError> {
        if self.closed {
            return Err(KernelError::Closed);
        }
        let (n, paths, id) = self.begin_cell(code)?;
        let mut accounting = Accounting::default();
        let mut answered: BTreeSet<CallId> = BTreeSet::new();
        loop {
            let event = self.next_cell_event(deadline)?;
            match event {
                Event::Ready(_) => {
                    return Err(self.unexpected_frame("an event for the running cell", "ready"));
                }
                Event::ProtocolError(notice) => {
                    // The runtime's own repair channel: it could not read a
                    // request and said so. The host counts it and keeps reading,
                    // because the frame that follows is the answer to whatever
                    // the runtime did understand.
                    accounting.repairs += 1;
                    if accounting.repairs > MAX_REPAIRS as u64 {
                        self.teardown();
                        return Err(KernelError::TooManyRepairs {
                            repairs: accounting.repairs,
                        });
                    }
                    let _ = notice;
                }
                Event::Stderr(stderr) if stderr.id == id => accounting.notice(stderr),
                Event::Stderr(stderr) => {
                    return Err(self.wrong_id(&id, stderr.id));
                }
                Event::Display(display) if display.id == id => accounting.display(display),
                Event::Display(display) => {
                    return Err(self.wrong_id(&id, display.id));
                }
                Event::Call(call) if call.id == id => {
                    // The cell is blocked until this frame is answered, so the
                    // answer is written before anything else is read. A second
                    // call while one is unanswered cannot happen: the runtime
                    // cannot write one, because the cell that would write it is
                    // blocked in the first.
                    self.answer_call(call, deadline, host, &mut answered, &mut accounting)?;
                }
                Event::Call(call) => {
                    return Err(self.wrong_id(&id, call.id));
                }
                Event::Abandon(abandon) => {
                    if !answered.contains(&abandon.call) {
                        self.teardown();
                        return Err(KernelError::Protocol(ProtocolError::Shape {
                            frame: "abandon",
                            detail: format!("call `{}` was never answered", abandon.call),
                        }));
                    }
                    accounting.abandoned_calls += 1;
                }
                Event::Wait(wait) => {
                    self.answer_wait(wait, deadline, host, &mut answered, &mut accounting)?;
                }
                Event::Done(done) if done.id == id => {
                    let outcome = self.settle(n, &paths, done, accounting)?;
                    // The cell's own report of the namespace is the only place
                    // this fact exists; folding it here is what lets the rail be
                    // replayed from the log instead of queried live.
                    if let Some(delta) = &outcome.namespace {
                        self.inventory.apply(delta);
                    }
                    return Ok(outcome);
                }
                Event::Done(done) => {
                    return Err(self.wrong_id(&id, done.id));
                }
                Event::Exit(_) => {
                    let status = self.teardown();
                    return Err(self.exited(status));
                }
                Event::Snapshot(_) | Event::Restored(_) => {
                    // A namespace report while a cell is in flight settles a
                    // request that is not this one: the runtime serves one
                    // request at a time, so the stream is out of step.
                    return Err(
                        self.unexpected_frame("an event for the running cell", event.kind())
                    );
                }
            }
        }
    }

    /// Prepare `out/<n>/` and write the `execute` frame for one cell.
    fn begin_cell(&mut self, code: &str) -> Result<(u64, CellPaths, CellId), KernelError> {
        // The schedule for artifact collection: once per cell, before the cell's
        // own directory exists, so the collection can never remove the cell that
        // is about to run. A collection that fails fails the cell here, where
        // nothing has been written and nothing is in flight.
        self.out.collect(self.retention)?;
        // A new cell starts uncancelled: the flag is about the cell in flight,
        // and a cancel that stopped the previous one must not make this cell's
        // handlers believe they were interrupted.
        self.cancels.clear();
        let n = self.cells + 1;
        self.cells = n;
        let paths = self.out.prepare_cell(n)?;
        let id = CellId::new(format!("cell-{n}"))?;
        let request = Request::Execute(ExecuteRequest {
            id: id.clone(),
            code: code.to_owned(),
            stdout: paths.stdout.to_string_lossy().into_owned(),
            stderr: paths.stderr.to_string_lossy().into_owned(),
        });
        let frame = protocol::encode_request(&request)?;
        self.transport.send(&frame)?;
        Ok((n, paths, id))
    }

    /// Read one event for the running cell, tearing the kernel down on failure.
    fn next_cell_event(&mut self, deadline: Deadline) -> Result<Event, KernelError> {
        let line = match self.transport.recv(deadline) {
            Ok(line) => line,
            Err(TransportError::Timeout) => {
                self.teardown();
                return Err(KernelError::Deadline { what: "a cell" });
            }
            Err(error) => {
                let status = self.teardown();
                return Err(match error {
                    TransportError::Eof => self.exited(status),
                    other => KernelError::Transport(other),
                });
            }
        };
        match protocol::decode_event(&line) {
            Ok(event) => Ok(event),
            Err(error) => {
                // A malformed event is not repaired: it may be the `done` the
                // request is waiting for, and a host that kept reading would
                // turn a runtime bug into a deadline. The runtime's own repair
                // channel is the `protocol_error` event, which is a documented
                // frame rather than an unreadable one.
                self.teardown();
                Err(KernelError::Protocol(error))
            }
        }
    }

    /// An `UnexpectedFrame` for the running cell, after tearing the kernel down.
    fn unexpected_frame(&mut self, expected: &'static str, found: &'static str) -> KernelError {
        self.teardown();
        KernelError::UnexpectedFrame { expected, found }
    }

    /// An `UnexpectedId` for `expected`, after tearing the kernel down.
    fn wrong_id(&mut self, expected: &CellId, found: CellId) -> KernelError {
        self.teardown();
        KernelError::UnexpectedId {
            expected: expected.clone(),
            found,
        }
    }

    /// Answer one capability call and account for what its result states.
    fn answer_call(
        &self,
        call: CallEvent,
        deadline: Deadline,
        host: &mut dyn CallHost,
        answered: &mut BTreeSet<CallId>,
        accounting: &mut Accounting,
    ) -> Result<(), KernelError> {
        let (facts, refused) = self.answer(call, deadline, host, answered)?;
        accounting.calls += 1;
        // A capability that changed a file states so itself, in the same cell
        // and the same list a `ui.*` call writes to. The model is not asked to
        // narrate it: the hunks were computed before the bytes were written
        // (`ADR-0009`, point 3).
        accounting.displays_dropped += refused;
        for fact in facts {
            accounting.add_display(fact);
        }
        Ok(())
    }

    /// Run one capability call and write the `return` frame that settles it.
    ///
    /// Returns the display facts the capability's result states about itself,
    /// and how many of them were refused for size. A capability that changed a
    /// file knows what it changed, and the fact is derived here - on the host
    /// side, from typed data - rather than left for the model to narrate. A
    /// refusal states nothing: nothing changed.
    fn answer(
        &self,
        call: CallEvent,
        deadline: Deadline,
        host: &mut dyn CallHost,
        answered: &mut BTreeSet<CallId>,
    ) -> Result<(Vec<DisplayFact>, u64), KernelError> {
        let context = CallContext::new(call.id.clone(), deadline, Arc::clone(&self.cancels));
        let began = Instant::now();
        let outcome = host.call(&call, &context);
        let duration_ms = u64::try_from(began.elapsed().as_millis()).unwrap_or(u64::MAX);
        let (response, stated) = match outcome {
            Ok(result) => {
                // Before the value moves into the frame, and from the same
                // bytes the caller gets: one result, one reading of it.
                let stated = display::facts_for_call(&call.capability, &result);
                (
                    ReturnRequest {
                        call: call.call.clone(),
                        status: CallStatus::Ok,
                        result: Some(result),
                        error: None,
                        duration_ms,
                    },
                    stated,
                )
            }
            Err(mut error) => {
                // The correlation id has one owner on this wire: the `call`
                // frame this answer settles. A capability cannot see the id
                // (its `CallContext` carries the cell), and the bridge has
                // already overwritten whatever it supplied; a host that is not
                // the bridge could still fill it wrong or not at all. Stamping
                // it here, before the frame is validated, is what makes a
                // refusal and the call it names the same fact, for every
                // native namespace at once.
                error.correlation_id = call.call.to_string();
                (
                    ReturnRequest {
                        call: call.call.clone(),
                        status: CallStatus::Error,
                        result: None,
                        error: Some(error),
                        duration_ms,
                    },
                    (Vec::new(), 0),
                )
            }
        };
        // The frame is validated before it is written rather than by the
        // decoder on the other side: a `return` the protocol does not permit is
        // a host bug, and the runtime it was written for would have to tear
        // itself down to say so.
        response.validate()?;
        let frame = protocol::encode_request(&Request::Return(response))?;
        self.transport.send(&frame)?;
        answered.insert(call.call);
        Ok(stated)
    }

    /// Wait for one job and write the `return` frame that settles its call.
    ///
    /// The wait is the host's, not a poll: the bridge blocks on the job's
    /// condition variable until the worker records one terminal outcome or the
    /// cell's deadline passes. The frame is keyed by the call id that asked for
    /// the job, so a runtime that kept the handle can match the answer without
    /// a second id namespace.
    fn answer_wait(
        &self,
        wait: WaitEvent,
        deadline: Deadline,
        host: &mut dyn CallHost,
        answered: &mut BTreeSet<CallId>,
        accounting: &mut Accounting,
    ) -> Result<(), KernelError> {
        let began = Instant::now();
        let outcome = host.wait(&wait.call, deadline);
        let duration_ms = u64::try_from(began.elapsed().as_millis()).unwrap_or(u64::MAX);
        let response = match outcome {
            Ok(result) => ReturnRequest {
                call: wait.call.clone(),
                status: CallStatus::Ok,
                result: Some(result),
                error: None,
                duration_ms,
            },
            Err(mut error) => {
                // The same one-id rule as a call: the frame the host writes is
                // the only source of the correlation id.
                error.correlation_id = wait.call.to_string();
                ReturnRequest {
                    call: wait.call.clone(),
                    status: CallStatus::Error,
                    result: None,
                    error: Some(error),
                    duration_ms,
                }
            }
        };
        response.validate()?;
        let frame = protocol::encode_request(&Request::Return(response))?;
        self.transport.send(&frame)?;
        answered.insert(wait.call);
        accounting.calls += 1;
        Ok(())
    }

    fn settle(
        &self,
        n: u64,
        paths: &CellPaths,
        done: Done,
        accounting: Accounting,
    ) -> Result<CellOutcome, KernelError> {
        let stdout = self.out.check_report(n, &done.stdout, &paths.stdout)?;
        let stderr = self.out.check_report(n, &done.stderr, &paths.stderr)?;
        // The digest: the end of the cell's stdout, bounded before it is read,
        // and read through the descriptor the store created rather than the name
        // the cell owns. A cell that printed forty megabytes costs this many
        // bytes and not more, and `tail.bytes` says how much it did not show.
        let tail = self.out.tail(
            n,
            &paths.stdout,
            crate::replen_kernel::artifact::TAIL_CAP_BYTES,
        )?;
        let result = match (done.result, done.result_artifact) {
            (Some(text), None) => {
                let chars = text.chars().count();
                if chars > RESULT_INLINE_CAP_CHARS {
                    return Err(KernelError::ResultTooLarge {
                        id: done.id,
                        chars,
                        cap: RESULT_INLINE_CAP_CHARS,
                    });
                }
                CellResult::Inline(text)
            }
            (None, Some(claim)) => CellResult::Spilled(self.out.resolve_claim(n, &claim)?),
            (None, None) => CellResult::Empty,
            (Some(_), Some(_)) => {
                // `Done::validate` refuses this before it reaches here; the arm
                // exists so the match is total without an `unreachable!`.
                return Err(KernelError::Protocol(ProtocolError::Shape {
                    frame: "done",
                    detail: "both `result` and `result_artifact`".to_owned(),
                }));
            }
        };
        Ok(CellOutcome {
            id: done.id,
            status: done.status,
            result,
            error: done.error,
            stdout,
            stderr,
            tail,
            stderr_notices: accounting.notices,
            notices_dropped: accounting.notices_dropped,
            repairs: accounting.repairs,
            calls: accounting.calls,
            abandoned_calls: accounting.abandoned_calls,
            displays: accounting.displays,
            displays_dropped: accounting.displays_dropped,
            namespace: done.namespace,
            duration_ms: done.duration_ms,
        })
    }

    /// Write the namespace to `path` and report what travelled.
    ///
    /// The report is the point. A snapshot that silently dropped a name would
    /// make a restore that silently lost it, and the model would find out one
    /// cell later when a name it bound is not there. Every name that did not
    /// travel is in `omitted` with a reason, and a snapshot whose `status` is
    /// `error` never reached the file at all.
    ///
    /// The report carries the identity of the file the runtime created, and
    /// this is where the host records it: a restore sends it back, and a
    /// snapshot whose report carries none is refused rather than remembered as
    /// something a restore could not check.
    ///
    /// # Errors
    ///
    /// Returns [`KernelError::Closed`] when the kernel has been torn down,
    /// [`KernelError::Protocol`] when the request cannot be encoded or the reply
    /// is malformed, [`KernelError::Transport`] when the stream fails,
    /// [`KernelError::Exited`] when the runtime closes its stream instead of
    /// reporting, [`KernelError::Deadline`] when no report arrives in time,
    /// [`KernelError::Refused`] when the runtime could not read the request,
    /// [`KernelError::Namespace`] when the runtime reports a failure,
    /// [`KernelError::UnexpectedFrame`] when the frame is not the report this
    /// request is waiting for, and
    /// [`KernelError::UnidentifiedSnapshot`] when a successful report carries
    /// no identity.
    pub fn snapshot(
        &mut self,
        path: &std::path::Path,
        deadline: Deadline,
    ) -> Result<NamespaceReport, KernelError> {
        self.namespaces += 1;
        let id = CellId::new(format!("snapshot-{}", self.namespaces))?;
        let request = Request::Snapshot(SnapshotRequest {
            id: id.clone(),
            path: path.to_string_lossy().into_owned(),
        });
        let report = self.namespace_request(&request, &id, "snapshot", deadline)?;
        let identity =
            report
                .identity
                .clone()
                .ok_or_else(|| KernelError::UnidentifiedSnapshot {
                    path: path.to_path_buf(),
                })?;
        self.snapshots.insert(path.to_path_buf(), identity);
        Ok(report)
    }

    /// Read a namespace back from `path` and report what came back.
    ///
    /// A restore replaces the namespace rather than merging into it: see
    /// `PROTOCOL.md`. The frame says which names were installed, so a caller
    /// that expected a name and did not get it has the reason rather than a
    /// `NameError` three cells later.
    ///
    /// The identity recorded when this kernel wrote the snapshot travels with
    /// the request. A path this kernel never snapshotted has no identity to
    /// send, so it is refused before the runtime opens it: the run's own
    /// snapshots are the ones this kernel can prove.
    ///
    /// # Errors
    ///
    /// Returns [`KernelError::UnrecordedSnapshot`] when this kernel recorded no
    /// identity for `path`, and every error [`Kernel::restore_known`] returns.
    pub fn restore(
        &mut self,
        path: &std::path::Path,
        deadline: Deadline,
    ) -> Result<NamespaceReport, KernelError> {
        let identity =
            self.snapshots
                .get(path)
                .cloned()
                .ok_or_else(|| KernelError::UnrecordedSnapshot {
                    path: path.to_path_buf(),
                })?;
        self.restore_known(path, &identity, deadline)
    }

    /// Read a snapshot whose identity the caller holds.
    ///
    /// This is the seam a restarted kernel uses: after a crash the identity the
    /// dead kernel recorded is a fact the new one can be given - from the
    /// `snapshot` report that crossed the wire before the crash - and the
    /// runtime still checks it against the descriptor it opens. It is not a
    /// way to *discover* an identity; a session that wants to restore a
    /// snapshot it did not take in this process needs the identity recorded
    /// somewhere durable, which is a separate feature.
    ///
    /// # Errors
    ///
    /// Returns [`KernelError::Closed`] when the kernel has been torn down,
    /// [`KernelError::Protocol`] when the request cannot be encoded or the reply
    /// is malformed, [`KernelError::Transport`] when the stream fails,
    /// [`KernelError::Exited`] when the runtime closes its stream instead of
    /// reporting, [`KernelError::Deadline`] when no report arrives in time,
    /// [`KernelError::Refused`] when the runtime could not read the request,
    /// [`KernelError::Namespace`] when the runtime reports a failure, and
    /// [`KernelError::UnexpectedFrame`] when the frame is not the report this
    /// request is waiting for.
    pub fn restore_known(
        &mut self,
        path: &std::path::Path,
        identity: &str,
        deadline: Deadline,
    ) -> Result<NamespaceReport, KernelError> {
        self.namespaces += 1;
        let id = CellId::new(format!("restore-{}", self.namespaces))?;
        let request = Request::Restore(RestoreRequest {
            id: id.clone(),
            path: path.to_string_lossy().into_owned(),
            identity: identity.to_owned(),
        });
        self.namespace_request(&request, &id, "restored", deadline)
    }

    /// Write one namespace frame and read the report that settles it.
    ///
    /// One frame in, one frame out: a snapshot runs no cell, so there is nothing
    /// between the request and its report. A frame that is not the report is a
    /// stream out of step, and the kernel is torn down rather than left reading a
    /// `done` meant for a cell.
    fn namespace_request(
        &mut self,
        request: &Request,
        id: &CellId,
        expected: &'static str,
        deadline: Deadline,
    ) -> Result<NamespaceReport, KernelError> {
        if self.closed {
            return Err(KernelError::Closed);
        }
        let frame = protocol::encode_request(request)?;
        self.transport.send(&frame)?;
        let line = match self.transport.recv(deadline) {
            Ok(line) => line,
            Err(TransportError::Timeout) => {
                self.teardown();
                return Err(KernelError::Deadline { what: expected });
            }
            Err(error) => {
                let status = self.teardown();
                return Err(match error {
                    TransportError::Eof => self.exited(status),
                    other => KernelError::Transport(other),
                });
            }
        };
        let event = match protocol::decode_event(&line) {
            Ok(event) => event,
            Err(error) => {
                self.teardown();
                return Err(KernelError::Protocol(error));
            }
        };
        let report = match event {
            Event::Snapshot(report) if expected == "snapshot" && report.id == *id => report,
            Event::Restored(report) if expected == "restored" && report.id == *id => report,
            Event::ProtocolError(_) => {
                // The runtime could not read the frame and said so. There is
                // nothing to retry: the answer this call is waiting for is not
                // coming, so the request fails rather than hanging on a deadline
                // that says nothing about why.
                return Err(KernelError::Refused {
                    frame: expected,
                    detail: "the runtime could not read the request".to_owned(),
                });
            }
            other => {
                self.teardown();
                return Err(KernelError::UnexpectedFrame {
                    expected,
                    found: other.kind(),
                });
            }
        };
        if report.status == NamespaceStatus::Error {
            let (kind, message) = report.error.as_ref().map_or_else(
                || (SnapshotErrorKind::Internal, "no reason given".to_owned()),
                |error| (error.kind, error.message.clone()),
            );
            return Err(KernelError::Namespace {
                frame: expected,
                kind,
                message,
            });
        }
        Ok(report)
    }

    /// Drain the runtime and end it, stopping the host's jobs first.
    ///
    /// The host is told before the runtime is drained, so a deferred call's
    /// process group or server request is stopped while the kernel can still
    /// report what the teardown did. `Shutdown::jobs` is that report.
    ///
    /// # Errors
    ///
    /// Returns [`KernelError::Protocol`] when the shutdown frame cannot be
    /// encoded. A write to a stream that is already closed, or a read that
    /// fails, is not an error here: the kernel is ending either way, and
    /// [`Shutdown::how`] reports whether it drained or had to be killed.
    pub fn shutdown(
        &mut self,
        deadline: Deadline,
        host: &mut dyn CallHost,
    ) -> Result<Shutdown, KernelError> {
        let jobs = host.shutdown_jobs(deadline);
        if self.closed {
            return Ok(Shutdown {
                how: DrainHow::AlreadyClosed,
                reported: None,
                exit_code: None,
                jobs,
            });
        }
        let request = Request::Shutdown(ShutdownRequest { id: None });
        let frame = protocol::encode_request(&request)?;
        let mut how = DrainHow::Killed;
        let mut reported = None;
        if self.transport.send(&frame).is_ok() {
            loop {
                match self.transport.recv(deadline) {
                    Ok(line) => {
                        if let Ok(Event::Exit(exit)) = protocol::decode_event(&line) {
                            how = DrainHow::Drained;
                            reported = Some(exit.status);
                            break;
                        }
                    }
                    Err(TransportError::Eof) => {
                        how = DrainHow::Drained;
                        break;
                    }
                    Err(_) => break,
                }
            }
        }
        let exit_code = match how {
            DrainHow::Drained => self.reap_within(deadline),
            DrainHow::Killed | DrainHow::AlreadyClosed => self.kill_and_reap(),
        };
        Ok(Shutdown {
            how,
            reported,
            exit_code,
            jobs,
        })
    }

    /// An `Exited` error carrying the stderr tail that explains it.
    ///
    /// Every exit path goes through here so the code and the witness travel
    /// together: an `Exited` with no tail is the shape H8.36 could not name.
    fn exited(&self, status: Option<i32>) -> KernelError {
        KernelError::Exited {
            status,
            stderr: self.stderr_tail(),
        }
    }

    /// The end of the runtime's stderr log, when this kernel has one.
    ///
    /// The log is opened without following a symlink and without blocking, so
    /// an `Exited` cannot hang on a path a cell replaced with a fifo after the
    /// runtime died. Anything unreadable is an empty witness rather than a
    /// second failure: the exit code is still the typed answer.
    fn stderr_tail(&self) -> String {
        use std::io::{Read, Seek, SeekFrom};

        let Some(path) = self.stderr_log.as_deref() else {
            return String::new();
        };
        let Ok(mut file) = std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(nix::libc::O_NOFOLLOW | nix::libc::O_NONBLOCK | nix::libc::O_CLOEXEC)
            .open(path)
        else {
            return String::new();
        };
        let Ok(metadata) = file.metadata() else {
            return String::new();
        };
        if !metadata.is_file() {
            return String::new();
        }
        let start = metadata.len().saturating_sub(STDERR_TAIL_BYTES as u64);
        if file.seek(SeekFrom::Start(start)).is_err() {
            return String::new();
        }
        let mut bytes = Vec::new();
        if file.read_to_end(&mut bytes).is_err() {
            return String::new();
        }
        String::from_utf8_lossy(&bytes).into_owned()
    }

    /// Signal the group, reap, and forget the journal entry.
    ///
    /// Returns the exit code when the child was reaped. Safe to call twice; the
    /// second call does nothing.
    fn teardown(&mut self) -> Option<i32> {
        if self.closed {
            return None;
        }
        self.kill_and_reap()
    }

    /// Kill the group now, then reap. Used when the kernel did not drain.
    fn kill_and_reap(&mut self) -> Option<i32> {
        let mut child = self.child.take()?;
        let pid = child.id();
        let _ = process::kill_group(pid);
        let status = child.wait().ok().and_then(|status| status.code());
        self.kill_background_groups();
        self.release(pid);
        status
    }

    /// Signal the process groups the runtime started and had not seen end.
    ///
    /// A `bash()` command leads a group of its own, because `handle.kill()` has
    /// to reach what the command started; the kernel's group signal therefore
    /// does not reach it. The runtime lists the live ones in
    /// [`GROUPS_FILE`](crate::replen_kernel::artifact::GROUPS_FILE) and this is the other half
    /// of that contract. It runs after the kernel process is gone, so no group
    /// can be registered between the sweep and the end, and it is read at
    /// teardown rather than by a later process, so a reused group id is not the
    /// hazard a journal entry would be.
    ///
    /// The bytes come from [`GroupsRegistry`]'s descriptor, never from the path:
    /// a cell can replace `out/groups.txt` after its last registration, and a
    /// read of whatever the path names is a read of cell-controlled data - a
    /// forged registry suppresses or invents groups, and a FIFO makes it block.
    /// The descriptor names the inode this kernel created, and the runtime
    /// unlinked its name before the first cell ran.
    fn kill_background_groups(&self) {
        let Some(groups) = &self.groups else {
            return;
        };
        if let Some(text) = groups.text() {
            for line in text.lines() {
                let Ok(pgid) = line.trim().parse::<u32>() else {
                    continue;
                };
                let _ = process::kill_group(pgid);
            }
        }
        // The name is already gone in the normal case; removing it also cleans a
        // swap a cell made, and `remove_file` removes an entry rather than
        // following it, so a link's target is untouched.
        let _ = std::fs::remove_file(&groups.path);
    }

    /// Reap a runtime that said it is leaving, killing only if it lingers.
    ///
    /// A drained runtime has answered `exit`; killing it in the same breath
    /// would turn a clean exit into a signal death and lose the code, so the
    /// wait comes first and the kill is the fallback. The wait is on a thread
    /// feeding a channel, which is a real condition rather than a poll.
    fn reap_within(&mut self, deadline: Deadline) -> Option<i32> {
        let mut child = self.child.take()?;
        let pid = child.id();
        let (done, waited) = std::sync::mpsc::channel();
        let handle = std::thread::spawn(move || {
            let status = child.wait().ok().and_then(|status| status.code());
            let _ = done.send(status);
        });
        let status = waited
            .recv_timeout(deadline.remaining())
            .unwrap_or_else(|_| {
                // Still there after its own grace: the group goes now, and the
                // wait returns as soon as the signal lands.
                let _ = process::kill_group(pid);
                waited.recv().ok().flatten()
            });
        let _ = handle.join();
        self.kill_background_groups();
        self.release(pid);
        status
    }

    /// Close the stream, forget the journal entry and mark the kernel closed.
    fn release(&mut self, pid: u32) {
        self.transport.close();
        if let Some(journal) = &self.journal {
            let _ = journal.forget(pid);
        }
        self.closed = true;
    }

    fn handshake(&mut self, deadline: Deadline) -> Result<(), KernelError> {
        let line = self.transport.recv(deadline)?;
        let event = protocol::decode_event(&line)?;
        let Event::Ready(ready) = event else {
            return Err(KernelError::UnexpectedFrame {
                expected: "ready",
                found: event.kind(),
            });
        };
        check_ready_version(ready.protocol, KERNEL_PROTOCOL)?;
        self.ready = ready;
        Ok(())
    }
}

/// The `ready` rule: the runtime and the host are peers on one pipe, so the
/// minor must match exactly.
///
/// [`crate::replen_core::Version::check`] is the data rule and is wrong here. A frame is
/// a closed object, so an older runtime beside a newer host would meet the
/// refusal at the first frame carrying a new field, naming a field instead of
/// the version. The versions are parameters rather than the constant so a test
/// can ask the rule at a supported minor above zero: `KERNEL_PROTOCOL` is `2.2`
/// today, where the two rules agree and a test against the constant alone could
/// not tell them apart.
const fn check_ready_version(found: Version, supported: Version) -> Result<(), VersionMismatch> {
    found.check_peer(supported)
}

impl Drop for Kernel {
    fn drop(&mut self) {
        if self.closed {
            return;
        }
        // A drop cannot report a failure, so it does the one thing that cannot
        // be deferred: it kills the group. A journal entry that survives a
        // failed `forget` is cleaned by the next reconciliation, which is what
        // the journal is for.
        self.kill_and_reap();
    }
}

/// Attribute a failed handshake to the launcher, when the evidence says so.
///
/// The launcher's refusal is exit 2 **and** its own
/// `replen-sandbox-exec: sandbox.*` line on the stderr log. The first alone is not
/// evidence: the launcher either exits 2 or replaces itself with the runtime, and
/// the runtime can exit 2 as well, so a bare code cannot say which process
/// answered. The line can: `landlock::abi` and the ruleset step write it before
/// control leaves the launcher. Without the line the error that was seen travels
/// unchanged, because blaming the sandbox for the interpreter's `SystemExit: 2`
/// sends the reader to the wrong file.
///
/// The child may not have been reaped when the handshake gives up - EOF can
/// arrive before `try_wait` sees the exit - so an unreaped status is not a
/// reason to discard the line. A status other than 2 with the line is
/// contradictory, and the code wins: the exit contract is the launcher's only
/// answer.
fn handshake_failure(
    launcher: Option<&Launcher>,
    status: Option<i32>,
    stderr: &str,
    error: KernelError,
) -> KernelError {
    match launcher {
        Some(launcher) if matches!(status, None | Some(LAUNCHER_REFUSED)) => {
            launcher_refused_line(stderr).map_or(error, |refusal| KernelError::LauncherRefused {
                program: launcher.program.clone(),
                status,
                detail: refusal.to_owned(),
            })
        }
        _ => error,
    }
}

/// The launcher's own refusal line, if the stderr log carries one.
///
/// The format is `replen-sandbox-exec: sandbox.<code>: <message>`, written by
/// `replen-sandbox-exec`'s `main` for every refusal. A traceback that merely
/// mentions the text does not start the line, so it cannot attribute itself.
/// The line is also the operator's sentence: it names the step that failed, and
/// the handshake's "the runtime closed its stream" does not.
fn launcher_refused_line(stderr: &str) -> Option<&str> {
    stderr
        .lines()
        .find(|line| line.starts_with("replen-sandbox-exec: sandbox."))
        .map(str::trim)
}

/// The default grace a [`Kernel::spawn`] caller passes for `ready`.
#[must_use]
pub fn ready_deadline() -> Deadline {
    Deadline::after(DEFAULT_READY_TIMEOUT)
}

/// The default grace a [`Kernel::shutdown`] caller passes.
#[must_use]
pub fn shutdown_deadline() -> Deadline {
    Deadline::after(DEFAULT_SHUTDOWN_GRACE)
}

/// Refuse a runtime whose interpreter or `PYTHONPATH` comes from the workspace.
///
/// Python consults `PYTHONPATH` before the standard library, and the kernel
/// starts the runtime in the workspace with `-P` so only `PYTHONPATH` remains.
/// The cell's own `bash()` can write every path under the workspace, so an entry
/// there is a module the cell may replace and the runtime will load: `traceback`
/// on the first raise, `dill` on a snapshot, `types` in the next interpreter
/// before this package runs at all. The origin check in the import policy guards
/// the cell's own imports; it cannot guard the runtime's. The only honest answer
/// is not to start.
///
/// `PATH` is the same rule one step earlier, and it is the step the runtime
/// cannot take. The kernel starts `python3` by name, so the search for the
/// interpreter happens in the parent, before the interpreter exists: a workspace
/// `bin/python3` earlier on the effective `PATH` is the program that runs, and
/// any check inside `replen_runtime` is a filter the process must already have
/// survived. The effective `PATH` is the one the child is given - the spec's
/// `PATH` when it sets one, otherwise the parent's, which the environment policy
/// copies - and the first entry that holds an executable is what the spawn will
/// run. A program the effective `PATH` does not find is left to the spawn's own
/// `NotFound`, which names it; this check never replaces that error with one of
/// its own.
fn ensure_runtime_outside_workspace(spec: &SpawnSpec) -> Result<(), KernelError> {
    let workspace = spec.cwd.canonicalize().unwrap_or_else(|_| spec.cwd.clone());
    for (name, value) in &spec.env_set {
        if name.to_string_lossy() != "PYTHONPATH" {
            continue;
        }
        for entry in value.to_string_lossy().split(':') {
            let path = if entry.is_empty() || Path::new(entry).is_relative() {
                workspace.join(entry)
            } else {
                PathBuf::from(entry)
            };
            let resolved = path.canonicalize().unwrap_or_else(|_| path.clone());
            if resolved.starts_with(&workspace) || path.starts_with(&workspace) {
                return Err(KernelError::CellWritableRuntime {
                    path: resolved,
                    workspace,
                });
            }
        }
    }
    if let Some(program) = resolved_program(spec) {
        let resolved = program.canonicalize().unwrap_or_else(|_| program.clone());
        if resolved.starts_with(&workspace) || program.starts_with(&workspace) {
            return Err(KernelError::CellWritableRuntime {
                path: resolved,
                workspace,
            });
        }
    }
    Ok(())
}

/// The executable the spawn will run, when the effective `PATH` finds it.
///
/// The three cases are the ones `execvp` distinguishes: an absolute program is
/// itself; a program with a separator is a path and not a search, resolved
/// against the directory the child runs in; a bare name is the first entry of
/// the effective `PATH` that holds an executable, in the order the search uses.
/// `None` when a bare name is on no entry, so the spawn reports the program it
/// could not find rather than this check inventing a second reason.
fn resolved_program(spec: &SpawnSpec) -> Option<PathBuf> {
    if spec.program.is_absolute() {
        return Some(spec.program.clone());
    }
    if spec.program.components().count() > 1 {
        return Some(spec.cwd.join(&spec.program));
    }
    let path = effective_path(spec)?;
    for entry in path.to_string_lossy().split(':') {
        // The search runs with the child's directory as its working directory,
        // so a relative entry - and the empty entry - names a directory under
        // the workspace even though the daemon was started somewhere else.
        // Joining it to the daemon's own cwd is the defect this check was
        // written for: it finds nothing, the spawn goes through, and the child
        // then runs the planted interpreter.
        let directory = if entry.is_empty() || Path::new(entry).is_relative() {
            spec.cwd.join(entry)
        } else {
            PathBuf::from(entry)
        };
        let candidate = directory.join(&spec.program);
        if is_executable(&candidate) {
            return Some(candidate);
        }
    }
    None
}

/// The `PATH` a spawn searches: the spec's value when it sets one, else the
/// parent's.
///
/// The environment policy clears the child's environment and copies back only
/// what it names, so the parent's `PATH` is what the child inherits when the
/// spec sets none - and the spec's, last one wins, is what `Command::env` left
/// in place when it sets one. A relative entry names a directory under the
/// child's own, which is the workspace, and an empty entry is that directory -
/// both are joined to `spec.cwd` rather than to the daemon's working directory,
/// because the search runs after the child has changed into its own.
fn effective_path(spec: &SpawnSpec) -> Option<std::ffi::OsString> {
    let mut named = None;
    for (name, value) in &spec.env_set {
        if name.to_string_lossy() == "PATH" {
            named = Some(value.clone());
        }
    }
    named.or_else(|| std::env::var_os("PATH"))
}

/// Whether `path` is a file with an execute bit, as the search asks.
fn is_executable(path: &Path) -> bool {
    std::fs::metadata(path)
        .is_ok_and(|metadata| metadata.is_file() && metadata.permissions().mode() & 0o111 != 0)
}

/// Refuse a journal whose file is inside the workspace.
///
/// The descriptor an [`OrphanJournal`] holds pins the inode and the name, not
/// the bytes: a cell that writes the file through the path the session
/// directory gave it changes what the next daemon reads, and the identity check
/// cannot see the difference because the identity still matches. The journal is
/// a record about processes, so its content is a decision input; a directory the
/// cell can write must not hold it. The path is canonicalized so a symlinked
/// parent cannot smuggle it in.
fn ensure_journal_outside_workspace(
    spec: &SpawnSpec,
    journal: &OrphanJournal,
) -> Result<(), KernelError> {
    let workspace = spec.cwd.canonicalize().unwrap_or_else(|_| spec.cwd.clone());
    let path = journal.path();
    let resolved = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
    if resolved.starts_with(&workspace) || path.starts_with(&workspace) {
        return Err(KernelError::JournalInWorkspace {
            path: resolved,
            workspace,
        });
    }
    Ok(())
}

/// Why the supervisor refused to do something.
#[derive(Debug)]
pub enum KernelError {
    /// A frame was not what the protocol documents.
    Protocol(ProtocolError),
    /// The stream failed.
    Transport(TransportError),
    /// The process could not be started.
    Process(ProcessError),
    /// An artifact could not be written or resolved.
    Artifact(crate::replen_kernel::artifact::ArtifactError),
    /// The journal could not be read or written.
    Journal(crate::replen_kernel::journal::JournalError),
    /// The runtime speaks a version other than this build's.
    Version(VersionMismatch),
    /// The frame set is closed, and this frame was the wrong one.
    UnexpectedFrame {
        /// What was expected.
        expected: &'static str,
        /// What arrived.
        found: &'static str,
    },
    /// A frame settled a request that is not the one in flight.
    UnexpectedId {
        /// The id in flight.
        expected: CellId,
        /// The id the frame carried.
        found: CellId,
    },
    /// A result that should have become an artifact instead.
    ResultTooLarge {
        /// The cell.
        id: CellId,
        /// The characters it holds.
        chars: usize,
        /// The cap.
        cap: usize,
    },
    /// A wait ran out, and the kernel was torn down.
    Deadline {
        /// What was being waited for.
        what: &'static str,
    },
    /// The runtime closed its stream.
    Exited {
        /// The exit code, when it was reaped.
        status: Option<i32>,
        /// The end of the runtime's stderr log, when the spawn spec named one.
        ///
        /// At most [`STDERR_TAIL_BYTES`] and empty when this kernel has no log
        /// (an attached transport) or the file cannot be read. The text is here
        /// rather than only on disk because the log lives in a caller's fixture,
        /// which is usually removed while this error unwinds: the message a
        /// test failure keeps is the one that has to carry the witness.
        stderr: String,
    },
    /// The runtime sent more malformed frames than the repair budget allows.
    TooManyRepairs {
        /// How many arrived.
        repairs: u64,
    },
    /// The kernel is already closed.
    Closed,
    /// A snapshot or a restore reported that it could not finish.
    Namespace {
        /// Which frame reported it.
        frame: &'static str,
        /// The closed set of ways it failed.
        kind: SnapshotErrorKind,
        /// One sentence from the runtime.
        message: String,
    },
    /// The runtime answered a request with a repair notice instead of a report.
    Refused {
        /// The frame that was expected.
        frame: &'static str,
        /// What the runtime said.
        detail: String,
    },
    /// The process-group registry could not be created.
    GroupsRegistry {
        /// The file it had to be.
        path: PathBuf,
        /// What the system said.
        source: std::io::Error,
    },
    /// The runtime would start from, or load from, a directory the cell can write.
    CellWritableRuntime {
        /// The path that came from the workspace: the interpreter the effective
        /// `PATH` resolves to, or a `PYTHONPATH` entry.
        path: PathBuf,
        /// The workspace whose files the cell's `bash()` can write.
        workspace: PathBuf,
    },
    /// A launcher in front of the runtime never handed one over.
    ///
    /// `replen-sandbox-exec` is that launcher: it applies a landlock ruleset and
    /// then execs, and a launcher that cannot confine exits 2 without exec'ing.
    /// The kernel therefore did not start, which is the whole point: there is no
    /// unconfined session behind this error. The variant is chosen only when the
    /// launcher's own `replen-sandbox-exec: sandbox.*` line is on the stderr log,
    /// because the runtime can exit 2 as well.
    LauncherRefused {
        /// The launcher's program.
        program: PathBuf,
        /// Its exit code, when it had already been reaped.
        status: Option<i32>,
        /// What the handshake saw before it gave up.
        detail: String,
    },
    /// A snapshot reply did not report the identity of the file it wrote.
    ///
    /// A restore is the same file two requests later, and the name between them
    /// is the cell's. Without the `(device, inode)` the host has nothing to
    /// check the name against, so a kernel that cannot record an identity
    /// refuses the snapshot rather than promising a restore it cannot verify.
    UnidentifiedSnapshot {
        /// The path the snapshot was written to.
        path: PathBuf,
    },
    /// A restore named a snapshot this kernel never took.
    ///
    /// The identity is recorded when the snapshot is written and sent back on
    /// the restore; a kernel that holds none for the path has no way to prove
    /// what the file is, so it refuses before the runtime opens it. Restoring a
    /// snapshot across sessions - discovering its identity rather than
    /// remembering it - is a separate feature.
    UnrecordedSnapshot {
        /// The path the restore named.
        path: PathBuf,
    },
    /// The orphan journal is a file inside the workspace.
    ///
    /// The journal's descriptor pins the inode and the name, not the bytes: a
    /// cell that can write the file through the session directory's path can
    /// change what the next daemon reads, whatever identity the descriptor
    /// holds. The kernel therefore accepts no journal under the workspace.
    JournalInWorkspace {
        /// The journal file.
        path: PathBuf,
        /// The workspace whose files the cell's `bash()` can write.
        workspace: PathBuf,
    },
}

impl std::fmt::Display for KernelError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Protocol(error) => write!(f, "{error}"),
            Self::Transport(error) => write!(f, "{error}"),
            Self::Process(error) => write!(f, "{error}"),
            Self::Artifact(error) => write!(f, "{error}"),
            Self::Journal(error) => write!(f, "{error}"),
            Self::Version(error) => write!(f, "{error}"),
            Self::UnexpectedFrame { expected, found } => {
                write!(f, "expected {expected}, found a `{found}` frame")
            }
            Self::UnexpectedId { expected, found } => {
                write!(f, "expected a frame for `{expected}`, found `{found}`")
            }
            Self::ResultTooLarge { id, chars, cap } => write!(
                f,
                "`{id}` returned {chars} characters, past the {cap}-character inline cap"
            ),
            Self::Deadline { what } => write!(f, "the deadline for {what} passed"),
            Self::Exited { status, stderr } => {
                match status {
                    Some(code) => write!(f, "the runtime exited with code {code}")?,
                    None => f.write_str("the runtime exited")?,
                }
                if !stderr.trim().is_empty() {
                    write!(f, "; stderr tail:\n{}", stderr.trim_end())?;
                }
                Ok(())
            }
            Self::TooManyRepairs { repairs } => {
                write!(f, "the runtime sent {repairs} malformed frames in one cell")
            }
            Self::Closed => f.write_str("the kernel is already closed"),
            Self::Namespace {
                frame,
                kind,
                message,
            } => write!(f, "a `{frame}` failed ({kind:?}): {message}"),
            Self::Refused { frame, detail } => {
                write!(f, "the runtime refused the `{frame}` request: {detail}")
            }
            Self::GroupsRegistry { path, source } => write!(
                f,
                "the process-group registry at {} could not be created: {source}",
                path.display()
            ),
            Self::CellWritableRuntime { path, workspace } => write!(
                f,
                "the runtime would start from {}, which is inside the workspace {} \
                 the cell's own `bash()` can write: a program or module the cell can \
                 replace must not decide what the runtime runs, so install the \
                 runtime outside the workspace",
                path.display(),
                workspace.display()
            ),
            Self::UnidentifiedSnapshot { path } => write!(
                f,
                "the snapshot at {} reported no identity: a restore could not tell \
                 the file from one a cell renamed over it, so nothing is recorded",
                path.display()
            ),
            Self::UnrecordedSnapshot { path } => write!(
                f,
                "no snapshot of {} was recorded by this kernel, so a restore cannot \
                 prove which file the name means: restore a snapshot this kernel \
                 took, or record its identity before restoring",
                path.display()
            ),
            Self::JournalInWorkspace { path, workspace } => write!(
                f,
                "the orphan journal at {} is inside the workspace {} the cell's own \
                 `bash()` can write: a cell that writes the file by name changes \
                 what the next daemon reconciles, so keep the journal outside the \
                 workspace",
                path.display(),
                workspace.display()
            ),
            Self::LauncherRefused {
                program,
                status,
                detail,
            } => match status {
                Some(code) => write!(
                    f,
                    "the launcher {} exited with code {code} without handing over a runtime, \
                     so the kernel was not started: {detail}",
                    program.display()
                ),
                None => write!(
                    f,
                    "the launcher {} did not hand over a runtime, so the kernel was not \
                     started: {detail}",
                    program.display()
                ),
            },
        }
    }
}

impl std::error::Error for KernelError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Protocol(error) => Some(error),
            Self::Transport(error) => Some(error),
            Self::Process(error) => Some(error),
            Self::Artifact(error) => Some(error),
            Self::Journal(error) => Some(error),
            Self::Version(error) => Some(error),
            _ => None,
        }
    }
}

impl From<ProtocolError> for KernelError {
    fn from(error: ProtocolError) -> Self {
        Self::Protocol(error)
    }
}

impl From<TransportError> for KernelError {
    fn from(error: TransportError) -> Self {
        Self::Transport(error)
    }
}

impl From<ProcessError> for KernelError {
    fn from(error: ProcessError) -> Self {
        Self::Process(error)
    }
}

impl From<crate::replen_kernel::artifact::ArtifactError> for KernelError {
    fn from(error: crate::replen_kernel::artifact::ArtifactError) -> Self {
        Self::Artifact(error)
    }
}

impl From<crate::replen_kernel::journal::JournalError> for KernelError {
    fn from(error: crate::replen_kernel::journal::JournalError) -> Self {
        Self::Journal(error)
    }
}

impl From<VersionMismatch> for KernelError {
    fn from(error: VersionMismatch) -> Self {
        Self::Version(error)
    }
}

#[cfg(test)]
mod tests {
    use super::{KernelError, check_ready_version, handshake_failure, launcher_refused_line};
    use crate::replen_core::{Version, VersionMismatch};
    use crate::replen_kernel::process::Launcher;
    use crate::replen_kernel::protocol::KERNEL_PROTOCOL;

    /// The line `replen-sandbox-exec` writes for a refusal, verbatim.
    const REFUSED: &str = "replen-sandbox-exec: sandbox.landlock_failed: this kernel has no \
                           landlock (Function not implemented); a process that cannot be \
                           confined does not run\nreplen-sandbox-exec: refusing to run: a process \
                           that cannot be confined does not start\n";

    fn launcher() -> Launcher {
        Launcher {
            program: std::path::PathBuf::from("/usr/lib/replen/replen-sandbox-exec"),
            args: vec![std::ffi::OsString::from("--")],
        }
    }

    #[test]
    fn a_launcher_that_never_hands_over_is_named_and_its_exit_code_is_kept() {
        // The launcher applied nothing and exited 2, so `ready` never arrived.
        // The caller has to learn that a sandbox refused, not that a runtime
        // crashed: the first is one edit away from working and the second is a
        // bug hunt. The stderr line is what makes the attribution evidence
        // rather than a guess from the code.
        let error = handshake_failure(
            Some(&launcher()),
            Some(2),
            REFUSED,
            KernelError::Exited {
                status: Some(2),
                stderr: String::new(),
            },
        );
        let text = error.to_string();
        assert!(
            text.contains("replen-sandbox-exec"),
            "the error must name the launcher: {text}"
        );
        assert!(
            text.contains("not started"),
            "the error must say the kernel did not start: {text}"
        );
        assert!(
            text.contains("sandbox.landlock_failed"),
            "the error must carry the launcher's own reason: {text}"
        );
        assert!(
            matches!(
                error,
                KernelError::LauncherRefused {
                    status: Some(2),
                    ..
                }
            ),
            "the exit code must survive the attribution: {error:?}"
        );
    }

    #[test]
    fn a_runtime_that_exits_two_keeps_its_own_error() {
        // The runtime can exit 2 too. Without the launcher's own line the code
        // says nothing about which process answered, and the interpreter's
        // failure must not be reported as a sandbox refusal.
        let error = handshake_failure(
            Some(&launcher()),
            Some(2),
            "Traceback (most recent call last):\n  File \"<stdin>\", line 1, in <module>\n\
             SystemExit: 2\n",
            KernelError::Exited {
                status: Some(2),
                stderr: String::new(),
            },
        );
        assert!(
            matches!(
                error,
                KernelError::Exited {
                    status: Some(2),
                    ..
                }
            ),
            "a runtime that exits 2 must keep its own error: {error:?}"
        );
        assert!(
            !error.to_string().contains("launcher"),
            "the launcher must not be named for the runtime's exit: {error}"
        );
    }

    #[test]
    fn a_traceback_that_mentions_the_launcher_does_not_attribute_itself() {
        // The match is on the start of a line: a traceback line that quotes the
        // text is still the runtime's.
        assert!(
            launcher_refused_line(
                "  File \"replen-sandbox-exec: sandbox.landlock_failed\", line 1\n"
            )
            .is_none()
        );
        assert!(launcher_refused_line(REFUSED).is_some());
    }

    #[test]
    fn a_runtime_that_crashes_behind_a_launcher_keeps_its_own_error() {
        // The launcher handed over and the interpreter then died with its own
        // code, so there is no launcher line beside it.
        let error = handshake_failure(
            Some(&launcher()),
            Some(1),
            "",
            KernelError::Exited {
                status: Some(1),
                stderr: String::new(),
            },
        );
        assert!(
            matches!(
                error,
                KernelError::Exited {
                    status: Some(1),
                    ..
                }
            ),
            "a runtime that ran and crashed must keep its own error: {error:?}"
        );
        assert!(
            !error.to_string().contains("launcher"),
            "the launcher must not be named for the runtime's exit: {error}"
        );
    }

    #[test]
    fn a_child_reaped_without_a_code_and_no_line_is_not_blamed_on_the_launcher() {
        // Killed by a signal and no launcher line: there is no exit code and no
        // evidence about which process failed, so the error that was seen
        // travels unchanged rather than being pinned on the sandbox.
        let error = handshake_failure(
            Some(&launcher()),
            None,
            "",
            KernelError::Exited {
                status: None,
                stderr: String::new(),
            },
        );
        assert!(
            matches!(error, KernelError::Exited { status: None, .. }),
            "an unattributable exit must not be reported as a launcher refusal: {error:?}"
        );
    }

    #[test]
    fn an_unreaped_child_with_the_launcher_line_is_attributed() {
        // EOF can arrive before `try_wait` sees the exit. The line is the
        // evidence and it does not race, so the refusal is still named; the
        // status stays `None` because no code was reaped yet.
        let error = handshake_failure(
            Some(&launcher()),
            None,
            REFUSED,
            KernelError::Exited {
                status: None,
                stderr: String::new(),
            },
        );
        assert!(
            matches!(error, KernelError::LauncherRefused { status: None, .. }),
            "the launcher's own line must attribute an unreaped exit: {error:?}"
        );
    }

    #[test]
    fn a_runtime_with_no_launcher_keeps_its_own_error() {
        // No launcher, nothing to blame but the runtime: the error must not be
        // rewritten, because a caller that is debugging the interpreter needs
        // the interpreter's answer. Even the refusal text cannot attribute it
        // to a launcher that was never in the spec.
        let error = handshake_failure(
            None,
            Some(2),
            REFUSED,
            KernelError::Exited {
                status: Some(2),
                stderr: String::new(),
            },
        );
        assert!(
            matches!(
                error,
                KernelError::Exited {
                    status: Some(2),
                    ..
                }
            ),
            "the runtime's own failure must travel unchanged: {error:?}"
        );
    }

    #[test]
    fn an_exit_error_prints_the_stderr_tail_it_carries() {
        // The message is what a test failure keeps when the fixture that owns
        // the log is gone. A code alone is the opaque failure H8.36 could not
        // name; the tail is the sentence that says why.
        let error = KernelError::Exited {
            status: Some(1),
            stderr: "Traceback (most recent call last):\nRuntimeError: witness\n".to_owned(),
        };
        let text = error.to_string();
        assert!(text.contains("code 1"), "{text}");
        assert!(text.contains("RuntimeError: witness"), "{text}");
        assert!(!text.ends_with('\n'), "the tail is trimmed: {text:?}");

        let without = KernelError::Exited {
            status: Some(1),
            stderr: String::new(),
        };
        assert_eq!(without.to_string(), "the runtime exited with code 1");
    }

    #[test]
    fn a_runtime_on_another_minor_is_refused_by_the_ready_rule() {
        // `KERNEL_PROTOCOL` is 2.2, where `Version::check` and
        // `Version::check_peer` agree, so the rule is asked at the constant and
        // at its neighbours: the data rule would accept a 2.1 runtime there,
        // and that drift is what this test exists to refuse. An older runtime
        // writes frames the newer host may answer with a field the runtime
        // refuses, so the refusal has to name the version at `ready` rather
        // than the field later.
        let supported = Version::new(2, 2);
        for minor in [0, 1, 3] {
            let found = Version::new(2, minor);
            assert_eq!(
                check_ready_version(found, supported),
                Err(VersionMismatch::Minor { found, supported }),
                "{found} beside {supported} must be refused"
            );
        }
        assert_eq!(
            check_ready_version(KERNEL_PROTOCOL, KERNEL_PROTOCOL),
            Ok(())
        );
    }
}
