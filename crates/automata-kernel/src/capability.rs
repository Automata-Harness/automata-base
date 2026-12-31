//! Capability descriptors, and the determinism boundary as a mechanism.
//!
//! `ADR-0002` says a decision a function can compute is never given to a
//! model, and `SPEC.md` section 4 lists the work that sits on the deterministic
//! side: path containment, budget arithmetic, gate results, and so on. A kernel
//! is where a Python cell reaches that work, so the kernel is where the
//! boundary has to be *enforced* rather than described. This module does that
//! in three steps.
//!
//! 1. **A descriptor states which side it is on.** [`CapabilityDescriptor`]
//!    carries a [`Determinism`], and there is no default: a capability cannot be
//!    declared without saying whether a second call with the same arguments
//!    returns the same result. A declaration is the only place the claim is
//!    made, so there is exactly one place to review it.
//! 2. **A deterministic call is proved by running it twice.** On its first
//!    invocation with a given argument, [`CapabilityRegistry::invoke`] runs the
//!    capability twice and compares the canonical encodings of the two results.
//!    Agreement is what makes the claim true; disagreement is
//!    [`InvokeError::NotDeterministic`], the capability is poisoned, and the
//!    session hears about it. The claim is not taken on trust from the
//!    descriptor, and the test that proves the property calls `invoke` twice
//!    rather than reading this file.
//! 3. **A memo makes the second call the first call's answer.** Once the two
//!    runs agree, the canonical result is stored under the canonical arguments,
//!    so a later identical call returns the stored bytes without touching the
//!    implementation at all. That is the mechanism the property is about: the
//!    same inputs produce the same bytes because the second call *is* the first
//!    one.
//!
//! A non-deterministic capability is invoked once and never memoized, which is
//! the honest handling: caching a model call or a clock read would turn
//! "non-deterministic" into "wrong in a way that looks stable".
//!
//! # A declaration is a claim about the arguments, and about nothing else
//!
//! The memo is why that sentence has teeth. A deterministic declaration says
//! *for one set of arguments there is one answer, forever*; the memo stores the
//! first answer and returns it for every later call, so a capability that
//! answered differently the second time would never be asked. A capability that
//! reads mutable world state - a file, a clock, a network, a process table - must
//! therefore not make the claim. It is not that such a capability is
//! ill-behaved; it is that the memo converts its first reading into the
//! permanent one, and the second reading never happens. Declare
//! [`Determinism::Nondeterministic`] and pay for the call.
//!
//! The one mutable state a deterministic capability *may* read is the host's own
//! schema table, because it is not the world: it is the thing being published,
//! and it changes only through [`CapabilityRegistry::declare`]. That is why the
//! memo carries the declaration generation it was filled under
//! (`Entry::memo_generation`): declaring a capability changes the table, and an
//! answer computed about the old table is not an answer about the new one. A
//! catalog memoized without that generation would answer "two capabilities"
//! forever while the third one sat in the table, unreachable through the surface
//! that is supposed to name it.
//!
//! # How a cell reaches this module
//!
//! Through [`CallHost`], and through nothing else. The supervisor writes a `call`
//! frame and asks its host; `automata_bridge::Bridge` is that host, it owns the only
//! [`CapabilityRegistry`] in the tree, and it calls [`CapabilityRegistry::invoke`]
//! in exactly one place. A cell that could reach a native function another way
//! would be a cell whose call skipped step 2 above, which is why the route is
//! asserted by a test on each side of the process boundary rather than described
//! here and trusted.
//!
//! [`CallContext`] is what a handler is told: which cell asked, how long the cell
//! has left, and whether the cell has been cancelled. A handler that is slow is
//! expected to ask the last two; a handler that is not is not told afterwards
//! that it was stopped, because a Rust function is not preempted.
//!
//! # Canonical arguments
//!
//! The memo key is `serde_json::to_vec` of the argument value. `serde_json`'s
//! object map is ordered, so two objects with the same members encode to the
//! same bytes regardless of the order they were built in, and the encoder emits
//! no whitespace. Two spellings of a *number* (`1` and `1.0`) are different
//! keys, deliberately: they are different arguments to a typed function, and a
//! boundary that silently equated them would be guessing.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use serde_json::Value;

use crate::deadline::Deadline;
use crate::protocol::{CallEvent, CallId, CapabilityErrorObject, CellId};

/// Which side of the determinism boundary a capability is on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Determinism {
    /// A second call with the same arguments returns the same result.
    ///
    /// Enforced: the first call is run twice and the two results are compared.
    Deterministic,
    /// A second call may return a different result.
    ///
    /// A model call, a clock read, a network fetch, a git commit: the work
    /// itself is not a function. Never memoized.
    Nondeterministic,
}

impl Determinism {
    /// The word the descriptor table and the docs use.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Deterministic => "deterministic",
            Self::Nondeterministic => "nondeterministic",
        }
    }
}

/// Whether a capability may outlive the cell that called it.
///
/// A deferral class is a property of the capability, not of one backend. A call
/// that waits on a process, a server or a socket may be deferred; a pure
/// in-memory transform may not, because there is nothing to wait for and a job
/// would be a handle to a value the cell could have had. A capability that only
/// makes sense asynchronously may refuse a synchronous call outright.
///
/// The class is enforced at declaration, not trusted at call time:
/// [`CapabilityRegistry::declare`] refuses a deterministic capability that
/// claims it can defer, because a deterministic capability is the one that
/// answers in milliseconds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Deferral {
    /// The call always runs in the cell and returns its value.
    Never,
    /// The call may run in the cell or as a job, and the caller chooses.
    Optional,
    /// The call is only a job: a synchronous call is refused.
    Always,
}

impl Deferral {
    /// The word the descriptor table and the generated docstrings use.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Never => "never",
            Self::Optional => "optional",
            Self::Always => "always",
        }
    }

    /// Whether a caller may ask for this capability as a job.
    #[must_use]
    pub const fn allows_background(self) -> bool {
        !matches!(self, Self::Never)
    }

    /// Whether a synchronous call is permitted.
    #[must_use]
    pub const fn allows_foreground(self) -> bool {
        !matches!(self, Self::Always)
    }
}

/// What a capability is, for the descriptor table and for `help(ai.fs)`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CapabilityDescriptor {
    /// The Python name the cell calls, `namespace.member`.
    pub name: String,
    /// Which side of the determinism boundary it is on.
    pub determinism: Determinism,
    /// Whether a call may be deferred, and whether it must be.
    pub deferral: Deferral,
    /// Whether a running job can be cancelled without killing the kernel.
    pub cancellable: bool,
    /// One sentence, for `help()`.
    pub summary: String,
}

impl CapabilityDescriptor {
    /// Build a descriptor, checking the name's shape.
    ///
    /// The deferral class and the cancellation flag start at their restrictive
    /// values - `never`, not cancellable - so a declaration that says nothing
    /// is a declaration that promises nothing. A capability that can defer says
    /// so with [`CapabilityDescriptor::deferring`], and one whose job can be
    /// cancelled says so with [`CapabilityDescriptor::cancellable`].
    ///
    /// # Errors
    ///
    /// Returns [`DescriptorError::Name`] when `name` is not a lowercase
    /// `namespace.member`: exactly one dot, each half non-empty and drawn from
    /// ASCII letters, digits and `_`.
    pub fn new(
        name: impl Into<String>,
        determinism: Determinism,
        summary: impl Into<String>,
    ) -> Result<Self, DescriptorError> {
        let name = name.into();
        validate_name(&name)?;
        Ok(Self {
            name,
            determinism,
            deferral: Deferral::Never,
            cancellable: false,
            summary: summary.into(),
        })
    }

    /// Declare the deferral class.
    #[must_use]
    pub const fn deferring(mut self, deferral: Deferral) -> Self {
        self.deferral = deferral;
        self
    }

    /// Declare whether a running job can be cancelled.
    #[must_use]
    pub const fn cancellable(mut self, cancellable: bool) -> Self {
        self.cancellable = cancellable;
        self
    }
}

/// A capability's name is `namespace.member`, lowercase, dotted once.
fn validate_name(name: &str) -> Result<(), DescriptorError> {
    let mut parts = name.split('.');
    let (Some(namespace), Some(member), None) = (parts.next(), parts.next(), parts.next()) else {
        return Err(DescriptorError::Name {
            name: name.to_owned(),
            reason: "must be `namespace.member`".to_owned(),
        });
    };
    for part in [namespace, member] {
        if part.is_empty()
            || !part
                .chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
        {
            return Err(DescriptorError::Name {
                name: name.to_owned(),
                reason: "each half must be lowercase ASCII letters, digits or `_`".to_owned(),
            });
        }
    }
    Ok(())
}

/// Why a descriptor was refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DescriptorError {
    /// The name is not `namespace.member`.
    Name {
        /// The name offered.
        name: String,
        /// Why it was refused.
        reason: String,
    },
    /// Two capabilities with one name.
    Duplicate {
        /// The name.
        name: String,
    },
    /// A deferral class that cannot be true for this capability.
    Deferral {
        /// The name.
        name: String,
        /// Why it was refused.
        reason: String,
    },
}

impl std::fmt::Display for DescriptorError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Name { name, reason } => write!(f, "`{name}` is not a capability name: {reason}"),
            Self::Duplicate { name } => write!(f, "`{name}` is declared twice"),
            Self::Deferral { name, reason } => {
                write!(f, "`{name}` cannot declare deferral: {reason}")
            }
        }
    }
}

impl std::error::Error for DescriptorError {}

/// Why an invocation was refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InvokeError {
    /// No capability by that name.
    Unknown {
        /// The name.
        name: String,
    },
    /// The capability declared itself deterministic and did not behave that
    /// way: two runs with one set of arguments disagreed.
    NotDeterministic {
        /// The name.
        name: String,
        /// The canonical bytes of the first run, clipped for the message.
        first: String,
        /// The canonical bytes of the second run, clipped for the message.
        second: String,
    },
    /// The capability was already poisoned by a determinism violation.
    Poisoned {
        /// The name.
        name: String,
    },
    /// The capability itself failed.
    Failed {
        /// The name.
        name: String,
        /// One sentence from the implementation.
        message: String,
    },
    /// An argument or a result could not be encoded canonically.
    Encoding {
        /// The name.
        name: String,
        /// What the encoder said.
        detail: String,
    },
    /// The call asked for a job and the capability cannot be one, or asked for
    /// the value of one in the cell and the capability is only a job.
    NotDeferrable {
        /// The name.
        name: String,
        /// The deferral class the capability declared.
        deferral: Deferral,
    },
}

impl std::fmt::Display for InvokeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Unknown { name } => write!(f, "no capability named `{name}`"),
            Self::NotDeterministic {
                name,
                first,
                second,
            } => write!(
                f,
                "`{name}` declared itself deterministic and returned `{first}` then `{second}` \
                 for the same arguments"
            ),
            Self::Poisoned { name } => write!(
                f,
                "`{name}` is refused: it broke its determinism declaration"
            ),
            Self::Failed { name, message } => write!(f, "`{name}` failed: {message}"),
            Self::Encoding { name, detail } => {
                write!(
                    f,
                    "`{name}` could not encode an argument or a result: {detail}"
                )
            }
            Self::NotDeferrable { name, deferral } => write!(
                f,
                "`{name}` declared `{}` deferral, so this call cannot be answered that way",
                deferral.as_str()
            ),
        }
    }
}

impl std::error::Error for InvokeError {}

/// Whether the cell that is serving a call has been cancelled.
///
/// One flag for one kernel, shared by the [`CallContext`] a handler reads and
/// the supervisor's cancel handle. It is a flag rather than a signal because a
/// Rust handler is not preempted: the honest thing to offer a capability is a
/// question it can ask, not a promise that it will be stopped.
#[derive(Debug, Default)]
pub struct CallCancels {
    cancelled: AtomicBool,
}

impl CallCancels {
    /// A flag nobody has raised.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Raise the flag: the cell was interrupted.
    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::SeqCst);
    }

    /// Lower the flag: a new cell has started.
    ///
    /// The flag is about the cell in flight, not about the kernel. A cancel that
    /// stopped one cell must not make every later call in the same kernel believe
    /// it was cancelled, so the supervisor clears it when a cell begins.
    pub fn clear(&self) {
        self.cancelled.store(false, Ordering::SeqCst);
    }

    /// Whether the cell was interrupted.
    #[must_use]
    pub fn cancelled(&self) -> bool {
        self.cancelled.load(Ordering::SeqCst)
    }
}

/// What a handler is told about the call it is serving.
///
/// Three facts, and all three are the ones a handler cannot find out for
/// itself: which cell asked, how long the call has before the cell's deadline
/// expires, and whether the cell has already been cancelled. A handler that
/// takes a while is expected to ask; one that does not is not lied to about
/// having been stopped.
#[derive(Debug, Clone)]
pub struct CallContext {
    cell: CellId,
    deadline: Deadline,
    cancels: Arc<CallCancels>,
    /// The job this call is, for a call the bridge deferred.
    ///
    /// A synchronous call has no job. A deferred one does, and its handler is
    /// the one thing that knows what it started: the backend is attached here,
    /// not guessed by the registry.
    job: Option<Arc<Job>>,
    /// The run's remaining wall-clock budget, when the caller has one.
    ///
    /// A background job outlives the cell, so it cannot borrow the cell's
    /// deadline. The host that starts it passes the run's remaining wall clock
    /// instead, and a handler that waits on a process uses the earlier of the
    /// two. The field is deliberately a [`Deadline`], not a duration: the host
    /// computed it from its clock seam once, and every later comparison agrees.
    budget: Option<Deadline>,
}

impl CallContext {
    /// The context for one call in one cell.
    #[must_use]
    pub const fn new(cell: CellId, deadline: Deadline, cancels: Arc<CallCancels>) -> Self {
        Self {
            cell,
            deadline,
            cancels,
            job: None,
            budget: None,
        }
    }

    /// The same context, carrying the job the call was deferred as.
    #[must_use]
    pub fn with_job(mut self, job: Arc<Job>) -> Self {
        self.job = Some(job);
        self
    }

    /// The same context, bounded by the run's remaining wall clock.
    ///
    /// A synchronous call keeps the cell's deadline and ignores this; a host
    /// passes it for a background call, whose cell may be long gone.
    #[must_use]
    pub const fn with_budget(mut self, budget: Option<Deadline>) -> Self {
        self.budget = budget;
        self
    }

    /// The run's remaining wall-clock budget, when the host supplied one.
    #[must_use]
    pub const fn budget(&self) -> Option<Deadline> {
        self.budget
    }

    /// The job this call is, when the bridge deferred it.
    ///
    /// The handler registers its backend through this. A capability that starts
    /// nothing - a pure read - has nothing to register and can ignore it.
    #[must_use]
    pub const fn job(&self) -> Option<&Arc<Job>> {
        self.job.as_ref()
    }

    /// The cell that asked.
    #[must_use]
    pub const fn cell(&self) -> &CellId {
        &self.cell
    }

    /// The cell's deadline, so a handler can bound its own work.
    #[must_use]
    pub const fn deadline(&self) -> Deadline {
        self.deadline
    }

    /// Whether the cell's deadline has passed.
    #[must_use]
    pub fn expired(&self) -> bool {
        self.deadline.expired()
    }

    /// Whether the cell was interrupted while this call was in flight.
    #[must_use]
    pub fn cancelled(&self) -> bool {
        self.cancels.cancelled()
    }
}

/// What the supervisor asks when a cell calls a capability.
///
/// The trait is here rather than in the supervisor because it is about
/// invocation, and its one implementation is `automata_bridge::Bridge`: the kernel
/// knows how to write a `call` frame and read a `return` one, and it knows
/// nothing about what a capability is. That is what keeps the determinism check
/// out of the kernel's hands - the bridge is the only thing that owns a
/// [`CapabilityRegistry`] and the only thing that answers this.
pub trait CallHost {
    /// Run one call, or refuse it with the envelope `docs/errors.md` defines.
    ///
    /// A capability whose deferral class allows a job, called with
    /// [`CallEvent::background`], returns `{"job": "<call id>"}` immediately:
    /// the job is registered under the call id and the cell may end. The value
    /// is not delivered here; [`CallHost::wait`] asks for it.
    ///
    /// # Errors
    ///
    /// Returns `Err` with a [`CapabilityErrorObject`] when the capability
    /// refuses the call: the envelope carries the stable code a cell branches
    /// on, one sentence, structured details, whether a retry may succeed, and
    /// the call it answers.
    fn call(
        &mut self,
        call: &CallEvent,
        context: &CallContext,
    ) -> Result<Value, CapabilityErrorObject>;

    /// Wait for one registered job and return its value or its refusal.
    ///
    /// A host that keeps no jobs refuses every wait with `tool.unknown`; that
    /// is the honest answer for a kernel started without a bridge. The wait is
    /// bounded by `deadline`, and a wait that runs out returns `kernel.timeout`
    /// without taking the job away: a later cell may wait again.
    ///
    /// A wait that is itself interrupted does not cancel the job: the late
    /// answer is dropped, and the job is still there for a later cell. Stopping
    /// a job from the wait that gave up is `R2.26d`'s cancel hook, not this
    /// method's.
    ///
    /// # Errors
    ///
    /// Returns `Err` with a [`CapabilityErrorObject`] when the job is unknown,
    /// the deadline passes, or the job itself refused.
    fn wait(&mut self, call: &CallId, _deadline: Deadline) -> Result<Value, CapabilityErrorObject> {
        Err(CapabilityErrorObject {
            code: "tool.unknown".to_owned(),
            message: format!("`{call}` is not a job this host registered"),
            details: serde_json::json!({"job": call.as_str()}),
            retryable: false,
            correlation_id: call.to_string(),
        })
    }

    /// Stop every job this host still has, bounded by `deadline`.
    ///
    /// The session end calls this before the runtime is drained, so a worker
    /// that started a process group, a server request or a skill worker is
    /// stopped and joined while the kernel is still alive to report it. The
    /// default keeps no jobs and has nothing to stop; a host that keeps them
    /// overrides it with a bounded teardown.
    fn shutdown_jobs(&mut self, _deadline: Deadline) -> JobShutdown {
        JobShutdown::default()
    }
}

/// How one deferred call ended.
///
/// `Eq` is not derived: a [`serde_json::Value`] can hold an `f64`, which is not
/// `Eq`. The comparison a caller needs is `PartialEq`, and the two outcomes are
/// compared in tests only.
#[allow(clippy::derive_partial_eq_without_eq)]
#[derive(Debug, Clone, PartialEq)]
pub enum JobOutcome {
    /// The capability returned a value.
    Returned(Value),
    /// The capability refused, with the envelope it produced.
    Refused(CapabilityErrorObject),
}

impl JobOutcome {
    /// Turn the outcome back into the `Result` a caller handles.
    ///
    /// # Errors
    ///
    /// Returns the stored [`CapabilityErrorObject`] when the job refused.
    pub fn into_result(self) -> Result<Value, CapabilityErrorObject> {
        match self {
            Self::Returned(value) => Ok(value),
            Self::Refused(error) => Err(error),
        }
    }
}

/// Why a wait did not return a job's outcome.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum JobWaitError {
    /// No job is registered under that call id.
    Unknown {
        /// The call id that was asked for.
        call: CallId,
    },
    /// The deadline passed before the job ended.
    Timeout {
        /// The call id that was still running.
        call: CallId,
    },
}

impl std::fmt::Display for JobWaitError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Unknown { call } => write!(f, "`{call}` is not a job this host registered"),
            Self::Timeout { call } => write!(f, "`{call}` did not finish within the deadline"),
        }
    }
}

impl std::error::Error for JobWaitError {}

/// One job's terminal state, as the host's completion sink sees it.
///
/// The registry reports this exactly once per job: the first [`Job::finish`]
/// wins, and a kill racing an exit or a reaped process reporting twice is one
/// report. The report carries the call id and the capability because that pair
/// is what the log and the wake turn name, and `elapsed` because a job's
/// wall-clock is the fact an operator asks for first.
#[derive(Clone, Debug)]
pub struct JobFinished {
    /// The call id the job answers.
    pub call: CallId,
    /// The capability the job ran.
    pub capability: String,
    /// The value or the refusal the job settled at.
    pub outcome: JobOutcome,
    /// From registration to the terminal state.
    pub elapsed: Duration,
}

/// One progress line a running job reported.
///
/// `R2.26d` separates progress from delivery: a line updates the TUI and never
/// starts a turn, and only a `wake_on` milestone turns one into a wake. The
/// registry does not interpret the line; the observer's owner owns the policy.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct JobProgress {
    /// The call id the job answers.
    pub call: CallId,
    /// The capability the job runs.
    pub capability: String,
    /// One line of output, bounded by the capability that reported it.
    pub line: String,
    /// From registration to this line.
    pub elapsed: Duration,
}

/// The host a job reports its terminal state and its progress to.
///
/// The registry owns the job's worker thread and the once-only rule; the
/// observer owns what a report *means*. The daemon uses it to publish one
/// `job.finished` and to hold the result for the turn that delivers it. A
/// report that arrives after the observer's owner has closed its window is the
/// owner's to drop: the registry does not retry and does not buffer.
pub trait JobObserver: Send + Sync + std::fmt::Debug {
    /// One job reached its terminal state, once.
    fn finished(&self, job: JobFinished);

    /// One line of a running job's output.
    ///
    /// The default drops it: a host that only cares about terminal states does
    /// not have to implement progress, and a job that reports to such a host
    /// costs it nothing. Progress is never terminal and never has a once-only
    /// rule; a host that publishes it must tolerate a line racing the terminal
    /// report and drop the late one.
    fn progress(&self, _progress: JobProgress) {}
}

/// The backend a job waits on.
///
/// The handle is deliberately opaque to the registry: a job's capability owns
/// the process group, the server request or the skill worker, and the only
/// thing the registry needs is a way to stop it. The handler that starts the
/// work registers the handle through [`CallContext::job`], so the kernel never
/// guesses a pid or a request id.
///
/// `cancel` must be idempotent, and safe before the work has started: a cancel
/// that races the handler's first spawn is remembered by the backend, and the
/// backend stops the work as soon as it exists.
///
/// The bounded join is [`Job::join`]'s, not this trait's: the worker thread
/// belongs to the registry, while the backend owns only the process group or
/// request the handler started. A session end calls both, within one deadline.
pub trait JobBackend: Send + Sync + std::fmt::Debug {
    /// Stop the work and everything it started.
    fn cancel(&self);

    /// One word for the teardown log.
    fn describe(&self) -> String;
}

/// Why a job was cancelled.
///
/// The three reach points are the model calling the job's kill, the daemon
/// ending the session, and the run's wall-clock budget expiring. The typed
/// terminal event names the reason, so a later turn can tell a kill the model
/// asked for from one the harness had to make.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CancelReason {
    /// The model or the operator asked for this job to stop.
    Requested,
    /// The session ended while the job was still running.
    SessionEnd,
    /// The job passed the run's wall-clock budget.
    Budget,
}

impl CancelReason {
    /// The word the `tool.cancelled` details carry.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Requested => "requested",
            Self::SessionEnd => "session_end",
            Self::Budget => "budget",
        }
    }

    /// The one sentence the typed refusal carries.
    const fn message(self) -> &'static str {
        match self {
            Self::Requested => "the job was cancelled; its work was stopped",
            Self::SessionEnd => {
                "the job was cancelled because its session ended; its work was stopped"
            }
            Self::Budget => "the job passed the run's wall-clock budget and was stopped",
        }
    }
}

/// The typed cancellation one job settles at.
///
/// A kill is a terminal state, not a missing result: the code is the catalog's
/// `tool.cancelled`, which is what `on_cancel` classifies. Building it here
/// means every backend reports the same shape, whether the kill reached a
/// process group, a server request or a worker that cannot refuse.
fn cancelled_outcome(call: &CallId, reason: CancelReason) -> JobOutcome {
    JobOutcome::Refused(CapabilityErrorObject {
        code: automata_errors::ErrorCode::ToolCancelled
            .as_str()
            .to_owned(),
        message: reason.message().to_owned(),
        details: serde_json::json!({"job": call.as_str(), "reason": reason.as_str()}),
        retryable: false,
        correlation_id: call.to_string(),
    })
}

#[derive(Debug, Default)]
struct JobState {
    outcome: Option<JobOutcome>,
    /// Set once the observer has been handed the terminal report.
    ///
    /// The outcome is recorded before the observer is called, so a waiter that
    /// only looked for `outcome` could take it while the report was still in
    /// flight. A cell that waited would then end its turn and close the window
    /// the report is delivered through, and a job that finished before the
    /// boundary would be dropped. The wait therefore also requires this flag.
    observed: bool,
    /// Set by [`Job::cancel`]. A backend attached after the cancel is stopped
    /// immediately, so the handler cannot win the race by starting late.
    cancelled: bool,
}

/// One deferred capability call, addressed by the call id that asked for it.
#[derive(Debug)]
pub struct Job {
    call: CallId,
    capability: String,
    state: Mutex<JobState>,
    finished: Condvar,
    /// The backend the handler registered, if it registered one.
    backend: Mutex<Option<Arc<dyn JobBackend>>>,
    /// The worker thread, so a session end can join it within a deadline.
    worker: Mutex<Option<JoinHandle<()>>>,
    /// Set once the worker has recorded its outcome and is about to return.
    done: Mutex<bool>,
    joined: Condvar,
    /// The host sink that hears the terminal state, once.
    observer: Option<Arc<dyn JobObserver>>,
    /// When the job was registered, for the report's elapsed time.
    started: Instant,
}

impl Job {
    fn new(call: CallId, capability: String, observer: Option<Arc<dyn JobObserver>>) -> Self {
        Self {
            call,
            capability,
            state: Mutex::new(JobState::default()),
            finished: Condvar::new(),
            backend: Mutex::new(None),
            worker: Mutex::new(None),
            done: Mutex::new(false),
            joined: Condvar::new(),
            observer,
            started: Instant::now(),
        }
    }

    /// The call id this job answers.
    #[must_use]
    pub const fn call(&self) -> &CallId {
        &self.call
    }

    /// The capability the job runs.
    #[must_use]
    pub fn capability(&self) -> &str {
        &self.capability
    }

    /// Record the backend that owns the work.
    ///
    /// The backend is read by [`Job::cancel`] and by [`Job::backend`]; a job
    /// whose handler never registered one can still be joined, but it cannot be
    /// stopped earlier than its own deadline.
    pub fn attach_backend(&self, backend: Arc<dyn JobBackend>) {
        let cancelled = {
            let state = self
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            state.cancelled
        };
        *self
            .backend
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(backend);
        if cancelled && let Some(control) = self.backend() {
            control.cancel();
        }
    }

    /// The backend the handler registered, if any.
    #[must_use]
    pub fn backend(&self) -> Option<Arc<dyn JobBackend>> {
        self.backend
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    /// Whether the job has a terminal outcome.
    #[must_use]
    pub fn is_finished(&self) -> bool {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .outcome
            .is_some()
    }

    /// Whether [`Job::cancel`] has been called.
    #[must_use]
    pub fn is_cancelled(&self) -> bool {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .cancelled
    }

    /// Stop the work, through the backend the handler registered.
    ///
    /// Idempotent: the flag is kept, and a backend attached later is stopped on
    /// arrival. A job with no backend yet is stopped as soon as one arrives.
    ///
    /// The kill also records the typed terminal outcome, because a kill is a
    /// terminal state and a backend is not required to produce a `tool.cancelled`
    /// refusal of its own. The first terminal state wins: a kill that races an
    /// exit produces exactly one report, and whichever reached [`Job::finish`]
    /// first is the one the log and the wake carry. The worker still runs to its
    /// own end and is joined by the registry; its late outcome is ignored.
    pub fn cancel(&self) {
        self.cancel_because(CancelReason::Requested);
    }

    /// [`Job::cancel`], with the reason the terminal event names.
    pub fn cancel_because(&self, reason: CancelReason) {
        let control = {
            let mut state = self
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            state.cancelled = true;
            drop(state);
            self.backend()
        };
        // The terminal state is recorded before the backend is asked to stop:
        // if the process is about to exit on its own, the kill that was called
        // first must still be the typed cancellation, not a value that happened
        // to win the scheduler. A job already terminal keeps its first report.
        self.finish(cancelled_outcome(&self.call, reason));
        if let Some(control) = control {
            control.cancel();
        }
    }

    /// Report one line of this job's output.
    ///
    /// A line after the terminal state is dropped: the report it would belong to
    /// has already been delivered, and the observer's window may be closed. The
    /// observer is called without the state lock so a slow TUI cannot block a
    /// [`Job::finish`] racing it.
    pub fn progress(&self, line: impl Into<String>) {
        let line = line.into();
        {
            let state = self
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if state.outcome.is_some() {
                return;
            }
        }
        if let Some(observer) = &self.observer {
            observer.progress(JobProgress {
                call: self.call.clone(),
                capability: self.capability.clone(),
                line,
                elapsed: self.started.elapsed(),
            });
        }
    }

    /// Record the terminal outcome. The first one wins; a second report is
    /// ignored, so a kill racing an exit cannot produce two results.
    ///
    /// The observer is told once, on the worker thread, **before** the waiters
    /// are woken. A waiting cell returns from [`Job::wait`] and may end its
    /// turn, which closes the completion window the report is delivered
    /// through; publishing first is what keeps a job that finished before the
    /// boundary from being reported after it. A panic in the observer is the
    /// host's bug and must not cost the job its `ended` mark, so it is caught
    /// here: the worker still joins, and the terminal state is still the one
    /// the first report recorded.
    ///
    /// Returns whether this report was the terminal one.
    pub fn finish(&self, outcome: JobOutcome) -> bool {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if state.outcome.is_some() {
            return false;
        }
        state.outcome = Some(outcome.clone());
        drop(state);
        if let Some(observer) = &self.observer {
            let report = JobFinished {
                call: self.call.clone(),
                capability: self.capability.clone(),
                outcome,
                elapsed: self.started.elapsed(),
            };
            let observed = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                observer.finished(report);
            }));
            if observed.is_err() {
                eprintln!(
                    "automata-kernel: a job observer panicked for `{}`; the job is still terminal",
                    self.call
                );
            }
        }
        // The report is out, so a waiter may take the outcome. A spurious wake
        // before this flag is set finds the outcome withheld and waits again.
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        state.observed = true;
        drop(state);
        self.finished.notify_all();
        true
    }

    /// Wait for the terminal outcome, bounded by `deadline`.
    ///
    /// The wait is a condition wait, not a poll: the worker notifies it once,
    /// and a deadline that passes returns [`JobWaitError::Timeout`] with the
    /// outcome still in place for a later wait. The outcome is not deliverable
    /// until [`Job::finish`] has handed it to the observer: a cell that
    /// returned earlier could close the completion window before the report
    /// reached it.
    ///
    /// # Errors
    ///
    /// Returns [`JobWaitError::Timeout`] when the deadline passes first.
    pub fn wait(&self, deadline: Deadline) -> Result<JobOutcome, JobWaitError> {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        loop {
            if state.observed
                && let Some(outcome) = state.outcome.take()
            {
                return Ok(outcome);
            }
            if deadline.is_unbounded() {
                state = self
                    .finished
                    .wait(state)
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                continue;
            }
            let remaining = deadline.remaining();
            if remaining.is_zero() {
                return Err(JobWaitError::Timeout {
                    call: self.call.clone(),
                });
            }
            let (next, timed_out) = self
                .finished
                .wait_timeout(state, remaining)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            state = next;
            if timed_out.timed_out() && state.outcome.is_none() {
                return Err(JobWaitError::Timeout {
                    call: self.call.clone(),
                });
            }
        }
    }

    /// Join the worker thread, bounded by `deadline`; answers whether it ended.
    ///
    /// The worker marks `done` immediately after recording its outcome, so a
    /// join that observes `done` is waiting for a thread that has no work left.
    /// A deadline that passes leaves the thread detached and reports `false`:
    /// the registry counts it as abandoned rather than pretending it stopped.
    #[must_use]
    pub fn join(&self, deadline: Deadline) -> bool {
        let mut done = self
            .done
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        while !*done {
            if deadline.is_unbounded() {
                done = self
                    .joined
                    .wait(done)
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                continue;
            }
            let remaining = deadline.remaining();
            if remaining.is_zero() {
                break;
            }
            let (next, timed_out) = self
                .joined
                .wait_timeout(done, remaining)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            done = next;
            if timed_out.timed_out() && !*done {
                break;
            }
        }
        let ended = *done;
        drop(done);
        if ended
            && let Some(handle) = self
                .worker
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .take()
        {
            let _ = handle.join();
        }
        ended
    }

    /// Mark the worker as ended and wake a bounded join.
    fn ended(&self) {
        *self
            .done
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = true;
        self.joined.notify_all();
    }
}

/// What a bounded job teardown did.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct JobShutdown {
    /// Jobs that were still registered when the teardown began.
    pub running: usize,
    /// Jobs whose backend was asked to stop.
    pub cancelled: usize,
    /// Jobs whose worker thread was joined within the deadline.
    pub joined: usize,
    /// Jobs whose worker thread outlived the deadline and was detached.
    pub abandoned: usize,
}

/// The jobs one capability registry owns, keyed by the call id that asked.
#[derive(Debug, Default)]
pub struct JobRegistry {
    jobs: Mutex<BTreeMap<CallId, Arc<Job>>>,
}

impl JobRegistry {
    /// An empty registry.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Spawn one job and register it under its call id.
    ///
    /// The job is registered before the caller can see the id, so the wait
    /// that follows a `{job}` return always finds it. A thread that finishes
    /// before the registration records its outcome in the job anyway; the
    /// registry is a lookup, not a completion log.
    ///
    /// `run` receives the job, so the handler can register the backend that
    /// owns its process group or request before it starts the work. That is the
    /// whole reason the job is passed in: the registry does not know what a
    /// handler starts, and guessing a pid or a request id is how a teardown
    /// kills the wrong thing.
    ///
    /// # Errors
    ///
    /// Returns the thread spawn failure as a sentence, so the caller can turn
    /// it into a typed refusal rather than losing the job.
    pub fn spawn<F>(
        &self,
        call: CallId,
        capability: String,
        observer: Option<Arc<dyn JobObserver>>,
        run: F,
    ) -> Result<Arc<Job>, String>
    where
        F: FnOnce(Arc<Job>) -> JobOutcome + Send + 'static,
    {
        let job = Arc::new(Job::new(call.clone(), capability, observer));
        let worker = Arc::clone(&job);
        let end = Arc::clone(&job);
        let handle = std::thread::Builder::new()
            .name(format!("automata-job-{call}"))
            .spawn(move || {
                let outcome = run(worker);
                end.finish(outcome);
                end.ended();
            })
            .map_err(|error| format!("the job thread could not start: {error}"))?;
        *job.worker
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(handle);
        self.jobs
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(call, Arc::clone(&job));
        Ok(job)
    }

    /// One job, if it is registered.
    #[must_use]
    pub fn get(&self, call: &CallId) -> Option<Arc<Job>> {
        self.jobs
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(call)
            .cloned()
    }

    /// Wait for one job, removing it once its outcome is taken.
    ///
    /// A timeout leaves the job registered: a later cell may wait again. A
    /// second wait after a terminal outcome is `Unknown`, which is the honest
    /// answer for a handle that has already been consumed.
    ///
    /// # Errors
    ///
    /// Returns [`JobWaitError::Unknown`] when no job has the call id, and the
    /// job's own [`JobWaitError::Timeout`] when the deadline passes.
    pub fn wait(&self, call: &CallId, deadline: Deadline) -> Result<JobOutcome, JobWaitError> {
        let job = self
            .get(call)
            .ok_or_else(|| JobWaitError::Unknown { call: call.clone() })?;
        let outcome = job.wait(deadline)?;
        self.jobs
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(call);
        Ok(outcome)
    }

    /// How many jobs are still registered, for a test and for a log line.
    #[must_use]
    pub fn len(&self) -> usize {
        self.jobs
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .len()
    }

    /// Whether no job is registered.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Stop every job and join its worker, bounded by `deadline`.
    ///
    /// The registry is emptied before anything is stopped, so a wait that races
    /// the session end answers `Unknown` rather than blocking on a worker that
    /// is being torn down. Each job's backend is asked to kill what it owns
    /// (a process group, a server request), then the worker is joined within
    /// the one deadline. A worker that outlives it is detached and counted as
    /// abandoned: the report says what actually happened instead of claiming a
    /// clean stop.
    #[must_use]
    pub fn shutdown(&self, deadline: Deadline) -> JobShutdown {
        let jobs: Vec<Arc<Job>> = {
            let mut jobs = self
                .jobs
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            std::mem::take(&mut *jobs).into_values().collect()
        };
        let mut report = JobShutdown {
            running: jobs.len(),
            ..JobShutdown::default()
        };
        for job in jobs {
            if !job.is_finished() {
                job.cancel_because(CancelReason::SessionEnd);
                report.cancelled += 1;
            }
            if job.join(deadline) {
                report.joined += 1;
            } else {
                report.abandoned += 1;
            }
        }
        report
    }

    /// Stop one registered job by call id.
    ///
    /// Answers whether a job was there to stop. A job that is already terminal
    /// is still registered until a wait takes it; cancelling it answers `true`
    /// and records nothing, because the first terminal state wins. This is the
    /// kernel-side reach point both kill paths use: the cell and the operator
    /// name the same call id and reach the same [`Job::cancel`].
    pub fn cancel(&self, call: &CallId) -> bool {
        let job = self
            .jobs
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(call)
            .cloned();
        job.is_some_and(|job| {
            job.cancel();
            true
        })
    }
}

/// The declared capabilities, the memo that enforces their declarations, and
/// the jobs a deferred call registered.
#[derive(Debug, Default)]
pub struct CapabilityRegistry {
    entries: BTreeMap<String, Entry>,
    /// How many declarations this registry has made.
    ///
    /// The table is the only mutable state a deterministic capability may read,
    /// and this counter is how a memo knows the table moved. It is bumped by
    /// [`CapabilityRegistry::declare`] and stored beside each memo.
    generation: u64,
    /// The deferred calls this registry has started.
    ///
    /// A job is addressed by the call id that asked for it, which is the same
    /// id the `return` frame carries. One registry, one id, whatever the
    /// backend.
    jobs: JobRegistry,
    /// The host sink every job reports its terminal state to.
    observer: Option<Arc<dyn JobObserver>>,
}

#[derive(Debug)]
struct Entry {
    descriptor: CapabilityDescriptor,
    memo: BTreeMap<Vec<u8>, Value>,
    /// The generation the memo was filled under.
    ///
    /// A memoized value is an answer about the table as it stood when the value
    /// was computed. A later declaration makes that table a different one, so
    /// the memo is dropped rather than trusted: without this, the catalog would
    /// answer the first listing forever and a capability declared afterwards
    /// would be invisible through the surface that names capabilities.
    memo_generation: u64,
    poisoned: Option<InvokeError>,
}

impl CapabilityRegistry {
    /// An empty registry.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Declare one capability.
    ///
    /// A deferral class is a claim about what a call can do, and it is checked
    /// here rather than trusted by the caller. A deterministic capability says
    /// that one set of arguments has one answer forever; it is the shape of a
    /// capability that answers in milliseconds, and a job around it would be a
    /// handle to a value the cell could have had. So `optional` and `always`
    /// require a nondeterministic declaration.
    ///
    /// # Errors
    ///
    /// Returns [`DescriptorError::Duplicate`] when a capability with the same
    /// name is already declared, and [`DescriptorError::Deferral`] when the
    /// capability declares a deferral class a deterministic capability cannot
    /// keep.
    pub fn declare(&mut self, descriptor: CapabilityDescriptor) -> Result<(), DescriptorError> {
        if self.entries.contains_key(&descriptor.name) {
            return Err(DescriptorError::Duplicate {
                name: descriptor.name,
            });
        }
        if descriptor.deferral.allows_background()
            && descriptor.determinism == Determinism::Deterministic
        {
            return Err(DescriptorError::Deferral {
                name: descriptor.name,
                reason: "a deterministic capability answers in the cell; a job would be a \
                         handle to a value it could have returned directly"
                    .to_owned(),
            });
        }
        self.generation = self.generation.saturating_add(1);
        self.entries.insert(
            descriptor.name.clone(),
            Entry {
                descriptor,
                memo: BTreeMap::new(),
                memo_generation: self.generation,
                poisoned: None,
            },
        );
        Ok(())
    }

    /// Every descriptor, in name order.
    pub fn descriptors(&self) -> impl Iterator<Item = &CapabilityDescriptor> {
        self.entries.values().map(|entry| &entry.descriptor)
    }

    /// One descriptor.
    #[must_use]
    pub fn descriptor(&self, name: &str) -> Option<&CapabilityDescriptor> {
        self.entries.get(name).map(|entry| &entry.descriptor)
    }

    /// How many results are memoized, for a test and for a log line.
    #[must_use]
    pub fn memo_len(&self, name: &str) -> usize {
        self.entries.get(name).map_or(0, |entry| entry.memo.len())
    }

    /// Invoke a capability.
    ///
    /// `run` is called once for a non-deterministic capability and twice for a
    /// deterministic one whose arguments have not been seen under the current
    /// declaration generation. A deterministic call that has been seen returns
    /// the memoized value and does not call `run` at all.
    ///
    /// # Errors
    ///
    /// Returns [`InvokeError::Unknown`] when `name` is not declared,
    /// [`InvokeError::Poisoned`] when the capability already broke its
    /// determinism declaration, [`InvokeError::NotDeterministic`] when the two
    /// runs of a deterministic call disagree, [`InvokeError::Failed`] when
    /// `run` refuses, and [`InvokeError::Encoding`] when an argument or a
    /// result cannot be encoded canonically.
    pub fn invoke<F>(
        &mut self,
        name: &str,
        arguments: &Value,
        mut run: F,
    ) -> Result<Value, InvokeError>
    where
        F: FnMut(&Value) -> Result<Value, String>,
    {
        let generation = self.generation;
        let Some(entry) = self.entries.get_mut(name) else {
            return Err(InvokeError::Unknown {
                name: name.to_owned(),
            });
        };
        if !entry.descriptor.deferral.allows_foreground() {
            return Err(InvokeError::NotDeferrable {
                name: name.to_owned(),
                deferral: entry.descriptor.deferral,
            });
        }
        if let Some(poison) = &entry.poisoned {
            return Err(poison.clone());
        }
        match entry.descriptor.determinism {
            Determinism::Nondeterministic => {
                run(arguments).map_err(|message| InvokeError::Failed {
                    name: name.to_owned(),
                    message,
                })
            }
            Determinism::Deterministic => {
                // Only a deterministic call is memoized, so only it pays for
                // the canonical argument key. The overwhelming majority of
                // capabilities are nondeterministic and never read the memo.
                let key = encode(name, arguments)?;
                if entry.memo_generation != generation {
                    // The table changed after these answers were computed, and a
                    // deterministic capability may read the table. The answers
                    // are about a table that no longer exists.
                    entry.memo.clear();
                    entry.memo_generation = generation;
                }
                if let Some(value) = entry.memo.get(&key) {
                    return Ok(value.clone());
                }
                let first = run(arguments).map_err(|message| InvokeError::Failed {
                    name: name.to_owned(),
                    message,
                })?;
                let second = run(arguments).map_err(|message| InvokeError::Failed {
                    name: name.to_owned(),
                    message,
                })?;
                let first_bytes = encode(name, &first)?;
                let second_bytes = encode(name, &second)?;
                if first_bytes != second_bytes {
                    let violation = InvokeError::NotDeterministic {
                        name: name.to_owned(),
                        first: clip(&String::from_utf8_lossy(&first_bytes)),
                        second: clip(&String::from_utf8_lossy(&second_bytes)),
                    };
                    // The call that discovered the violation reports it; every
                    // later call reports the poisoning, so the session cannot
                    // accidentally retry the capability into looking stable.
                    entry.poisoned = Some(InvokeError::Poisoned {
                        name: name.to_owned(),
                    });
                    entry.memo.clear();
                    return Err(violation);
                }
                entry.memo.insert(key, first.clone());
                Ok(first)
            }
        }
    }

    /// Start one capability call as a job, addressed by `call`.
    ///
    /// The same registry that declares the capability owns the job, so the
    /// deferral class is checked against the declaration rather than against a
    /// copy. `run` is the handler's work, run on its own thread: the bridge
    /// supplies a closure that reaches the same handler the synchronous path
    /// reaches, and the thread is the backend handle the job keeps.
    ///
    /// A job is a call the cell is not waiting for. It records one terminal
    /// outcome through [`Job::finish`], and the outcome is delivered by
    /// [`CapabilityRegistry::wait_job`], which the kernel calls when the cell
    /// writes a wait frame.
    ///
    /// # Errors
    ///
    /// Returns [`InvokeError::Unknown`] when `name` is not declared,
    /// [`InvokeError::Poisoned`] when the capability already broke its
    /// determinism declaration, [`InvokeError::NotDeferrable`] when the
    /// descriptor says the call cannot be a job, and [`InvokeError::Failed`]
    /// when the worker thread cannot be started.
    pub fn invoke_background<F>(
        &mut self,
        call: CallId,
        name: &str,
        run: F,
    ) -> Result<Arc<Job>, InvokeError>
    where
        F: FnOnce(Arc<Job>) -> JobOutcome + Send + 'static,
    {
        let Some(entry) = self.entries.get(name) else {
            return Err(InvokeError::Unknown {
                name: name.to_owned(),
            });
        };
        if let Some(poison) = &entry.poisoned {
            return Err(poison.clone());
        }
        if !entry.descriptor.deferral.allows_background() {
            return Err(InvokeError::NotDeferrable {
                name: name.to_owned(),
                deferral: entry.descriptor.deferral,
            });
        }
        let capability = name.to_owned();
        self.jobs
            .spawn(call, capability, self.observer.clone(), run)
            .map_err(|message| InvokeError::Failed {
                name: name.to_owned(),
                message,
            })
    }

    /// Install the sink every job started from now on reports to.
    ///
    /// One observer per registry, set once by the host that owns the jobs. A
    /// job already started keeps the observer it was registered with, so a
    /// session end cannot re-point a running job's report at the wrong turn.
    pub fn observe_jobs(&mut self, observer: Arc<dyn JobObserver>) {
        self.observer = Some(observer);
    }

    /// Wait for one registered job, bounded by `deadline`.
    ///
    /// # Errors
    ///
    /// Returns [`JobWaitError::Unknown`] when no job has the call id, and
    /// [`JobWaitError::Timeout`] when the deadline passes before the job ends.
    pub fn wait_job(&self, call: &CallId, deadline: Deadline) -> Result<JobOutcome, JobWaitError> {
        self.jobs.wait(call, deadline)
    }

    /// Stop one registered job by call id.
    ///
    /// Answers whether the job was registered. The terminal report is the same
    /// [`Job::cancel`] makes for a session end: one `tool.cancelled` with the
    /// job's id, whether the caller is a later cell or the operator.
    pub fn cancel_job(&self, call: &CallId) -> bool {
        self.jobs.cancel(call)
    }

    /// How many jobs are still registered, for a test and for a log line.
    #[must_use]
    pub fn jobs_len(&self) -> usize {
        self.jobs.len()
    }

    /// Stop every deferred call this registry started.
    ///
    /// The kernel calls this at session end through its host; the return says
    /// how many jobs were running, cancelled, joined and abandoned within the
    /// deadline.
    #[must_use]
    pub fn shutdown_jobs(&self, deadline: Deadline) -> JobShutdown {
        self.jobs.shutdown(deadline)
    }
}

fn encode(name: &str, value: &Value) -> Result<Vec<u8>, InvokeError> {
    serde_json::to_vec(value).map_err(|error| InvokeError::Encoding {
        name: name.to_owned(),
        detail: error.to_string(),
    })
}

fn clip(text: &str) -> String {
    crate::protocol::truncate_chars(text, 120).0
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn registry() -> Result<CapabilityRegistry, DescriptorError> {
        let mut registry = CapabilityRegistry::new();
        registry.declare(CapabilityDescriptor::new(
            "fs.read",
            Determinism::Deterministic,
            "Read a file.",
        )?)?;
        registry.declare(CapabilityDescriptor::new(
            "model.ask",
            Determinism::Nondeterministic,
            "Ask a model.",
        )?)?;
        Ok(registry)
    }

    #[test]
    fn a_deterministic_capability_returns_the_same_result_twice()
    -> Result<(), Box<dyn std::error::Error>> {
        // The property under test is the one the boundary claims: the same
        // arguments twice, the same result twice. It is asserted by calling
        // twice, not by reading the declaration.
        let mut registry = registry()?;
        let arguments = json!({"path": "a.txt"});
        let first = registry.invoke("fs.read", &arguments, |_| Ok(json!({"text": "hello"})))?;
        let second = registry.invoke("fs.read", &arguments, |_| Ok(json!({"text": "goodbye"})))?;
        assert_eq!(first, second);
        assert_eq!(first, json!({"text": "hello"}));
        // And the second call did not reach the implementation: the closure
        // above would have answered "goodbye" if it had.
        assert_eq!(registry.memo_len("fs.read"), 1);
        Ok(())
    }

    #[test]
    fn the_first_call_is_run_twice_to_prove_the_declaration()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut registry = registry()?;
        let mut runs = 0u32;
        registry.invoke("fs.read", &json!({"path": "a.txt"}), |_| {
            runs += 1;
            Ok(json!("hello"))
        })?;
        assert_eq!(
            runs, 2,
            "a deterministic capability is run twice on first use"
        );
        Ok(())
    }

    #[test]
    fn a_capability_that_breaks_its_declaration_is_refused()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut registry = registry()?;
        let mut runs = 0u32;
        let error = registry.invoke("fs.read", &json!({"path": "a.txt"}), |_| {
            runs += 1;
            Ok(json!(runs))
        });
        assert!(matches!(error, Err(InvokeError::NotDeterministic { .. })));
        // And it stays refused, rather than being retried into agreement.
        let again = registry.invoke("fs.read", &json!({"path": "a.txt"}), |_| Ok(json!(0)));
        assert!(matches!(again, Err(InvokeError::Poisoned { .. })));
        Ok(())
    }

    #[test]
    fn a_nondeterministic_capability_runs_once_and_is_not_memoized()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut registry = registry()?;
        let mut runs = 0u32;
        let first = registry.invoke("model.ask", &json!({"prompt": "hi"}), |_| {
            runs += 1;
            Ok(json!(runs))
        })?;
        let second = registry.invoke("model.ask", &json!({"prompt": "hi"}), |_| {
            runs += 1;
            Ok(json!(runs))
        })?;
        assert_eq!(first, json!(1));
        assert_eq!(second, json!(2));
        assert_eq!(runs, 2);
        assert_eq!(registry.memo_len("model.ask"), 0);
        Ok(())
    }

    #[test]
    fn two_spellings_of_one_object_are_one_key() -> Result<(), Box<dyn std::error::Error>> {
        let mut registry = registry()?;
        let mut runs = 0u32;
        registry.invoke("fs.read", &json!({"a": 1, "b": 2}), |_| {
            runs += 1;
            Ok(json!("same"))
        })?;
        registry.invoke("fs.read", &json!({"b": 2, "a": 1}), |_| {
            runs += 1;
            Ok(json!("same"))
        })?;
        assert_eq!(runs, 2, "the second spelling is the same arguments");
        Ok(())
    }

    #[test]
    fn an_unknown_capability_is_refused() -> Result<(), Box<dyn std::error::Error>> {
        let mut registry = registry()?;
        assert!(matches!(
            registry.invoke("fs.write", &json!({}), |_| Ok(json!(null))),
            Err(InvokeError::Unknown { .. })
        ));
        Ok(())
    }

    #[test]
    fn a_declaration_drops_the_answers_computed_before_it() -> Result<(), Box<dyn std::error::Error>>
    {
        // A deterministic capability may read the schema table, and the table is
        // the only mutable state it may read. Declaring a capability changes the
        // table, so the memo is about a table that no longer exists: the next
        // call runs the implementation again rather than answering from bytes
        // computed under the old one. Without this, a catalog answers "two"
        // forever while the third capability sits in the table.
        let mut registry = registry()?;
        let mut runs = 0u32;
        let arguments = json!({"path": "a.txt"});
        let first = registry.invoke("fs.read", &arguments, |_| {
            runs += 1;
            Ok(json!("hello"))
        })?;
        assert_eq!(first, json!("hello"));
        assert_eq!(registry.memo_len("fs.read"), 1);
        registry.declare(CapabilityDescriptor::new(
            "clock.now",
            Determinism::Nondeterministic,
            "Now.",
        )?)?;
        let second = registry.invoke("fs.read", &arguments, |_| {
            runs += 1;
            Ok(json!("goodbye"))
        })?;
        assert_eq!(second, json!("goodbye"), "the memo outlived its table");
        assert_eq!(runs, 4, "the first call under the new table ran twice");
        // And once the new table has an answer, that answer is memoized again.
        let third = registry.invoke("fs.read", &arguments, |_| {
            runs += 1;
            Ok(json!("never"))
        })?;
        assert_eq!(third, json!("goodbye"));
        assert_eq!(runs, 4);
        Ok(())
    }

    #[test]
    fn a_name_must_be_namespace_dot_member() {
        assert!(CapabilityDescriptor::new("fs", Determinism::Deterministic, "").is_err());
        assert!(CapabilityDescriptor::new("fs.read.deep", Determinism::Deterministic, "").is_err());
        assert!(CapabilityDescriptor::new("Fs.Read", Determinism::Deterministic, "").is_err());
        assert!(CapabilityDescriptor::new("fs.read", Determinism::Deterministic, "").is_ok());
    }

    #[test]
    fn a_duplicate_declaration_is_refused() -> Result<(), Box<dyn std::error::Error>> {
        let mut registry = registry()?;
        let again = registry.declare(CapabilityDescriptor::new(
            "fs.read",
            Determinism::Deterministic,
            "again",
        )?);
        assert!(matches!(again, Err(DescriptorError::Duplicate { .. })));
        Ok(())
    }

    #[test]
    fn a_fake_capability_declares_each_deferral_class() -> Result<(), Box<dyn std::error::Error>> {
        // The three classes are a descriptor property, so the assertion is on
        // the descriptor rather than on a handler or a backend. A capability
        // that says nothing is `never`; the two that can defer say so.
        let mut registry = CapabilityRegistry::new();
        for (name, deferral) in [
            ("fake.never", Deferral::Never),
            ("fake.optional", Deferral::Optional),
            ("fake.always", Deferral::Always),
        ] {
            registry.declare(
                CapabilityDescriptor::new(name, Determinism::Nondeterministic, "A fake.")?
                    .deferring(deferral),
            )?;
        }
        for (name, deferral) in [
            ("fake.never", Deferral::Never),
            ("fake.optional", Deferral::Optional),
            ("fake.always", Deferral::Always),
        ] {
            let descriptor = registry
                .descriptor(name)
                .ok_or_else(|| format!("{name} is not declared"))?;
            assert_eq!(descriptor.deferral, deferral, "{name}");
        }
        assert!(Deferral::Never.allows_foreground());
        assert!(!Deferral::Never.allows_background());
        assert!(Deferral::Optional.allows_foreground());
        assert!(Deferral::Optional.allows_background());
        assert!(!Deferral::Always.allows_foreground());
        assert!(Deferral::Always.allows_background());
        Ok(())
    }

    #[test]
    fn a_deterministic_capability_may_not_defer() -> Result<(), Box<dyn std::error::Error>> {
        // A deterministic capability answers from the memo, so a job around it
        // would be a handle to a value the cell could have had. The refusal is
        // at declaration, which is the one place the class is reviewed.
        let mut registry = CapabilityRegistry::new();
        let refused = registry.declare(
            CapabilityDescriptor::new("fs.read", Determinism::Deterministic, "Read.")?
                .deferring(Deferral::Optional),
        );
        assert!(matches!(refused, Err(DescriptorError::Deferral { .. })));
        assert!(registry.descriptor("fs.read").is_none());
        Ok(())
    }

    #[test]
    fn a_deferred_call_returns_an_id_and_wait_returns_the_result()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut registry = registry()?;
        registry.declare(
            CapabilityDescriptor::new("slow.run", Determinism::Nondeterministic, "Run.")?
                .deferring(Deferral::Optional)
                .cancellable(true),
        )?;
        let call = CallId::new("call-1")?;
        let (started_tx, started_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        let job = registry.invoke_background(call.clone(), "slow.run", move |_job| {
            started_tx
                .send(())
                .unwrap_or_else(|_| panic!("the test is waiting for the job to start"));
            release_rx
                .recv()
                .unwrap_or_else(|_| panic!("the test releases the job"));
            JobOutcome::Returned(json!({"ran": true}))
        })?;
        assert_eq!(job.call(), &call);
        assert_eq!(job.capability(), "slow.run");
        assert!(!job.is_finished());
        started_rx.recv().map_err(|_| "the job did not start")?;
        assert_eq!(registry.jobs_len(), 1);
        release_tx.send(()).map_err(|_| "the job stopped waiting")?;
        let outcome =
            registry.wait_job(&call, Deadline::after(std::time::Duration::from_secs(5)))?;
        match outcome.into_result() {
            Ok(value) => assert_eq!(value, json!({"ran": true})),
            Err(error) => return Err(format!("the job refused: {error:?}").into()),
        }
        assert_eq!(registry.jobs_len(), 0, "a waited job is consumed");
        Ok(())
    }

    #[test]
    fn a_wait_that_runs_out_leaves_the_job_for_a_later_wait()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut registry = registry()?;
        registry.declare(
            CapabilityDescriptor::new("slow.run", Determinism::Nondeterministic, "Run.")?
                .deferring(Deferral::Optional),
        )?;
        let call = CallId::new("call-1")?;
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        registry.invoke_background(call.clone(), "slow.run", move |_job| {
            release_rx
                .recv()
                .unwrap_or_else(|_| panic!("the test releases the job"));
            JobOutcome::Refused(CapabilityErrorObject {
                code: "tool.failed".to_owned(),
                message: "the job failed".to_owned(),
                details: json!({}),
                retryable: false,
                correlation_id: "call-1".to_owned(),
            })
        })?;
        let timed_out = registry.wait_job(&call, Deadline::after(std::time::Duration::ZERO));
        assert!(matches!(timed_out, Err(JobWaitError::Timeout { .. })));
        assert_eq!(registry.jobs_len(), 1, "a timeout does not consume the job");
        release_tx.send(()).map_err(|_| "the job stopped waiting")?;
        let outcome =
            registry.wait_job(&call, Deadline::after(std::time::Duration::from_secs(5)))?;
        assert!(matches!(outcome, JobOutcome::Refused(_)));
        assert_eq!(registry.jobs_len(), 0);
        Ok(())
    }

    #[test]
    fn a_capability_that_cannot_defer_refuses_a_job() -> Result<(), Box<dyn std::error::Error>> {
        let mut registry = registry()?;
        let refused = registry.invoke_background(CallId::new("call-1")?, "fs.read", |_job| {
            JobOutcome::Returned(json!(null))
        });
        assert!(matches!(refused, Err(InvokeError::NotDeferrable { .. })));
        Ok(())
    }

    #[test]
    fn a_job_only_capability_refuses_a_foreground_call() -> Result<(), Box<dyn std::error::Error>> {
        let mut registry = CapabilityRegistry::new();
        registry.declare(
            CapabilityDescriptor::new("suite.run", Determinism::Nondeterministic, "Run.")?
                .deferring(Deferral::Always),
        )?;
        let refused = registry.invoke("suite.run", &json!({}), |_| Ok(json!(null)));
        assert!(matches!(refused, Err(InvokeError::NotDeferrable { .. })));
        Ok(())
    }

    #[test]
    fn a_second_finish_keeps_the_first_outcome() -> Result<(), Box<dyn std::error::Error>> {
        let job = Job::new(CallId::new("call-1")?, "fake.optional".to_owned(), None);
        assert!(job.finish(JobOutcome::Returned(json!("first"))));
        assert!(
            !job.finish(JobOutcome::Returned(json!("second"))),
            "a kill racing an exit must not replace the outcome"
        );
        let outcome = job.wait(Deadline::after(std::time::Duration::from_secs(1)))?;
        match outcome.into_result() {
            Ok(value) => assert_eq!(value, json!("first")),
            Err(error) => return Err(format!("the job refused: {error:?}").into()),
        }
        Ok(())
    }

    /// A completion sink that blocks inside `finished` until the test releases
    /// it, so the interval between "outcome recorded" and "report delivered"
    /// is long enough to ask a waiter what it sees.
    #[derive(Debug)]
    struct Blocking {
        entered: Mutex<Option<std::sync::mpsc::Sender<()>>>,
        release: Mutex<std::sync::mpsc::Receiver<()>>,
    }

    impl JobObserver for Blocking {
        fn finished(&self, _job: JobFinished) {
            let entered = self
                .entered
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .take();
            if let Some(entered) = entered {
                let _ = entered.send(());
            }
            let released = self
                .release
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .recv();
            assert!(released.is_ok(), "the test releases the observer");
        }
    }

    #[test]
    fn a_waiter_does_not_take_the_outcome_before_the_observer()
    -> Result<(), Box<dyn std::error::Error>> {
        // A cell that waits ends its turn when the wait returns, and the turn's
        // end closes the window the report is delivered through. So the wait
        // must not return until the observer holds the report: the outcome is
        // recorded first, and a wait that only looked for it would let the cell
        // close the window underneath the report.
        let (entered_tx, entered_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        let observer = Arc::new(Blocking {
            entered: Mutex::new(Some(entered_tx)),
            release: Mutex::new(release_rx),
        });
        let job = Arc::new(Job::new(
            CallId::new("call-1")?,
            "fake.optional".to_owned(),
            Some(observer as Arc<dyn JobObserver>),
        ));
        let finishing = {
            let job = Arc::clone(&job);
            std::thread::spawn(move || job.finish(JobOutcome::Returned(json!({"ran": true}))))
        };
        entered_rx
            .recv_timeout(std::time::Duration::from_secs(5))
            .map_err(|_| "the observer never entered")?;
        // The zero-deadline wait is "may the cell end now?", and the answer is
        // no while the report is in flight.
        let early = job.wait(Deadline::after(std::time::Duration::ZERO));
        assert!(
            matches!(early, Err(JobWaitError::Timeout { .. })),
            "a waiting cell took the outcome before the observer held the report"
        );
        release_tx
            .send(())
            .map_err(|_| "the observer stopped waiting")?;
        assert!(
            finishing
                .join()
                .map_err(|_| "the finishing thread panicked")?,
            "the first report is the terminal one"
        );
        let outcome = job.wait(Deadline::after(std::time::Duration::from_secs(5)))?;
        assert!(matches!(outcome, JobOutcome::Returned(_)));
        Ok(())
    }

    /// A completion sink that keeps every report it is handed.
    #[derive(Debug, Default)]
    struct Recording {
        reports: Mutex<Vec<JobFinished>>,
    }

    impl JobObserver for Recording {
        fn finished(&self, job: JobFinished) {
            self.reports
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .push(job);
        }
    }

    /// A sink that records progress as well as terminal reports.
    #[derive(Debug, Default)]
    struct RecordingProgress {
        lines: Mutex<Vec<JobProgress>>,
        reports: Mutex<Vec<JobFinished>>,
    }

    impl JobObserver for RecordingProgress {
        fn finished(&self, job: JobFinished) {
            self.reports
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .push(job);
        }

        fn progress(&self, progress: JobProgress) {
            self.lines
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .push(progress);
        }
    }

    #[test]
    fn a_kill_after_an_exit_is_not_a_second_terminal_event()
    -> Result<(), Box<dyn std::error::Error>> {
        // The exit won. The kill that races it records nothing: one job, one
        // terminal event, and it is the value the process produced.
        let observer = Arc::new(Recording::default());
        let job = Job::new(
            CallId::new("call-1")?,
            "fake.optional".to_owned(),
            Some(Arc::clone(&observer) as Arc<dyn JobObserver>),
        );
        assert!(job.finish(JobOutcome::Returned(json!({"exit_code": 0}))));
        job.cancel();
        let reports = observer
            .reports
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        assert_eq!(
            reports.len(),
            1,
            "a kill racing an exit produced two events"
        );
        assert!(matches!(reports[0].outcome, JobOutcome::Returned(_)));
        drop(reports);
        Ok(())
    }

    #[test]
    fn a_kill_before_an_exit_is_the_one_typed_event() -> Result<(), Box<dyn std::error::Error>> {
        // The kill won. The worker still finishes and its late value is
        // ignored; the report the observer holds is the typed cancellation
        // `on_cancel` classifies.
        let observer = Arc::new(Recording::default());
        let job = Job::new(
            CallId::new("call-1")?,
            "fake.optional".to_owned(),
            Some(Arc::clone(&observer) as Arc<dyn JobObserver>),
        );
        job.cancel();
        assert!(
            !job.finish(JobOutcome::Returned(json!({"exit_code": 0}))),
            "a late exit replaced the cancellation"
        );
        let reports = observer
            .reports
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        assert_eq!(reports.len(), 1, "one kill is one terminal event");
        match &reports[0].outcome {
            JobOutcome::Refused(error) => {
                assert_eq!(error.code, "tool.cancelled");
                assert_eq!(error.details["job"], "call-1");
                assert_eq!(error.details["reason"], "requested");
            }
            JobOutcome::Returned(value) => {
                return Err(format!("the kill reported a value: {value}").into());
            }
        }
        drop(reports);
        Ok(())
    }

    #[test]
    fn a_registry_kill_by_call_id_reaches_the_same_cancel() -> Result<(), Box<dyn std::error::Error>>
    {
        let mut registry = registry()?;
        registry.declare(
            CapabilityDescriptor::new("fake.optional", Determinism::Nondeterministic, "Run.")?
                .deferring(Deferral::Optional)
                .cancellable(true),
        )?;
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        let call = CallId::new("call-1")?;
        let _job = registry.invoke_background(call.clone(), "fake.optional", move |_job| {
            release_rx
                .recv()
                .unwrap_or_else(|_| panic!("the test releases the job"));
            JobOutcome::Returned(json!({"ended": true}))
        })?;
        assert!(
            registry.cancel_job(&call),
            "the registered job was not found"
        );
        let outcome =
            registry.wait_job(&call, Deadline::after(std::time::Duration::from_secs(5)))?;
        match outcome {
            JobOutcome::Refused(error) => assert_eq!(error.code, "tool.cancelled"),
            JobOutcome::Returned(value) => {
                return Err(format!("the killed job answered a value: {value}").into());
            }
        }
        assert!(
            !registry.cancel_job(&call),
            "a consumed job is no longer a job to kill"
        );
        release_tx.send(())?;
        Ok(())
    }

    #[test]
    fn progress_is_delivered_before_the_terminal_report_and_not_after()
    -> Result<(), Box<dyn std::error::Error>> {
        let observer = Arc::new(RecordingProgress::default());
        let job = Job::new(
            CallId::new("call-1")?,
            "fake.optional".to_owned(),
            Some(Arc::clone(&observer) as Arc<dyn JobObserver>),
        );
        job.progress("building");
        assert!(job.finish(JobOutcome::Returned(json!(null))));
        job.progress("after the report");
        let lines = observer
            .lines
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        assert_eq!(lines.len(), 1, "progress after the terminal state was sent");
        assert_eq!(lines[0].line, "building");
        assert_eq!(lines[0].call.as_str(), "call-1");
        Ok(())
    }

    #[test]
    fn a_duplicate_terminal_report_notifies_the_observer_once()
    -> Result<(), Box<dyn std::error::Error>> {
        // The kill-racing-exit rule is the job's, not the daemon's: the first
        // `finish` is the report, and the second is not a second terminal
        // state. A host that published from the observer therefore cannot
        // publish two events or wake two turns for one job.
        let observer = Arc::new(Recording::default());
        let job = Job::new(
            CallId::new("call-1")?,
            "fake.optional".to_owned(),
            Some(Arc::clone(&observer) as Arc<dyn JobObserver>),
        );
        assert!(job.finish(JobOutcome::Returned(json!({"exit_code": 0}))));
        assert!(!job.finish(JobOutcome::Returned(json!({"exit_code": 1}))));
        let reports = observer
            .reports
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        assert_eq!(reports.len(), 1, "one terminal state, one report");
        assert_eq!(reports[0].call.as_str(), "call-1");
        assert_eq!(reports[0].capability, "fake.optional");
        assert!(matches!(reports[0].outcome, JobOutcome::Returned(_)));
        drop(reports);
        Ok(())
    }

    #[test]
    fn a_job_reports_its_elapsed_time_and_outcome_once() -> Result<(), Box<dyn std::error::Error>> {
        let observer = Arc::new(Recording::default());
        let mut registry = registry()?;
        registry.observe_jobs(Arc::clone(&observer) as Arc<dyn JobObserver>);
        registry.declare(
            CapabilityDescriptor::new("slow.run", Determinism::Nondeterministic, "Run.")?
                .deferring(Deferral::Optional),
        )?;
        let call = CallId::new("call-1")?;
        registry.invoke_background(call.clone(), "slow.run", |_job| {
            JobOutcome::Returned(json!({"ran": true}))
        })?;
        let deadline = Deadline::after(std::time::Duration::from_secs(5));
        let outcome = registry.wait_job(&call, deadline)?;
        assert!(matches!(outcome, JobOutcome::Returned(_)));
        let reports = observer
            .reports
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        assert_eq!(reports.len(), 1);
        assert_eq!(reports[0].call, call);
        assert_eq!(reports[0].capability, "slow.run");
        assert!(reports[0].elapsed <= std::time::Duration::from_secs(5));
        drop(reports);
        Ok(())
    }

    /// A backend that records one flag, for the cancel-race test.
    #[derive(Debug)]
    struct Flag(Arc<AtomicBool>);

    impl JobBackend for Flag {
        fn cancel(&self) {
            self.0.store(true, Ordering::SeqCst);
        }

        fn describe(&self) -> String {
            "a flag".to_owned()
        }
    }

    /// A backend with a child in its own process group, for the teardown test.
    #[derive(Debug)]
    struct FakeBackend {
        group: u32,
        cancelled: Arc<AtomicBool>,
        release: Mutex<Option<std::sync::mpsc::Sender<()>>>,
    }

    impl JobBackend for FakeBackend {
        fn cancel(&self) {
            self.cancelled.store(true, Ordering::SeqCst);
            let _ = crate::process::kill_group(self.group);
            let release = self
                .release
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .take();
            if let Some(release) = release {
                let _ = release.send(());
            }
        }

        fn describe(&self) -> String {
            format!("the fake group {}", self.group)
        }
    }

    #[test]
    fn a_session_end_cancels_the_backend_and_leaves_no_process_or_job()
    -> Result<(), Box<dyn std::error::Error>> {
        use std::os::unix::process::CommandExt;

        let mut registry = registry()?;
        registry.declare(
            CapabilityDescriptor::new("fake.optional", Determinism::Nondeterministic, "Run.")?
                .deferring(Deferral::Optional)
                .cancellable(true),
        )?;
        let mut child = std::process::Command::new("/bin/sleep")
            .arg("30")
            .process_group(0)
            .spawn()?;
        let pid = child.id();
        let cancelled = Arc::new(AtomicBool::new(false));
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        let backend = Arc::new(FakeBackend {
            group: pid,
            cancelled: Arc::clone(&cancelled),
            release: Mutex::new(Some(release_tx)),
        });
        let (attached_tx, attached_rx) = std::sync::mpsc::channel();
        let call = CallId::new("call-1")?;
        let job = registry.invoke_background(call, "fake.optional", move |job| {
            job.attach_backend(backend);
            attached_tx
                .send(())
                .unwrap_or_else(|_| panic!("the test is waiting for the attach"));
            release_rx
                .recv()
                .unwrap_or_else(|_| panic!("the test cancels the job"));
            let _ = child.wait();
            JobOutcome::Returned(json!({"ended": true}))
        })?;
        attached_rx.recv().map_err(|_| "the job did not attach")?;
        // The field the first version wrote and never read: it names the
        // backend the handler registered, and cancel goes through it.
        let attached = job.backend().ok_or("the job has no backend")?;
        assert_eq!(attached.describe(), format!("the fake group {pid}"));
        assert!(!cancelled.load(Ordering::SeqCst));

        let report = registry.shutdown_jobs(Deadline::after(std::time::Duration::from_secs(5)));
        assert_eq!(
            report,
            JobShutdown {
                running: 1,
                cancelled: 1,
                joined: 1,
                abandoned: 0,
            }
        );
        assert!(
            cancelled.load(Ordering::SeqCst),
            "the registered backend was not asked to stop"
        );
        assert!(
            registry.jobs.is_empty(),
            "the shutdown left a registered job"
        );
        assert!(
            std::fs::metadata(format!("/proc/{pid}")).is_err(),
            "the child in its own group outlived the session"
        );
        Ok(())
    }

    #[test]
    fn a_cancel_that_wins_the_race_stops_a_later_backend() -> Result<(), Box<dyn std::error::Error>>
    {
        let call = CallId::new("call-1")?;
        let job = Job::new(call, "fake.optional".to_owned(), None);
        job.cancel();
        assert!(job.is_cancelled());
        let stopped = Arc::new(AtomicBool::new(false));
        job.attach_backend(Arc::new(Flag(Arc::clone(&stopped))));
        assert!(
            stopped.load(Ordering::SeqCst),
            "a backend attached after the cancel was not stopped"
        );
        Ok(())
    }
}
