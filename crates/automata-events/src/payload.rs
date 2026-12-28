//! The event vocabulary: one type per fact, one tag per type.
//!
//! The payload is the only part of an event whose shape depends on what
//! happened. It is therefore the only part that has to survive version drift,
//! and the rules below are what make a new fact an additive change rather than
//! a breaking one:
//!
//! 1. **The kind is a string tag, not an enum discriminant.** A row carries
//!    `session.created` in its `kind` column, so a build that has never heard
//!    of `addon.custom` can still read the row: it decodes to
//!    [`Payload::Unknown`], which keeps the tag and the body byte for byte.
//!    Nothing is dropped, and [`Payload::is_known`] lets a caller say so.
//! 2. **Fields are read by name.** A member the reader does not know is
//!    ignored, so a newer writer may add one without breaking an older reader.
//!    A member the reader requires and does not find is a typed refusal: a
//!    silently defaulted count is a wrong count.
//! 3. **The body is canonical JSON.** One spelling per value, so the body is
//!    comparable and hashable (see [`crate::json`]).
//!
//! The tag is `<subject>.<verb>`, both lowercase, and the subject is the thing
//! the fact is about. Adding a fact means adding a variant, a tag and a
//! round-trip test; it does not mean bumping the schema version, because
//! nothing existing changed.

use core::fmt;

use automata_core::{NodeId, PlanId, RunId, SessionId};

use crate::json::Json;

/// The tags this build writes.
///
/// A tag is part of the wire schema: it appears in the log, in an audit entry
/// and in a projection, so it is renamed only by a migration that rewrites
/// history the harness refuses to rewrite. In practice: never.
pub mod kinds {
    /// A session began.
    pub const SESSION_CREATED: &str = "session.created";
    /// A session was reopened.
    pub const SESSION_RESUMED: &str = "session.resumed";
    /// The owner submitted a prompt.
    pub const PROMPT_SUBMITTED: &str = "prompt.submitted";
    /// A model call was issued.
    pub const MODEL_CALL_STARTED: &str = "model_call.started";
    /// A model call returned.
    pub const MODEL_CALL_FINISHED: &str = "model_call.finished";
    /// A tool call was issued.
    pub const TOOL_CALL_STARTED: &str = "tool_call.started";
    /// A tool call returned.
    pub const TOOL_CALL_FINISHED: &str = "tool_call.finished";
    /// One cell's namespace delta: what it added and what it read.
    pub const NAMESPACE_DELTA: &str = "namespace.delta";
    /// A plan item was added to a plan.
    pub const PLAN_ITEM_CREATED: &str = "plan_item.created";
    /// A plan item changed state.
    pub const PLAN_ITEM_TRANSITIONED: &str = "plan_item.transitioned";
    /// Budget was set aside for a run.
    pub const BUDGET_RESERVED: &str = "budget.reserved";
    /// A reservation was settled against what was actually spent.
    pub const BUDGET_SETTLED: &str = "budget.settled";
    /// The context was compacted, and what the compaction kept and dropped was
    /// recorded.
    pub const CONTEXT_COMPACTED: &str = "context.compacted";
    /// A permission was requested.
    pub const PERMISSION_ASKED: &str = "permission.asked";
    /// A permission was decided.
    pub const PERMISSION_ANSWERED: &str = "permission.answered";
    /// A failure was recorded.
    pub const ERROR_RECORDED: &str = "error.recorded";
    /// A credential was used: which provider, from where, and the outcome.
    /// The value is never part of this fact.
    pub const CREDENTIAL_USED: &str = "credential.used";
    /// One clean-room result: a test or a configured linter.
    pub const SKILL_TEST: &str = "skill.test";
    /// One outcome verdict: the model's claim and the harness's own check of it.
    pub const STAT_VERDICT: &str = "stat.verdict";
    /// One subjective judgment: a 1-10 score and the one-line reason for it.
    pub const STAT_SCORE: &str = "stat.score";
    /// A session-end pairwise preference between two approaches the session took.
    pub const STAT_PREFERENCE: &str = "stat.preference";
    /// A session's conversation, saved after a turn for daemon restoration.
    pub const CONVERSATION_SAVED: &str = "conversation.saved";
    /// A kernel namespace snapshot written beside the session log.
    pub const KERNEL_SNAPSHOT: &str = "kernel.snapshot";
    /// One protocol event envelope kept for daemon event-hub reconstruction.
    pub const PROTOCOL_EVENT: &str = "protocol.event";
}

/// Every tag this build knows.
///
/// A tag outside this list decodes to [`Payload::Unknown`] instead of failing.
/// The list and the decode match are kept in step by
/// `every_known_payload_round_trips_through_its_body`: a tag that is missing
/// from either one stops round-tripping.
pub const KNOWN_KINDS: &[&str] = &[
    kinds::SESSION_CREATED,
    kinds::SESSION_RESUMED,
    kinds::PROMPT_SUBMITTED,
    kinds::MODEL_CALL_STARTED,
    kinds::MODEL_CALL_FINISHED,
    kinds::TOOL_CALL_STARTED,
    kinds::TOOL_CALL_FINISHED,
    kinds::NAMESPACE_DELTA,
    kinds::PLAN_ITEM_CREATED,
    kinds::PLAN_ITEM_TRANSITIONED,
    kinds::BUDGET_RESERVED,
    kinds::BUDGET_SETTLED,
    kinds::CONTEXT_COMPACTED,
    kinds::PERMISSION_ASKED,
    kinds::PERMISSION_ANSWERED,
    kinds::ERROR_RECORDED,
    kinds::CREDENTIAL_USED,
    kinds::SKILL_TEST,
    kinds::STAT_VERDICT,
    kinds::STAT_SCORE,
    kinds::STAT_PREFERENCE,
    kinds::CONVERSATION_SAVED,
    kinds::KERNEL_SNAPSHOT,
    kinds::PROTOCOL_EVENT,
];

/// The state of one plan item, as the board defines it.
///
/// Exactly four, and the list is closed: a fifth state is a change to the
/// board, not a string an item may invent.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub enum ItemState {
    /// Ready to be started.
    Open,
    /// Being worked on.
    InProgress,
    /// Worked on, waiting for a verdict.
    InReview,
    /// Done, merged and gated.
    Closed,
}

impl ItemState {
    /// The wire form.
    #[must_use]
    pub const fn as_wire(self) -> &'static str {
        match self {
            ItemState::Open => "open",
            ItemState::InProgress => "in-progress",
            ItemState::InReview => "in-review",
            ItemState::Closed => "closed",
        }
    }

    /// Parse the wire form.
    ///
    /// # Errors
    ///
    /// Returns [`PayloadError::State`] when `text` is not one of the four board
    /// states.
    pub fn parse(text: &str) -> Result<Self, PayloadError> {
        match text {
            "open" => Ok(ItemState::Open),
            "in-progress" => Ok(ItemState::InProgress),
            "in-review" => Ok(ItemState::InReview),
            "closed" => Ok(ItemState::Closed),
            other => Err(PayloadError::State {
                kind: String::from("plan_item.transitioned"),
                value: other.to_owned(),
            }),
        }
    }
}

impl fmt::Display for ItemState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_wire())
    }
}

/// Where a credential came from.
///
/// The three places `SPEC.md` 7.2 allows, in the order resolution tries them.
/// The file path or variable name is part of the fact and is safe to keep: it
/// is where the credential was found, never what it was.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum CredentialSource {
    /// The credentials file, at the path resolution read.
    File {
        /// The file the credential was read from.
        path: String,
    },
    /// The operating system's secret store.
    Keyring,
    /// The environment variable named by the provider entry.
    Environment {
        /// The variable the credential was read from.
        variable: String,
    },
}

impl CredentialSource {
    /// The one-line wire form of the source's kind: `file`, `keyring` or
    /// `environment`.
    #[must_use]
    pub const fn kind(&self) -> &'static str {
        match self {
            CredentialSource::File { .. } => "file",
            CredentialSource::Keyring => "keyring",
            CredentialSource::Environment { .. } => "environment",
        }
    }
}

/// How a credential resolution ended.
///
/// A closed set, because the audit fact has exactly three outcomes: the run
/// used a value, a source refused the resolution, or a source produced an
/// empty value. The value itself is not an outcome and is never recorded.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub enum CredentialOutcome {
    /// A value resolved and the run used it.
    Used,
    /// A source answered wrongly - a loose mode, a foreign owner, a malformed
    /// file - and the resolution was refused.
    Refused,
    /// A source produced an empty value, which cannot be a credential.
    Empty,
}

impl CredentialOutcome {
    /// The wire form.
    #[must_use]
    pub const fn as_wire(self) -> &'static str {
        match self {
            CredentialOutcome::Used => "used",
            CredentialOutcome::Refused => "refused",
            CredentialOutcome::Empty => "empty",
        }
    }

    /// Parse the wire form.
    fn parse(text: &str) -> Option<Self> {
        match text {
            "used" => Some(CredentialOutcome::Used),
            "refused" => Some(CredentialOutcome::Refused),
            "empty" => Some(CredentialOutcome::Empty),
            _ => None,
        }
    }
}

impl fmt::Display for CredentialOutcome {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_wire())
    }
}

/// The status of one clean-room result, as `skill.test` records it.
///
/// The four words are the clean room's `TestStatus` wire forms: `pass`, `fail`,
/// `error`, `skipped`. `pass` is the only status that leaves a suite clean; a
/// skip is not a pass.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub enum SkillTestStatus {
    /// The test returned, or the linter exited zero.
    Pass,
    /// The test raised an assertion, or the linter reported a finding.
    Fail,
    /// The result could not complete: a timeout, or an exception that is not an
    /// assertion.
    Error,
    /// The result did not run because its tool is missing.
    Skipped,
}

impl SkillTestStatus {
    /// The wire form.
    #[must_use]
    pub const fn as_wire(self) -> &'static str {
        match self {
            SkillTestStatus::Pass => "pass",
            SkillTestStatus::Fail => "fail",
            SkillTestStatus::Error => "error",
            SkillTestStatus::Skipped => "skipped",
        }
    }

    /// Parse the wire form.
    fn parse(text: &str) -> Option<Self> {
        match text {
            "pass" => Some(SkillTestStatus::Pass),
            "fail" => Some(SkillTestStatus::Fail),
            "error" => Some(SkillTestStatus::Error),
            "skipped" => Some(SkillTestStatus::Skipped),
            _ => None,
        }
    }
}

impl fmt::Display for SkillTestStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_wire())
    }
}

/// Which half of a clean-room run produced one `skill.test` result.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub enum SkillTestSuite {
    /// A test the room's fresh interpreter ran.
    Tests,
    /// A configured linter that ran over the private copy.
    Linters,
}

impl SkillTestSuite {
    /// The wire form.
    #[must_use]
    pub const fn as_wire(self) -> &'static str {
        match self {
            SkillTestSuite::Tests => "tests",
            SkillTestSuite::Linters => "linters",
        }
    }

    /// Parse the wire form.
    fn parse(text: &str) -> Option<Self> {
        match text {
            "tests" => Some(SkillTestSuite::Tests),
            "linters" => Some(SkillTestSuite::Linters),
            _ => None,
        }
    }
}

impl fmt::Display for SkillTestSuite {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_wire())
    }
}

/// Why one `skill.test` result did not pass.
///
/// The code and class are the clean room's `TestRefusal`'s, recorded so a
/// projection can answer without re-running the room. `bound_ms` is present
/// only for a timeout: it is the bound the result exceeded, and the message
/// carries the same number in prose.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct SkillTestRefusal {
    /// The stable code, from `docs/errors.md`.
    pub code: String,
    /// The error class, from `docs/errors.md`.
    pub class: String,
    /// One printable-ASCII line.
    pub message: String,
    /// The bound a timeout exceeded, in whole milliseconds.
    pub bound_ms: Option<u64>,
}

/// What one cell bound a new name to.
///
/// Two kinds, and the split is the one a reader acts on: a constant is a value,
/// a function is something the next cell can call. A class is callable and is
/// `function` here - the namespace after the cell cannot tell a `def` from a
/// `class` either, so the record does not claim to.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub enum NamespaceBindingKind {
    /// A value the cell cannot call.
    Constant,
    /// Something callable: a function, a lambda or a class.
    Function,
}

impl NamespaceBindingKind {
    /// The wire form.
    #[must_use]
    pub const fn as_wire(self) -> &'static str {
        match self {
            Self::Constant => "constant",
            Self::Function => "function",
        }
    }

    /// The kind a wire string names, or `None` for one this build refuses.
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "constant" => Some(Self::Constant),
            "function" => Some(Self::Function),
            _ => None,
        }
    }
}

impl fmt::Display for NamespaceBindingKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_wire())
    }
}

/// One name a cell added, and what it bound the name to.
///
/// A name and a kind, and nothing else: the value a name holds can be a
/// credential, and this record is a durable copy of whatever it carries. There is
/// deliberately no member for a value, a repr or a source line, and the type is
/// where that is decided rather than a writer's care.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct NamespaceBinding {
    /// The name, as the cell spelled it.
    pub name: String,
    /// What the binding is.
    pub kind: NamespaceBindingKind,
}

/// One fact.
///
/// Every variant is a struct-like variant rather than a tuple, because the
/// field name is part of the wire schema and a positional argument list makes
/// two identifiers of the same type swappable at the call site.
#[derive(Clone, PartialEq, Eq, Debug)]
#[non_exhaustive]
pub enum Payload {
    /// A session began, with the title it was given.
    SessionCreated {
        /// The session.
        session: SessionId,
        /// What it is about, in the owner's words.
        title: String,
    },
    /// A session was reopened after the daemon or the client went away.
    SessionResumed {
        /// The session.
        session: SessionId,
    },
    /// The owner submitted a prompt.
    PromptSubmitted {
        /// The session it belongs to.
        session: SessionId,
        /// The run it starts or continues.
        run: RunId,
        /// The prompt text, verbatim.
        text: String,
    },
    /// A model call was issued.
    ModelCallStarted {
        /// The run that issued it.
        run: RunId,
        /// The provider, as configured.
        provider: String,
        /// The model id, as the provider spells it.
        model: String,
    },
    /// A model call returned.
    ModelCallFinished {
        /// The run that issued it.
        run: RunId,
        /// The provider, as configured.
        provider: String,
        /// The model id, as the provider spells it.
        model: String,
        /// Prompt tokens, as the provider reported them.
        input_tokens: u64,
        /// Completion tokens, reasoning included.
        output_tokens: u64,
        /// Why the call ended, in the provider's vocabulary.
        stop_reason: String,
    },
    /// A tool call was issued.
    ToolCallStarted {
        /// The run that issued it.
        run: RunId,
        /// The tool name.
        tool: String,
        /// The arguments, as the digest that was sent.
        arguments: String,
    },
    /// A tool call returned.
    ToolCallFinished {
        /// The run that issued it.
        run: RunId,
        /// The tool name.
        tool: String,
        /// Whether it succeeded.
        ok: bool,
        /// A one-line summary. The output itself is an artifact, not an event.
        summary: String,
    },
    /// One cell's namespace delta: the names it added and the earlier names it
    /// read.
    ///
    /// One fact per cell, and it belongs in the session's existing log rather
    /// than a second store, because only the interpreter can observe it: the
    /// names a cell bound that were not bound before it, each with the kind of
    /// the binding that survived, and the earlier names the cell loaded.
    /// `hidden` is how many names the report dropped, so a bounded record never
    /// reads as a complete one. `H9.2i` writes this row; nothing appends it
    /// yet.
    ///
    /// The read set is what the cell's own statements load, read from the
    /// compiled AST. It is not a call graph: "the cell read `helper`" is a fact
    /// this record states and "the cell called `helper` twice" is one it does
    /// not. It is syntactic rather than a record of what ran - a name on a
    /// branch that never executed is listed, and an augmented assignment is not
    /// a load - so a deferred body this cell itself calls or iterates is a known
    /// under-approximation, which `crates/automata-kernel/PROTOCOL.md` names.
    NamespaceDelta {
        /// The session whose log holds the fact.
        session: SessionId,
        /// The run the cell belongs to.
        run: RunId,
        /// The kernel's cell id, as the `done` frame named it.
        cell: String,
        /// The names that were not bound before the cell.
        added: Vec<NamespaceBinding>,
        /// The names bound before the cell that the cell read.
        read: Vec<String>,
        /// How many names the caps on `added` and `read` dropped.
        hidden: u64,
    },
    /// A plan item was added to a plan.
    PlanItemCreated {
        /// The plan.
        plan: PlanId,
        /// The item.
        node: NodeId,
        /// What the item is for.
        title: String,
    },
    /// A plan item changed state.
    PlanItemTransitioned {
        /// The plan.
        plan: PlanId,
        /// The item.
        node: NodeId,
        /// The state it left. Carried so a projection can refuse a stale
        /// transition instead of applying one twice.
        from: ItemState,
        /// The state it entered.
        to: ItemState,
    },
    /// Budget was set aside for a run.
    BudgetReserved {
        /// The session whose budget it comes from.
        session: SessionId,
        /// The run it is for.
        run: RunId,
        /// The amount, in weighted tokens.
        amount: u64,
    },
    /// A reservation was settled against what was actually spent.
    BudgetSettled {
        /// The session whose budget it comes from.
        session: SessionId,
        /// The run it was for.
        run: RunId,
        /// The amount released from the reservation.
        reserved: u64,
        /// What the run actually spent. May exceed `reserved`: an overrun is
        /// recorded, not refused.
        actual: u64,
    },
    /// The context was compacted.
    ///
    /// The fields are the ones `automata-context`'s `Boundary` carries: the record a
    /// compaction leaves is a fact, not a silent truncation, so what was
    /// dropped, elided and kept is in the log rather than only in a process's
    /// memory. A transcript draws `kept` and `dropped`; the rest is what makes
    /// the boundary auditable.
    ContextCompacted {
        /// The session whose context was compacted.
        session: SessionId,
        /// How many messages left the transcript.
        dropped: u64,
        /// How many tool results were replaced by a one-line marker.
        elided: u64,
        /// How many bytes of tool output the elision withheld.
        bytes_withheld: u64,
        /// The identifiers the compacted conversation still carries.
        kept: Vec<String>,
        /// The identifiers the summary had dropped and the check put back.
        restored: Vec<String>,
        /// The identifiers that left the conversation and were not put back.
        lost: Vec<String>,
        /// How many identifiers the cap withheld.
        identifiers_withheld: u64,
        /// How many lines of the summary the history share could not hold.
        summary_lines_withheld: u64,
    },
    /// A historical permission request.
    ///
    /// No producer emits this after interactive permissions were removed; it
    /// is decoded so an existing session log still replays.
    PermissionAsked {
        /// The session that asked.
        session: SessionId,
        /// The run that asked.
        run: RunId,
        /// The tool the permission is for.
        tool: String,
        /// Why it is needed, in the requester's words.
        reason: String,
    },
    /// A historical permission decision.
    ///
    /// No producer emits this after interactive permissions were removed; it
    /// is decoded so an existing session log still replays.
    PermissionAnswered {
        /// The session that asked.
        session: SessionId,
        /// The run that asked.
        run: RunId,
        /// The tool the permission is for.
        tool: String,
        /// Whether it was granted.
        allowed: bool,
    },
    /// A failure was recorded.
    ErrorRecorded {
        /// The session it belongs to.
        session: SessionId,
        /// The run it interrupted, when there was one.
        run: Option<RunId>,
        /// The failure's own spelling, exactly as the failure answered it.
        ///
        /// A `String` that may hold either of two kinds of answer, and a client
        /// branches on the string rather than assuming either. One is operator
        /// vocabulary the field may carry - `agent.retries_exhausted`, the
        /// ledger's `zero-reservation` - which `ErrorCode::parse` answers `None`
        /// for the operator spellings, because no such name is a row of the
        /// closed set. The other is a closed-set code the field may carry too,
        /// which `ErrorCode::parse` answers `Some` for - `provider.*`,
        /// `kernel.*`, `sandbox.*`, `internal.*` and `protocol.*` - because the
        /// daemon's `fail_run` and `refuse_wake` publish rows outright. Nothing
        /// validates this field on its way in or out. `docs/protocol.md`'s
        /// `failures[].code` row and `docs/errors.md`, "Surfaces that are not
        /// the model's", say the same.
        code: String,
        /// What happened, in the words of whoever saw it.
        message: String,
    },
    /// A credential was used: which provider, from where, and the outcome.
    ///
    /// This is the audit fact `SPEC.md` 7.2 asks for. It has no member for the
    /// value, a prefix of it or its length, because the event store is an
    /// artifact and an audit line that carried a secret would be a durable
    /// copy of one.
    CredentialUsed {
        /// The run that used the credential.
        run: RunId,
        /// The provider the credential belongs to, as configured.
        provider: String,
        /// Where the credential came from.
        source: CredentialSource,
        /// How the resolution ended.
        outcome: CredentialOutcome,
    },
    /// One clean-room result: a test or a configured linter.
    ///
    /// One result is one event, so a suite of three tests and one linter is
    /// four `skill.test` facts in the session's existing log. The event names
    /// the draft it ran, which half of the room produced the result, the
    /// result's own name, its status, its duration in whole milliseconds, and
    /// the typed refusal when it did not pass.
    SkillTest {
        /// The session whose log holds the fact.
        session: SessionId,
        /// The draft the room ran.
        skill: String,
        /// Whether a test or a linter produced the result.
        suite: SkillTestSuite,
        /// The `file::function` label, or the linter's name.
        name: String,
        /// Whether the result passed, failed, errored or was skipped.
        status: SkillTestStatus,
        /// How long the result took, in whole milliseconds.
        duration_ms: u64,
        /// The typed refusal when the result did not pass.
        refusal: Option<SkillTestRefusal>,
    },
    /// One outcome verdict: the model's claim and the harness's own check of it.
    ///
    /// The claim and the check are two members, not one, because the whole
    /// point of the fact is what they say when they disagree: a model that
    /// believed it had succeeded and had not is the most valuable datum here,
    /// and a single `ok` could not carry it. `evidence` is the one-line
    /// description of what the harness checked - the exit status, the artifact
    /// path, the test name - so a reader can re-run the check.
    StatVerdict {
        /// The session whose log holds the fact.
        session: SessionId,
        /// The run the verdict belongs to.
        run: RunId,
        /// The outcome's name, as the model wrote it.
        label: String,
        /// What the model claimed happened.
        claim: bool,
        /// What the harness's own check found.
        check: bool,
        /// What was checked, as `kind:detail` - the evidence, not a prose excuse.
        evidence: String,
    },
    /// One subjective judgment: a 1-10 score and the one-line reason for it.
    ///
    /// The score is kept but demoted: it is data the report reads, never a
    /// running average that enters the context and flatters the session. It is
    /// stored only with its reason, and the projection's predictive test is what
    /// decides whether it earns its place.
    StatScore {
        /// The session whose log holds the fact.
        session: SessionId,
        /// The run the score belongs to.
        run: RunId,
        /// The score itself, from 1 to 10.
        value: u64,
        /// The one-line reason, required.
        why: String,
    },
    /// A session-end pairwise preference between two approaches the session took.
    ///
    /// A pairwise comparison is far more stable than an absolute number, and the
    /// session has the real alternatives to compare. `chosen` names one of the
    /// two, so the fact is never a free-floating ranking.
    StatPreference {
        /// The session whose log holds the fact.
        session: SessionId,
        /// The run the preference was recorded for.
        run: RunId,
        /// The first approach the session took.
        left: String,
        /// The second approach the session took.
        right: String,
        /// Which of the two needed fewer calls: `left` or `right`.
        chosen: String,
    },
    /// A session's conversation, serialized as JSON after one turn.
    ConversationSaved {
        /// The session.
        session: SessionId,
        /// The run whose turn finished.
        run: RunId,
        /// The serialized conversation messages.
        messages: String,
    },
    /// A kernel namespace snapshot written beside the session's event log.
    KernelSnapshot {
        /// The session.
        session: SessionId,
        /// The run whose turn wrote the snapshot.
        run: RunId,
        /// The snapshot file path.
        path: String,
        /// The file identity (`device:inode`) the runtime reported.
        identity: String,
    },
    /// One protocol event envelope kept for event-hub backlog reconstruction.
    ProtocolEvent {
        /// The session the envelope belongs to.
        session: SessionId,
        /// The hub cursor the envelope was assigned.
        seq: u64,
        /// The protocol event kind.
        kind: String,
        /// The JSON-encoded event payload.
        data: String,
    },
    /// A kind this build does not know, kept exactly as it was read.
    ///
    /// This variant is the forward-compatibility guarantee. It is never
    /// written by the vocabulary, only by a store appending a payload it was
    /// handed, and it always round-trips.
    Unknown {
        /// The tag, verbatim.
        kind: String,
        /// The body, verbatim. Not parsed, not re-rendered.
        body: String,
    },
}

impl Payload {
    /// The tag.
    #[must_use]
    pub fn kind(&self) -> &str {
        match self {
            Payload::SessionCreated { .. } => kinds::SESSION_CREATED,
            Payload::SessionResumed { .. } => kinds::SESSION_RESUMED,
            Payload::PromptSubmitted { .. } => kinds::PROMPT_SUBMITTED,
            Payload::ModelCallStarted { .. } => kinds::MODEL_CALL_STARTED,
            Payload::ModelCallFinished { .. } => kinds::MODEL_CALL_FINISHED,
            Payload::ToolCallStarted { .. } => kinds::TOOL_CALL_STARTED,
            Payload::ToolCallFinished { .. } => kinds::TOOL_CALL_FINISHED,
            Payload::NamespaceDelta { .. } => kinds::NAMESPACE_DELTA,
            Payload::PlanItemCreated { .. } => kinds::PLAN_ITEM_CREATED,
            Payload::PlanItemTransitioned { .. } => kinds::PLAN_ITEM_TRANSITIONED,
            Payload::BudgetReserved { .. } => kinds::BUDGET_RESERVED,
            Payload::BudgetSettled { .. } => kinds::BUDGET_SETTLED,
            Payload::ContextCompacted { .. } => kinds::CONTEXT_COMPACTED,
            Payload::PermissionAsked { .. } => kinds::PERMISSION_ASKED,
            Payload::PermissionAnswered { .. } => kinds::PERMISSION_ANSWERED,
            Payload::ErrorRecorded { .. } => kinds::ERROR_RECORDED,
            Payload::CredentialUsed { .. } => kinds::CREDENTIAL_USED,
            Payload::SkillTest { .. } => kinds::SKILL_TEST,
            Payload::StatVerdict { .. } => kinds::STAT_VERDICT,
            Payload::StatScore { .. } => kinds::STAT_SCORE,
            Payload::StatPreference { .. } => kinds::STAT_PREFERENCE,
            Payload::ConversationSaved { .. } => kinds::CONVERSATION_SAVED,
            Payload::KernelSnapshot { .. } => kinds::KERNEL_SNAPSHOT,
            Payload::ProtocolEvent { .. } => kinds::PROTOCOL_EVENT,
            Payload::Unknown { kind, .. } => kind,
        }
    }

    /// Whether this build understands the kind.
    #[must_use]
    pub fn is_known(&self) -> bool {
        !matches!(self, Payload::Unknown { .. })
    }

    /// Whether this event may start a causation chain.
    ///
    /// Exactly one fact has no cause: a session being created. Everything else
    /// is caused by something, and the store refuses an append that says
    /// otherwise, because an event with no cause is an event an audit cannot
    /// explain. An unknown kind is treated as caused: this build cannot know
    /// what a newer one meant, so it must not invent a root.
    #[must_use]
    pub fn may_root(&self) -> bool {
        matches!(self, Payload::SessionCreated { .. })
    }

    /// The session this fact is about, when it names one.
    #[must_use]
    pub fn session(&self) -> Option<SessionId> {
        match self {
            Payload::SessionCreated { session, .. }
            | Payload::SessionResumed { session }
            | Payload::PromptSubmitted { session, .. }
            | Payload::BudgetReserved { session, .. }
            | Payload::BudgetSettled { session, .. }
            | Payload::ContextCompacted { session, .. }
            | Payload::PermissionAsked { session, .. }
            | Payload::PermissionAnswered { session, .. }
            | Payload::ErrorRecorded { session, .. }
            | Payload::NamespaceDelta { session, .. }
            | Payload::SkillTest { session, .. }
            | Payload::StatVerdict { session, .. }
            | Payload::StatScore { session, .. }
            | Payload::StatPreference { session, .. }
            | Payload::ConversationSaved { session, .. }
            | Payload::KernelSnapshot { session, .. }
            | Payload::ProtocolEvent { session, .. } => Some(*session),
            Payload::ModelCallStarted { .. }
            | Payload::ModelCallFinished { .. }
            | Payload::ToolCallStarted { .. }
            | Payload::ToolCallFinished { .. }
            | Payload::PlanItemCreated { .. }
            | Payload::PlanItemTransitioned { .. }
            | Payload::CredentialUsed { .. }
            | Payload::Unknown { .. } => None,
        }
    }

    /// The run this fact is about, when it names one.
    #[must_use]
    pub fn run(&self) -> Option<RunId> {
        match self {
            Payload::PromptSubmitted { run, .. }
            | Payload::ModelCallStarted { run, .. }
            | Payload::ModelCallFinished { run, .. }
            | Payload::ToolCallStarted { run, .. }
            | Payload::ToolCallFinished { run, .. }
            | Payload::BudgetReserved { run, .. }
            | Payload::BudgetSettled { run, .. }
            | Payload::PermissionAsked { run, .. }
            | Payload::PermissionAnswered { run, .. }
            | Payload::NamespaceDelta { run, .. }
            | Payload::CredentialUsed { run, .. }
            | Payload::StatVerdict { run, .. }
            | Payload::StatScore { run, .. }
            | Payload::StatPreference { run, .. }
            | Payload::ConversationSaved { run, .. }
            | Payload::KernelSnapshot { run, .. } => Some(*run),
            Payload::ErrorRecorded { run, .. } => *run,
            Payload::SessionCreated { .. }
            | Payload::SessionResumed { .. }
            | Payload::ContextCompacted { .. }
            | Payload::PlanItemCreated { .. }
            | Payload::PlanItemTransitioned { .. }
            | Payload::SkillTest { .. }
            | Payload::ProtocolEvent { .. }
            | Payload::Unknown { .. } => None,
        }
    }

    /// The body, as the bytes that go in the `payload` column.
    ///
    /// A known kind renders canonical JSON. An unknown kind returns the bytes
    /// it was read from, unchanged, because re-rendering something this build
    /// does not understand is exactly how data gets lost.
    #[must_use]
    pub fn body(&self) -> String {
        match self {
            Payload::Unknown { body, .. } => body.clone(),
            // The audit's source is a nested object, so its body is rendered
            // here rather than through the flat `to_json` table.
            Payload::CredentialUsed {
                run,
                provider,
                source,
                outcome,
            } => credential_used_json(*run, provider, source, *outcome).to_text(),
            known => known.to_json().to_text(),
        }
    }

    fn to_json(&self) -> Json {
        match self {
            Payload::SessionCreated { session, title } => session_created_json(*session, title),
            Payload::SessionResumed { session } => session_resumed_json(*session),
            Payload::PromptSubmitted { session, run, text } => {
                prompt_submitted_json(*session, *run, text)
            }
            Payload::ModelCallStarted {
                run,
                provider,
                model,
            } => model_call_started_json(*run, provider, model),
            Payload::ModelCallFinished {
                run,
                provider,
                model,
                input_tokens,
                output_tokens,
                stop_reason,
            } => model_call_finished_json(
                *run,
                provider,
                model,
                *input_tokens,
                *output_tokens,
                stop_reason,
            ),
            Payload::ToolCallStarted {
                run,
                tool,
                arguments,
            } => tool_call_started_json(*run, tool, arguments),
            Payload::ToolCallFinished {
                run,
                tool,
                ok,
                summary,
            } => tool_call_finished_json(*run, tool, *ok, summary),
            Payload::NamespaceDelta { .. } => self.namespace_delta_body(),
            Payload::PlanItemCreated { plan, node, title } => {
                plan_item_created_json(*plan, *node, title)
            }
            Payload::PlanItemTransitioned {
                plan,
                node,
                from,
                to,
            } => plan_item_transitioned_json(*plan, *node, *from, *to),
            Payload::BudgetReserved {
                session,
                run,
                amount,
            } => budget_reserved_json(*session, *run, *amount),
            Payload::BudgetSettled {
                session,
                run,
                reserved,
                actual,
            } => budget_settled_json(*session, *run, *reserved, *actual),
            Payload::ContextCompacted { .. } => self.context_compacted_body(),
            Payload::PermissionAsked {
                session,
                run,
                tool,
                reason,
            } => permission_asked_json(*session, *run, tool, reason),
            Payload::PermissionAnswered {
                session,
                run,
                tool,
                allowed,
            } => permission_answered_json(*session, *run, tool, *allowed),
            Payload::ErrorRecorded {
                session,
                run,
                code,
                message,
            } => error_recorded_json(*session, *run, code, message),
            Payload::SkillTest { .. } => self.skill_test_body(),
            Payload::StatVerdict { .. } => self.stat_verdict_body(),
            Payload::StatScore { .. } => self.stat_score_body(),
            Payload::StatPreference { .. } => self.stat_preference_body(),
            Payload::ConversationSaved {
                session,
                run,
                messages,
            } => conversation_saved_json(*session, *run, messages),
            Payload::KernelSnapshot {
                session,
                run,
                path,
                identity,
            } => kernel_snapshot_json(*session, *run, path, identity),
            Payload::ProtocolEvent {
                session,
                seq,
                kind,
                data,
            } => protocol_event_json(*session, *seq, kind, data),
            // `body` renders the credential audit, whose source is nested.
            Payload::CredentialUsed { .. } | Payload::Unknown { .. } => Json::Null,
        }
    }

    /// The `skill.test` body, from the one variant that carries it.
    ///
    /// A separate method rather than an arm because the seven fields the fact
    /// names would push [`Payload::to_json`] past the lint's line bound. The
    /// `_` arm is unreachable: `to_json` calls this only for
    /// [`Payload::SkillTest`], and the match is exhaustive here so a new field
    /// is a compile error rather than a dropped one.
    fn skill_test_body(&self) -> Json {
        let Payload::SkillTest {
            session,
            skill,
            suite,
            name,
            status,
            duration_ms,
            refusal,
        } = self
        else {
            return Json::Null;
        };
        skill_test_json(
            *session,
            skill,
            *suite,
            name,
            *status,
            *duration_ms,
            refusal.as_ref(),
        )
    }

    /// The `context.compacted` body, from the one variant that carries it.
    ///
    /// A separate method for the reason [`Payload::skill_test_body`] is one: the
    /// nine fields would push [`Payload::to_json`] past the lint's line bound, and
    /// the `_` arm is unreachable because `to_json` calls this only for
    /// [`Payload::ContextCompacted`]. The match here is exhaustive, so a new field
    /// is a compile error rather than a dropped one.
    fn context_compacted_body(&self) -> Json {
        let Payload::ContextCompacted {
            session,
            dropped,
            elided,
            bytes_withheld,
            kept,
            restored,
            lost,
            identifiers_withheld,
            summary_lines_withheld,
        } = self
        else {
            return Json::Null;
        };
        Json::object([
            ("session", Json::text(session.to_string())),
            ("dropped", Json::int(*dropped)),
            ("elided", Json::int(*elided)),
            ("bytes_withheld", Json::int(*bytes_withheld)),
            ("kept", texts(kept)),
            ("restored", texts(restored)),
            ("lost", texts(lost)),
            ("identifiers_withheld", Json::int(*identifiers_withheld)),
            ("summary_lines_withheld", Json::int(*summary_lines_withheld)),
        ])
    }

    /// The `namespace.delta` body, from the one variant that carries it.
    fn namespace_delta_body(&self) -> Json {
        let Payload::NamespaceDelta {
            session,
            run,
            cell,
            added,
            read,
            hidden,
        } = self
        else {
            return Json::Null;
        };
        namespace_delta_json(*session, *run, cell, added, read, *hidden)
    }

    /// The `stat.verdict` body, from the one variant that carries it.
    ///
    /// A separate method for the reason [`Payload::skill_test_body`] is one: the
    /// six fields would push [`Payload::to_json`] past the lint's line bound, and
    /// the `_` arm is unreachable because `to_json` calls this only for
    /// [`Payload::StatVerdict`]. The match is exhaustive, so a new field is a
    /// compile error rather than a dropped one.
    fn stat_verdict_body(&self) -> Json {
        let Payload::StatVerdict {
            session,
            run,
            label,
            claim,
            check,
            evidence,
        } = self
        else {
            return Json::Null;
        };
        stat_verdict_json(*session, *run, label, *claim, *check, evidence)
    }

    /// The `stat.score` body, from the one variant that carries it.
    fn stat_score_body(&self) -> Json {
        let Payload::StatScore {
            session,
            run,
            value,
            why,
        } = self
        else {
            return Json::Null;
        };
        stat_score_json(*session, *run, *value, why)
    }

    /// The `stat.preference` body, from the one variant that carries it.
    fn stat_preference_body(&self) -> Json {
        let Payload::StatPreference {
            session,
            run,
            left,
            right,
            chosen,
        } = self
        else {
            return Json::Null;
        };
        stat_preference_json(*session, *run, left, right, chosen)
    }

    /// Decode a row: the tag from the `kind` column, the body from `payload`.
    ///
    /// A tag this build does not know is not an error. It becomes
    /// [`Payload::Unknown`] and keeps both halves. A known tag with a body that
    /// does not match is an error, because guessing would produce a fact that
    /// was never recorded.
    ///
    /// # Errors
    ///
    /// Returns [`PayloadError`] when `kind` is known and `body` does not match
    /// it: not canonical JSON, not an object, a required member absent or of
    /// the wrong shape, an identifier that does not parse, or a state outside
    /// the board.
    pub fn decode(kind: &str, body: &str) -> Result<Payload, PayloadError> {
        if !KNOWN_KINDS.contains(&kind) {
            return Ok(Payload::Unknown {
                kind: kind.to_owned(),
                body: body.to_owned(),
            });
        }
        let parsed = Json::parse(body).map_err(|error| PayloadError::Malformed {
            kind: kind.to_owned(),
            detail: error.to_string(),
        })?;
        let fields = Fields::new(kind, &parsed)?;
        let Some(payload) = fields.payload()? else {
            // Unreachable: `KNOWN_KINDS` and `Fields::payload`'s arms are the
            // same list, and a test holds them together. Kept so a tag that
            // names one and not the other still keeps its bytes.
            return Ok(Payload::Unknown {
                kind: kind.to_owned(),
                body: body.to_owned(),
            });
        };
        Ok(payload)
    }
}

/// Render a list of strings as a JSON array.
///
/// An array is the one place where order is data, and [`Json::Array`] keeps it.
fn texts(values: &[String]) -> Json {
    Json::Array(
        values
            .iter()
            .map(|value| Json::text(value.as_str()))
            .collect(),
    )
}

/// Render `session.created`: the session and the title it was given.
fn session_created_json(session: SessionId, title: &str) -> Json {
    Json::object([
        ("session", Json::text(session.to_string())),
        ("title", Json::text(title)),
    ])
}

/// Render `session.resumed`: the session that came back.
fn session_resumed_json(session: SessionId) -> Json {
    Json::object([("session", Json::text(session.to_string()))])
}

/// Render `prompt.submitted`: the session, the run and the prompt text.
fn prompt_submitted_json(session: SessionId, run: RunId, text: &str) -> Json {
    Json::object([
        ("session", Json::text(session.to_string())),
        ("run", Json::text(run.to_string())),
        ("text", Json::text(text)),
    ])
}

/// Render `model_call.started`: the run, the provider and the model.
fn model_call_started_json(run: RunId, provider: &str, model: &str) -> Json {
    Json::object([
        ("run", Json::text(run.to_string())),
        ("provider", Json::text(provider)),
        ("model", Json::text(model)),
    ])
}

/// Render `model_call.finished`: the run, the model and the token counts.
fn model_call_finished_json(
    run: RunId,
    provider: &str,
    model: &str,
    input_tokens: u64,
    output_tokens: u64,
    stop_reason: &str,
) -> Json {
    Json::object([
        ("run", Json::text(run.to_string())),
        ("provider", Json::text(provider)),
        ("model", Json::text(model)),
        ("input_tokens", Json::int(input_tokens)),
        ("output_tokens", Json::int(output_tokens)),
        ("stop_reason", Json::text(stop_reason)),
    ])
}

/// Render `tool_call.started`: the run, the tool and the arguments digest.
fn tool_call_started_json(run: RunId, tool: &str, arguments: &str) -> Json {
    Json::object([
        ("run", Json::text(run.to_string())),
        ("tool", Json::text(tool)),
        ("arguments", Json::text(arguments)),
    ])
}

/// Render `tool_call.finished`: the run, the tool and the one-line summary.
fn tool_call_finished_json(run: RunId, tool: &str, ok: bool, summary: &str) -> Json {
    Json::object([
        ("run", Json::text(run.to_string())),
        ("tool", Json::text(tool)),
        ("ok", Json::bool(ok)),
        ("summary", Json::text(summary)),
    ])
}

/// Render `namespace.delta`: the cell, the names it added and the ones it read.
///
/// A name and a kind per entry, and no member for a value anywhere: the whole
/// point of the record is that it can be kept.
fn namespace_delta_json(
    session: SessionId,
    run: RunId,
    cell: &str,
    added: &[NamespaceBinding],
    read: &[String],
    hidden: u64,
) -> Json {
    Json::object([
        ("session", Json::text(session.to_string())),
        ("run", Json::text(run.to_string())),
        ("cell", Json::text(cell)),
        (
            "added",
            Json::Array(added.iter().map(namespace_binding_json).collect()),
        ),
        ("read", texts(read)),
        ("hidden", Json::int(hidden)),
    ])
}

/// Render one `namespace.delta` entry: a name and its kind.
fn namespace_binding_json(binding: &NamespaceBinding) -> Json {
    Json::object([
        ("name", Json::text(binding.name.as_str())),
        ("kind", Json::text(binding.kind.as_wire())),
    ])
}

/// Render `plan_item.created`: the plan, the item and its title.
fn plan_item_created_json(plan: PlanId, node: NodeId, title: &str) -> Json {
    Json::object([
        ("plan", Json::text(plan.to_string())),
        ("node", Json::text(node.to_string())),
        ("title", Json::text(title)),
    ])
}

/// Render `plan_item.transitioned`: the plan, the item and the two states.
fn plan_item_transitioned_json(plan: PlanId, node: NodeId, from: ItemState, to: ItemState) -> Json {
    Json::object([
        ("plan", Json::text(plan.to_string())),
        ("node", Json::text(node.to_string())),
        ("from", Json::text(from.as_wire())),
        ("to", Json::text(to.as_wire())),
    ])
}

/// Render `budget.reserved`: the session, the run and the amount.
fn budget_reserved_json(session: SessionId, run: RunId, amount: u64) -> Json {
    Json::object([
        ("session", Json::text(session.to_string())),
        ("run", Json::text(run.to_string())),
        ("amount", Json::int(amount)),
    ])
}

/// Render `budget.settled`: the session, the run and both amounts.
fn budget_settled_json(session: SessionId, run: RunId, reserved: u64, actual: u64) -> Json {
    Json::object([
        ("session", Json::text(session.to_string())),
        ("run", Json::text(run.to_string())),
        ("reserved", Json::int(reserved)),
        ("actual", Json::int(actual)),
    ])
}

/// Render `permission.asked`: the session, the run and the tool's reason.
fn permission_asked_json(session: SessionId, run: RunId, tool: &str, reason: &str) -> Json {
    Json::object([
        ("session", Json::text(session.to_string())),
        ("run", Json::text(run.to_string())),
        ("tool", Json::text(tool)),
        ("reason", Json::text(reason)),
    ])
}

/// Render `permission.answered`: the session, the run and the decision.
fn permission_answered_json(session: SessionId, run: RunId, tool: &str, allowed: bool) -> Json {
    Json::object([
        ("session", Json::text(session.to_string())),
        ("run", Json::text(run.to_string())),
        ("tool", Json::text(tool)),
        ("allowed", Json::bool(allowed)),
    ])
}

/// Render `conversation.saved`: the session, run and serialized messages.
fn conversation_saved_json(session: SessionId, run: RunId, messages: &str) -> Json {
    Json::object([
        ("session", Json::text(session.to_string())),
        ("run", Json::text(run.to_string())),
        ("messages", Json::text(messages)),
    ])
}

/// Render `kernel.snapshot`: the session, run, file path and identity.
fn kernel_snapshot_json(session: SessionId, run: RunId, path: &str, identity: &str) -> Json {
    Json::object([
        ("session", Json::text(session.to_string())),
        ("run", Json::text(run.to_string())),
        ("path", Json::text(path)),
        ("identity", Json::text(identity)),
    ])
}

/// Render `protocol.event`: the session, cursor, kind and raw payload JSON.
fn protocol_event_json(session: SessionId, seq: u64, kind: &str, data: &str) -> Json {
    Json::object([
        ("session", Json::text(session.to_string())),
        ("seq", Json::int(seq)),
        ("kind", Json::text(kind)),
        ("data", Json::text(data)),
    ])
}

/// Render `error.recorded`: the session, the optional run and the failure.
fn error_recorded_json(session: SessionId, run: Option<RunId>, code: &str, message: &str) -> Json {
    Json::object([
        ("session", Json::text(session.to_string())),
        (
            "run",
            run.map_or(Json::Null, |run| Json::text(run.to_string())),
        ),
        ("code", Json::text(code)),
        ("message", Json::text(message)),
    ])
}

/// Render `skill.test`: the session, the draft, the result and its refusal.
fn skill_test_json(
    session: SessionId,
    skill: &str,
    suite: SkillTestSuite,
    name: &str,
    status: SkillTestStatus,
    duration_ms: u64,
    refusal: Option<&SkillTestRefusal>,
) -> Json {
    Json::object([
        ("session", Json::text(session.to_string())),
        ("skill", Json::text(skill)),
        ("suite", Json::text(suite.as_wire())),
        ("name", Json::text(name)),
        ("status", Json::text(status.as_wire())),
        ("duration_ms", Json::int(duration_ms)),
        (
            "refusal",
            refusal.map_or(Json::Null, skill_test_refusal_json),
        ),
    ])
}

/// Render the typed refusal one `skill.test` result carries.
///
/// `bound_ms` is null when the result did not exceed a bound; it is the
/// timeout's number when it did, beside the same number in the message.
fn skill_test_refusal_json(refusal: &SkillTestRefusal) -> Json {
    Json::object([
        ("code", Json::text(refusal.code.as_str())),
        ("class", Json::text(refusal.class.as_str())),
        ("message", Json::text(refusal.message.as_str())),
        ("bound_ms", refusal.bound_ms.map_or(Json::Null, Json::int)),
    ])
}

/// Render `stat.verdict`: the claim, the check and what was checked.
///
/// Both booleans travel so a disagreement is readable from the row alone,
/// without recomputing one from the other.
fn stat_verdict_json(
    session: SessionId,
    run: RunId,
    label: &str,
    claim: bool,
    check: bool,
    evidence: &str,
) -> Json {
    Json::object([
        ("session", Json::text(session.to_string())),
        ("run", Json::text(run.to_string())),
        ("label", Json::text(label)),
        ("claim", Json::bool(claim)),
        ("check", Json::bool(check)),
        ("evidence", Json::text(evidence)),
    ])
}

/// Render `stat.score`: the value and the reason it carries.
fn stat_score_json(session: SessionId, run: RunId, value: u64, why: &str) -> Json {
    Json::object([
        ("session", Json::text(session.to_string())),
        ("run", Json::text(run.to_string())),
        ("value", Json::int(value)),
        ("why", Json::text(why)),
    ])
}

/// Render `stat.preference`: the two approaches and which needed fewer calls.
fn stat_preference_json(
    session: SessionId,
    run: RunId,
    left: &str,
    right: &str,
    chosen: &str,
) -> Json {
    Json::object([
        ("session", Json::text(session.to_string())),
        ("run", Json::text(run.to_string())),
        ("left", Json::text(left)),
        ("right", Json::text(right)),
        ("chosen", Json::text(chosen)),
    ])
}

/// Render the source of a credential: its kind, plus the path or variable.
///
/// The detail is where the credential was found, not the value: a path and a
/// variable name are the two facts an operator needs to find the store again.
fn credential_source_json(source: &CredentialSource) -> Json {
    match source {
        CredentialSource::File { path } => Json::object([
            ("kind", Json::text(source.kind())),
            ("path", Json::text(path.as_str())),
        ]),
        CredentialSource::Keyring => Json::object([("kind", Json::text(source.kind()))]),
        CredentialSource::Environment { variable } => Json::object([
            ("kind", Json::text(source.kind())),
            ("variable", Json::text(variable.as_str())),
        ]),
    }
}

/// Render `credential.used`: the run, the provider, the source and the
/// outcome. There is no member for the value, a prefix of it or its length.
fn credential_used_json(
    run: RunId,
    provider: &str,
    source: &CredentialSource,
    outcome: CredentialOutcome,
) -> Json {
    Json::object([
        ("run", Json::text(run.to_string())),
        ("provider", Json::text(provider)),
        ("source", credential_source_json(source)),
        ("outcome", Json::text(outcome.as_wire())),
    ])
}

/// Why a body does not match its tag.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum PayloadError {
    /// The body is not canonical JSON.
    Malformed {
        /// The tag being decoded.
        kind: String,
        /// The parser's complaint.
        detail: String,
    },
    /// The body is JSON, but not an object.
    NotAnObject {
        /// The tag being decoded.
        kind: String,
    },
    /// A required member is absent.
    Missing {
        /// The tag being decoded.
        kind: String,
        /// The member.
        field: &'static str,
    },
    /// A member is present with the wrong shape.
    WrongType {
        /// The tag being decoded.
        kind: String,
        /// The member.
        field: &'static str,
        /// What the member should have been.
        expected: &'static str,
    },
    /// A member holds an identifier that does not parse.
    Id {
        /// The tag being decoded.
        kind: String,
        /// The member.
        field: &'static str,
        /// The identifier parser's complaint.
        detail: String,
    },
    /// A member holds a state that is not one of the four.
    State {
        /// The tag being decoded.
        kind: String,
        /// The text that was offered.
        value: String,
    },
}

impl fmt::Display for PayloadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            PayloadError::Malformed { kind, detail } => {
                write!(f, "`{kind}` body is not canonical JSON: {detail}")
            }
            PayloadError::NotAnObject { kind } => {
                write!(f, "`{kind}` body is not a JSON object")
            }
            PayloadError::Missing { kind, field } => {
                write!(f, "`{kind}` body has no `{field}`")
            }
            PayloadError::WrongType {
                kind,
                field,
                expected,
            } => write!(f, "`{kind}` body `{field}` is not {expected}"),
            PayloadError::Id {
                kind,
                field,
                detail,
            } => write!(f, "`{kind}` body `{field}` is not an identifier: {detail}"),
            PayloadError::State { kind, value } => {
                write!(f, "`{kind}` body state `{value}` is not a board state")
            }
        }
    }
}

impl std::error::Error for PayloadError {}

/// Read fields out of a decoded body, naming the tag in every refusal.
struct Fields<'a> {
    kind: &'a str,
    members: &'a std::collections::BTreeMap<String, Json>,
}

impl<'a> Fields<'a> {
    fn new(kind: &'a str, body: &'a Json) -> Result<Self, PayloadError> {
        match body {
            Json::Object(members) => Ok(Self { kind, members }),
            _ => Err(PayloadError::NotAnObject {
                kind: kind.to_owned(),
            }),
        }
    }

    fn raw(&self, field: &'static str) -> Result<&'a Json, PayloadError> {
        self.members
            .get(field)
            .ok_or_else(|| PayloadError::Missing {
                kind: self.kind.to_owned(),
                field,
            })
    }

    fn text(&self, field: &'static str) -> Result<String, PayloadError> {
        self.raw(field)?
            .as_text()
            .map(str::to_owned)
            .ok_or_else(|| PayloadError::WrongType {
                kind: self.kind.to_owned(),
                field,
                expected: "a string",
            })
    }

    fn count(&self, field: &'static str) -> Result<u64, PayloadError> {
        self.raw(field)?
            .as_u64()
            .ok_or_else(|| PayloadError::WrongType {
                kind: self.kind.to_owned(),
                field,
                expected: "a non-negative integer",
            })
    }

    fn flag(&self, field: &'static str) -> Result<bool, PayloadError> {
        self.raw(field)?
            .as_bool()
            .ok_or_else(|| PayloadError::WrongType {
                kind: self.kind.to_owned(),
                field,
                expected: "a boolean",
            })
    }

    fn state(&self, field: &'static str) -> Result<ItemState, PayloadError> {
        ItemState::parse(&self.text(field)?)
    }

    /// A member holding an array of strings.
    ///
    /// An element that is not a string is a refusal rather than a silent skip:
    /// dropping one identifier would make the record say the compaction kept
    /// less than it did.
    fn texts(&self, field: &'static str) -> Result<Vec<String>, PayloadError> {
        let expected = "an array of strings";
        match self.raw(field)? {
            Json::Array(items) => items
                .iter()
                .map(|item| {
                    item.as_text()
                        .map(str::to_owned)
                        .ok_or_else(|| PayloadError::WrongType {
                            kind: self.kind.to_owned(),
                            field,
                            expected,
                        })
                })
                .collect(),
            _ => Err(PayloadError::WrongType {
                kind: self.kind.to_owned(),
                field,
                expected,
            }),
        }
    }

    fn session(&self, field: &'static str) -> Result<SessionId, PayloadError> {
        let text = self.text(field)?;
        SessionId::parse(&text).map_err(|error| PayloadError::Id {
            kind: self.kind.to_owned(),
            field,
            detail: error.to_string(),
        })
    }

    fn run(&self, field: &'static str) -> Result<RunId, PayloadError> {
        let text = self.text(field)?;
        RunId::parse(&text).map_err(|error| PayloadError::Id {
            kind: self.kind.to_owned(),
            field,
            detail: error.to_string(),
        })
    }

    fn plan(&self, field: &'static str) -> Result<PlanId, PayloadError> {
        let text = self.text(field)?;
        PlanId::parse(&text).map_err(|error| PayloadError::Id {
            kind: self.kind.to_owned(),
            field,
            detail: error.to_string(),
        })
    }

    fn node(&self, field: &'static str) -> Result<NodeId, PayloadError> {
        let text = self.text(field)?;
        NodeId::parse(&text).map_err(|error| PayloadError::Id {
            kind: self.kind.to_owned(),
            field,
            detail: error.to_string(),
        })
    }

    /// A run that may be absent, written as `null`.
    fn optional_run(&self, field: &'static str) -> Result<Option<RunId>, PayloadError> {
        match self.raw(field)? {
            Json::Null => Ok(None),
            other => {
                let text = other.as_text().ok_or_else(|| PayloadError::WrongType {
                    kind: self.kind.to_owned(),
                    field,
                    expected: "a run id or null",
                })?;
                RunId::parse(text)
                    .map(Some)
                    .map_err(|error| PayloadError::Id {
                        kind: self.kind.to_owned(),
                        field,
                        detail: error.to_string(),
                    })
            }
        }
    }

    /// A count that may be absent, written as `null`.
    fn optional_count(&self, field: &'static str) -> Result<Option<u64>, PayloadError> {
        match self.raw(field)? {
            Json::Null => Ok(None),
            other => other
                .as_u64()
                .map(Some)
                .ok_or_else(|| PayloadError::WrongType {
                    kind: self.kind.to_owned(),
                    field,
                    expected: "a non-negative integer or null",
                }),
        }
    }

    /// A member holding one of the four `skill.test` statuses.
    fn skill_test_status(&self, field: &'static str) -> Result<SkillTestStatus, PayloadError> {
        let text = self.text(field)?;
        SkillTestStatus::parse(&text).ok_or_else(|| PayloadError::WrongType {
            kind: self.kind.to_owned(),
            field,
            expected: "pass, fail, error or skipped",
        })
    }

    /// A member holding one of the two `skill.test` suites.
    fn skill_test_suite(&self, field: &'static str) -> Result<SkillTestSuite, PayloadError> {
        let text = self.text(field)?;
        SkillTestSuite::parse(&text).ok_or_else(|| PayloadError::WrongType {
            kind: self.kind.to_owned(),
            field,
            expected: "tests or linters",
        })
    }

    /// A member holding the typed refusal of one `skill.test` result, or null.
    fn skill_test_refusal(
        &self,
        field: &'static str,
    ) -> Result<Option<SkillTestRefusal>, PayloadError> {
        match self.raw(field)? {
            Json::Null => Ok(None),
            Json::Object(members) => {
                let refusal = Fields {
                    kind: self.kind,
                    members,
                };
                Ok(Some(SkillTestRefusal {
                    code: refusal.text("code")?,
                    class: refusal.text("class")?,
                    message: refusal.text("message")?,
                    bound_ms: refusal.optional_count("bound_ms")?,
                }))
            }
            _ => Err(PayloadError::WrongType {
                kind: self.kind.to_owned(),
                field,
                expected: "an object or null",
            }),
        }
    }

    /// The payload a known tag names, or `None` when this build has no arm for
    /// it.
    fn payload(&self) -> Result<Option<Payload>, PayloadError> {
        let payload = match self.kind {
            kinds::SESSION_CREATED => self.session_created()?,
            kinds::SESSION_RESUMED => self.session_resumed()?,
            kinds::PROMPT_SUBMITTED => self.prompt_submitted()?,
            kinds::MODEL_CALL_STARTED => self.model_call_started()?,
            kinds::MODEL_CALL_FINISHED => self.model_call_finished()?,
            kinds::TOOL_CALL_STARTED => self.tool_call_started()?,
            kinds::TOOL_CALL_FINISHED => self.tool_call_finished()?,
            kinds::NAMESPACE_DELTA => self.namespace_delta()?,
            kinds::PLAN_ITEM_CREATED => self.plan_item_created()?,
            kinds::PLAN_ITEM_TRANSITIONED => self.plan_item_transitioned()?,
            kinds::BUDGET_RESERVED => self.budget_reserved()?,
            kinds::BUDGET_SETTLED => self.budget_settled()?,
            kinds::CONTEXT_COMPACTED => self.context_compacted()?,
            kinds::PERMISSION_ASKED => self.permission_asked()?,
            kinds::PERMISSION_ANSWERED => self.permission_answered()?,
            kinds::ERROR_RECORDED => self.error_recorded()?,
            kinds::CREDENTIAL_USED => self.credential_used()?,
            kinds::SKILL_TEST => self.skill_test()?,
            kinds::STAT_VERDICT => self.stat_verdict()?,
            kinds::STAT_SCORE => self.stat_score()?,
            kinds::STAT_PREFERENCE => self.stat_preference()?,
            kinds::CONVERSATION_SAVED => self.conversation_saved()?,
            kinds::KERNEL_SNAPSHOT => self.kernel_snapshot()?,
            kinds::PROTOCOL_EVENT => self.protocol_event()?,
            _ => return Ok(None),
        };
        Ok(Some(payload))
    }

    /// `session.created`: the session and the title it was given.
    fn session_created(&self) -> Result<Payload, PayloadError> {
        Ok(Payload::SessionCreated {
            session: self.session("session")?,
            title: self.text("title")?,
        })
    }

    /// `session.resumed`: the session that came back.
    fn session_resumed(&self) -> Result<Payload, PayloadError> {
        Ok(Payload::SessionResumed {
            session: self.session("session")?,
        })
    }

    /// `prompt.submitted`: the session, the run and the prompt text.
    fn prompt_submitted(&self) -> Result<Payload, PayloadError> {
        Ok(Payload::PromptSubmitted {
            session: self.session("session")?,
            run: self.run("run")?,
            text: self.text("text")?,
        })
    }

    /// `model_call.started`: the run, the provider and the model.
    fn model_call_started(&self) -> Result<Payload, PayloadError> {
        Ok(Payload::ModelCallStarted {
            run: self.run("run")?,
            provider: self.text("provider")?,
            model: self.text("model")?,
        })
    }

    /// `model_call.finished`: the run, the model and the token counts.
    fn model_call_finished(&self) -> Result<Payload, PayloadError> {
        Ok(Payload::ModelCallFinished {
            run: self.run("run")?,
            provider: self.text("provider")?,
            model: self.text("model")?,
            input_tokens: self.count("input_tokens")?,
            output_tokens: self.count("output_tokens")?,
            stop_reason: self.text("stop_reason")?,
        })
    }

    /// `tool_call.started`: the run, the tool and the arguments digest.
    fn tool_call_started(&self) -> Result<Payload, PayloadError> {
        Ok(Payload::ToolCallStarted {
            run: self.run("run")?,
            tool: self.text("tool")?,
            arguments: self.text("arguments")?,
        })
    }

    /// `tool_call.finished`: the run, the tool and the one-line summary.
    fn tool_call_finished(&self) -> Result<Payload, PayloadError> {
        Ok(Payload::ToolCallFinished {
            run: self.run("run")?,
            tool: self.text("tool")?,
            ok: self.flag("ok")?,
            summary: self.text("summary")?,
        })
    }

    /// `namespace.delta`: one cell's added names and read set.
    fn namespace_delta(&self) -> Result<Payload, PayloadError> {
        Ok(Payload::NamespaceDelta {
            session: self.session("session")?,
            run: self.run("run")?,
            cell: self.text("cell")?,
            added: self.namespace_bindings("added")?,
            read: self.texts("read")?,
            hidden: self.count("hidden")?,
        })
    }

    /// A member holding an array of `{name, kind}` objects.
    ///
    /// An element that is not an object, or a kind outside the two, is a refusal
    /// rather than a silent skip: a record that dropped one name would say the
    /// cell added less than it did.
    fn namespace_bindings(
        &self,
        field: &'static str,
    ) -> Result<Vec<NamespaceBinding>, PayloadError> {
        let expected = "an array of {name, kind} objects";
        let Json::Array(items) = self.raw(field)? else {
            return Err(PayloadError::WrongType {
                kind: self.kind.to_owned(),
                field,
                expected,
            });
        };
        items
            .iter()
            .map(|item| {
                let Json::Object(members) = item else {
                    return Err(PayloadError::WrongType {
                        kind: self.kind.to_owned(),
                        field,
                        expected,
                    });
                };
                let binding = Fields {
                    kind: self.kind,
                    members,
                };
                let kind =
                    NamespaceBindingKind::parse(&binding.text("kind")?).ok_or_else(|| {
                        PayloadError::WrongType {
                            kind: self.kind.to_owned(),
                            field,
                            expected: "constant or function",
                        }
                    })?;
                Ok(NamespaceBinding {
                    name: binding.text("name")?,
                    kind,
                })
            })
            .collect()
    }

    /// `plan_item.created`: the plan, the item and its title.
    fn plan_item_created(&self) -> Result<Payload, PayloadError> {
        Ok(Payload::PlanItemCreated {
            plan: self.plan("plan")?,
            node: self.node("node")?,
            title: self.text("title")?,
        })
    }

    /// `plan_item.transitioned`: the plan, the item and the two states.
    fn plan_item_transitioned(&self) -> Result<Payload, PayloadError> {
        Ok(Payload::PlanItemTransitioned {
            plan: self.plan("plan")?,
            node: self.node("node")?,
            from: self.state("from")?,
            to: self.state("to")?,
        })
    }

    /// `budget.reserved`: the session, the run and the amount.
    fn budget_reserved(&self) -> Result<Payload, PayloadError> {
        Ok(Payload::BudgetReserved {
            session: self.session("session")?,
            run: self.run("run")?,
            amount: self.count("amount")?,
        })
    }

    /// `budget.settled`: the session, the run and both amounts.
    fn budget_settled(&self) -> Result<Payload, PayloadError> {
        Ok(Payload::BudgetSettled {
            session: self.session("session")?,
            run: self.run("run")?,
            reserved: self.count("reserved")?,
            actual: self.count("actual")?,
        })
    }

    /// `context.compacted`: the session and what the compaction kept and
    /// withheld.
    fn context_compacted(&self) -> Result<Payload, PayloadError> {
        Ok(Payload::ContextCompacted {
            session: self.session("session")?,
            dropped: self.count("dropped")?,
            elided: self.count("elided")?,
            bytes_withheld: self.count("bytes_withheld")?,
            kept: self.texts("kept")?,
            restored: self.texts("restored")?,
            lost: self.texts("lost")?,
            identifiers_withheld: self.count("identifiers_withheld")?,
            summary_lines_withheld: self.count("summary_lines_withheld")?,
        })
    }

    /// `permission.asked`: the session, the run and the tool's reason.
    fn permission_asked(&self) -> Result<Payload, PayloadError> {
        Ok(Payload::PermissionAsked {
            session: self.session("session")?,
            run: self.run("run")?,
            tool: self.text("tool")?,
            reason: self.text("reason")?,
        })
    }

    /// `permission.answered`: the session, the run and the decision.
    fn permission_answered(&self) -> Result<Payload, PayloadError> {
        Ok(Payload::PermissionAnswered {
            session: self.session("session")?,
            run: self.run("run")?,
            tool: self.text("tool")?,
            allowed: self.flag("allowed")?,
        })
    }

    /// `error.recorded`: the session, the optional run and the failure.
    fn error_recorded(&self) -> Result<Payload, PayloadError> {
        Ok(Payload::ErrorRecorded {
            session: self.session("session")?,
            run: self.optional_run("run")?,
            code: self.text("code")?,
            message: self.text("message")?,
        })
    }

    /// `conversation.saved`: the session, run and serialized messages.
    fn conversation_saved(&self) -> Result<Payload, PayloadError> {
        Ok(Payload::ConversationSaved {
            session: self.session("session")?,
            run: self.run("run")?,
            messages: self.text("messages")?,
        })
    }

    /// `kernel.snapshot`: the session, run, path and identity.
    fn kernel_snapshot(&self) -> Result<Payload, PayloadError> {
        Ok(Payload::KernelSnapshot {
            session: self.session("session")?,
            run: self.run("run")?,
            path: self.text("path")?,
            identity: self.text("identity")?,
        })
    }

    /// `protocol.event`: one hub envelope kept for backlog reconstruction.
    fn protocol_event(&self) -> Result<Payload, PayloadError> {
        Ok(Payload::ProtocolEvent {
            session: self.session("session")?,
            seq: self.count("seq")?,
            kind: self.text("kind")?,
            data: self.text("data")?,
        })
    }

    /// `skill.test`: one clean-room result.
    fn skill_test(&self) -> Result<Payload, PayloadError> {
        Ok(Payload::SkillTest {
            session: self.session("session")?,
            skill: self.text("skill")?,
            suite: self.skill_test_suite("suite")?,
            name: self.text("name")?,
            status: self.skill_test_status("status")?,
            duration_ms: self.count("duration_ms")?,
            refusal: self.skill_test_refusal("refusal")?,
        })
    }

    /// `stat.verdict`: the claim, the check and the evidence.
    fn stat_verdict(&self) -> Result<Payload, PayloadError> {
        Ok(Payload::StatVerdict {
            session: self.session("session")?,
            run: self.run("run")?,
            label: self.text("label")?,
            claim: self.flag("claim")?,
            check: self.flag("check")?,
            evidence: self.text("evidence")?,
        })
    }

    /// `stat.score`: the value and the reason it carries.
    ///
    /// The value is bounded to 1-10 here rather than at the writer alone: a row
    /// outside the scale is a refusal, not a number a report would average into
    /// a judgment nobody made.
    fn stat_score(&self) -> Result<Payload, PayloadError> {
        let value = self.count("value")?;
        if !(1..=10).contains(&value) {
            return Err(PayloadError::WrongType {
                kind: self.kind.to_owned(),
                field: "value",
                expected: "a score from 1 to 10",
            });
        }
        Ok(Payload::StatScore {
            session: self.session("session")?,
            run: self.run("run")?,
            value,
            why: self.text("why")?,
        })
    }

    /// `stat.preference`: the two approaches and which needed fewer calls.
    ///
    /// `chosen` must name one of the two, so a preference is never a ranking of
    /// something the session did not compare.
    fn stat_preference(&self) -> Result<Payload, PayloadError> {
        let session = self.session("session")?;
        let run = self.run("run")?;
        let left = self.text("left")?;
        let right = self.text("right")?;
        let chosen = self.text("chosen")?;
        if chosen != left && chosen != right {
            return Err(PayloadError::WrongType {
                kind: self.kind.to_owned(),
                field: "chosen",
                expected: "`left` or `right`",
            });
        }
        Ok(Payload::StatPreference {
            session,
            run,
            left,
            right,
            chosen,
        })
    }

    /// A member holding the source of a credential: an object with a `kind`
    /// and the detail that kind requires.
    ///
    /// The detail is required rather than optional, because "a file, but
    /// which one" is not an answer an audit can use.
    fn credential_source(&self, field: &'static str) -> Result<CredentialSource, PayloadError> {
        let Json::Object(members) = self.raw(field)? else {
            return Err(PayloadError::WrongType {
                kind: self.kind.to_owned(),
                field,
                expected: "an object",
            });
        };
        let source = Fields {
            kind: self.kind,
            members,
        };
        match source.text("kind")?.as_str() {
            "file" => Ok(CredentialSource::File {
                path: source.text("path")?,
            }),
            "keyring" => Ok(CredentialSource::Keyring),
            "environment" => Ok(CredentialSource::Environment {
                variable: source.text("variable")?,
            }),
            _ => Err(PayloadError::WrongType {
                kind: self.kind.to_owned(),
                field: "source.kind",
                expected: "file, keyring or environment",
            }),
        }
    }

    /// A member holding the outcome of a credential resolution.
    fn credential_outcome(&self, field: &'static str) -> Result<CredentialOutcome, PayloadError> {
        let text = self.text(field)?;
        CredentialOutcome::parse(&text).ok_or_else(|| PayloadError::WrongType {
            kind: self.kind.to_owned(),
            field,
            expected: "used, refused or empty",
        })
    }

    /// `credential.used`: the run, the provider, the source and the outcome.
    fn credential_used(&self) -> Result<Payload, PayloadError> {
        Ok(Payload::CredentialUsed {
            run: self.run("run")?,
            provider: self.text("provider")?,
            source: self.credential_source("source")?,
            outcome: self.credential_outcome("outcome")?,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn session(text: &str) -> SessionId {
        SessionId::parse(text).unwrap_or_else(|error| panic!("{text} should parse: {error}"))
    }

    fn run(text: &str) -> RunId {
        RunId::parse(text).unwrap_or_else(|error| panic!("{text} should parse: {error}"))
    }

    fn plan(text: &str) -> PlanId {
        PlanId::parse(text).unwrap_or_else(|error| panic!("{text} should parse: {error}"))
    }

    fn node(text: &str) -> NodeId {
        NodeId::parse(text).unwrap_or_else(|error| panic!("{text} should parse: {error}"))
    }

    /// One payload of every variant whose body this build renders.
    fn base_payloads() -> Vec<Payload> {
        vec![
            Payload::SessionCreated {
                session: session("sess_0000000000000000000000000a"),
                title: String::from("a title with \"quotes\", a \\ and a\nnewline"),
            },
            Payload::SessionResumed {
                session: session("sess_0000000000000000000000000a"),
            },
            Payload::PromptSubmitted {
                session: session("sess_0000000000000000000000000a"),
                run: run("run_0000000000000000000000000a"),
                text: String::from("caf\u{e9} and a tab\there"),
            },
            Payload::ModelCallStarted {
                run: run("run_0000000000000000000000000a"),
                provider: String::from("mock"),
                model: String::from("mock-1"),
            },
            Payload::ModelCallFinished {
                run: run("run_0000000000000000000000000a"),
                provider: String::from("mock"),
                model: String::from("mock-1"),
                input_tokens: 1_234,
                output_tokens: 56,
                stop_reason: String::from("stop"),
            },
            Payload::ToolCallStarted {
                run: run("run_0000000000000000000000000a"),
                tool: String::from("repl"),
                arguments: String::from("{\"code\":\"1 + 1\"}"),
            },
            Payload::ToolCallFinished {
                run: run("run_0000000000000000000000000a"),
                tool: String::from("repl"),
                ok: true,
                summary: String::from("2"),
            },
            Payload::PlanItemCreated {
                plan: plan("plan_0000000000000000000000000a"),
                node: node("node_0000000000000000000000000a"),
                title: String::from("the event store"),
            },
            Payload::PlanItemTransitioned {
                plan: plan("plan_0000000000000000000000000a"),
                node: node("node_0000000000000000000000000a"),
                from: ItemState::Open,
                to: ItemState::InProgress,
            },
            Payload::BudgetReserved {
                session: session("sess_0000000000000000000000000a"),
                run: run("run_0000000000000000000000000a"),
                amount: 4_096,
            },
            Payload::BudgetSettled {
                session: session("sess_0000000000000000000000000a"),
                run: run("run_0000000000000000000000000a"),
                reserved: 4_096,
                actual: 4_500,
            },
            Payload::ContextCompacted {
                session: session("sess_0000000000000000000000000a"),
                dropped: 6,
                elided: 2,
                bytes_withheld: 8_192,
                kept: vec![
                    String::from("crates/automata-session/src/lib.rs"),
                    String::from("kill_and_resume"),
                ],
                restored: vec![String::from("crates/automata-store/src/store.rs")],
                lost: Vec::new(),
                identifiers_withheld: 0,
                summary_lines_withheld: 1,
            },
            Payload::PermissionAsked {
                session: session("sess_0000000000000000000000000a"),
                run: run("run_0000000000000000000000000a"),
                tool: String::from("shell"),
                reason: String::from("writes outside the worktree"),
            },
            Payload::PermissionAnswered {
                session: session("sess_0000000000000000000000000a"),
                run: run("run_0000000000000000000000000a"),
                tool: String::from("shell"),
                allowed: false,
            },
            Payload::ErrorRecorded {
                session: session("sess_0000000000000000000000000a"),
                run: Some(run("run_0000000000000000000000000a")),
                code: String::from("tool.denied"),
                message: String::from("refused by policy"),
            },
            Payload::ErrorRecorded {
                session: session("sess_0000000000000000000000000a"),
                run: None,
                code: String::from("daemon.startup"),
                message: String::from("no workspace"),
            },
        ]
    }

    /// Every known payload: the base variants plus the nested-source and
    /// clean-room families.
    fn every_known_payload() -> Vec<Payload> {
        let mut payloads = base_payloads();
        payloads.extend(
            credential_payloads()
                .into_iter()
                .chain(skill_test_payloads())
                .chain(namespace_delta_payloads())
                .chain(stat_payloads())
                .chain(restoration_payloads()),
        );
        payloads
    }

    /// The daemon restoration and hub-backlog facts.
    fn restoration_payloads() -> Vec<Payload> {
        vec![
            Payload::ConversationSaved {
                session: session("sess_0000000000000000000000000a"),
                run: run("run_0000000000000000000000000a"),
                messages: String::from("{\"version\":1,\"messages\":[]}"),
            },
            Payload::KernelSnapshot {
                session: session("sess_0000000000000000000000000a"),
                run: run("run_0000000000000000000000000a"),
                path: String::from("/tmp/workspace/.automata/sessions/s/namespace.snapshot"),
                identity: String::from("10:20"),
            },
            Payload::ProtocolEvent {
                session: session("sess_0000000000000000000000000a"),
                seq: 7,
                kind: String::from("turn.delta"),
                data: String::from("{\"text\":\"hello\"}"),
            },
        ]
    }

    /// The three judgment shapes: a verdict, a score and a preference.
    fn stat_payloads() -> Vec<Payload> {
        vec![
            Payload::StatVerdict {
                session: session("sess_0000000000000000000000000a"),
                run: run("run_0000000000000000000000000a"),
                label: String::from("the gate is green"),
                claim: true,
                check: false,
                evidence: String::from("exit:1"),
            },
            Payload::StatScore {
                session: session("sess_0000000000000000000000000a"),
                run: run("run_0000000000000000000000000a"),
                value: 3,
                why: String::from("the second attempt needed fewer calls"),
            },
            Payload::StatPreference {
                session: session("sess_0000000000000000000000000a"),
                run: run("run_0000000000000000000000000a"),
                left: String::from("the grep-then-read path"),
                right: String::from("the single ai.fs search"),
                chosen: String::from("the single ai.fs search"),
            },
        ]
    }

    /// The one `namespace.delta` shape, with both binding kinds in it.
    fn namespace_delta_payloads() -> Vec<Payload> {
        vec![Payload::NamespaceDelta {
            session: session("sess_0000000000000000000000000a"),
            run: run("run_0000000000000000000000000a"),
            cell: String::from("cell-3"),
            added: vec![
                NamespaceBinding {
                    name: String::from("LIMIT"),
                    kind: NamespaceBindingKind::Constant,
                },
                NamespaceBinding {
                    name: String::from("double"),
                    kind: NamespaceBindingKind::Function,
                },
            ],
            read: vec![String::from("helper")],
            hidden: 2,
        }]
    }

    /// The four statuses a `skill.test` result can carry, with and without a
    /// refusal and a timeout bound.
    fn skill_test_payloads() -> Vec<Payload> {
        vec![
            Payload::SkillTest {
                session: session("sess_0000000000000000000000000a"),
                skill: String::from("report"),
                suite: SkillTestSuite::Tests,
                name: String::from("test_report.py::test_renders"),
                status: SkillTestStatus::Pass,
                duration_ms: 12,
                refusal: None,
            },
            Payload::SkillTest {
                session: session("sess_0000000000000000000000000a"),
                skill: String::from("report"),
                suite: SkillTestSuite::Tests,
                name: String::from("test_report.py::test_refuses"),
                status: SkillTestStatus::Fail,
                duration_ms: 3,
                refusal: Some(SkillTestRefusal {
                    code: String::from("skill.test.failed"),
                    class: String::from("terminal"),
                    message: String::from("assertion failed: 1 != 2"),
                    bound_ms: None,
                }),
            },
            Payload::SkillTest {
                session: session("sess_0000000000000000000000000a"),
                skill: String::from("report"),
                suite: SkillTestSuite::Linters,
                name: String::from("ruff"),
                status: SkillTestStatus::Error,
                duration_ms: 2_000,
                refusal: Some(SkillTestRefusal {
                    code: String::from("skill.test.timeout"),
                    class: String::from("transient"),
                    message: String::from("exceeded 2000 ms"),
                    bound_ms: Some(2_000),
                }),
            },
            Payload::SkillTest {
                session: session("sess_0000000000000000000000000a"),
                skill: String::from("report"),
                suite: SkillTestSuite::Linters,
                name: String::from("ty"),
                status: SkillTestStatus::Skipped,
                duration_ms: 0,
                refusal: Some(SkillTestRefusal {
                    code: String::from("skill.linter.missing"),
                    class: String::from("terminal"),
                    message: String::from("`ty` is not installed"),
                    bound_ms: None,
                }),
            },
        ]
    }

    /// The three source and outcome shapes the credential audit can carry.
    fn credential_payloads() -> Vec<Payload> {
        vec![
            Payload::CredentialUsed {
                run: run("run_0000000000000000000000000a"),
                provider: String::from("llama"),
                source: CredentialSource::File {
                    path: String::from("/home/u/.config/automata/credentials.toml"),
                },
                outcome: CredentialOutcome::Used,
            },
            Payload::CredentialUsed {
                run: run("run_0000000000000000000000000a"),
                provider: String::from("openai"),
                source: CredentialSource::Keyring,
                outcome: CredentialOutcome::Refused,
            },
            Payload::CredentialUsed {
                run: run("run_0000000000000000000000000a"),
                provider: String::from("groq"),
                source: CredentialSource::Environment {
                    variable: String::from("GROQ_API_KEY"),
                },
                outcome: CredentialOutcome::Empty,
            },
        ]
    }

    #[test]
    fn every_known_payload_round_trips_through_its_body() {
        for payload in every_known_payload() {
            let body = payload.body();
            let decoded = Payload::decode(payload.kind(), &body);
            assert_eq!(decoded, Ok(payload), "body was {body}");
        }
    }

    #[test]
    fn every_tag_is_distinct_and_well_formed() {
        let mut seen = std::collections::BTreeSet::new();
        for tag in KNOWN_KINDS {
            assert!(seen.insert(*tag), "`{tag}` is declared twice");
            let (subject, verb) = tag
                .split_once('.')
                .unwrap_or_else(|| panic!("`{tag}` is not <subject>.<verb>"));
            assert!(!subject.is_empty() && !verb.is_empty(), "`{tag}` is empty");
            assert!(
                tag.chars()
                    .all(|c| c.is_ascii_lowercase() || c == '.' || c == '_'),
                "`{tag}` is not lowercase ascii"
            );
        }
        assert_eq!(KNOWN_KINDS.len(), 24, "a kind was added or removed");
    }

    #[test]
    fn a_namespace_delta_records_names_and_kinds_and_no_value() {
        // The record is what a session reports about itself, and a constant can
        // hold a credential: the shape is the guarantee, so what is asserted is
        // that there is nowhere in it for a value, a repr or a source line.
        let payload = Payload::NamespaceDelta {
            session: session("sess_0000000000000000000000000a"),
            run: run("run_0000000000000000000000000a"),
            cell: String::from("cell-3"),
            added: vec![NamespaceBinding {
                name: String::from("credential"),
                kind: NamespaceBindingKind::Constant,
            }],
            read: vec![String::from("helper")],
            hidden: 7,
        };
        let body = payload.body();
        assert_eq!(
            body,
            "{\"added\":[{\"kind\":\"constant\",\"name\":\"credential\"}],\
             \"cell\":\"cell-3\",\"hidden\":7,\"read\":[\"helper\"],\
             \"run\":\"run_0000000000000000000000000a\",\
             \"session\":\"sess_0000000000000000000000000a\"}",
            "the body is the whole record"
        );
        assert_eq!(
            payload.session(),
            Some(session("sess_0000000000000000000000000a"))
        );
        assert_eq!(payload.run(), Some(run("run_0000000000000000000000000a")));
        assert_eq!(payload.kind(), kinds::NAMESPACE_DELTA);
        // A kind outside the two is a refusal, not a silently dropped entry.
        let refused = Payload::decode(
            kinds::NAMESPACE_DELTA,
            "{\"session\":\"sess_0000000000000000000000000a\",\
             \"run\":\"run_0000000000000000000000000a\",\"cell\":\"cell-1\",\
             \"added\":[{\"name\":\"x\",\"kind\":\"value\"}],\"read\":[],\"hidden\":0}",
        );
        assert!(
            matches!(refused, Err(PayloadError::WrongType { field: "added", .. })),
            "unexpected: {refused:?}"
        );
    }

    #[test]
    fn a_verdict_keeps_its_claim_and_the_check_beside_it() {
        // The disagreement is the datum, so the two booleans are separate
        // members and both survive the round trip: a single `ok` could not say
        // that the model claimed success and the harness found failure.
        let payload = Payload::StatVerdict {
            session: session("sess_0000000000000000000000000a"),
            run: run("run_0000000000000000000000000a"),
            label: String::from("the tests pass"),
            claim: true,
            check: false,
            evidence: String::from("test:python/tests/test_stat.py"),
        };
        let body = payload.body();
        assert!(
            body.contains("\"claim\":true") && body.contains("\"check\":false"),
            "the disagreement is not in the body: {body}"
        );
        assert_eq!(Payload::decode(payload.kind(), &body), Ok(payload));
    }

    #[test]
    fn a_score_outside_the_scale_and_a_preference_naming_neither_is_refused() {
        let session = "sess_0000000000000000000000000a";
        let run = "run_0000000000000000000000000a";
        let eleven = format!(
            "{{\"session\":\"{session}\",\"run\":\"{run}\",\"value\":11,\"why\":\"too high\"}}"
        );
        assert!(
            matches!(
                Payload::decode(kinds::STAT_SCORE, &eleven),
                Err(PayloadError::WrongType { field: "value", .. })
            ),
            "a score past 10 must be refused"
        );
        let neither = format!(
            "{{\"session\":\"{session}\",\"run\":\"{run}\",\"left\":\"a\",\
             \"right\":\"b\",\"chosen\":\"c\"}}"
        );
        assert!(
            matches!(
                Payload::decode(kinds::STAT_PREFERENCE, &neither),
                Err(PayloadError::WrongType {
                    field: "chosen",
                    ..
                })
            ),
            "a preference must choose one of the two approaches"
        );
    }

    #[test]
    fn only_session_creation_may_start_a_chain() {
        for payload in every_known_payload() {
            let expected = matches!(payload, Payload::SessionCreated { .. });
            assert_eq!(payload.may_root(), expected, "{}", payload.kind());
        }
        let unknown = Payload::Unknown {
            kind: String::from("addon.custom"),
            body: String::from("{}"),
        };
        assert!(
            !unknown.may_root(),
            "an unknown kind must not be allowed to root a chain"
        );
    }

    #[test]
    fn an_unknown_kind_is_preserved_byte_for_byte() {
        let body = String::from("{\"a\": 1, \"b\":[true,null]}");
        let decoded = Payload::decode("addon.custom", &body);
        assert_eq!(
            decoded,
            Ok(Payload::Unknown {
                kind: String::from("addon.custom"),
                body: body.clone(),
            })
        );
        let payload = decoded.unwrap_or_else(|error| panic!("should decode: {error}"));
        assert!(!payload.is_known());
        assert_eq!(payload.kind(), "addon.custom");
        assert_eq!(payload.body(), body, "the body must not be re-rendered");
    }

    #[test]
    fn an_unknown_kind_with_an_unparseable_body_is_still_preserved() {
        // A newer writer may use a body this build cannot parse at all. Losing
        // it would lose a fact; keeping it costs nothing.
        let body = String::from("not even json");
        let payload = Payload::decode("addon.binary", &body);
        assert_eq!(
            payload,
            Ok(Payload::Unknown {
                kind: String::from("addon.binary"),
                body,
            })
        );
    }

    #[test]
    fn a_newer_writer_may_add_a_field_an_older_reader_ignores() {
        let body = String::from(
            "{\"session\":\"sess_0000000000000000000000000a\",\"title\":\"t\",\"color\":\"red\"}",
        );
        let decoded = Payload::decode(kinds::SESSION_CREATED, &body);
        assert_eq!(
            decoded,
            Ok(Payload::SessionCreated {
                session: session("sess_0000000000000000000000000a"),
                title: String::from("t"),
            })
        );
    }

    #[test]
    fn a_missing_required_field_is_a_typed_refusal() {
        let body = String::from("{\"session\":\"sess_0000000000000000000000000a\"}");
        let decoded = Payload::decode(kinds::SESSION_CREATED, &body);
        assert_eq!(
            decoded,
            Err(PayloadError::Missing {
                kind: String::from("session.created"),
                field: "title",
            })
        );
    }

    #[test]
    fn a_field_of_the_wrong_type_is_a_typed_refusal() {
        let body = String::from("{\"session\":\"sess_0000000000000000000000000a\",\"title\":7}");
        let decoded = Payload::decode(kinds::SESSION_CREATED, &body);
        assert_eq!(
            decoded,
            Err(PayloadError::WrongType {
                kind: String::from("session.created"),
                field: "title",
                expected: "a string",
            })
        );
    }

    #[test]
    fn a_body_that_is_not_json_or_not_an_object_is_refused() {
        let malformed = Payload::decode(kinds::SESSION_RESUMED, "{");
        assert!(
            matches!(malformed, Err(PayloadError::Malformed { .. })),
            "unexpected: {malformed:?}"
        );
        let not_object = Payload::decode(kinds::SESSION_RESUMED, "[1]");
        assert_eq!(
            not_object,
            Err(PayloadError::NotAnObject {
                kind: String::from("session.resumed"),
            })
        );
    }

    #[test]
    fn an_identifier_that_does_not_parse_is_a_typed_refusal() {
        let body = String::from("{\"session\":\"not-an-id\",\"title\":\"t\"}");
        let decoded = Payload::decode(kinds::SESSION_CREATED, &body);
        assert!(
            matches!(
                decoded,
                Err(PayloadError::Id {
                    field: "session",
                    ..
                })
            ),
            "unexpected: {decoded:?}"
        );
    }

    #[test]
    fn a_state_outside_the_board_is_refused() {
        let body = String::from(
            "{\"plan\":\"plan_0000000000000000000000000a\",\
             \"node\":\"node_0000000000000000000000000a\",\
             \"from\":\"open\",\"to\":\"blocked\"}",
        );
        let decoded = Payload::decode(kinds::PLAN_ITEM_TRANSITIONED, &body);
        assert_eq!(
            decoded,
            Err(PayloadError::State {
                kind: String::from("plan_item.transitioned"),
                value: String::from("blocked"),
            })
        );
    }

    #[test]
    fn a_compaction_record_names_the_session_and_keeps_its_lists() {
        let payload = Payload::ContextCompacted {
            session: session("sess_0000000000000000000000000a"),
            dropped: 3,
            elided: 1,
            bytes_withheld: 64,
            kept: vec![String::from("b"), String::from("a")],
            restored: Vec::new(),
            lost: vec![String::from("c")],
            identifiers_withheld: 2,
            summary_lines_withheld: 0,
        };
        assert_eq!(
            payload.session(),
            Some(session("sess_0000000000000000000000000a"))
        );
        // Order inside a list is data, and an empty list is an empty array, not
        // an absent member: a reader must be able to tell "kept nothing" from
        // "said nothing".
        let body = payload.body();
        assert!(body.contains("\"kept\":[\"b\",\"a\"]"), "{body}");
        assert!(body.contains("\"restored\":[]"), "{body}");
        assert_eq!(Payload::decode(payload.kind(), &body), Ok(payload));
    }

    #[test]
    fn a_list_of_identifiers_refuses_an_element_that_is_not_a_string() {
        let body = String::from(
            "{\"session\":\"sess_0000000000000000000000000a\",\"dropped\":1,\
             \"elided\":0,\"bytes_withheld\":0,\"kept\":[\"a\",7],\"restored\":[],\
             \"lost\":[],\"identifiers_withheld\":0,\"summary_lines_withheld\":0}",
        );
        let decoded = Payload::decode(kinds::CONTEXT_COMPACTED, &body);
        assert!(
            matches!(decoded, Err(PayloadError::WrongType { field: "kept", .. })),
            "unexpected: {decoded:?}"
        );
    }

    #[test]
    fn a_count_is_never_negative() {
        let body = String::from(
            "{\"session\":\"sess_0000000000000000000000000a\",\
             \"run\":\"run_0000000000000000000000000a\",\"amount\":-1}",
        );
        let decoded = Payload::decode(kinds::BUDGET_RESERVED, &body);
        assert!(
            matches!(
                decoded,
                Err(PayloadError::WrongType {
                    field: "amount",
                    ..
                })
            ),
            "unexpected: {decoded:?}"
        );
    }

    #[test]
    fn an_absent_run_is_written_as_null_and_read_back_as_absent() {
        let payload = Payload::ErrorRecorded {
            session: session("sess_0000000000000000000000000a"),
            run: None,
            code: String::from("c"),
            message: String::from("m"),
        };
        assert!(payload.body().contains("\"run\":null"));
        assert_eq!(
            Payload::decode(payload.kind(), &payload.body()),
            Ok(payload)
        );
    }

    #[test]
    fn the_body_is_canonical_whatever_order_the_variant_names_its_fields() {
        let payload = Payload::SessionCreated {
            session: session("sess_0000000000000000000000000a"),
            title: String::from("t"),
        };
        assert_eq!(
            payload.body(),
            "{\"session\":\"sess_0000000000000000000000000a\",\"title\":\"t\"}"
        );
    }

    #[test]
    fn a_credential_audit_body_names_the_provider_the_source_and_the_outcome() {
        // The bytes are canonical and fixed: an audit line that spells the same
        // fact two ways cannot be compared across runs. There is no member for
        // the value, a prefix of it or its length, and the path is the source,
        // not the secret.
        let payload = Payload::CredentialUsed {
            run: run("run_0000000000000000000000000a"),
            provider: String::from("openai"),
            source: CredentialSource::File {
                path: String::from("/home/u/.config/automata/credentials.toml"),
            },
            outcome: CredentialOutcome::Used,
        };
        assert_eq!(
            payload.body(),
            "{\"outcome\":\"used\",\"provider\":\"openai\",\
             \"run\":\"run_0000000000000000000000000a\",\
             \"source\":{\"kind\":\"file\",\
             \"path\":\"/home/u/.config/automata/credentials.toml\"}}"
        );
        let body = payload.body();
        for forbidden in ["value", "prefix", "length"] {
            assert!(
                !body.contains(forbidden),
                "the audit body names `{forbidden}`"
            );
        }
        assert_eq!(payload.session(), None);
        assert_eq!(payload.run(), Some(run("run_0000000000000000000000000a")));
    }

    #[test]
    fn a_credential_source_outside_the_three_is_refused() {
        let body = String::from(
            "{\"run\":\"run_0000000000000000000000000a\",\"provider\":\"p\",\
             \"source\":{\"kind\":\"vault\",\"path\":\"/x\"},\"outcome\":\"used\"}",
        );
        let decoded = Payload::decode(kinds::CREDENTIAL_USED, &body);
        assert_eq!(
            decoded,
            Err(PayloadError::WrongType {
                kind: String::from("credential.used"),
                field: "source.kind",
                expected: "file, keyring or environment",
            })
        );
    }

    #[test]
    fn a_credential_outcome_outside_the_three_is_refused() {
        let body = String::from(
            "{\"run\":\"run_0000000000000000000000000a\",\"provider\":\"p\",\
             \"source\":{\"kind\":\"keyring\"},\"outcome\":\"leaked\"}",
        );
        let decoded = Payload::decode(kinds::CREDENTIAL_USED, &body);
        assert_eq!(
            decoded,
            Err(PayloadError::WrongType {
                kind: String::from("credential.used"),
                field: "outcome",
                expected: "used, refused or empty",
            })
        );
    }

    #[test]
    fn a_payload_names_the_session_and_run_it_is_about() {
        let created = Payload::SessionCreated {
            session: session("sess_0000000000000000000000000a"),
            title: String::from("t"),
        };
        assert_eq!(
            created.session(),
            Some(session("sess_0000000000000000000000000a"))
        );
        assert_eq!(created.run(), None);

        let prompt = Payload::PromptSubmitted {
            session: session("sess_0000000000000000000000000a"),
            run: run("run_0000000000000000000000000a"),
            text: String::from("x"),
        };
        assert_eq!(
            prompt.session(),
            Some(session("sess_0000000000000000000000000a"))
        );
        assert_eq!(prompt.run(), Some(run("run_0000000000000000000000000a")));

        let model = Payload::ModelCallStarted {
            run: run("run_0000000000000000000000000a"),
            provider: String::from("p"),
            model: String::from("m"),
        };
        assert_eq!(model.session(), None);
        assert_eq!(model.run(), Some(run("run_0000000000000000000000000a")));
    }
}
