//! The delegate run: admitted, briefed, started, waited for and handed back.
//!
//! A parent starts a child with four facts: the proof that it may spawn, the
//! child role's proof that it may be spawned, a [`Brief`] and a
//! [`ChildSpec`]. The child gets its own [`SessionId`], its own process group
//! and its own kernel; the parent gets a [`Handoff`] carrying only the session
//! and the summary. There is no accessor for the child's namespace, its
//! variables or its kernel handle, because the parent has no business reading
//! them.
//!
//! # Admission happens before dispatch
//!
//! [`DelegateRuntime::start`] takes an [`Admitted`] proof and refuses one for
//! any capability other than `agent.spawn`. The proof comes from
//! [`DelegateRuntime::admit`], which is `Role::admit` with the error type
//! wrapped: an implementer or a reviewer asking to spawn is refused there,
//! before a brief is rendered and before a process exists. That is `A6.1`'s
//! contract made load-bearing.
//!
//! # The role record travels with the run
//!
//! [`RunRecord`] holds the session and the [`RoleRecord`] (prompt file,
//! version, fingerprint, invocation, write scope, ask permission). It is
//! available from [`ChildRun::record`] so the event log can write it, and the
//! same values are put in the child's environment as `REPLEN_ROLE`,
//! `REPLEN_SESSION_ID`, `REPLEN_PROMPT_FILE`, `REPLEN_PROMPT_VERSION` and
//! `REPLEN_PROMPT_HASH`: the child can say which role it is running under without
//! the parent passing its own state.
//!
//! # Cancellation and a crash are outcomes, not accidents
//!
//! [`ChildRun::cancel`] signals the child's process group. [`ChildRun::wait`]
//! reaps it and returns [`DelegateError::Cancelled`]; a non-zero exit is
//! [`DelegateError::Crashed`] with the code and a bounded stderr tail; a passed
//! deadline is [`DelegateError::TimedOut`]. All three name the child's
//! [`SessionId`], so a parent can report which run it lost. In all three the
//! process group is signalled and the leader reaped before the error is
//! returned; `replen-delegates`'s tests hold a FIFO open in a grandchild and read
//! end-of-stream as the proof.

use crate::replen_core::SessionId;
use crate::replen_kernel::deadline::Deadline;
use crate::replen_kernel::subagents::{Row as SubagentRow, State as SubagentState, SubagentTable};
use crate::replen_roles::{Admitted, Capability, Role, RoleRecord, RunCapability, Subagent};

use crate::replen_delegates::brief::Brief;
use crate::replen_delegates::error::{ChildError, DelegateError};
use crate::replen_delegates::process::{self, ChildProcess, ChildSpec, SummaryError};

/// How much summary a parent accepts, in bytes.
///
/// The summary is the child's last word, not its transcript. A child that
/// writes more has confused the two, and truncating would hand the parent a
/// report with a missing end; the run is refused instead.
pub const SUMMARY_MAX_BYTES: usize = 64 * 1024;

/// How much stderr a crash report carries, in bytes.
const STDERR_TAIL_BYTES: usize = 4 * 1024;

/// The capability a delegate dispatch requires.
pub const SPAWN: Capability = Capability::Run(RunCapability::AgentSpawn);

/// What the parent knows about the child it started.
#[derive(Clone, Debug)]
pub struct RunRecord {
    session: SessionId,
    role: RoleRecord,
}

impl RunRecord {
    /// The child's own session.
    #[must_use]
    pub const fn session(&self) -> SessionId {
        self.session
    }

    /// The role record an event log writes for this run.
    #[must_use]
    pub const fn role(&self) -> &RoleRecord {
        &self.role
    }
}

/// What a completed child gives its parent: a summary and a session id.
///
/// Those are the only two fields, on purpose. The child's variables stay in the
/// child's kernel; a parent that needs a fact puts it in the brief and reads it
/// back out of the summary.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Handoff {
    session: SessionId,
    summary: String,
}

impl Handoff {
    /// The child's session.
    #[must_use]
    pub const fn session(&self) -> SessionId {
        self.session
    }

    /// The child's summary.
    #[must_use]
    pub fn summary(&self) -> &str {
        &self.summary
    }
}

/// A started child run.
#[derive(Debug)]
pub struct ChildRun {
    record: RunRecord,
    process: ChildProcess,
    cancelled: bool,
    summary_limit: usize,
}

impl ChildRun {
    /// The child's session id.
    #[must_use]
    pub const fn session(&self) -> SessionId {
        self.record.session
    }

    /// The role record for this run.
    #[must_use]
    pub const fn record(&self) -> &RunRecord {
        &self.record
    }

    /// The child's process id.
    #[must_use]
    pub const fn pid(&self) -> u32 {
        self.process.pid()
    }

    /// Accept at most `limit` bytes of summary.
    #[must_use]
    pub const fn summary_limit(mut self, limit: usize) -> Self {
        self.summary_limit = limit;
        self
    }

    /// Move this run's row to `state`, and say whether it moved.
    ///
    /// The runtime knows the child exists and that it is being driven; it does
    /// not know what the child is *doing*, because the child's own turns are its
    /// own. So the door takes the state from whoever observes it - the dispatch
    /// that prompted the child, a supervisor watching its log - and the table's
    /// one row per child is what keeps that observation from becoming a second
    /// registry.
    ///
    /// A state the row is already in moves nothing and publishes nothing; an
    /// unknown session moves nothing and says so by returning `false`.
    pub fn state(&self, table: &mut SubagentTable, state: SubagentState) -> bool {
        table.transition(self.record.session, state)
    }

    /// Record what the child's run settled: its own tokens and its cost.
    ///
    /// The numbers are the child's ledger's and the parent reads them from the
    /// child's log; this crate starts the process and never bills it, so they
    /// arrive here as arguments. The row becomes `done` with them, which is the
    /// fact a reader wants before the exit removes it.
    ///
    /// Returns whether the row was there to settle.
    pub fn settle(&self, table: &mut SubagentTable, tokens: &str, cost: &str) -> bool {
        table.complete(self.record.session, tokens, cost)
    }

    /// Signal the child's process group.
    ///
    /// A child that already exited is not marked cancelled; [`Self::wait`] then
    /// returns the completed run instead of a cancellation that arrived too
    /// late to mean anything.
    ///
    /// # Errors
    ///
    /// [`DelegateError::Child`] when the signal cannot be sent.
    pub fn cancel(&mut self) -> Result<(), DelegateError> {
        if self.process.cancel()? {
            self.cancelled = true;
        }
        Ok(())
    }

    /// Reap the child, remove its row from the table, and return its summary or
    /// the typed reason it did not finish.
    ///
    /// The exit is known here and nowhere else: the child is reaped before this
    /// returns, on every path, so the row leaves the table here too - a run that
    /// crashed is removed like a run that finished. The difference is the
    /// returned error, which names the session and the reason; a row left at
    /// `failed` would be a state nobody could publish, because the fact's
    /// publisher is the caller and the caller has the error.
    ///
    /// # Errors
    ///
    /// [`DelegateError::Cancelled`], [`DelegateError::TimedOut`],
    /// [`DelegateError::Crashed`], [`DelegateError::EmptySummary`],
    /// [`DelegateError::SummaryTooLarge`] and [`DelegateError::SummaryMissing`].
    pub fn wait(
        &mut self,
        deadline: Deadline,
        table: &mut SubagentTable,
    ) -> Result<Handoff, DelegateError> {
        let outcome = self.reap(deadline);
        table.remove(self.record.session);
        outcome
    }

    /// The reap, with the row untouched: `wait` owns the exit and this owns the
    /// child.
    fn reap(&mut self, deadline: Deadline) -> Result<Handoff, DelegateError> {
        let status = match self.process.wait(deadline) {
            Ok(status) => status,
            Err(ChildError::Timeout) => {
                return Err(DelegateError::TimedOut {
                    session: self.record.session,
                });
            }
            Err(error) => return Err(DelegateError::Child(error)),
        };
        if self.cancelled {
            return Err(DelegateError::Cancelled {
                session: self.record.session,
            });
        }
        if !status.success() {
            return Err(DelegateError::Crashed {
                session: self.record.session,
                code: status.code(),
                stderr: self.process.stderr_tail(STDERR_TAIL_BYTES),
            });
        }
        match self.process.summary(self.summary_limit) {
            Ok(summary) => Ok(Handoff {
                session: self.record.session,
                summary,
            }),
            Err(SummaryError::Empty) => Err(DelegateError::EmptySummary {
                session: self.record.session,
            }),
            Err(SummaryError::TooLarge { bytes, limit }) => Err(DelegateError::SummaryTooLarge {
                session: self.record.session,
                bytes,
                limit,
            }),
            Err(SummaryError::Missing { path, .. }) => Err(DelegateError::SummaryMissing {
                session: self.record.session,
                path,
            }),
            Err(SummaryError::Io { path, source }) => Err(DelegateError::Child(ChildError::Io {
                what: "read the delegate summary",
                path,
                source,
            })),
        }
    }
}

/// The door a delegate run comes through.
///
/// A unit struct rather than free functions so a caller takes the runtime and
/// cannot confuse it with the role's own `admit`.
#[derive(Clone, Copy, Debug, Default)]
pub struct DelegateRuntime;

impl DelegateRuntime {
    /// Admit a capability for the parent, before anything is dispatched.
    ///
    /// # Errors
    ///
    /// [`DelegateError::Refused`] carrying the role's own refusal: an
    /// implementer asking to spawn is `role.not_granted`, and a reviewer is the
    /// same.
    pub fn admit(role: &Role, capability: &str) -> Result<Admitted, DelegateError> {
        role.admit(capability).map_err(DelegateError::Refused)
    }

    /// Start one child run, and record it in the subagent table.
    ///
    /// The brief is rendered and written to the child's stdin, then stdin is
    /// closed. The child's environment carries only the interpreter's allowlist
    /// plus the role and session names; the parent's variables do not cross.
    ///
    /// `model` is the routing's answer - the model this child's turns are
    /// billed to - and the runtime does not know it: it starts a process, and
    /// the dispatch that chose the model is the caller. It arrives here so the
    /// row the table holds is the whole fact from its first publish rather than
    /// a row amended one event later.
    ///
    /// The row is inserted only after the process has started **and** the
    /// brief has been delivered, because a table row for a child that never
    /// ran is a rail entry for a run that does not exist.
    ///
    /// # Errors
    ///
    /// [`DelegateError::WrongCapability`] for a proof that is not `agent.spawn`,
    /// [`DelegateError::Brief`] for a malformed or oversized brief, and
    /// [`DelegateError::Child`] when the process cannot start or the brief
    /// cannot be delivered.
    pub fn start(
        admitted: &Admitted,
        subagent: &Subagent,
        brief: &Brief,
        spec: ChildSpec,
        model: Option<&str>,
        table: &mut SubagentTable,
    ) -> Result<ChildRun, DelegateError> {
        if admitted.capability() != SPAWN {
            return Err(DelegateError::WrongCapability {
                found: admitted.capability(),
                wanted: SPAWN,
            });
        }
        let body = brief.render()?;
        let session = SessionId::generate();
        let role = subagent.role();
        let record = RunRecord {
            session,
            role: role.record(),
        };
        let envelope = envelope(role, session, &record, &body);
        let spec = spec
            .env_var("REPLEN_SESSION_ID", session.to_string())
            .env_var("REPLEN_ROLE", role.id().as_str())
            .env_var("REPLEN_PROMPT_FILE", record.role().prompt_file)
            .env_var(
                "REPLEN_PROMPT_VERSION",
                record.role().prompt_version.to_string(),
            )
            .env_var("REPLEN_PROMPT_HASH", record.role().prompt_hash.clone());
        let mut process = process::start(&spec)?;
        process.deliver(&envelope)?;
        // The table is the delegate runtime's own report of the child, so it is
        // written here and not by the caller: the session is the id the caller
        // cannot know before this call, and a run that exists and is not in the
        // table is a rail that draws a turn with no child in it.
        let mut row = SubagentRow::new(role.id().as_str());
        row.model = model.map(str::to_owned);
        row.transcript = Some(session.to_string());
        table.spawn(session, row);
        Ok(ChildRun {
            record,
            process,
            cancelled: false,
            summary_limit: SUMMARY_MAX_BYTES,
        })
    }
}

/// The text the child receives on stdin: who it is, then the brief.
fn envelope(role: &Role, session: SessionId, record: &RunRecord, body: &str) -> String {
    format!(
        "# Delegate\n\nrole: {}\nsession: {}\nprompt: {}@{}\n\n{}",
        role.id(),
        session,
        record.role().prompt_file,
        record.role().prompt_version,
        body
    )
}
