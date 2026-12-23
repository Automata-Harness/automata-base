//! The production [`Effects`] host: the one way a workflow runs.
//!
//! The daemon and `automata run` both link this module. It is the crate's type, not
//! a copy: `crates/automata-daemon/src/workflow_host.rs` re-exports it, and the
//! headless entry point builds it too, so there is one host and one writer of
//! the effects a graph asks for. The executor decides; this module does the
//! five things it cannot. A command
//! is a real process in the workspace, started in its own process group with a
//! deadline and bounded output. A gate is the same process classified through
//! `scripts/coord/evidence.py`, not by its exit code alone: an exit 0 that
//! printed `running 0 tests` is [`EvidenceClass::Vacuous`], and the executor
//! treats it as red. An agent is one model call through [`automata_agent`]. A human
//! is a question on [`automata_questions`]' record and fold, answered over the client
//! protocol. Facts are the item's own front-matter fields, which is what a
//! cross-node flow reads.
//!
//! # The group, and what it does not contain
//!
//! The deadline signals the command's process group, and the signal is re-sent
//! until the group is empty or a bounded grace passes. A member that forked
//! between the first scan and the signal is therefore caught rather than left
//! behind: as long as any member lives, the group id still resolves and the
//! next pass reaches the child.
//!
//! That is teardown, not containment. A child that leaves the group - `setsid`,
//! a daemon that detaches itself, a service manager - is not reached by
//! `killpg`. The effect does not wait on it either: a child that inherited
//! stdout or stderr can hold the stream open, so the host keeps the read side
//! of a socketpair and shuts it down at the deadline. The reader returns EOF,
//! sends the bytes it read and drops its end; bytes that arrive after that are
//! dropped, and a writer that reaches the closed side gets `EPIPE`/`SIGPIPE`.
//! The reader thread is never joined. The effect is bounded by the deadline
//! plus [`GROUP_PROBE_GRACE`], [`REAP_GRACE`] and one shared [`READER_GRACE`]
//! window for stdout, stderr and both retries.
//!
//! The process may survive. R2.28 measured cgroup v2 `cgroup.kill` and a PID
//! namespace on this host and **accepted the limit** instead: a workflow
//! command is a trusted document action, and a per-command cgroup or a user
//! namespace changes every command's identity or spawn semantics to contain a
//! process the effect no longer waits on. ADR-0015 records the measurements and
//! the cost. What the host owes the operator instead is the fact: when the
//! deadline fires, it snapshots the command's descendants that are outside its
//! process group, checks them again after the group kill, and reports
//! `detached` on `workflow.finished`. A false value means "none observed", not
//! "none exists"; a process reparented before the deadline is not observable.
//! `a_child_that_leaves_the_group_outlives_the_deadline` and
//! `an_escaped_child_holding_the_stream_does_not_hold_the_effect` are the
//! witnesses: the first that the child can survive, the second that the effect
//! does not. `an_escaped_child_alive_after_the_deadline_sets_detached` is the
//! witness that the operator is told.
//!
//! When the group bound expires with a member still in the group, the kill
//! returns [`GroupState::Remain`], the timed-out outcome's stderr carries the
//! note, and the run's log prints it. A capped kill is reported, never
//! silently called empty.
//!
//! # One writer
//!
//! The executor is the only writer of run state. This host writes two things
//! beside it: the process effects the executor asked for, and the item's
//! `workflow: <name>@<hash>` line. The line is the one field `dispatch.py` does
//! not write (the coordinator's board is out of this item's scope), and it is
//! written before the first action so every board rewrite preserves it: the
//! board's own writer changes only the fields it names and appends new ones, so
//! an unknown field survives every transition.
//!
//! # The done guard, twice
//!
//! A `dispatch.py` command that writes `outcome: done` is refused on an unsealed
//! graph by the executor. This host refuses it again at the process boundary
//! through the same [`classify_dispatch`], because a command host that only
//! trusted its caller would be the place an unsealed graph lands `done`.
//!
//! # The hash on the line
//!
//! `hash` is [`automata_config::content_hash`] of the document that won its layer:
//! FNV-1a 64 over the bytes, with no path, time, locale or architecture in the
//! input. Two machines that read the same document write the same line.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::io::{Read, Write};
use std::net::Shutdown;
use std::os::fd::OwnedFd;
use std::os::unix::net::UnixStream;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, mpsc};
use std::time::{Duration, Instant};

use automata_agent::{Agent, Cancel, Clock, Limits, NoTools, ONE_TURN, SystemClock};
use automata_budget::{Attribution, Ledger};
use automata_config::TRUST_WINDOW_MS;
use automata_core::{RunId, SessionId, WORKSPACE_MARKER};
use automata_kernel::EnvPolicy;
use automata_orchestrator::workflow::{
    AgentEvidence, AgentOutcome, AgentReply, AgentRequest, Answer, CommandOutcome, DoneRoute,
    Effects, EvidenceClass, GateOutcome, Refusal, RunIdentity, classify_dispatch,
};
use automata_proto::event::PendingEvent;
use automata_proto::method::QuestionView;
use automata_proto::serde_json::Value;
use automata_proto::server::Publisher;
use automata_provider::{Conversation, Provider};
use automata_questions::{
    Answer as QuestionChoice, AskAuthority, Inbox, PlanAsker, QuestionDraft, QuestionEvent,
    QuestionId, QuestionKind,
};
use automata_roles::{Role, RoleId};
use nix::errno::Errno;
use nix::sys::signal::{Signal, killpg};
use nix::unistd::Pid;

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// The most bytes of one process stream the host keeps.
///
/// The kernel's inline-result cap is 16 KiB; a command's log is not the model's
/// reply, so this is larger. A stream past the cap is truncated at a character
/// boundary and the cut is named in the text, never silently dropped.
pub const MAX_STREAM_BYTES: usize = 1024 * 1024;

/// How long one command or gate may run unless the caller says otherwise.
pub const DEFAULT_COMMAND_TIMEOUT: Duration = Duration::from_mins(10);

/// How long a killed command's waiter may take to report its status.
const REAP_GRACE: Duration = Duration::from_secs(5);

/// How long the group kill keeps re-signalling while its members disappear.
///
/// The kernel delivers `-pgid` to the members it sees at that instant. A member
/// that forked between that scan and the signal leaves a child in the group
/// that the first pass did not reach; the group id still resolves while the
/// child lives, so one more pass reaches it. The loop stops at `ESRCH`; this is
/// only the upper bound on how long a group of zombies may keep the answer
/// waiting.
const GROUP_PROBE_GRACE: Duration = Duration::from_millis(500);

/// How long the group loop waits between a signal and the next probe.
const GROUP_PROBE_POLL: Duration = Duration::from_millis(1);

/// The one window the effect gives both stream readers for their last bytes.
///
/// This is a shared deadline for stdout and stderr, not a grace per stream and
/// per wait: the effect's bound is the command deadline plus
/// [`GROUP_PROBE_GRACE`], [`REAP_GRACE`] and this single window. A reader that
/// misses it has the read sides shut down; the retry reads from the same
/// deadline, so a slow stream cannot spend a second window.
const READER_GRACE: Duration = Duration::from_secs(1);

/// What the group kill's bound saw when it returned.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum GroupState {
    /// The group id no longer resolves: no member is left to fork another.
    Empty,
    /// The bound expired with members still in the group. They were signalled
    /// on the last pass, but the kernel has not confirmed them gone; the caller
    /// reports this instead of calling the kill complete.
    Remain,
}

/// The signal, the probe and the clock the group teardown uses.
///
/// The loop's contract is what the deadline relies on: signal, probe, repeat
/// while members remain, stop at `ESRCH`, and report a holder at the bound. A
/// test that can only run it against a real group cannot pin the repeat or the
/// bound (a real member cannot outlive `SIGKILL`), so the three operations are
/// a seam.
trait GroupControl {
    /// Send `SIGKILL` to `group`.
    fn kill(&self, group: Pid);
    /// Whether at least one process still belongs to `group`.
    fn members(&self, group: Pid) -> bool;
    /// The clock the bound reads.
    fn now(&self) -> Instant;
}

/// The real syscalls behind [`GroupControl`].
struct ProcessGroups;

impl GroupControl for ProcessGroups {
    fn kill(&self, group: Pid) {
        let _ = killpg(group, Signal::SIGKILL);
    }

    fn members(&self, group: Pid) -> bool {
        // Signal 0 is the probe. `ESRCH` is the only answer that proves the
        // group is empty; `EPERM` means members exist that this process may not
        // signal, and every other answer is treated as "a holder may remain"
        // rather than as death.
        !matches!(killpg(group, None), Err(Errno::ESRCH))
    }

    fn now(&self) -> Instant {
        Instant::now()
    }
}

/// Signal `group` and keep signalling until it is empty or the grace expires.
///
/// `killpg` is one scan, not a fence: a process that forks while the signal is
/// in flight can add a member after the scan. Re-signalling while the group
/// still resolves closes that window. `ESRCH` is the end: no member is left to
/// fork another. A zombie keeps the group id alive until it is reaped, which is
/// why the loop is bounded rather than open; the bound returns
/// [`GroupState::Remain`], never `Empty`, so a holder is reported.
fn kill_group_and_probe(group: Pid) -> GroupState {
    kill_group_and_probe_with(&ProcessGroups, group)
}

/// [`kill_group_and_probe`] over an injected signal, probe and clock.
fn kill_group_and_probe_with(control: &impl GroupControl, group: Pid) -> GroupState {
    let deadline = control.now() + GROUP_PROBE_GRACE;
    loop {
        control.kill(group);
        if !control.members(group) {
            return GroupState::Empty;
        }
        if control.now() >= deadline {
            return GroupState::Remain;
        }
        std::thread::park_timeout(GROUP_PROBE_POLL);
    }
}

/// The note a timed-out command's stderr carries when the group bound expired
/// with a member still in the group.
fn remaining_note(pid: Pid) -> String {
    format!(
        "[workflow-host: process group {pid} still had members after {}ms; they were signalled but not confirmed gone]",
        GROUP_PROBE_GRACE.as_millis()
    )
}

/// The terminal `workflow.finished` data for one run.
///
/// The daemon's run thread owns the executor's state and step count; the host
/// owns the one fact the executor cannot know - whether a deadline left a
/// process outside its effect's group alive. The shape lives beside that fact
/// so the event and the measurement are tested together.
pub fn finished_event(run: RunId, state: &str, steps: usize, item: &str, detached: bool) -> Value {
    automata_proto::serde_json::json!({
        "run": run.to_string(),
        "state": state,
        "steps": steps,
        "item": item,
        "detached": detached,
    })
}

/// One `/proc/<pid>/stat` row, the fields the survivor check reads.
#[derive(Clone, Copy, Debug)]
struct ProcStat {
    /// The process id the row is for.
    pid: i32,
    /// The single-letter run state.
    state: char,
    /// The parent's process id.
    ppid: i32,
    /// The process group id.
    pgrp: i32,
    /// The start time in clock ticks since boot; a reused pid has another.
    start: u64,
}

impl ProcStat {
    /// Whether the row describes a process that cannot run again.
    fn dead(self) -> bool {
        matches!(self.state, 'Z' | 'X' | 'x')
    }
}

/// A live descendant of the command that is not in the command's process group.
///
/// This is what the deadline can leave behind: `setsid`, a double fork, a
/// service manager. The start time is kept so a pid reused before the check is
/// not mistaken for the survivor.
#[derive(Clone, Copy, Debug)]
struct Outsider {
    /// The pid observed before the group was signalled.
    pid: i32,
    /// The start time that pid had when it was observed.
    start: u64,
}

impl Outsider {
    /// Whether the same process is still alive.
    fn alive(self) -> bool {
        read_proc_stat(self.pid).is_some_and(|stat| stat.start == self.start && !stat.dead())
    }
}

/// Read one `/proc/<pid>/stat` row.
///
/// `None` means the process is gone, the row cannot be read, or it is not the
/// shape this kernel writes. A row that cannot be read is not evidence of a
/// survivor, so the caller treats it as absent rather than inventing one.
fn read_proc_stat(pid: i32) -> Option<ProcStat> {
    let text = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    // The command name is the only field that can contain spaces and
    // parentheses, and it is parenthesised; everything after the last `)` is
    // fixed-width fields.
    let mut fields = text.rsplit_once(')')?.1.split_whitespace();
    let state = fields.next()?.chars().next()?;
    let parent = fields.next()?.parse().ok()?;
    let process_group = fields.next()?.parse().ok()?;
    // `starttime` is field 22. After `state`, `ppid` and `pgrp`, sixteen
    // fields precede it: session, tty_nr, tpgid, flags, minflt, cminflt,
    // majflt, cmajflt, utime, stime, cutime, cstime, priority, nice,
    // num_threads and itrealvalue.
    let start = fields.nth(16)?.parse().ok()?;
    Some(ProcStat {
        pid,
        state,
        ppid: parent,
        pgrp: process_group,
        start,
    })
}

/// Every process `/proc` can name.
fn proc_table() -> Vec<ProcStat> {
    let Ok(entries) = std::fs::read_dir("/proc") else {
        return Vec::new();
    };
    let mut table = Vec::new();
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(pid) = name.to_str().and_then(|name| name.parse::<i32>().ok()) else {
            continue;
        };
        if let Some(stat) = read_proc_stat(pid) {
            table.push(stat);
        }
    }
    table
}

/// Live descendants of `root` whose process group is not `group`.
///
/// Called when the deadline fires, before the group is signalled: a child that
/// left the group with `setsid` is still reachable through its parent while
/// the command lives. A process that was already reparented before the
/// deadline is no longer a descendant and is not observable here; the event's
/// `detached` fact is a measurement at the deadline, not a claim that no
/// process can ever survive.
fn outsiders(root: Pid, group: Pid) -> Vec<Outsider> {
    let mut children: BTreeMap<i32, Vec<ProcStat>> = BTreeMap::new();
    for stat in proc_table() {
        children.entry(stat.ppid).or_default().push(stat);
    }
    let mut found = Vec::new();
    let mut stack = vec![root.as_raw()];
    while let Some(parent) = stack.pop() {
        let Some(rows) = children.get(&parent) else {
            continue;
        };
        for child in rows {
            stack.push(child.pid);
            if child.pgrp != group.as_raw() && !child.dead() {
                found.push(Outsider {
                    pid: child.pid,
                    start: child.start,
                });
            }
        }
    }
    found
}

/// The refusal a cancelled run's next effect returns.
fn cancelled_refusal() -> Refusal {
    Refusal::new(
        "workflow-cancelled",
        "the run was cancelled while its effect was running",
    )
}

/// One stream, kept only up to [`MAX_STREAM_BYTES`].
#[derive(Default)]
struct Drained {
    /// The first `MAX_STREAM_BYTES` of the stream.
    kept: Vec<u8>,
    /// The stream's real length.
    total: usize,
}

impl Drained {
    /// The kept bytes, with the cut named when the stream was longer.
    fn text(&self) -> String {
        if self.total <= MAX_STREAM_BYTES {
            return String::from_utf8_lossy(&self.kept).into_owned();
        }
        let mut text = String::from_utf8_lossy(&self.kept).into_owned();
        while text.ends_with('\u{fffd}') {
            text.pop();
        }
        let _ = write!(
            text,
            "\n[output cut at {MAX_STREAM_BYTES} of {} bytes]",
            self.total
        );
        text
    }
}

/// Read `reader` to its end, keeping at most [`MAX_STREAM_BYTES`].
///
/// The reader is a socket read end, not a pipe, so the host can `shutdown` it
/// from another thread and a `read` blocked on a child that left the group
/// returns EOF. A pipe read cannot be interrupted that way without polling,
/// and polling every few milliseconds slows a 200 MB flood by the poll
/// interval.
///
/// The whole point is what is **not** kept: a child that writes a 200 MB log
/// costs the cap in the daemon, not the flood. The discarded bytes are counted
/// so the cut can name the real length. A reader stopped by a shutdown reports
/// the bytes it read, not the stream's length; bytes that arrive after the
/// shutdown are dropped when the read end closes.
fn drain(mut reader: impl Read) -> Drained {
    let mut kept = Vec::new();
    let mut total = 0usize;
    let mut buffer = vec![0u8; 64 * 1024];
    loop {
        match reader.read(&mut buffer) {
            Ok(0) => break,
            Ok(read) => {
                total = total.saturating_add(read);
                if kept.len() < MAX_STREAM_BYTES {
                    let room = MAX_STREAM_BYTES - kept.len();
                    let take = read.min(room);
                    kept.extend_from_slice(&buffer[..take]);
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {}
            Err(_) => break,
        }
    }
    Drained { kept, total }
}

/// The read sides of the two stream sockets, for a bounded stop.
///
/// A socketpair is used instead of a pipe because `shutdown` wakes a blocked
/// reader: a pipe read that a child outside the group is holding open cannot
/// be interrupted from another thread, and a poll loop would slow every flood
/// by its interval. Shutting the read side down returns EOF to the reader,
/// drops its end, and makes the child's next write fail with `EPIPE` (or the
/// default `SIGPIPE` action).
struct ReaderStop {
    out: UnixStream,
    err: UnixStream,
}

impl ReaderStop {
    /// Close the read direction of both streams.
    fn shutdown(&self) {
        let _ = self.out.shutdown(Shutdown::Read);
        let _ = self.err.shutdown(Shutdown::Read);
    }
}

/// Wait for one reader's result until `deadline`, then shut the streams down
/// and try that reader once more against the same deadline.
///
/// The deadline is shared by the stdout and stderr calls, so the two streams
/// and their retries cost one [`READER_GRACE`] window together. A reader that
/// still does not send is detached: it exits at the shutdown, or at EOF, and
/// any output it read after that is dropped.
fn collect_stream(
    stream: &mpsc::Receiver<Drained>,
    stop: &ReaderStop,
    deadline: Instant,
) -> Drained {
    match stream.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
        Ok(drained) => drained,
        Err(mpsc::RecvTimeoutError::Timeout) => {
            stop.shutdown();
            stream
                .recv_timeout(deadline.saturating_duration_since(Instant::now()))
                .unwrap_or_default()
        }
        Err(mpsc::RecvTimeoutError::Disconnected) => Drained::default(),
    }
}

/// The program `evidence.py` runs in: the classifier is its function, not a
/// second copy in Rust.
const EVIDENCE_CLASSIFIER: &str = r#"
import json, sys
request = json.load(sys.stdin)
sys.path.insert(0, request["dir"])
import evidence
verdict, reason = evidence.classify(request["command"], request["output"], request["exit"])
json.dump({"class": verdict, "reason": reason}, sys.stdout)
"#;

/// One production host.
pub struct WorkflowHost {
    /// The workspace the layers, trust record and scripts are read from.
    workspace: PathBuf,
    /// The coordinator worktree the board commands run in, when it exists.
    board: PathBuf,
    /// The item the run is for, as the board spells it.
    item: String,
    /// The graph's recorded identity, written on the item and guarded here.
    identity: RunIdentity,
    /// The process deadline.
    timeout: Duration,
    /// The item's fields as last read.
    facts: BTreeMap<String, String>,
    /// The cancel token, if the daemon gave the run one.
    cancel: Option<Cancel>,
    /// The process group the host is running, for `session.cancel`.
    ///
    /// The command's pid is the group's id (`process_group(0)`), so a cancel
    /// signals the command and every child that stayed in its group. A child
    /// that left the group is not reached; the module documents that limit.
    process: Arc<Mutex<Option<Pid>>>,
    /// Whether a deadline left a process outside its effect's group alive.
    ///
    /// The terminal `workflow.finished` reads this as `detached`. It is the
    /// measurement taken when the deadline fired, not a containment claim:
    /// R2.28 accepts the escaped child and makes it visible.
    detached: Arc<AtomicBool>,
    /// The session and run the agent and question effects belong to.
    session: Option<SessionId>,
    run: Option<RunId>,
    /// The one model seam: no provider is no agent action.
    provider: Option<Arc<dyn Provider + Send + Sync>>,
    ledger: Option<Arc<Ledger>>,
    clock: Arc<dyn Clock + Send + Sync>,
    model: String,
    reserve: u64,
    limits: Limits,
    /// The question log and fold the human effect waits on.
    questions: Option<Arc<Questions>>,
    /// The human action's timeout class; the permission ask's window unless a
    /// test names a shorter one.
    question_timeout_ms: u64,
    /// Where `question.asked` and `question.answered` go.
    events: Option<Arc<dyn Publisher>>,
    /// Explicit variables added after the cell's allowlist. Empty in
    /// production; the proof fixes git's identity and dates so the two board
    /// paths commit the same bytes and their front matters can be compared.
    env: Vec<(String, String)>,
}

impl WorkflowHost {
    /// A host for one item and one identity.
    ///
    /// `workspace` is where the workflow layer, `scripts/` and the trust record
    /// live; `board` is the coordinator worktree the board commands run in (the
    /// workspace itself when no coordinator worktree exists). The item's file is
    /// `<board>/<marker>/todo/<item>.md`.
    ///
    /// # Errors
    ///
    /// [`Refusal`] when the item cannot be read. A run with no fields would
    /// answer every field predicate "absent" and could take a wrong edge, so an
    /// unreadable item refuses the run instead of starting it empty.
    pub fn new(
        workspace: impl Into<PathBuf>,
        board: impl Into<PathBuf>,
        item: impl Into<String>,
        identity: RunIdentity,
    ) -> Result<Self, Refusal> {
        let board = board.into();
        let item = item.into();
        let mut host = Self {
            workspace: workspace.into(),
            board,
            item,
            identity,
            timeout: DEFAULT_COMMAND_TIMEOUT,
            facts: BTreeMap::new(),
            cancel: None,
            process: Arc::new(Mutex::new(None)),
            detached: Arc::new(AtomicBool::new(false)),
            session: None,
            run: None,
            provider: None,
            ledger: None,
            clock: Arc::new(SystemClock),
            model: String::new(),
            reserve: ONE_TURN,
            limits: Limits::default(),
            questions: None,
            question_timeout_ms: TRUST_WINDOW_MS,
            events: None,
            env: Vec::new(),
        };
        host.facts = read_facts(&host.item_path())?;
        Ok(host)
    }

    /// The same host running its commands with `env` added after the cell's
    /// allowlist.
    ///
    /// The production entry points leave it empty; the one production-family
    /// caller is the daemon's reproducible proof, which fixes git's identity
    /// and dates so two board paths commit the same bytes. It is not a protocol
    /// method, so a client cannot reach it; a caller that sets it can only add
    /// a variable after the cell's allowlist, never remove one.
    #[must_use]
    pub fn with_envs(mut self, env: Vec<(String, String)>) -> Self {
        self.env = env;
        self
    }

    /// The same host publishing its running process group for `session.cancel`.
    ///
    /// The daemon passes the map its run row owns; `automata run` has no
    /// `session.cancel` method and leaves the host's own map in place. It is
    /// not a protocol method, so a client cannot set it.
    #[must_use]
    pub fn with_process(mut self, process: Arc<Mutex<Option<Pid>>>) -> Self {
        self.process = process;
        self
    }

    /// Whether a deadline in this run left a process outside the effect's group
    /// alive.
    ///
    /// The terminal `workflow.finished` carries this as `detached`. It is a
    /// measurement taken when the deadline fired and the group was signalled:
    /// a process that had already been reparented before the deadline is not
    /// observable, and a command may start another after the snapshot. A false
    /// value therefore means "none observed", not "none exists".
    #[must_use]
    pub fn detached(&self) -> bool {
        self.detached.load(Ordering::SeqCst)
    }

    /// The same host with a process deadline.
    #[allow(dead_code)]
    #[must_use]
    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    /// The same host cancelled by `cancel`.
    #[must_use]
    pub fn with_cancel(mut self, cancel: automata_agent::Cancel) -> Self {
        self.cancel = Some(cancel);
        self
    }

    /// The same host running the agent and human effects for one session.
    #[must_use]
    pub fn with_run(mut self, session: SessionId, run: RunId) -> Self {
        self.session = Some(session);
        self.run = Some(run);
        self
    }

    /// The same host making one model call through `provider`.
    ///
    /// This is the only way the agent effect reaches a model. A host without a
    /// provider refuses an agent action with a typed code rather than calling
    /// nothing and returning an empty artifact; a commands-only graph needs no
    /// provider at all.
    #[must_use]
    pub fn with_model(
        mut self,
        provider: Option<Arc<dyn Provider + Send + Sync>>,
        ledger: Arc<Ledger>,
        clock: Arc<dyn Clock + Send + Sync>,
        model: impl Into<String>,
        reserve: u64,
        limits: Limits,
    ) -> Self {
        self.provider = provider;
        self.ledger = Some(ledger);
        self.clock = clock;
        self.model = model.into();
        self.reserve = reserve;
        self.limits = limits;
        self
    }

    /// The same host asking and answering through `questions`, publishing on
    /// `events`.
    #[must_use]
    pub fn with_questions(mut self, questions: Arc<Questions>, events: Arc<dyn Publisher>) -> Self {
        self.questions = Some(questions);
        self.events = Some(events);
        self
    }

    /// The item's Markdown file.
    #[must_use]
    pub fn item_path(&self) -> PathBuf {
        self.board
            .join(WORKSPACE_MARKER)
            .join("todo")
            .join(format!("{}.md", self.item))
    }

    /// Write the `workflow:` line on the item.
    ///
    /// A read, a temp write or a rename that fails is a typed refusal: a run
    /// whose item carries no line is a produced item with no record, which is
    /// the defect the line exists to prevent. The host never creates an item
    /// file of its own.
    ///
    /// # Errors
    ///
    /// [`Refusal`] naming the read, write or rename that failed.
    pub fn record_workflow_line(&self) -> Result<(), Refusal> {
        record_line(&self.item_path(), &self.identity.workflow_line())
    }

    /// The item's fields as the host last read them.
    #[allow(dead_code)]
    #[must_use]
    pub fn facts(&self) -> &BTreeMap<String, String> {
        &self.facts
    }

    /// Re-read the item's fields.
    ///
    /// # Errors
    ///
    /// [`Refusal`] when the item cannot be read; a command that changed the
    /// board and left it unreadable stops the node rather than continuing on a
    /// stale map.
    fn refresh_facts(&mut self) -> Result<(), Refusal> {
        self.facts = read_facts(&self.item_path())?;
        Ok(())
    }

    /// The path a command's program names.
    ///
    /// The board's documents spell `dispatch.py` and `brief.py`, not the full
    /// path, because that is what a person types. A bare `.py` name that exists
    /// under `scripts/coord` runs through `python3`; everything else is the
    /// program as written.
    fn resolve(&self, program: &str) -> (String, Vec<String>) {
        if !program.contains('/')
            && std::path::Path::new(program)
                .extension()
                .is_some_and(|extension| extension.eq_ignore_ascii_case("py"))
        {
            let candidate = self.workspace.join("scripts").join("coord").join(program);
            if candidate.is_file() {
                return ("python3".to_owned(), vec![candidate.display().to_string()]);
            }
        }
        (program.to_owned(), Vec::new())
    }

    /// Run one process, with the cell's process-group, environment and
    /// deadline rules.
    ///
    /// A non-zero exit is the command's outcome, not a host failure: the
    /// executor decides whether an `on_error` edge explains it. A spawn failure
    /// is a typed refusal. Each stream is drained through a capped reader, so a
    /// 200 MB flood costs the cap, not 200 MB of daemon memory. A cancel or a
    /// deadline kills the whole group and the host returns the cancellation
    /// refusal, never a half-run.
    fn run_process(&self, argv: &[String]) -> Result<CommandOutcome, Refusal> {
        self.spawn_process(argv)?
            .wait(self.timeout, self.cancel.as_ref())
    }

    /// Start one command with its group, environment and streams, and no
    /// deadline yet.
    ///
    /// The deadline is armed by [`Running::wait`], not here. Production calls
    /// it at once, so a command is bounded from the moment it exists; the
    /// deadline test calls it only after the grandchild it is about has written
    /// its pid. A deadline armed before that fixture exists measures the
    /// shell's scheduling rather than the group kill.
    /// The four socket ends and the shutdown handle one command's streams use.
    ///
    /// Socketpairs, not pipes: the host keeps the read side and can shut it
    /// down from `collect_stream` when a child that left the group is holding a
    /// stream open. See [`ReaderStop`].
    fn command_streams(
        program: &str,
    ) -> Result<(UnixStream, UnixStream, UnixStream, UnixStream, ReaderStop), Refusal> {
        let (out_read, out_write) = UnixStream::pair().map_err(|error| {
            Refusal::new(
                "workflow-command-io",
                format!("`{program}`'s stdout stream could not be created: {error}"),
            )
        })?;
        let (err_read, err_write) = UnixStream::pair().map_err(|error| {
            Refusal::new(
                "workflow-command-io",
                format!("`{program}`'s stderr stream could not be created: {error}"),
            )
        })?;
        let stop = ReaderStop {
            out: out_read.try_clone().map_err(|error| {
                Refusal::new(
                    "workflow-command-io",
                    format!("`{program}`'s stdout stream could not be cloned: {error}"),
                )
            })?,
            err: err_read.try_clone().map_err(|error| {
                Refusal::new(
                    "workflow-command-io",
                    format!("`{program}`'s stderr stream could not be cloned: {error}"),
                )
            })?,
        };
        Ok((out_read, err_read, out_write, err_write, stop))
    }

    fn spawn_process(&self, argv: &[String]) -> Result<Running, Refusal> {
        if let Some(cancel) = &self.cancel
            && cancel.is_cancelled()
        {
            return Err(cancelled_refusal());
        }
        let Some(program) = argv.first() else {
            return Err(Refusal::new(
                "workflow-command-empty",
                "the command action has no program",
            ));
        };
        let (program, mut prefix) = self.resolve(program);
        prefix.extend(argv.iter().skip(1).cloned());

        let (out_read, err_read, out_write, err_write, stop) = Self::command_streams(&program)?;

        let mut command = Command::new(&program);
        command
            .args(&prefix)
            .current_dir(&self.board)
            .stdin(Stdio::null())
            .stdout(Stdio::from(OwnedFd::from(out_write)))
            .stderr(Stdio::from(OwnedFd::from(err_write)));
        // The cell's environment is an allowlist, not the daemon's environment:
        // `PATH`, `HOME`, `TMPDIR`, `LANG` and `LC_ALL`, then the explicit
        // variables the caller added. A provider key or a proxy variable the
        // daemon inherited is not in a command's environment.
        EnvPolicy::interpreter().apply(&mut command);
        command.envs(self.env.iter().map(|(key, value)| (key, value)));
        // The cell's rule: one process group, so a deadline reaches the command
        // and everything that stayed in its group. `process_group(0)` is safe
        // and stable; it is the whole reason a command host does not need
        // `pre_exec`.
        command.process_group(0);

        let mut child = command.spawn().map_err(|error| {
            Refusal::new(
                "workflow-command-spawn",
                format!("`{program}` could not be started: {error}"),
            )
        })?;
        let pid = Pid::from_raw(child.id().cast_signed());
        // Publish the group before anything can block, so a cancel that arrives
        // while the command runs can kill it.
        *lock(&self.process) = Some(pid);

        let (out_sender, out_stream) = mpsc::channel();
        let (err_sender, err_stream) = mpsc::channel();
        let out_reader = std::thread::Builder::new()
            .name(format!("automatad-cmd-out-{pid}"))
            .spawn(move || {
                let drained = drain(out_read);
                let _ = out_sender.send(drained);
            });
        let err_reader = std::thread::Builder::new()
            .name(format!("automatad-cmd-err-{pid}"))
            .spawn(move || {
                let drained = drain(err_read);
                let _ = err_sender.send(drained);
            });
        let (out_reader, err_reader) = match (out_reader, err_reader) {
            (Ok(out), Ok(err)) => (out, err),
            (out, err) => {
                // A reader did not start: shut the read sides, kill the group
                // and reap the child. A child whose waiter never exists must
                // not outlive the refusal.
                stop.shutdown();
                let _ = killpg(pid, Signal::SIGKILL);
                let _ = child.wait();
                *lock(&self.process) = None;
                let why = out.err().or_else(|| err.err()).map_or_else(
                    || "a stream reader did not start".to_owned(),
                    |error| error.to_string(),
                );
                return Err(Refusal::new(
                    "workflow-command-spawn",
                    format!("`{program}`'s stream reader did not start: {why}"),
                ));
            }
        };
        // The result is the channel, and the handles are detached here: a
        // reader thread must never hold the effect open. A shutdown wakes it
        // even when a child outside the group still holds the write end.
        drop(out_reader);
        drop(err_reader);

        let (sender, receiver) = mpsc::channel();
        let waiter = std::thread::Builder::new()
            .name(format!("automatad-cmd-wait-{pid}"))
            .spawn(move || {
                let status = child.wait();
                // A closed receiver means the host timed out and killed the
                // group; the status is no longer anyone's.
                let _ = sender.send(status);
            });
        if let Err(error) = waiter {
            // The child is inside the failed closure and was dropped without a
            // wait. Kill the group and reap it here so it cannot outlive the
            // refusal.
            let _ = killpg(pid, Signal::SIGKILL);
            let _ = nix::sys::wait::waitpid(pid, None);
            *lock(&self.process) = None;
            return Err(Refusal::new(
                "workflow-command-spawn",
                format!("`{program}` was started but its waiter did not: {error}"),
            ));
        }

        Ok(Running {
            program,
            pid,
            waiter: receiver,
            out_stream,
            err_stream,
            stop,
            process: Arc::clone(&self.process),
            detached: Arc::clone(&self.detached),
        })
    }

    /// Classify an exit-0 gate's output through `evidence.py`.
    ///
    /// A classifier that cannot run is a refusal, never a pass: a gate whose
    /// verdict nobody can compute is not green. A non-zero exit does not reach
    /// here; it is [`EvidenceClass::Fail`] before any classification.
    fn classify(&self, argv: &[String], output: &str) -> Result<EvidenceClass, Refusal> {
        let script = self
            .workspace
            .join("scripts")
            .join("coord")
            .join("evidence.py");
        if !script.is_file() {
            return Err(Refusal::new(
                "workflow-gate-classify",
                format!(
                    "the gate cannot be classified: {} does not exist",
                    script.display()
                ),
            ));
        }
        let request = automata_proto::serde_json::json!({
            "dir": script
                .parent()
                .map_or_else(String::new, |parent| parent.display().to_string()),
            "command": argv.join(" "),
            "output": output,
            "exit": 0,
        });
        let mut child = Command::new("python3")
            .arg("-c")
            .arg(EVIDENCE_CLASSIFIER)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|error| {
                Refusal::new(
                    "workflow-gate-classify",
                    format!("the gate classifier could not be started: {error}"),
                )
            })?;
        if let Some(stdin) = child.stdin.as_mut() {
            stdin
                .write_all(request.to_string().as_bytes())
                .map_err(|error| {
                    Refusal::new(
                        "workflow-gate-classify",
                        format!("the gate classifier could not read its request: {error}"),
                    )
                })?;
        }
        let result = child.wait_with_output().map_err(|error| {
            Refusal::new(
                "workflow-gate-classify",
                format!("the gate classifier could not be waited for: {error}"),
            )
        })?;
        if !result.status.success() {
            return Err(Refusal::new(
                "workflow-gate-classify",
                format!(
                    "the gate classifier refused: {}",
                    String::from_utf8_lossy(&result.stderr).trim()
                ),
            ));
        }
        let answer: automata_proto::serde_json::Value =
            automata_proto::serde_json::from_slice(&result.stdout).map_err(|error| {
                Refusal::new(
                    "workflow-gate-classify",
                    format!("the gate classifier answered with no verdict: {error}"),
                )
            })?;
        match answer
            .get("class")
            .and_then(automata_proto::serde_json::Value::as_str)
        {
            Some("PASS") => Ok(EvidenceClass::Pass),
            Some("VACUOUS") => Ok(EvidenceClass::Vacuous),
            Some("FAIL") => Ok(EvidenceClass::Fail),
            other => Err(Refusal::new(
                "workflow-gate-classify",
                format!("the gate classifier answered `{other:?}`, which is not a verdict"),
            )),
        }
    }
}

/// A command that has been started and whose deadline is not armed yet.
///
/// The split exists so the deadline is the caller's decision. Production arms
/// it at once through [`WorkflowHost::run_process`]; the deadline test arms it
/// only after the grandchild it is about has written its pid. A test that arms
/// the deadline at spawn is measuring the shell's scheduling, not the group
/// kill.
struct Running {
    /// The program as the refusal names it.
    program: String,
    /// The group id, which is the leader's pid (`process_group(0)`).
    pid: Pid,
    /// The waiter's status; a closed channel means nobody is waiting for it.
    waiter: mpsc::Receiver<std::io::Result<ExitStatus>>,
    /// The stdout reader's result; it sends once, on EOF or on the stop flag.
    out_stream: mpsc::Receiver<Drained>,
    /// The stderr reader's result; it sends once, on EOF or on a shutdown.
    err_stream: mpsc::Receiver<Drained>,
    /// The read sides, for a bounded shutdown when a stream is held open.
    stop: ReaderStop,
    /// The host's published group, cleared when the outcome is known.
    process: Arc<Mutex<Option<Pid>>>,
    /// The host's `detached` fact, set when a deadline leaves an outsider
    /// alive.
    detached: Arc<AtomicBool>,
}

impl Running {
    /// Wait for the command's own exit or `timeout`, then reap it.
    ///
    /// A cancel that arrives while the wait is in flight is signalled through
    /// the published group by `session.cancel`, so the wait wakes with the
    /// child's status; the token is read again before an outcome is returned.
    /// A cancelled run is the cancellation refusal, never a half-run.
    ///
    /// The deadline bounds the **effect**, not only the process tree. When it
    /// passes - or a cancel arrives - the readers are told to stop before the
    /// group is signalled: a child that left the group can hold a stream open,
    /// and both readers together get one shared [`READER_GRACE`] window for the
    /// bytes read so far. The read sides are closed when the readers return;
    /// output that arrives after that is dropped.
    fn wait(self, timeout: Duration, cancel: Option<&Cancel>) -> Result<CommandOutcome, Refusal> {
        let waited = self.waiter.recv_timeout(timeout);
        let cancelled = cancel.is_some_and(Cancel::is_cancelled);
        let timed_out = matches!(waited, Err(mpsc::RecvTimeoutError::Timeout));
        // The outsider snapshot is taken before the signal, while the command
        // is still there to parent the child that left its group. It is only
        // taken for a deadline: a command that returns normally may leave a
        // detached child on purpose, and that is not this fact.
        let escaped = if timed_out {
            outsiders(self.pid, self.pid)
        } else {
            Vec::new()
        };
        let group_state = if timed_out || cancelled {
            // Stop the readers first: a child outside the group may be holding
            // the stream, and the effect must not wait on it.
            self.stop.shutdown();
            // One `killpg` scans the group once; a member that forked while the
            // signal was in flight can be missed. Signal, then probe until the
            // group no longer resolves, so a late fork is reached.
            kill_group_and_probe(self.pid)
        } else {
            GroupState::Empty
        };
        if timed_out && escaped.iter().any(|process| process.alive()) {
            self.detached.store(true, Ordering::SeqCst);
        }
        let status = match waited {
            Ok(Ok(status)) => Some(status),
            Ok(Err(error)) => {
                *lock(&self.process) = None;
                // The waiter failed; the readers are detached, not joined.
                self.stop.shutdown();
                return Err(Refusal::new(
                    "workflow-command-io",
                    format!("`{}` could not be waited for: {error}", self.program),
                ));
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {
                // The group was killed; give the waiter a bounded grace to
                // report, then finish.
                let _ = self.waiter.recv_timeout(REAP_GRACE);
                None
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                *lock(&self.process) = None;
                self.stop.shutdown();
                return Err(Refusal::new(
                    "workflow-command-io",
                    format!("`{}`'s waiter stopped without an outcome", self.program),
                ));
            }
        };
        *lock(&self.process) = None;
        let reader_deadline = Instant::now() + READER_GRACE;
        let stdout = collect_stream(&self.out_stream, &self.stop, reader_deadline);
        let stderr = collect_stream(&self.err_stream, &self.stop, reader_deadline);
        if cancelled {
            return Err(if group_state == GroupState::Remain {
                Refusal::new(
                    "workflow-cancelled",
                    format!(
                        "the run was cancelled while its effect was running; process group {} still had members after the kill",
                        self.pid
                    ),
                )
            } else {
                cancelled_refusal()
            });
        }
        let mut stderr = stderr.text();
        if group_state == GroupState::Remain {
            // The bound expired with a member still in the group. The group was
            // signalled on the last pass, but the kernel has not confirmed it
            // empty; the outcome says so rather than treating the kill as
            // complete.
            let note = remaining_note(self.pid);
            eprintln!("automatad: {note}");
            if !stderr.is_empty() && !stderr.ends_with('\n') {
                stderr.push('\n');
            }
            stderr.push_str(&note);
            stderr.push('\n');
        }
        Ok(CommandOutcome {
            exit_code: status.and_then(|status| status.code()).unwrap_or(-1),
            stdout: stdout.text(),
            stderr,
            timed_out,
        })
    }
}

impl Effects for WorkflowHost {
    fn command(&mut self, argv: &[String]) -> Result<CommandOutcome, Refusal> {
        self.guard(argv)?;
        let outcome = self.run_process(argv)?;
        self.record_workflow_line()?;
        self.refresh_facts()?;
        Ok(outcome)
    }

    fn gate(&mut self, argv: &[String]) -> Result<GateOutcome, Refusal> {
        self.guard(argv)?;
        let outcome = self.run_process(argv)?;
        let output = format!("{}{}", outcome.stdout, outcome.stderr);
        if outcome.timed_out {
            return Ok(GateOutcome {
                class: EvidenceClass::Fail,
                output,
                timed_out: true,
            });
        }
        let class = if outcome.exit_code == 0 {
            self.classify(argv, &output)?
        } else {
            EvidenceClass::Fail
        };
        Ok(GateOutcome {
            class,
            output,
            timed_out: false,
        })
    }

    fn agent(&mut self, request: &AgentRequest) -> Result<AgentOutcome, Refusal> {
        let Some(provider) = self.provider.clone() else {
            return Err(Refusal::new(
                "workflow-agent-no-provider",
                format!(
                    "the `{}` action needs a model and this host admitted none",
                    request.role
                ),
            ));
        };
        let Some(ledger) = self.ledger.clone() else {
            return Err(Refusal::new(
                "workflow-agent-no-ledger",
                "the agent action has no budget ledger to charge",
            ));
        };
        let Some(session) = self.session else {
            return Err(Refusal::new(
                "workflow-agent-no-run",
                "the agent action has no session to bill",
            ));
        };
        let role = RoleId::parse(&request.role).map_err(|_| {
            Refusal::new(
                "workflow-agent-role",
                format!("`{}` is not a role in `automata-roles`", request.role),
            )
        })?;
        let role_value = Role::of(role).map_err(|error| {
            Refusal::new(
                "workflow-agent-role",
                format!("the `{}` role does not load: {error}", role.as_str()),
            )
        })?;
        let instructions = automata_agent::harness::compose(role_value.prompt().text());
        let who = Attribution::new(session, role.as_str()).map_err(|error| {
            Refusal::new(
                "workflow-agent-attribution",
                format!("the run's attribution was refused: {error}"),
            )
        })?;
        let mut conversation = Conversation::new();
        conversation.user(agent_prompt(request));
        let context = automata_agent::Context::new().with_system(instructions);
        let tools = NoTools;
        let mut agent = Agent::new(
            provider.as_ref(),
            ledger.as_ref(),
            self.clock.as_ref(),
            who,
            self.model.clone(),
        )
        .with_context(context)
        .with_tools(&tools)
        .with_limits(self.limits.with_turns(1))
        .with_reserve(self.reserve);
        // `session.cancel` sets the same token the agent's pump checks before
        // every frame, so a cancelled model call stops within one frame.
        if let Some(cancel) = &self.cancel {
            agent = agent.with_cancel(cancel.clone());
        }
        match agent.run(&mut conversation) {
            Ok(record) if record.stop().is_answer() => Ok(self.parse_reply(request, record.text())),
            Ok(record) => Ok(AgentOutcome::Refused(Refusal::new(
                "workflow-agent-stopped",
                format!(
                    "the `{}` action stopped at `{}`",
                    request.role,
                    record.code()
                ),
            ))),
            Err(error) => Ok(AgentOutcome::Refused(Refusal::new(
                "workflow-agent-failed",
                format!("the `{}` action failed: {error}", request.role),
            ))),
        }
    }

    fn human(&mut self, prompt: &str, answers: &[Answer]) -> Result<String, Refusal> {
        let Some(questions) = self.questions.clone() else {
            return Err(Refusal::new(
                "workflow-question-unwired",
                "the human action has no question log in this host",
            ));
        };
        let (Some(session), Some(run)) = (self.session, self.run) else {
            return Err(Refusal::new(
                "workflow-question-unwired",
                "the human action has no session or run to block",
            ));
        };
        let options: Vec<String> = answers.iter().map(ToString::to_string).collect();
        if options.is_empty() {
            return Err(Refusal::new(
                "workflow-question-empty",
                "the human action offers no answers",
            ));
        }
        let now = self.clock.now().as_millis();
        let opened = questions.open(
            session,
            run,
            prompt,
            &options,
            self.question_timeout_ms,
            now,
        )?;
        self.publish(
            "question.asked",
            automata_proto::serde_json::json!({
                "question": opened.view.id,
                "prompt": opened.view.prompt,
                "options": opened.view.options,
                "timeout_ms": opened.view.timeout_ms,
                "expires_in_ms": opened.view.expires_in_ms,
            }),
        );
        let waited = questions.wait(opened.id, self.cancel.as_ref(), self.clock.as_ref());
        // The answered and declined facts are published by `session.question`
        // when it records them. The two terminal states only the waiter knows
        // are published here, so the row in `docs/protocol.md` is true.
        match &waited {
            Err(refusal) if refusal.code == "workflow-question-timeout" => self.publish(
                "question.answered",
                automata_proto::serde_json::json!({
                    "question": opened.id.to_string(),
                    "state": "expired",
                }),
            ),
            Err(refusal) if refusal.code == "workflow-question-cancelled" => self.publish(
                "question.answered",
                automata_proto::serde_json::json!({
                    "question": opened.id.to_string(),
                    "state": "cancelled",
                }),
            ),
            _ => {}
        }
        match waited {
            Ok(QuestionChoice::Choose(index)) => options.get(index).cloned().ok_or_else(|| {
                Refusal::new(
                    "workflow-question-index",
                    format!(
                        "the human chose option {index}, but the action offers {}",
                        options.len()
                    ),
                )
            }),
            Ok(QuestionChoice::Decline) => Err(Refusal::new(
                "workflow-question-declined",
                format!("the question `{prompt}` was declined; a decline is not an option"),
            )),
            Err(refusal) => Err(refusal),
        }
    }

    fn facts(&mut self) -> BTreeMap<String, String> {
        // `Effects::facts` returns a map, not a refusal. A failed refresh
        // keeps the last good map; the next command's refresh is the refusal
        // that stops the run, and the item was readable at construction.
        let _ = self.refresh_facts();
        self.facts.clone()
    }
}

impl WorkflowHost {
    /// Refuse a done write on an unsealed graph at the process boundary.
    fn guard(&self, argv: &[String]) -> Result<(), Refusal> {
        if let Some(cancel) = &self.cancel
            && cancel.is_cancelled()
        {
            return Err(Refusal::new(
                "workflow-cancelled",
                "the run was cancelled before its next action",
            ));
        }
        if self.identity.sealed {
            return Ok(());
        }
        match classify_dispatch(argv) {
            DoneRoute::Safe => Ok(()),
            DoneRoute::Done => Err(Refusal::new(
                "workflow-unsealed-done",
                format!(
                    "`{}` would close the item as done, and the graph `{}` is unsealed",
                    argv.join(" "),
                    self.identity.name
                ),
            )),
            DoneRoute::Unclassified(verb) => Err(Refusal::new(
                "workflow-unsealed-verb",
                format!(
                    "`dispatch.py {verb}` is not classified; an unsealed graph may only run the \
                     safe verbs"
                ),
            )),
        }
    }

    /// Parse one model answer into the executor's artifact.
    ///
    /// The prompt asks for one JSON object. A bare scalar is still an answer -
    /// a commit sha is one - but a verdict action must carry its verdict, and a
    /// required-evidence action must carry its evidence. A missing verdict is
    /// the executor's own `workflow-agent-no-verdict`, so it is left absent
    /// rather than invented.
    fn parse_reply(&self, request: &AgentRequest, text: &str) -> AgentOutcome {
        let trimmed = text.trim();
        let mut value = trimmed.to_owned();
        let mut verdict = None;
        let mut values = BTreeMap::new();
        let mut evidence: Option<String> = None;
        if trimmed.starts_with('{') {
            if let Ok(Value::Object(map)) = automata_proto::serde_json::from_str::<Value>(trimmed) {
                if let Some(found) = map.get("value").and_then(Value::as_str) {
                    found.clone_into(&mut value);
                }
                if let Some(found) = map.get("verdict").and_then(Value::as_str) {
                    verdict = Some(found.to_owned());
                }
                if let Some(found) = map.get("evidence").and_then(Value::as_str) {
                    evidence = Some(found.to_owned());
                }
                if let Some(found) = map.get("values").and_then(Value::as_object) {
                    for (name, item) in found {
                        if let Some(item) = item.as_str() {
                            values.insert(name.clone(), item.to_owned());
                        }
                    }
                }
            }
        } else if request.yields_verdict && matches!(trimmed, "pass" | "fail") {
            verdict = Some(trimmed.to_owned());
        }
        if request.yields_verdict
            && !values.contains_key("reviewer")
            && let Some(session) = self.session
        {
            values.insert("reviewer".to_owned(), session.to_string());
        }
        if request.evidence == AgentEvidence::Required {
            let recorded = evidence
                .as_deref()
                .is_some_and(|line| !line.trim().is_empty())
                || values
                    .get("evidence")
                    .is_some_and(|line| !line.trim().is_empty());
            if !recorded {
                return AgentOutcome::Refused(Refusal::new(
                    "workflow-agent-no-evidence",
                    format!(
                        "the `{}` action requires evidence and the answer named none",
                        request.role
                    ),
                ));
            }
        }
        AgentOutcome::Produced(AgentReply {
            value,
            verdict,
            values,
        })
    }

    /// Publish one question event, if the host has a session and a hub.
    fn publish(&self, kind: &str, data: Value) {
        let (Some(events), Some(session)) = (&self.events, self.session) else {
            return;
        };
        if let Err(refusal) = events.publish(PendingEvent::session(session, kind).with_data(data)) {
            eprintln!(
                "automatad: the workflow could not publish `{kind}`: {}",
                refusal.message
            );
        }
    }
}

/// The prompt one agent action is given.
///
/// The brief is the document's, already substituted by the executor from the
/// action's `from`. The evidence requirement and the output schema are the
/// host's, because they are the contract the executor will parse: one JSON
/// object, the artifact's value, the verdict when the schema yields one, and
/// the named values a later action substitutes.
fn agent_prompt(request: &AgentRequest) -> String {
    let mut prompt = String::new();
    prompt.push_str(&request.brief);
    prompt.push_str("\n\nOutput: exactly one JSON object and nothing else.\n");
    prompt.push_str(
        "{\"value\": \"<the artifact's scalar>\", \"verdict\": \"pass|fail\", \
         \"values\": {\"name\": \"value\"}, \"evidence\": \"<the command you ran and what it proved>\"}\n",
    );
    let _ = writeln!(prompt, "- `value` is the `{}` artifact.", request.output);
    if request.yields_verdict {
        prompt.push_str(
            "- `verdict` is required and is `pass` or `fail`; the board's next action reads it.\n",
        );
    }
    prompt.push_str(
        "- `values` is optional; a name later action may substitute by that name. A review sets \
         `reviewer` and `findings`.\n",
    );
    match request.evidence {
        AgentEvidence::Required => prompt.push_str(
            "- `evidence` is required: the command you ran and what it proved. An answer with no \
             evidence is refused.\n",
        ),
        AgentEvidence::Optional => prompt.push_str("- `evidence` is optional.\n"),
    }
    if !request.skills.is_empty() {
        let names: Vec<String> = request.skills.iter().map(ToString::to_string).collect();
        let _ = writeln!(prompt, "- Skills you may compose: {}.", names.join(", "));
    }
    prompt
}

/// One wait for a person: the durable record, the fold, and the waiter.
///
/// The record and the fold are [`automata_questions`]': [`QuestionEvent::Asked`] and
/// [`QuestionEvent::Answered`] are the facts, and [`Inbox`] is the projection.
/// The map beside them is the waiter's, not a second question format: it holds
/// the options the action offered and the answer the fold recorded, so
/// `session.question` can resolve an option index to the action's answer string.
pub struct Questions {
    state: Mutex<QuestionState>,
    changed: Condvar,
}

struct QuestionState {
    inbox: Inbox,
    open: BTreeMap<QuestionId, OpenQuestion>,
    /// The last view of a question that left `open`.
    ///
    /// An expired or cancelled question is not lost: `session.question` by id
    /// still answers with the state the fold recorded. The session is kept
    /// beside the view so one session cannot read another's question.
    last: BTreeMap<QuestionId, (SessionId, QuestionView)>,
    log: Vec<QuestionEvent>,
}

#[derive(Clone)]
struct OpenQuestion {
    id: QuestionId,
    session: SessionId,
    run: RunId,
    prompt: String,
    options: Vec<String>,
    timeout_ms: u64,
    asked_at_ms: u64,
    answer: Option<QuestionChoice>,
}

impl OpenQuestion {
    fn view(&self, now: u64) -> QuestionView {
        let elapsed = now.saturating_sub(self.asked_at_ms);
        let (state, index) = match self.answer {
            Some(QuestionChoice::Choose(index)) => ("answered", Some(index)),
            Some(QuestionChoice::Decline) => ("declined", None),
            None => ("open", None),
        };
        QuestionView {
            id: self.id.to_string(),
            prompt: self.prompt.clone(),
            options: self.options.clone(),
            timeout_ms: self.timeout_ms,
            expires_in_ms: if self.answer.is_none() {
                Some(self.timeout_ms.saturating_sub(elapsed))
            } else {
                None
            },
            state: state.to_owned(),
            index,
        }
    }

    /// The view of a question that left `open` for a terminal state.
    fn closed_view(&self, state: &str, index: Option<usize>) -> QuestionView {
        QuestionView {
            id: self.id.to_string(),
            prompt: self.prompt.clone(),
            options: self.options.clone(),
            timeout_ms: self.timeout_ms,
            expires_in_ms: None,
            state: state.to_owned(),
            index,
        }
    }
}

/// A question just opened, and its wire view.
pub struct Opened {
    /// The log-assigned id.
    pub id: QuestionId,
    /// The question as a client draws it.
    pub view: QuestionView,
}

impl Questions {
    /// An empty question log and no waiters.
    #[must_use]
    pub fn new() -> Self {
        Self {
            state: Mutex::new(QuestionState {
                inbox: Inbox::empty(),
                open: BTreeMap::new(),
                last: BTreeMap::new(),
                log: Vec::new(),
            }),
            changed: Condvar::new(),
        }
    }

    fn lock(&self) -> MutexGuard<'_, QuestionState> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Open one question for `run` and return its id and view.
    ///
    /// The record is opened through [`AskAuthority`], so the crate's door is
    /// the one that decides an orchestrator may ask; the record is folded into
    /// the [`Inbox`] before the waiter is registered, so a client that answers
    /// immediately cannot race the fold.
    ///
    /// # Errors
    ///
    /// [`Refusal`] when the action offers no answers, when the orchestrator
    /// role or its ask authority does not load, or when the question record
    /// refuses the open.
    pub fn open(
        &self,
        session: SessionId,
        run: RunId,
        prompt: &str,
        options: &[String],
        timeout_ms: u64,
        now: u64,
    ) -> Result<Opened, Refusal> {
        if options.is_empty() {
            return Err(Refusal::new(
                "workflow-question-empty",
                "a human action with no answers cannot be answered",
            ));
        }
        let role = Role::of(RoleId::Plan).map_err(|error| {
            Refusal::new(
                "workflow-question-role",
                format!("the orchestrator role does not load: {error}"),
            )
        })?;
        let authority = AskAuthority::<PlanAsker>::of(&role).map_err(|error| {
            Refusal::new(
                "workflow-question-authority",
                format!("the orchestrator may not ask: {error}"),
            )
        })?;
        let mut draft = QuestionDraft::blocking(QuestionKind::WorkflowGate, prompt)
            .recommending(0)
            .for_run(run)
            .with_evidence("the workflow node's human action");
        for option in options {
            draft = draft.with_choice(option.clone(), "the action's answer");
        }
        let mut state = self.lock();
        if state
            .open
            .values()
            .any(|question| question.run == run && question.answer.is_none())
        {
            return Err(Refusal::new(
                "workflow-question-open",
                "the run already has an open question; answer it before asking another",
            ));
        }
        let id = state.inbox.next_id();
        let question = authority.open(id, draft, now).map_err(|error| {
            Refusal::new(
                "workflow-question-record",
                format!("the question record was refused: {error}"),
            )
        })?;
        let event = QuestionEvent::Asked {
            question: question.record().clone(),
            rationale: "the workflow node asks a person before it continues".to_owned(),
        };
        state.inbox.apply(event.clone()).map_err(|error| {
            Refusal::new(
                "workflow-question-record",
                format!("the question fold refused the ask: {error}"),
            )
        })?;
        state.log.push(event);
        let open = OpenQuestion {
            id,
            session,
            run,
            prompt: prompt.to_owned(),
            options: options.to_vec(),
            timeout_ms,
            asked_at_ms: now,
            answer: None,
        };
        state.open.insert(id, open.clone());
        drop(state);
        Ok(Opened {
            id,
            view: open.view(now),
        })
    }

    /// Record one answer, refusing an index outside the action's set.
    ///
    /// # Errors
    ///
    /// [`Refusal`] when the question id is unknown, when it belongs to another
    /// session, or when the chosen answer is outside the action's closed set.
    pub fn answer(
        &self,
        session: SessionId,
        id: QuestionId,
        choice: QuestionChoice,
        source: automata_questions::AnswerSource,
        now: u64,
    ) -> Result<QuestionView, Refusal> {
        let mut state = self.lock();
        let Some(open) = state.open.get(&id) else {
            return Err(Refusal::new(
                "workflow-question-unknown",
                format!("no workflow question `{id}` is open"),
            ));
        };
        if open.session != session {
            return Err(Refusal::new(
                "workflow-question-session",
                format!("question `{id}` belongs to another session"),
            ));
        }
        if open.answer.is_some() {
            return Err(Refusal::new(
                "workflow-question-answered",
                format!("question `{id}` is already answered"),
            ));
        }
        if let QuestionChoice::Choose(index) = choice
            && index >= open.options.len()
        {
            return Err(Refusal::new(
                "workflow-question-index",
                format!(
                    "option {index} is outside the {} answers the action offered",
                    open.options.len()
                ),
            ));
        }
        let event = QuestionEvent::Answered {
            id,
            answer: choice,
            source,
            at_ms: now,
            rationale: "the client answered the workflow's question".to_owned(),
        };
        state.inbox.apply(event.clone()).map_err(|error| {
            Refusal::new(
                "workflow-question-record",
                format!("the question fold refused the answer: {error}"),
            )
        })?;
        state.log.push(event);
        if let Some(open) = state.open.get_mut(&id) {
            open.answer = Some(choice);
        }
        let view = state.open.get(&id).map(|open| open.view(now));
        if let Some(view) = &view {
            state.last.insert(id, (session, view.clone()));
        }
        drop(state);
        self.changed.notify_all();
        view.ok_or_else(|| {
            Refusal::new(
                "workflow-question-unknown",
                format!("question `{id}` disappeared while it was answered"),
            )
        })
    }

    /// Wait for the answer, the timeout class, or a cancel.
    ///
    /// The wait is to the question's own deadline (`asked_at + timeout_ms`),
    /// not a fresh `timeout_ms` per wake. Any answer notifies every waiter, so
    /// recomputing the full span would extend an unrelated question's deadline;
    /// the remaining time is what is waited.
    ///
    /// # Errors
    ///
    /// [`Refusal`] when the question id is unknown, when its timeout class
    /// expires, or when the run is cancelled while it waits.
    pub fn wait(
        &self,
        id: QuestionId,
        cancel: Option<&automata_agent::Cancel>,
        clock: &dyn Clock,
    ) -> Result<QuestionChoice, Refusal> {
        let mut state = self.lock();
        loop {
            let Some(open) = state.open.get(&id) else {
                return Err(Refusal::new(
                    "workflow-question-unknown",
                    format!("no workflow question `{id}` is open"),
                ));
            };
            if let Some(answer) = open.answer {
                state.open.remove(&id);
                return Ok(answer);
            }
            // Check the token before sleeping, not only after the wait wakes.
            // `session_cancel` wakes the inbox, but a cancel that arrives after
            // `question.asked` and before this thread reaches `wait_timeout`
            // would otherwise lose the wake and sleep the full class.
            if cancel.is_some_and(automata_agent::Cancel::is_cancelled) {
                let (session, view) = (open.session, open.closed_view("cancelled", None));
                let event = QuestionEvent::Cancelled {
                    id,
                    reason: "the run was cancelled while the question was open".to_owned(),
                    at_ms: clock.now().as_millis(),
                };
                state.inbox.apply(event.clone()).map_err(|error| {
                    Refusal::new(
                        "workflow-question-record",
                        format!("the question fold refused the cancel: {error}"),
                    )
                })?;
                state.log.push(event);
                state.last.insert(id, (session, view));
                state.open.remove(&id);
                drop(state);
                self.changed.notify_all();
                return Err(Refusal::new(
                    "workflow-question-cancelled",
                    format!("question `{id}` was cancelled with its run"),
                ));
            }
            let timeout_ms = open.timeout_ms;
            let deadline = open.asked_at_ms.saturating_add(open.timeout_ms);
            let remaining = deadline.saturating_sub(clock.now().as_millis());
            if remaining == 0 {
                let (session, view) = (open.session, open.closed_view("expired", None));
                let event = QuestionEvent::Expired {
                    id,
                    reason: format!(
                        "the question's timeout class of {timeout_ms}ms elapsed with no answer"
                    ),
                    at_ms: deadline,
                };
                state.inbox.apply(event.clone()).map_err(|error| {
                    Refusal::new(
                        "workflow-question-record",
                        format!("the question fold refused the expiry: {error}"),
                    )
                })?;
                state.log.push(event);
                state.last.insert(id, (session, view));
                state.open.remove(&id);
                return Err(Refusal::new(
                    "workflow-question-timeout",
                    format!(
                        "question `{id}` expired after {timeout_ms}ms; silence is not an answer"
                    ),
                ));
            }
            let (guard, _timed_out) = self
                .changed
                .wait_timeout(state, Duration::from_millis(remaining))
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            state = guard;
            // The loop's top re-checks the answer, the cancel and the
            // deadline. A spurious wake costs another remaining-time wait; it
            // never restarts the full class.
        }
    }

    /// The open question for `session`, or the one `id` names.
    #[must_use]
    pub fn view(
        &self,
        session: SessionId,
        id: Option<QuestionId>,
        now: u64,
    ) -> Option<QuestionView> {
        let state = self.lock();
        id.map_or_else(
            || {
                state
                    .open
                    .values()
                    .find(|open| open.session == session)
                    .map(|open| open.view(now))
            },
            |id| {
                state
                    .open
                    .get(&id)
                    .filter(|open| open.session == session)
                    .map(|open| open.view(now))
                    .or_else(|| {
                        state
                            .last
                            .get(&id)
                            .filter(|(owner, _)| *owner == session)
                            .map(|(_, view)| view.clone())
                    })
            },
        )
    }

    /// The facts the log holds, in order.
    #[allow(dead_code)]
    #[must_use]
    pub fn events(&self) -> Vec<QuestionEvent> {
        self.lock().log.clone()
    }

    /// Wake every waiter. A cancel changes no answer, so the waiter checks its
    /// token when it wakes and records the cancel itself.
    pub fn wake(&self) {
        self.changed.notify_all();
    }
}

impl Default for Questions {
    fn default() -> Self {
        Self::new()
    }
}

/// The flat front-matter fields of one item.
///
/// The board's parser is Python and owns the shape; this reader answers the
/// executor's field predicates (`{ field = "merge_attempt", present = true }`)
/// from the same file, with the same rule the golden host uses: a column-zero
/// `key: value` line inside the fences is a field, a list or a mapping is
/// present with an empty value, and the body is not read. It validates nothing
/// and writes nothing.
///
/// # Errors
///
/// [`Refusal`] when the item cannot be read. An empty map would answer every
/// field predicate "absent", which can take a wrong edge; the caller refuses
/// the run instead.
pub fn read_facts(path: &Path) -> Result<BTreeMap<String, String>, Refusal> {
    let text = std::fs::read_to_string(path).map_err(|error| {
        Refusal::new(
            "workflow-facts-read",
            format!("the item {} cannot be read: {error}", path.display()),
        )
    })?;
    let mut facts = BTreeMap::new();
    let mut inside = false;
    for line in text.lines() {
        if line.trim() == "---" {
            if inside {
                break;
            }
            inside = true;
            continue;
        }
        if !inside || line.is_empty() || line.starts_with(' ') || line.starts_with('-') {
            continue;
        }
        if let Some((key, value)) = line.split_once(": ") {
            facts.insert(
                key.trim().to_owned(),
                value.trim().trim_matches('"').to_owned(),
            );
        }
    }
    Ok(facts)
}

/// Insert or replace the `workflow:` line, preserving every other byte.
///
/// The first write inserts the line at the end of the front matter. A later
/// write replaces it where it is: the board's writer preserves a field it does
/// not name and appends new fields after the existing lines, so once a board
/// command appends a field the line is no longer last. Its position is stable
/// after that; it is the record that survives, not a fixed offset.
///
/// # Errors
///
/// [`Refusal`] when the item cannot be read, has no front matter, or cannot be
/// written. A run whose item carries no line is a produced item with no record,
/// so the failure stops the action instead of being swallowed.
pub fn record_line(path: &Path, line: &str) -> Result<(), Refusal> {
    let text = std::fs::read_to_string(path).map_err(|error| {
        Refusal::new(
            "workflow-line-read",
            format!(
                "the item {} cannot be read for its workflow line: {error}",
                path.display()
            ),
        )
    })?;
    let Some(end) = text.find("\n---\n") else {
        return Err(Refusal::new(
            "workflow-line-front-matter",
            format!("the item {} has no closed front matter", path.display()),
        ));
    };
    let head = &text[..end];
    let tail = &text[end..];
    let mut lines: Vec<&str> = head.lines().collect();
    let existing = lines
        .iter()
        .position(|candidate| candidate.trim_start().starts_with("workflow:"));
    if let Some(index) = existing {
        lines[index] = line;
    } else {
        lines.push(line);
    }
    let mut out = lines.join("\n");
    out.push_str(tail);
    // A temp in the same directory then a rename: a reader sees the old file
    // or the new one, never a half-written front matter.
    let temporary = path.with_extension("md.workflow-tmp");
    if let Err(error) = std::fs::write(&temporary, out) {
        let _ = std::fs::remove_file(&temporary);
        return Err(Refusal::new(
            "workflow-line-write",
            format!("the item {} cannot be written: {error}", path.display()),
        ));
    }
    if let Err(error) = std::fs::rename(&temporary, path) {
        let _ = std::fs::remove_file(&temporary);
        return Err(Refusal::new(
            "workflow-line-rename",
            format!(
                "the item {} could not replace its old bytes: {error}",
                path.display()
            ),
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;
    use std::sync::atomic::{AtomicBool, Ordering};

    use automata_orchestrator::workflow::{Executor, Workflow, WorkflowVocabulary};
    use automata_provider::{
        Capability, CapabilityTable, CompatibleProvider, Error as ProviderError, HttpRequest,
        Response, Transport,
    };

    /// The model every scripted provider in these tests registers.
    ///
    /// The daemon's `test_support::MODEL` was the source while the host lived
    /// in the daemon; a library cannot reach a binary crate's test module, so
    /// the fixture name is declared here and the scripted providers use it.
    const MODEL: &str = "fixture-model";

    fn fixture(label: &str) -> PathBuf {
        let base = std::env::var_os("AUTOMATA_TEST_TMPDIR")
            .map_or_else(|| PathBuf::from("/tmp/opencode"), PathBuf::from);
        let path = base.join(format!(
            "automata-workflow-host-{}-{}-{label}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |duration| duration.as_nanos())
        ));
        if path.exists() {
            std::fs::remove_dir_all(&path).unwrap_or_else(|error| panic!("{error}"));
        }
        std::fs::create_dir_all(&path).unwrap_or_else(|error| panic!("{error}"));
        let scripts = path.join("scripts/coord");
        std::fs::create_dir_all(&scripts).unwrap_or_else(|error| panic!("{error}"));
        std::fs::write(
            scripts.join("dispatch.py"),
            include_str!("../../../scripts/coord/dispatch.py"),
        )
        .unwrap_or_else(|error| panic!("{error}"));
        // `dispatch.py` imports `workspace`, the one runtime resolver. The
        // fixture runs the scripts from this directory, so the module must sit
        // beside them; it is the repository's own file, embedded the same way.
        std::fs::write(
            scripts.join("workspace.py"),
            include_str!("../../../scripts/coord/workspace.py"),
        )
        .unwrap_or_else(|error| panic!("{error}"));
        std::fs::write(
            scripts.join("evidence.py"),
            include_str!("../../../scripts/coord/evidence.py"),
        )
        .unwrap_or_else(|error| panic!("{error}"));
        std::fs::create_dir_all(path.join(WORKSPACE_MARKER).join("todo"))
            .unwrap_or_else(|error| panic!("{error}"));
        std::fs::write(
            path.join(WORKSPACE_MARKER).join("todo/A6.host.md"),
            "---\nid: A6.host\nstate: open\n---\n\n# A6.host\n",
        )
        .unwrap_or_else(|error| panic!("{error}"));
        path
    }

    fn host(root: &Path) -> WorkflowHost {
        WorkflowHost::new(
            root,
            root,
            "A6.host",
            RunIdentity::new("board", "0123456789abcdef", true),
        )
        .unwrap_or_else(|refusal| panic!("{refusal}"))
    }

    #[test]
    fn an_upper_case_py_name_is_routed_through_python3() {
        let root = fixture("upper-py");
        let scripts = root.join("scripts/coord");
        std::fs::write(scripts.join("dispatch.PY"), "print('routed')\n")
            .unwrap_or_else(|error| panic!("{error}"));
        let host = host(&root);
        // The old case-sensitive guard, `program.ends_with(".py")`, answered
        // `("dispatch.PY", [])` here: the file exists under `scripts/coord`,
        // but the name was not routed, so the command ran as `dispatch.PY`
        // and failed to spawn. The case-insensitive comparison routes it.
        assert_eq!(
            host.resolve("dispatch.PY"),
            (
                "python3".to_owned(),
                vec![scripts.join("dispatch.PY").display().to_string()],
            )
        );
        std::fs::remove_dir_all(&root).unwrap_or_else(|error| panic!("{error}"));
    }

    #[test]
    fn a_non_zero_exit_is_the_command_outcome_not_a_panic() {
        let root = fixture("exit");
        let mut host = host(&root);
        let outcome = host
            .command(&["sh".to_owned(), "-c".to_owned(), "exit 3".to_owned()])
            .unwrap_or_else(|refusal| panic!("{refusal}"));
        assert_eq!(outcome.exit_code, 3);
        assert!(!outcome.timed_out);
        std::fs::remove_dir_all(&root).unwrap_or_else(|error| panic!("{error}"));
    }

    #[test]
    fn a_vacuous_gate_is_red() {
        let root = fixture("vacuous");
        let mut host = host(&root);
        let outcome = host
            .gate(&[
                "sh".to_owned(),
                "-c".to_owned(),
                "printf 'running 0 tests\\n'".to_owned(),
            ])
            .unwrap_or_else(|refusal| panic!("{refusal}"));
        assert_eq!(outcome.class, EvidenceClass::Vacuous);
        assert!(outcome.output.contains("running 0 tests"));
        std::fs::remove_dir_all(&root).unwrap_or_else(|error| panic!("{error}"));
    }

    #[test]
    fn a_gate_with_work_is_green_and_a_failed_gate_is_red() {
        let root = fixture("green");
        let mut host = host(&root);
        let green = host
            .gate(&[
                "sh".to_owned(),
                "-c".to_owned(),
                "printf 'test result: ok. 3 passed; 0 failed\\n'".to_owned(),
            ])
            .unwrap_or_else(|refusal| panic!("{refusal}"));
        assert_eq!(green.class, EvidenceClass::Pass);
        let red = host
            .gate(&["sh".to_owned(), "-c".to_owned(), "exit 1".to_owned()])
            .unwrap_or_else(|refusal| panic!("{refusal}"));
        assert_eq!(red.class, EvidenceClass::Fail);
        std::fs::remove_dir_all(&root).unwrap_or_else(|error| panic!("{error}"));
    }

    fn question_fixture(timeout_ms: u64) -> (Arc<Questions>, SessionId, RunId, Opened) {
        let questions = Arc::new(Questions::new());
        let session = SessionId::generate();
        let run = RunId::generate();
        let opened = questions
            .open(
                session,
                run,
                "Start the item, close it as cancelled or superseded, or leave it open.",
                &["start".to_owned(), "close".to_owned()],
                timeout_ms,
                1_000,
            )
            .unwrap_or_else(|refusal| panic!("{refusal}"));
        (questions, session, run, opened)
    }

    #[test]
    fn a_question_answers_by_index_and_refuses_an_index_outside_the_set() {
        let (questions, session, _run, opened) = question_fixture(120_000);
        let outside = questions
            .answer(
                session,
                opened.id,
                QuestionChoice::Choose(2),
                automata_questions::AnswerSource::Owner,
                1_001,
            )
            .err()
            .unwrap_or_else(|| panic!("an index outside the set must be refused"));
        assert_eq!(outside.code, "workflow-question-index");
        let view = questions
            .answer(
                session,
                opened.id,
                QuestionChoice::Choose(1),
                automata_questions::AnswerSource::Owner,
                1_002,
            )
            .unwrap_or_else(|refusal| panic!("{refusal}"));
        assert_eq!(view.state, "answered");
        assert_eq!(view.index, Some(1));
        assert_eq!(
            questions.wait(opened.id, None, &SystemClock).ok(),
            Some(QuestionChoice::Choose(1))
        );
        let events = questions.events();
        assert!(matches!(events.first(), Some(QuestionEvent::Asked { .. })));
        assert!(matches!(
            events.get(1),
            Some(QuestionEvent::Answered { .. })
        ));
    }

    #[test]
    fn a_decline_is_recorded_and_is_not_an_option() {
        let (questions, session, _run, opened) = question_fixture(120_000);
        let view = questions
            .answer(
                session,
                opened.id,
                QuestionChoice::Decline,
                automata_questions::AnswerSource::Owner,
                1_001,
            )
            .unwrap_or_else(|refusal| panic!("{refusal}"));
        assert_eq!(view.state, "declined");
        assert_eq!(
            questions.wait(opened.id, None, &SystemClock).ok(),
            Some(QuestionChoice::Decline)
        );
    }

    #[test]
    fn a_question_with_no_answer_expires_with_a_fact() {
        let (questions, session, _run, opened) = question_fixture(1);
        let refusal = questions
            .wait(opened.id, None, &SystemClock)
            .err()
            .unwrap_or_else(|| panic!("a one-millisecond question must expire"));
        assert_eq!(refusal.code, "workflow-question-timeout");
        assert!(
            questions
                .events()
                .iter()
                .any(|event| matches!(event, QuestionEvent::Expired { .. })),
            "the expiry is a fact, not a silent wait"
        );
        // The expired question is not lost: a read by id still answers with
        // the terminal state the fold recorded.
        let view = questions
            .view(session, Some(opened.id), 2_000)
            .unwrap_or_else(|| panic!("the expired question must still be readable"));
        assert_eq!(view.state, "expired");
    }

    #[test]
    fn an_answer_recorded_before_the_wait_is_not_lost() {
        // The daemon can answer between the question's publication and the
        // host's wait; the fold is the record, so the waiter reads the answer
        // it already has rather than blocking for the timeout class.
        let (questions, session, _run, opened) = question_fixture(120_000);
        questions
            .answer(
                session,
                opened.id,
                QuestionChoice::Choose(0),
                automata_questions::AnswerSource::Owner,
                1_001,
            )
            .unwrap_or_else(|refusal| panic!("{refusal}"));
        assert_eq!(
            questions.wait(opened.id, None, &SystemClock).ok(),
            Some(QuestionChoice::Choose(0))
        );
    }

    #[test]
    fn a_cancel_set_before_the_wait_is_not_lost() {
        let (questions, session, _run, opened) = question_fixture(120_000);
        let cancel = Cancel::new();
        cancel.cancel();
        let refused = questions
            .wait(opened.id, Some(&cancel), &SystemClock)
            .err()
            .unwrap_or_else(|| panic!("a token set before the wait must stop it"));
        assert_eq!(refused.code, "workflow-question-cancelled");
        assert!(
            questions
                .events()
                .iter()
                .any(|event| matches!(event, QuestionEvent::Cancelled { .. })),
            "the cancel is a fact, not only a return"
        );
        let view = questions
            .view(session, Some(opened.id), 2_000)
            .unwrap_or_else(|| panic!("the cancelled question must still be readable"));
        assert_eq!(view.state, "cancelled");
    }

    /// A publisher that records the events instead of sending them.
    #[derive(Default)]
    struct RecordingPublisher {
        events: Mutex<Vec<PendingEvent>>,
    }

    impl Publisher for RecordingPublisher {
        fn publish(&self, event: PendingEvent) -> Result<u64, automata_proto::error::Refusal> {
            let mut events = self
                .events
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            events.push(event);
            Ok(events.len() as u64)
        }

        fn head(&self) -> u64 {
            self.events
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .len() as u64
        }
    }

    #[test]
    fn the_human_action_publishes_its_terminal_answer_state() {
        let root = fixture("question-events");
        let answer = Answer::parse("start").unwrap_or_else(|error| panic!("{error}"));

        // Expired: a one-millisecond class, then the terminal event.
        let questions = Arc::new(Questions::new());
        let publisher = Arc::new(RecordingPublisher::default());
        let mut expired_host = host(&root)
            .with_run(SessionId::generate(), RunId::generate())
            .with_questions(Arc::clone(&questions), publisher.clone());
        expired_host.question_timeout_ms = 1;
        let refused = expired_host
            .human("Start?", std::slice::from_ref(&answer))
            .err()
            .unwrap_or_else(|| panic!("the one-millisecond question must expire"));
        assert_eq!(refused.code, "workflow-question-timeout");
        {
            let events = publisher
                .events
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            assert!(
                events.iter().any(|event| event.kind() == "question.asked"),
                "the ask is published: {events:?}"
            );
            assert!(
                events.iter().any(|event| {
                    event.kind() == "question.answered"
                        && event.data().get("state").and_then(Value::as_str) == Some("expired")
                }),
                "the expiry is published: {events:?}"
            );
            drop(events);
        }

        // Cancelled: the token is already set when the question opens, so the
        // waiter records the cancel before it sleeps.
        let questions = Arc::new(Questions::new());
        let publisher = Arc::new(RecordingPublisher::default());
        let cancel = Cancel::new();
        cancel.cancel();
        let mut cancelled_host = host(&root)
            .with_cancel(cancel)
            .with_run(SessionId::generate(), RunId::generate())
            .with_questions(Arc::clone(&questions), publisher.clone());
        let refused = cancelled_host
            .human("Start?", &[answer])
            .err()
            .unwrap_or_else(|| panic!("a set token must cancel the question"));
        assert_eq!(refused.code, "workflow-question-cancelled");
        {
            let events = publisher
                .events
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            assert!(
                events.iter().any(|event| {
                    event.kind() == "question.answered"
                        && event.data().get("state").and_then(Value::as_str) == Some("cancelled")
                }),
                "the cancel is published: {events:?}"
            );
            drop(events);
        }
        std::fs::remove_dir_all(&root).unwrap_or_else(|error| panic!("{error}"));
    }

    #[test]
    fn another_question_s_answer_does_not_extend_the_deadline() {
        let questions = Arc::new(Questions::new());
        let session = SessionId::generate();
        let run = RunId::generate();
        let opened_at = std::time::Instant::now();
        let now = SystemClock.now().as_millis();
        let first = questions
            .open(
                session,
                run,
                "the short question",
                &["start".to_owned(), "close".to_owned()],
                300,
                now,
            )
            .unwrap_or_else(|refusal| panic!("{refusal}"));
        let second = questions
            .open(
                session,
                RunId::generate(),
                "the long question",
                &["start".to_owned()],
                5_000,
                now,
            )
            .unwrap_or_else(|refusal| panic!("{refusal}"));
        let waiting = Arc::clone(&questions);
        let started = std::sync::mpsc::channel();
        let (started_tx, started_rx) = started;
        let thread = std::thread::spawn(move || {
            let _ = started_tx.send(());
            waiting.wait(first.id, None, &SystemClock)
        });
        started_rx
            .recv_timeout(Duration::from_secs(1))
            .unwrap_or_else(|error| panic!("the waiter did not start: {error}"));
        // A timed wait that receives nothing: the mid-wait delay without a
        // `sleep` used as a synchronisation primitive.
        let (_never, empty) = std::sync::mpsc::channel::<()>();
        let _ = empty.recv_timeout(Duration::from_millis(200));
        questions
            .answer(
                session,
                second.id,
                QuestionChoice::Choose(0),
                automata_questions::AnswerSource::Owner,
                SystemClock.now().as_millis(),
            )
            .unwrap_or_else(|refusal| panic!("{refusal}"));
        let refusal = thread
            .join()
            .unwrap_or_else(|error| panic!("{error:?}"))
            .err()
            .unwrap_or_else(|| panic!("the short question must expire"));
        assert_eq!(refusal.code, "workflow-question-timeout");
        // The short question's own deadline is 300 ms from open. The old wait
        // recomputed a fresh 300 ms after the unrelated answer at 200 ms and
        // expired at ~500 ms; a remaining-time wait expires at ~300 ms.
        assert!(
            opened_at.elapsed() < Duration::from_millis(450),
            "the unrelated answer extended the deadline: {:?} after the question opened",
            opened_at.elapsed()
        );
    }

    #[test]
    fn an_unsealed_graph_refuses_a_done_close_at_the_host() {
        let root = fixture("unsealed");
        let mut host = WorkflowHost::new(
            &root,
            &root,
            "A6.host",
            RunIdentity::new("board", "0123456789abcdef", false),
        )
        .unwrap_or_else(|refusal| panic!("{refusal}"));
        for argv in [
            vec!["dispatch.py", "merge", "A6.host"],
            vec!["dispatch.py", "close", "A6.host", "--outcome", "done"],
            vec!["dispatch.py", "close", "A6.host", "--outcome=done"],
            vec!["dispatch.py", "bootstrap"],
        ] {
            let refusal = host
                .command(&argv.iter().map(ToString::to_string).collect::<Vec<_>>())
                .err()
                .unwrap_or_else(|| panic!("{argv:?} must be refused on an unsealed graph"));
            assert_eq!(refusal.code, "workflow-unsealed-done", "{argv:?}");
        }
        let refusal = host
            .command(&["dispatch.py".to_owned(), "newverb".to_owned()])
            .err()
            .unwrap_or_else(|| panic!("an unclassified verb must be refused"));
        assert_eq!(refusal.code, "workflow-unsealed-verb");
        // A program that is not `dispatch.py` is not the guard's question.
        assert_eq!(
            host.command(&["true".to_owned()])
                .unwrap_or_else(|refusal| panic!("{refusal}"))
                .exit_code,
            0
        );
        std::fs::remove_dir_all(&root).unwrap_or_else(|error| panic!("{error}"));
    }

    #[test]
    fn the_workflow_line_says_when_the_graph_is_unsealed() {
        let root = fixture("unsealed-line");
        let host = WorkflowHost::new(
            &root,
            &root,
            "A6.host",
            RunIdentity::new("board", "0123456789abcdef", false),
        )
        .unwrap_or_else(|refusal| panic!("{refusal}"));
        host.record_workflow_line()
            .unwrap_or_else(|refusal| panic!("{refusal}"));
        let text =
            std::fs::read_to_string(host.item_path()).unwrap_or_else(|error| panic!("{error}"));
        assert!(
            text.contains("workflow: board@0123456789abcdef (unsealed)\n"),
            "{text}"
        );
        std::fs::remove_dir_all(&root).unwrap_or_else(|error| panic!("{error}"));
    }

    #[test]
    fn a_flood_is_capped_not_buffered() {
        let root = fixture("flood");
        let mut host = host(&root).with_timeout(Duration::from_secs(120));
        let before = vm_hwm_kb();
        let outcome = host
            .command(&[
                "sh".to_owned(),
                "-c".to_owned(),
                "dd if=/dev/zero bs=1048576 count=200 2>/dev/null".to_owned(),
            ])
            .unwrap_or_else(|refusal| panic!("{refusal}"));
        let after = vm_hwm_kb();
        assert_eq!(outcome.exit_code, 0);
        assert!(
            outcome.stdout.len() <= MAX_STREAM_BYTES + 128,
            "the kept stdout is {} bytes, past the cap",
            outcome.stdout.len()
        );
        assert!(
            outcome.stdout.contains("[output cut at"),
            "the cut is named: {}",
            &outcome.stdout[outcome.stdout.len().saturating_sub(80)..]
        );
        // A 200 MB flood buffered in full raised VmHWM by ~200 MB in the
        // finding. The cap plus the reader's buffers is a few MB; 64 MB leaves
        // room for the test process's own allocations between the two reads.
        assert!(
            after.saturating_sub(before) < 64 * 1024,
            "VmHWM rose {} KiB for a 200 MB flood",
            after.saturating_sub(before)
        );
        std::fs::remove_dir_all(&root).unwrap_or_else(|error| panic!("{error}"));
    }

    /// Wait for the fixture to write a complete pid, bounded by wall clock.
    ///
    /// The shape is the daemon's prompt tests': a condition, a deadline, and
    /// `park_timeout` between checks. A fixed yield count is not a wait; it
    /// measures how much CPU the test happened to get. The file has to parse,
    /// not merely exist: the shell writes it in one `echo`, and a test that
    /// read between the create and the write would race that write too. `None`
    /// means the fixture never produced one inside the bound; the caller owns
    /// the cleanup, because only it knows the group to signal.
    fn wait_for_grandchild_pid(path: &Path) -> Option<i32> {
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        loop {
            if let Ok(text) = std::fs::read_to_string(path)
                && let Ok(pid) = text.trim().parse::<i32>()
            {
                return Some(pid);
            }
            if std::time::Instant::now() >= deadline {
                return None;
            }
            std::thread::park_timeout(Duration::from_millis(5));
        }
    }

    /// `pid`'s state from `/proc`, or `None` when it is gone or the pid now
    /// names a process outside `group` (a reused id is not our grandchild).
    fn process_state(pid: i32, group: Pid) -> Option<char> {
        let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
        // Fields 3 onward are after the parenthesised command name, which can
        // itself contain spaces and parentheses.
        let mut fields = stat.rsplit_once(')')?.1.split_whitespace();
        let state = fields.next()?.chars().next()?;
        let pgrp: i32 = fields.nth(1)?.parse().ok()?;
        (pgrp == group.as_raw()).then_some(state)
    }

    /// Whether `pid` stopped running within a bounded grace.
    ///
    /// A zombie is dead. `kill(pid, 0)` still succeeds for one until it is
    /// reaped, which is exactly how a fixed yield-count probe can call a
    /// signalled grandchild a survivor under load.
    fn await_death(pid: i32, group: Pid) -> bool {
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        loop {
            match process_state(pid, group) {
                None | Some('Z' | 'X') => return true,
                Some(_) => {}
            }
            if std::time::Instant::now() >= deadline {
                return false;
            }
            std::thread::park_timeout(Duration::from_millis(5));
        }
    }

    /// A scripted group for the loop's contract.
    ///
    /// `live` is how many probes still answer "a member remains"; `now`
    /// advances by `step` on every read. Neither can be produced with a real
    /// group: `SIGKILL` cannot be blocked, so a real member cannot outlive the
    /// signal and a real clock cannot be held at the bound.
    struct FakeGroup {
        kills: std::cell::Cell<usize>,
        probes: std::cell::Cell<usize>,
        live: std::cell::Cell<usize>,
        now: std::cell::Cell<Instant>,
        step: Duration,
    }

    impl FakeGroup {
        fn new(live: usize, step: Duration) -> Self {
            Self {
                kills: std::cell::Cell::new(0),
                probes: std::cell::Cell::new(0),
                live: std::cell::Cell::new(live),
                now: std::cell::Cell::new(Instant::now()),
                step,
            }
        }
    }

    impl GroupControl for FakeGroup {
        fn kill(&self, _group: Pid) {
            self.kills.set(self.kills.get() + 1);
        }

        fn members(&self, _group: Pid) -> bool {
            self.probes.set(self.probes.get() + 1);
            let live = self.live.get();
            if live == 0 {
                return false;
            }
            self.live.set(live - 1);
            true
        }

        fn now(&self) -> Instant {
            let now = self.now.get();
            self.now.set(now + self.step);
            now
        }
    }

    #[test]
    fn the_group_loop_re_signals_while_members_remain_and_stops_on_esrch() {
        // Two probes see a member; the third sees ESRCH. The loop must signal
        // once per pass, so the member that survives the first signal is
        // reached by the second.
        let group = FakeGroup::new(2, Duration::from_millis(10));
        let state = kill_group_and_probe_with(&group, Pid::from_raw(1));
        assert_eq!(state, GroupState::Empty);
        assert_eq!(
            group.kills.get(),
            3,
            "one signal per pass: two members and then the ESRCH pass"
        );
        assert_eq!(group.probes.get(), 3);
    }

    #[test]
    fn the_group_loop_reports_a_holder_at_the_bound() {
        // The probe never reports ESRCH; the fake clock crosses the 500ms bound.
        // The loop must stop, and the result must be `Remain`, not `Empty`.
        let group = FakeGroup::new(usize::MAX, Duration::from_millis(100));
        let started = group.now.get();
        let state = kill_group_and_probe_with(&group, Pid::from_raw(1));
        assert_eq!(state, GroupState::Remain);
        assert!(
            group.kills.get() >= 2,
            "the loop did not re-signal before giving up: {} kill(s)",
            group.kills.get()
        );
        assert!(
            group.now.get() >= started + GROUP_PROBE_GRACE,
            "the loop stopped before the bound: {:?}",
            group.now.get().saturating_duration_since(started)
        );
    }

    #[test]
    fn a_capped_kill_carries_the_note() {
        let note = remaining_note(Pid::from_raw(7));
        assert!(note.contains("process group 7"), "{note}");
        assert!(note.contains("500ms"), "{note}");
    }

    #[test]
    fn a_deadline_kills_the_process_group_and_its_grandchild() {
        let root = fixture("deadline");
        let pid_file = root.join("grandchild.pid");
        // The grandchild closes its own streams: this test is about the group,
        // and a child that held the pipes open would make the observation wait
        // on the pipe rather than on the kill.
        let script = format!(
            "trap '' TERM; sleep 30 >/dev/null 2>&1 </dev/null & echo $! > {}; while :; do :; done",
            pid_file.display()
        );
        let host = host(&root);
        // Start the command, then wait for its grandchild before there is a
        // deadline to race. The old test armed 150ms at spawn and relied on the
        // shell forking inside that window; the deadline is now the test's
        // decision, and the fixture is a fact before the clock starts.
        let running = host
            .spawn_process(&["sh".to_owned(), "-c".to_owned(), script])
            .unwrap_or_else(|refusal| panic!("{refusal}"));
        let group = running.pid;
        let pid = wait_for_grandchild_pid(&pid_file).unwrap_or_else(|| {
            // The shell is still spinning; a test that failed here must not
            // leave it behind.
            let _ = killpg(group, Signal::SIGKILL);
            panic!("the fixture never wrote a pid to {}", pid_file.display())
        });
        let started = std::time::Instant::now();
        let outcome = running
            .wait(Duration::from_millis(150), None)
            .unwrap_or_else(|refusal| panic!("{refusal}"));
        let elapsed = started.elapsed();
        assert!(outcome.timed_out, "the deadline must time out: {outcome:?}");
        assert!(
            elapsed < Duration::from_secs(5),
            "the deadline took {elapsed:?}; it must kill the group, not wait for the shell"
        );
        let dead = await_death(pid, group);
        if !dead {
            // A leader-only kill leaves this child behind. Clean it up before
            // the assertion so a red run leaves no `sleep` for half a minute.
            let _ = killpg(group, Signal::SIGKILL);
        }
        assert!(
            dead,
            "the grandchild {pid} survived the process-group kill; `Child::kill` alone would leave it"
        );
        assert!(
            !host.detached(),
            "a grandchild that stayed in the group is not a detached process"
        );
        std::fs::remove_dir_all(&root).unwrap_or_else(|error| panic!("{error}"));
    }

    /// The limit the deadline does not close: a child that leaves the group.
    ///
    /// `setsid` makes the grandchild a session and group leader, so `killpg` on
    /// the command's group cannot reach it. The host's promise is a signalled
    /// group and a reaped direct child, not containment of a process that
    /// detached itself: `automata-tools`' `proc.run` states the same limit, and the
    /// sandbox is the containment boundary (R2.28). The witness keeps that
    /// claim tested; the escaped sleep is killed through its own group before
    /// the assertion so a red run leaves nothing behind.
    #[test]
    fn a_child_that_leaves_the_group_outlives_the_deadline() {
        let root = fixture("setsid");
        let pid_file = root.join("escaped.pid");
        // The child writes its own pid, not the shell's `$!`: `setsid` forks
        // when it is already a process-group leader, and `$!` would then name
        // the intermediate that exits. `$$` in the inner shell is the session
        // leader either way, and `exec sleep` keeps that pid.
        let script = format!(
            "setsid sh -c 'echo $$ > {}; exec sleep 30' >/dev/null 2>&1 </dev/null & \
             while :; do :; done",
            pid_file.display()
        );
        let host = host(&root);
        // Spawn without a deadline, wait for the escaped pid, then arm 200ms.
        // The same seam as the deadline test: a shell that forks late is a
        // fixture fact before the clock starts, not a race against it.
        let running = host
            .spawn_process(&["sh".to_owned(), "-c".to_owned(), script])
            .unwrap_or_else(|refusal| panic!("{refusal}"));
        let command_group = running.pid;
        let pid = wait_for_grandchild_pid(&pid_file).unwrap_or_else(|| {
            let _ = killpg(command_group, Signal::SIGKILL);
            panic!("the fixture never wrote a pid to {}", pid_file.display())
        });
        let started = std::time::Instant::now();
        let outcome = running
            .wait(Duration::from_millis(200), None)
            .unwrap_or_else(|refusal| panic!("{refusal}"));
        let elapsed = started.elapsed();
        assert!(outcome.timed_out, "the deadline must time out: {outcome:?}");
        assert!(
            elapsed < Duration::from_secs(2),
            "the deadline took {elapsed:?}; the escaped child must not hold the effect open"
        );
        // `setsid` made the child its own group leader, so its pid is its group
        // and its own `killpg` is the cleanup.
        let group = Pid::from_raw(pid);
        let state = process_state(pid, group);
        let _ = killpg(group, Signal::SIGKILL);
        assert!(
            matches!(state, Some('S' | 'R' | 'D')),
            "the escaped child {pid} is {state:?}; `killpg` on the command's group was not expected to reach it"
        );
        std::fs::remove_dir_all(&root).unwrap_or_else(|error| panic!("{error}"));
    }

    /// The accepted limit, made visible to the operator.
    ///
    /// The escaped child survives the deadline, and the terminal event must say
    /// so: `detached` is true exactly because the effect timed out and that
    /// process was alive when the group was signalled. The event is the same
    /// builder the daemon's run thread emits, so this also pins the wire name.
    #[test]
    fn an_escaped_child_alive_after_the_deadline_sets_detached() {
        let root = fixture("detached");
        let pid_file = root.join("escaped.pid");
        let script = format!(
            "setsid sh -c 'echo $$ > {}; exec sleep 30' >/dev/null 2>&1 </dev/null & \
             while :; do :; done",
            pid_file.display()
        );
        let host = host(&root);
        let running = host
            .spawn_process(&["sh".to_owned(), "-c".to_owned(), script])
            .unwrap_or_else(|refusal| panic!("{refusal}"));
        let command_group = running.pid;
        let pid = wait_for_grandchild_pid(&pid_file).unwrap_or_else(|| {
            let _ = killpg(command_group, Signal::SIGKILL);
            panic!("the fixture never wrote a pid to {}", pid_file.display())
        });
        let outcome = running
            .wait(Duration::from_millis(200), None)
            .unwrap_or_else(|refusal| panic!("{refusal}"));
        // The witness is the point, so capture its state and kill its group
        // before any assertion: a red run must not leave a `sleep 30` behind.
        let group = Pid::from_raw(pid);
        let state = process_state(pid, group);
        let _ = killpg(group, Signal::SIGKILL);
        assert!(outcome.timed_out, "the deadline must time out: {outcome:?}");
        let event = finished_event(
            RunId::generate(),
            "workflow-command-timed-out",
            1,
            "A6.host",
            host.detached(),
        );
        assert_eq!(
            event.get("detached").and_then(Value::as_bool),
            Some(true),
            "the escaped child is alive after the deadline: {event:?}"
        );
        assert!(
            matches!(state, Some('S' | 'R' | 'D')),
            "the escaped child {pid} is {state:?}; `detached` would be false if it had died"
        );
        std::fs::remove_dir_all(&root).unwrap_or_else(|error| panic!("{error}"));
    }

    /// A command may leave a detached child on a normal return; `detached` is
    /// about the deadline, so that run must not set it.
    #[test]
    fn a_detached_child_without_a_deadline_does_not_set_detached() {
        let root = fixture("detached-normal");
        let pid_file = root.join("escaped.pid");
        let script = format!(
            "setsid sh -c 'echo $$ > {}; exec sleep 30' >/dev/null 2>&1 </dev/null & exit 0",
            pid_file.display()
        );
        let host = host(&root);
        let running = host
            .spawn_process(&["sh".to_owned(), "-c".to_owned(), script])
            .unwrap_or_else(|refusal| panic!("{refusal}"));
        let pid = wait_for_grandchild_pid(&pid_file)
            .unwrap_or_else(|| panic!("the fixture never wrote a pid to {}", pid_file.display()));
        let outcome = running
            .wait(Duration::from_secs(5), None)
            .unwrap_or_else(|refusal| panic!("{refusal}"));
        // Clean up before asserting, for the same reason as the deadline test:
        // a red run must not leave the escaped `sleep 30` behind.
        let _ = killpg(Pid::from_raw(pid), Signal::SIGKILL);
        assert!(!outcome.timed_out, "the command returned on its own");
        assert_eq!(outcome.exit_code, 0);
        assert!(
            !host.detached(),
            "a detached child is not a deadline survivor"
        );
        std::fs::remove_dir_all(&root).unwrap_or_else(|error| panic!("{error}"));
    }

    /// The effect is bounded even when an escaped child holds the stream.
    ///
    /// The escaped child inherits stdout and stderr, so the readers do not see
    /// EOF when the command's group is killed. The deadline stops them, closes
    /// their pipes and returns the bytes read so far; the child survives until
    /// its own group is killed. This is the pipe case the redirected witness
    /// avoids on purpose.
    #[test]
    fn an_escaped_child_holding_the_stream_does_not_hold_the_effect() {
        let root = fixture("setsid-held");
        let pid_file = root.join("escaped.pid");
        // No redirects: the inner shell and the sleep it execs keep the
        // command's stdout and stderr for as long as they live. The printf
        // before the fork proves the bytes read before the stop are returned.
        let script = format!(
            "/bin/echo before; setsid sh -c 'echo $$ > {}; exec sleep 30' & \
             while :; do :; done",
            pid_file.display()
        );
        let host = host(&root);
        let running = host
            .spawn_process(&["sh".to_owned(), "-c".to_owned(), script])
            .unwrap_or_else(|refusal| panic!("{refusal}"));
        let command_group = running.pid;
        let pid = wait_for_grandchild_pid(&pid_file).unwrap_or_else(|| {
            let _ = killpg(command_group, Signal::SIGKILL);
            panic!("the fixture never wrote a pid to {}", pid_file.display())
        });
        let started = std::time::Instant::now();
        let outcome = running
            .wait(Duration::from_millis(200), None)
            .unwrap_or_else(|refusal| panic!("{refusal}"));
        let elapsed = started.elapsed();
        assert!(outcome.timed_out, "the deadline must time out: {outcome:?}");
        assert!(
            elapsed < Duration::from_secs(2),
            "the effect waited {elapsed:?} on a child that left the group; the deadline must stop the readers"
        );
        assert!(
            outcome.stdout.contains("before"),
            "the output read before the stop is returned: {:?}",
            outcome.stdout
        );
        let group = Pid::from_raw(pid);
        let state = process_state(pid, group);
        let _ = killpg(group, Signal::SIGKILL);
        assert!(
            matches!(state, Some('S' | 'R' | 'D')),
            "the escaped child {pid} is {state:?}; the child may survive, but the effect must not wait for it"
        );
        std::fs::remove_dir_all(&root).unwrap_or_else(|error| panic!("{error}"));
    }

    #[test]
    fn an_unwritable_item_is_a_typed_refusal() {
        let root = fixture("unwritable");
        let host = host(&root);
        let todo = root.join(WORKSPACE_MARKER).join("todo");
        let mut permissions = std::fs::metadata(&todo)
            .unwrap_or_else(|error| panic!("{error}"))
            .permissions();
        permissions.set_mode(0o555);
        std::fs::set_permissions(&todo, permissions).unwrap_or_else(|error| panic!("{error}"));
        let refused = host
            .record_workflow_line()
            .err()
            .unwrap_or_else(|| panic!("an unwritable board must refuse the line"));
        assert!(
            refused.code.starts_with("workflow-line-"),
            "the refusal names the line: {refused}"
        );
        let mut permissions = std::fs::metadata(&todo)
            .unwrap_or_else(|error| panic!("{error}"))
            .permissions();
        permissions.set_mode(0o755);
        std::fs::set_permissions(&todo, permissions).unwrap_or_else(|error| panic!("{error}"));
        std::fs::remove_dir_all(&root).unwrap_or_else(|error| panic!("{error}"));
    }

    #[test]
    fn a_command_gets_the_cell_allowlist_not_the_daemon_environment() {
        let root = fixture("env");
        let mut host = host(&root);
        // `PATH` and `HOME` are always in the cell's allowlist when the parent
        // has them; `CARGO_PKG_NAME` is one cargo sets for this test process
        // and the allowlist does not carry. `TMPDIR` is conditional: the
        // allowlist copies the parent's value when there is one, and a test
        // that required it would red in a gate run with no `TMPDIR` - the
        // merger's environment. The test must not measure the shell it runs in.
        let outcome = host
            .command(&[
                "sh".to_owned(),
                "-c".to_owned(),
                "printf 'path=%s home=%s cargo=%s tmp=%s' \"$PATH\" \"$HOME\" \
                 \"$CARGO_PKG_NAME\" \"$TMPDIR\""
                    .to_owned(),
            ])
            .unwrap_or_else(|refusal| panic!("{refusal}"));
        assert_eq!(outcome.exit_code, 0);
        assert!(
            outcome.stdout.contains("path=/"),
            "PATH is in the allowlist: {}",
            outcome.stdout
        );
        let home = std::env::var("HOME").unwrap_or_default();
        assert!(!home.is_empty(), "the test process has HOME");
        assert!(
            outcome.stdout.contains(&format!("home={home}")),
            "HOME is in the allowlist: {}",
            outcome.stdout
        );
        assert!(
            outcome.stdout.contains("cargo= "),
            "a cargo-only variable leaked into the command: {}",
            outcome.stdout
        );
        match std::env::var("TMPDIR") {
            Ok(tmp) => assert!(
                outcome.stdout.contains(&format!("tmp={tmp}")),
                "the parent's TMPDIR is in the allowlist: {}",
                outcome.stdout
            ),
            // No parent TMPDIR is not a failure: the allowlist copies what is
            // there and nothing else. The witness is dropped for this run.
            Err(_) => assert!(
                outcome.stdout.trim_end().ends_with("tmp="),
                "no parent TMPDIR means no child TMPDIR: {}",
                outcome.stdout
            ),
        }
        std::fs::remove_dir_all(&root).unwrap_or_else(|error| panic!("{error}"));
    }

    #[test]
    fn an_unreadable_item_is_a_typed_refusal() {
        let root = fixture("facts");
        let item = root.join(WORKSPACE_MARKER).join("todo/A6.host.md");
        std::fs::remove_file(&item).unwrap_or_else(|error| panic!("{error}"));
        let refused = WorkflowHost::new(
            &root,
            &root,
            "A6.host",
            RunIdentity::new("board", "0123456789abcdef", true),
        )
        .err()
        .unwrap_or_else(|| panic!("an unreadable item must refuse the host"));
        assert_eq!(refused.code, "workflow-facts-read");
        std::fs::remove_dir_all(&root).unwrap_or_else(|error| panic!("{error}"));
    }

    fn vm_hwm_kb() -> u64 {
        let status = std::fs::read_to_string("/proc/self/status").unwrap_or_default();
        for line in status.lines() {
            if let Some(rest) = line.strip_prefix("VmHWM:") {
                return rest
                    .split_whitespace()
                    .next()
                    .and_then(|value| value.parse().ok())
                    .unwrap_or(0);
            }
        }
        0
    }

    /// A transport that blocks until the run's cancel token fires.
    struct CancelTransport {
        cancel: Cancel,
        started: Arc<AtomicBool>,
    }

    impl Transport for CancelTransport {
        fn send(&self, _request: HttpRequest) -> Result<Response, ProviderError> {
            self.started.store(true, Ordering::SeqCst);
            Ok(Response::new(
                200,
                Vec::new(),
                Box::new(BlockingStream {
                    cancel: self.cancel.clone(),
                }),
            ))
        }
    }

    struct BlockingStream {
        cancel: Cancel,
    }

    impl Read for BlockingStream {
        fn read(&mut self, _buffer: &mut [u8]) -> std::io::Result<usize> {
            loop {
                if self.cancel.is_cancelled() {
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::Interrupted,
                        "the run was cancelled",
                    ));
                }
                std::thread::yield_now();
            }
        }
    }

    #[test]
    fn a_cancel_stops_a_model_call_within_a_frame() {
        let root = fixture("cancel-agent");
        let cancel = Cancel::new();
        let started = Arc::new(AtomicBool::new(false));
        let transport = CancelTransport {
            cancel: cancel.clone(),
            started: Arc::clone(&started),
        };
        let table = CapabilityTable::new().with(MODEL, Capability::reference());
        let provider = CompatibleProvider::new(transport, "https://example/v1", table);
        let mut host = WorkflowHost::new(
            &root,
            &root,
            "A6.host",
            RunIdentity::new("board", "0123456789abcdef", true),
        )
        .unwrap_or_else(|refusal| panic!("{refusal}"))
        .with_cancel(cancel.clone())
        .with_run(SessionId::generate(), RunId::generate())
        .with_model(
            Some(Arc::new(provider)),
            Arc::new(Ledger::with_defaults()),
            Arc::new(SystemClock),
            MODEL,
            ONE_TURN,
            Limits::default(),
        );
        let request = AgentRequest {
            role: "implementer".to_owned(),
            brief: "the frozen commit".to_owned(),
            evidence: AgentEvidence::Optional,
            skills: Vec::new(),
            output: "review_report".to_owned(),
            yields_verdict: false,
        };
        let thread = std::thread::spawn(move || host.agent(&request));
        for _ in 0..200_000 {
            if started.load(Ordering::SeqCst) {
                break;
            }
            std::thread::yield_now();
        }
        if !started.load(Ordering::SeqCst) {
            cancel.cancel();
            let outcome = thread.join();
            panic!("the model call never reached the transport: {outcome:?}");
        }
        cancel.cancel();
        match thread.join().unwrap_or_else(|error| panic!("{error:?}")) {
            Ok(AgentOutcome::Refused(refusal)) => {
                assert_eq!(refusal.code, "workflow-agent-stopped");
                assert!(
                    refusal.message.contains("stop.cancelled"),
                    "the run stopped for the cancel: {refusal}"
                );
            }
            other => panic!("a cancelled model call must refuse: {other:?}"),
        }
        std::fs::remove_dir_all(&root).unwrap_or_else(|error| panic!("{error}"));
    }

    /// A transport that answers each model call with one scripted JSON answer.
    struct JsonTransport {
        answers: Mutex<std::collections::VecDeque<String>>,
    }

    impl Transport for JsonTransport {
        fn send(&self, _request: HttpRequest) -> Result<Response, ProviderError> {
            let text = self
                .answers
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .pop_front()
                .unwrap_or_default();
            let body = format!(
                "data: {}\n\ndata: {}\n\ndata: [DONE]\n\n",
                automata_proto::serde_json::json!({"choices": [{"delta": {"content": text}}]}),
                automata_proto::serde_json::json!({"choices": [{"delta": {}, "finish_reason": "stop"}]})
            );
            Ok(Response::ok(body.into_bytes()))
        }
    }

    fn host_with_answers(root: &Path, answers: Vec<&str>) -> WorkflowHost {
        let transport = JsonTransport {
            answers: Mutex::new(answers.into_iter().map(str::to_owned).collect()),
        };
        let table = CapabilityTable::new().with(MODEL, Capability::reference());
        let provider = CompatibleProvider::new(transport, "https://example/v1", table);
        WorkflowHost::new(
            root,
            root,
            "A6.host",
            RunIdentity::new("answer", "0123456789abcdef", true),
        )
        .unwrap_or_else(|refusal| panic!("{refusal}"))
        .with_run(SessionId::generate(), RunId::generate())
        .with_model(
            Some(Arc::new(provider)),
            Arc::new(Ledger::with_defaults()),
            Arc::new(SystemClock),
            MODEL,
            ONE_TURN,
            Limits::default(),
        )
    }

    fn answer_document(yields_verdict: bool) -> String {
        format!(
            r#"
version = 1
name = "answer"
sealed = true
entry = "ask"

[nodes.ask]
kind = "agent"
state = "open"
role = "implementer"
brief = "the frozen commit"
output = "review_report"
evidence = "required"
yields_verdict = {yields_verdict}
on_enter = [
  {{ agent = {{ role = "implementer", brief = "the frozen commit", evidence = "required", yields_verdict = {yields_verdict} }}, output = "review_report" }},
]
"#
        )
    }

    fn answer_workflow(yields_verdict: bool) -> Workflow {
        let mut vocabulary = WorkflowVocabulary::new();
        vocabulary.insert_role("implementer");
        Workflow::load(&answer_document(yields_verdict), &vocabulary)
            .unwrap_or_else(|error| panic!("{error}"))
    }

    #[test]
    fn a_model_answer_with_no_evidence_or_no_verdict_is_refused() {
        let root = fixture("schema-missing");
        // No evidence: the host refuses before the artifact reaches the
        // executor.
        let mut host = host_with_answers(&root, vec![r#"{"value":"pass"}"#]);
        let workflow = answer_workflow(false);
        let refused = Executor::new(
            &workflow,
            RunIdentity::new("answer", "0123456789abcdef", true),
            BTreeMap::new(),
            &mut host,
        )
        .run()
        .err()
        .unwrap_or_else(|| panic!("a required evidence answer must be refused"));
        assert_eq!(refused.code(), "workflow-agent-no-evidence");

        // Evidence but no verdict: the host produces the artifact, and the
        // executor's own typed refusal stops the node.
        let mut host = host_with_answers(&root, vec![r#"{"value":"pass","evidence":"the diff"}"#]);
        let workflow = answer_workflow(true);
        let refused = Executor::new(
            &workflow,
            RunIdentity::new("answer", "0123456789abcdef", true),
            BTreeMap::new(),
            &mut host,
        )
        .run()
        .err()
        .unwrap_or_else(|| panic!("a verdict action with no verdict must be refused"));
        assert_eq!(refused.code(), "workflow-agent-no-verdict");

        // The contrast: evidence and a verdict complete the node.
        let mut host = host_with_answers(
            &root,
            vec![r#"{"value":"pass","verdict":"pass","evidence":"the diff"}"#],
        );
        let workflow = answer_workflow(true);
        let report = Executor::new(
            &workflow,
            RunIdentity::new("answer", "0123456789abcdef", true),
            BTreeMap::new(),
            &mut host,
        )
        .run()
        .unwrap_or_else(|error| panic!("{error}"));
        assert_eq!(report.steps.len(), 1);
        assert_eq!(
            report.steps[0].outcome,
            automata_orchestrator::workflow::Outcome::Completed,
            "the one-node graph completes"
        );
        assert_eq!(report.steps[0].actions[0].value, "pass");
        std::fs::remove_dir_all(&root).unwrap_or_else(|error| panic!("{error}"));
    }

    #[test]
    fn the_workflow_line_is_written_and_survives_a_fact_read() {
        let root = fixture("line");
        let host = host(&root);
        host.record_workflow_line()
            .unwrap_or_else(|refusal| panic!("{refusal}"));
        let text =
            std::fs::read_to_string(host.item_path()).unwrap_or_else(|error| panic!("{error}"));
        assert!(
            text.contains("workflow: board@0123456789abcdef\n"),
            "{text}"
        );
        let facts = read_facts(&host.item_path()).unwrap_or_else(|refusal| panic!("{refusal}"));
        assert_eq!(
            facts.get("workflow").map(String::as_str),
            Some("board@0123456789abcdef")
        );
        assert_eq!(facts.get("state").map(String::as_str), Some("open"));
        std::fs::remove_dir_all(&root).unwrap_or_else(|error| panic!("{error}"));
    }
}
