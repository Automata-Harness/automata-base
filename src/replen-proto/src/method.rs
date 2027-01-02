//! The method table and its typed parameters.
//!
//! Every method is a name, a params schema and a result schema. The table is
//! the whole client surface: a client cannot mutate daemon state except by
//! calling a method in it, and the daemon cannot receive a member it did not
//! declare, because [`Method::allowed_fields`] is checked before the decode.
//!
//! What the table deliberately does not carry:
//!
//! - **No provider, temperature or token limit.** Routing is the daemon's,
//!   configured in `workspace.toml`; a client cannot name a provider, a
//!   temperature or a token limit. `session.model` may select a model already
//!   admitted in `routing.models` (within the daemon's current provider), a
//!   deliberate amendment like `effort` so the TUI can offer a model picker
//!   without routing around admission, budget or cache policy.
//! - **No event kind.** The vocabulary of events belongs to the daemon; the
//!   protocol says a stream exists and how to resume it.
//! - **No daemon state.** Every request names a session or a run and gets a
//!   projection back. A client holds a cursor, not a database.

use crate::replen_core::{RunId, SessionId};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::replen_proto::error::Refusal;
use crate::replen_proto::handshake::Hello;
use crate::replen_proto::message::decode_params;

/// One method of the protocol.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Method {
    /// Open the connection: version, feature flags, client name.
    Hello,
    /// Create a session.
    SessionCreate,
    /// Take the workspace's first session, creating it when there is none.
    SessionEnsure,
    /// Submit user input to a session.
    SessionPrompt,
    /// Run one cell directly in a session's sandboxed kernel, outside a model turn.
    SessionRepl,
    /// Read or mutate the daemon-owned durable prompt queue.
    SessionQueue,
    /// Read or write the daemon-owned durable conversation rewind marker.
    SessionRewind,
    /// List, upload or read content-addressed session attachments.
    SessionAttachment,
    /// Read the session kernel's lifecycle state.
    KernelStatus,
    /// Cancel the in-flight run of a session.
    SessionCancel,
    /// Read or set the reasoning effort a session's turns are asked at.
    Effort,
    /// Read or set the model a session's turns are routed to.
    SessionModel,
    /// Read or set the agent role a session's turns run under.
    SessionAgent,
    /// Read or control the session's durable long-running goal.
    SessionGoal,
    /// Pause or resume a session's harness (model loop, tools and queue).
    SessionPause,
    /// List the sessions this workspace knows.
    SessionList,
    /// Resume a session from its event log.
    SessionResume,
    /// Read the current plan projection.
    PlanGet,
    /// Read the coordinator board's lane count, read-only.
    BoardStatus,
    /// List the runs of a session.
    RunList,
    /// Read one run.
    RunGet,
    /// Read the ledger's spend and the session's running agents.
    BudgetGet,
    /// Read one role's card: its prompt, grant, model and task.
    AgentCard,
    /// Read the workflow graph of a session's current run.
    WorkflowGraph,
    /// The knowledge map's L0 cluster summary.
    GraphOverview,
    /// The knowledge map's L1 cluster subgraph.
    GraphView,
    /// The knowledge map's L2 node facts and ego.
    GraphNode,
    /// Empty the code graph and index the workspace again.
    GraphRebuild,
    /// The tests a change can reach, and the blind spots that leave.
    Tests,
    /// The symbols one test reaches, the inverse view.
    Symbols,
    /// Replay a session's log twice and compare the two fingerprints.
    Replay,
    /// Analyse the four records and write the defect ledger.
    Improve,
    /// Finish a recorded session: write its report and a proposed diff.
    Finish,
    /// Write the vault's generated coverage files.
    VaultReport,
    /// Validate and write one board item through the board's own validator.
    PlanEdit,
    /// Explain a configuration key: the effective value and the layer that set it.
    ConfigExplain,
    /// Write one configuration key in the workspace layer.
    ConfigSet,
    /// Resolve every layer and report what was read.
    ConfigCheck,
    /// Report every doctor check and its verdict.
    DiagnosticsDoctor,
    /// Report every decision record and its verdict.
    DiagnosticsRecords,
    /// Explain a routing decision or one provider's admission.
    ModelsExplain,
    /// List stored credential providers, their last four characters and source.
    CredentialList,
    /// Store one provider credential; the value is never echoed back.
    CredentialSet,
    /// Delete one provider credential from the store.
    CredentialRemove,
    /// Validate every skill in the workspace and report every refusal.
    SkillsValidate,
    /// Install one package into the workspace's skills layer.
    SkillsInstall,
    /// Deprecate one skill, delete its package and keep its history.
    SkillsRemove,
    /// List every installed addon: its state, digest and load order.
    AddonsList,
    /// Install a vendored addon into the workspace's addons directory.
    AddonsInstall,
    /// Remove an installed addon and delete its files.
    AddonsRemove,
    /// Report one doctor finding per addon.
    AddonsDoctor,
    /// Explain a permission decision for an action on a resource.
    PermissionsExplain,
    /// Ask what a checkout would run, and answer for a set of artifacts.
    WorkspaceTrustRequest,
    /// Start a workflow for a session, against one board item.
    SessionWorkflow,
    /// Read a workflow's open question, or answer it.
    SessionQuestion,
    /// Answer the question an agent put to the operator.
    AskAnswer,
    /// List the application targets this daemon can reach.
    AppList,
    /// Describe one application target: its actions, observations, permissions.
    AppDescribe,
    /// Read one application target's tree.
    AppInspect,
    /// Act on one application target, and return the typed postcondition.
    AppAct,
    /// Observe one application target: an artifact or a value.
    AppObserve,
    /// Advance a steppable application target.
    AppStep,
    /// Snapshot one application target to a replayable artifact.
    AppSnapshot,
    /// Wait for a predicate on one application target, until a deadline.
    AppWaitFor,
    /// Subscribe to the event stream from a cursor.
    Subscribe,
}

impl Method {
    /// Every method, in the order `docs/protocol.md` lists them.
    pub const ALL: &'static [Self] = &[
        Self::Hello,
        Self::SessionCreate,
        Self::SessionEnsure,
        Self::SessionPrompt,
        Self::SessionRepl,
        Self::SessionQueue,
        Self::SessionRewind,
        Self::SessionAttachment,
        Self::KernelStatus,
        Self::SessionCancel,
        Self::Effort,
        Self::SessionModel,
        Self::SessionAgent,
        Self::SessionGoal,
        Self::SessionPause,
        Self::SessionList,
        Self::SessionResume,
        Self::PlanGet,
        Self::BoardStatus,
        Self::RunList,
        Self::RunGet,
        Self::BudgetGet,
        Self::AgentCard,
        Self::WorkflowGraph,
        Self::GraphOverview,
        Self::GraphView,
        Self::GraphNode,
        Self::GraphRebuild,
        Self::Tests,
        Self::Symbols,
        Self::Replay,
        Self::Improve,
        Self::Finish,
        Self::VaultReport,
        Self::PlanEdit,
        Self::ConfigExplain,
        Self::ConfigSet,
        Self::ConfigCheck,
        Self::DiagnosticsDoctor,
        Self::DiagnosticsRecords,
        Self::ModelsExplain,
        Self::CredentialList,
        Self::CredentialSet,
        Self::CredentialRemove,
        Self::SkillsValidate,
        Self::SkillsInstall,
        Self::SkillsRemove,
        Self::AddonsList,
        Self::AddonsInstall,
        Self::AddonsRemove,
        Self::AddonsDoctor,
        Self::PermissionsExplain,
        Self::WorkspaceTrustRequest,
        Self::SessionWorkflow,
        Self::SessionQuestion,
        Self::AskAnswer,
        Self::AppList,
        Self::AppDescribe,
        Self::AppInspect,
        Self::AppAct,
        Self::AppObserve,
        Self::AppStep,
        Self::AppSnapshot,
        Self::AppWaitFor,
        Self::Subscribe,
    ];

    /// The wire name.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Hello => "hello",
            Self::SessionCreate => "session.create",
            Self::SessionEnsure => "session.ensure",
            Self::SessionPrompt => "session.prompt",
            Self::SessionRepl => "session.repl",
            Self::SessionQueue => "session.queue",
            Self::SessionRewind => "session.rewind",
            Self::SessionAttachment => "session.attachment",
            Self::KernelStatus => "kernel.status",
            Self::SessionCancel => "session.cancel",
            Self::Effort => "effort",
            Self::SessionModel => "session.model",
            Self::SessionAgent => "session.agent",
            Self::SessionGoal => "session.goal",
            Self::SessionPause => "session.pause",
            Self::SessionList => "session.list",
            Self::SessionResume => "session.resume",
            Self::PlanGet => "plan.get",
            Self::BoardStatus => "board.status",
            Self::RunList => "run.list",
            Self::RunGet => "run.get",
            Self::BudgetGet => "budget.get",
            Self::AgentCard => "agent.card",
            Self::WorkflowGraph => "workflow.graph",
            Self::GraphOverview => "graph.overview",
            Self::GraphView => "graph.view",
            Self::GraphNode => "graph.node",
            Self::GraphRebuild => "graph.rebuild",
            Self::Tests => "tests",
            Self::Symbols => "symbols",
            Self::Replay => "replay",
            Self::Improve => "improve",
            Self::Finish => "finish",
            Self::VaultReport => "vault.report",
            Self::PlanEdit => "plan.edit",
            Self::ConfigExplain => "config.explain",
            Self::ConfigSet => "config.set",
            Self::ConfigCheck => "config.check",
            Self::DiagnosticsDoctor => "diagnostics.doctor",
            Self::DiagnosticsRecords => "diagnostics.records",
            Self::ModelsExplain => "models.explain",
            Self::CredentialList => "credential.list",
            Self::CredentialSet => "credential.set",
            Self::CredentialRemove => "credential.remove",
            Self::SkillsValidate => "skills.validate",
            Self::SkillsInstall => "skills.install",
            Self::SkillsRemove => "skills.remove",
            Self::AddonsList => "addons.list",
            Self::AddonsInstall => "addons.install",
            Self::AddonsRemove => "addons.remove",
            Self::AddonsDoctor => "addons.doctor",
            Self::PermissionsExplain => "permissions.explain",
            Self::WorkspaceTrustRequest => "workspace.trust.request",
            Self::SessionWorkflow => "session.workflow",
            Self::SessionQuestion => "session.question",
            Self::AskAnswer => "ask.answer",
            Self::AppList => "app.list",
            Self::AppDescribe => "app.describe",
            Self::AppInspect => "app.inspect",
            Self::AppAct => "app.act",
            Self::AppObserve => "app.observe",
            Self::AppStep => "app.step",
            Self::AppSnapshot => "app.snapshot",
            Self::AppWaitFor => "app.wait_for",
            Self::Subscribe => "subscribe",
        }
    }

    /// The members a `params` object may carry for this method.
    #[must_use]
    pub const fn allowed_fields(self) -> &'static [&'static str] {
        match self {
            Self::Hello => Hello::FIELDS,
            Self::SessionCreate => &["title", "agent"],
            Self::SessionPrompt => &["session", "text"],
            Self::SessionRepl => &["session", "code", "rerun_of"],
            Self::SessionQueue => &[
                "session", "action", "text", "id", "reason", "finished", "mode",
            ],
            Self::SessionRewind => &[
                "session",
                "action",
                "kept_id",
                "hidden",
                "expected_revision",
            ],
            Self::SessionAttachment => &[
                "session",
                "action",
                "name",
                "data",
                "id",
                "upload_id",
                "offset",
                "expected_id",
                "keep",
            ],
            Self::SessionCancel => &["session", "run", "job"],
            Self::Effort => &["session", "level"],
            Self::SessionModel => &["session", "model"],
            Self::SessionAgent => &["session", "agent"],
            Self::SessionGoal => &[
                "session",
                "action",
                "objective",
                "tokens",
                "turns",
                "evidence",
            ],
            Self::SessionPause => &["session", "paused"],
            Self::KernelStatus
            | Self::SessionResume
            | Self::PlanGet
            | Self::RunList
            | Self::BudgetGet
            | Self::Replay
            | Self::WorkflowGraph => &["session"],
            Self::RunGet => &["run"],
            Self::Finish => &["session", "promote"],
            Self::AgentCard => &["session", "role"],
            Self::GraphOverview => &["filters", "limit"],
            Self::GraphView => &["cluster", "filters", "limit"],
            Self::GraphNode => &["node", "filters", "path_to", "impact"],
            Self::PlanEdit => &["item", "content"],
            Self::ConfigExplain => &["key"],
            Self::ConfigSet => &["key", "value", "layer", "hash"],
            Self::Tests => &["paths"],
            Self::Symbols => &["test", "depth"],
            Self::SessionEnsure
            | Self::SessionList
            | Self::AppList
            | Self::BoardStatus
            | Self::GraphRebuild
            | Self::VaultReport
            | Self::ConfigCheck
            | Self::DiagnosticsDoctor
            | Self::DiagnosticsRecords
            | Self::CredentialList
            | Self::SkillsValidate
            | Self::AddonsList
            | Self::AddonsDoctor
            | Self::Improve => &[],
            Self::ModelsExplain => &["role", "size", "entry"],
            Self::CredentialSet => &["provider", "value"],
            Self::CredentialRemove => &["provider"],
            Self::SkillsInstall | Self::AddonsInstall => &["path"],
            Self::SkillsRemove => &["name"],
            Self::AddonsRemove => &["id"],
            Self::PermissionsExplain => &["action", "resource"],
            Self::WorkspaceTrustRequest => &["answers"],
            Self::SessionWorkflow => &["session", "item", "workflow"],
            Self::SessionQuestion | Self::AskAnswer => &["session", "question", "answer"],
            Self::AppDescribe | Self::AppSnapshot => &["target"],
            Self::AppInspect => &["target", "path", "filter", "depth"],
            Self::AppAct => &["target", "action", "args"],
            Self::AppObserve => &["target", "what"],
            Self::AppStep => &["target", "ticks"],
            Self::AppWaitFor => &["target", "predicate", "deadline_ms"],
            Self::Subscribe => &["from", "sessions"],
        }
    }

    /// Look a method up by name.
    ///
    /// The refusal is [`crate::replen_proto::error::Code::UnknownMethod`] and names the name
    /// that was sent, so a client with a typo learns what it typed.
    ///
    /// # Errors
    ///
    /// Returns a [`Refusal`] with [`crate::replen_proto::error::Code::UnknownMethod`] when
    /// `name` is not in [`Method::ALL`].
    pub fn parse(name: &str) -> Result<Self, Refusal> {
        Self::ALL
            .iter()
            .copied()
            .find(|method| method.name() == name)
            .ok_or_else(|| Refusal::unknown_method(name))
    }

    /// Decode this method's params, refusing an unknown member first.
    ///
    /// # Errors
    ///
    /// Returns the refusal [`decode_params`] builds: an unknown member, a
    /// `params` value that is not an object, or a member that does not match
    /// `T`.
    pub fn decode<T: serde::de::DeserializeOwned>(
        self,
        params: Option<&Value>,
    ) -> Result<T, Refusal> {
        decode_params(self, params)
    }
}

// ------------------------------------------------------------------ sessions

/// `session.create` params.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SessionCreate {
    /// A human label for the session. Optional.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// The agent profile to run under. Optional: the daemon's default applies.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
}

/// `session.create` result.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SessionCreated {
    /// The new session.
    pub session: SessionId,
}

/// `session.ensure` params. The method takes none, so the object is empty.
///
/// It names no session on purpose. The unnamed attach asks for *the workspace's
/// first session* and the daemon answers with the one it has or the one it
/// creates; a client with a session id to insist on uses [`SessionResume`],
/// which never creates.
///
/// Its `Deserialize` is written by hand and reads only the object form `{}`.
/// The derive it replaced also accepted the array form `[]` through serde's
/// struct `visit_seq`; that form is now an invalid type.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Serialize)]
pub struct SessionEnsure {}

/// `session.prompt` params: user input for a session.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SessionPrompt {
    /// The session to prompt.
    pub session: SessionId,
    /// The user's text.
    pub text: String,
}

/// `session.prompt` result: the run that now carries the input.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PromptAccepted {
    /// The session.
    pub session: SessionId,
    /// The run that was started. The events follow on the subscription.
    pub run: RunId,
}

/// `session.queue` params: read or mutate the durable prompt queue.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SessionQueue {
    /// The session owning the queue.
    pub session: SessionId,
    /// One of list, enqueue, take, cancel, update, clear, pause, resume.
    pub action: String,
    /// Prompt text for enqueue or update.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    /// Item id for take, cancel or update.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    /// Pause reason.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// Outcome spelling of the run that just finished, for the dispatch action.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finished: Option<String>,
    /// Delivery mode for enqueue or update: `queue` or `next_round`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<String>,
}

/// The session settings evaluated when a queued prompt is dispatched.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub struct QueueDispatchView {
    /// Model selected for the dispatch.
    pub model: String,
    /// Reasoning effort selected for the dispatch, when configured.
    pub effort: Option<String>,
    /// Agent role selected for the dispatch.
    pub agent: String,
    /// Permission-policy fact evaluated at dispatch time.
    pub permissions: String,
}

/// One prompt in the durable queue.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub struct QueueItemView {
    /// Stable item id.
    pub id: String,
    /// Prompt text.
    pub text: String,
    /// Creation time in milliseconds since the Unix epoch.
    pub created_at_ms: i64,
    /// Delivery mode: `queue` or `next_round`.
    pub mode: String,
    /// Immutable attachment digest refs carried by the prompt.
    #[serde(default)]
    pub attachments: Vec<String>,
    /// Whether a run has already claimed this item.
    pub claimed: bool,
    /// Session model/effort/agent/permission settings evaluated at dispatch.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dispatch: Option<QueueDispatchView>,
}

/// `session.queue` result: the queue after the action.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub struct SessionQueueView {
    /// The session owning the queue.
    pub session: SessionId,
    /// Items in FIFO order.
    pub items: Vec<QueueItemView>,
    /// Pause reason, when dispatch is paused.
    pub paused: Option<String>,
    /// The item removed by a take action.
    pub taken: Option<QueueItemView>,
}

/// `session.rewind` params: read or write the durable rewind marker.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SessionRewind {
    /// The session whose conversation is rewound.
    pub session: SessionId,
    /// One of get, to, clear.
    pub action: String,
    /// Kept message identifier for the to action.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kept_id: Option<String>,
    /// Number of later messages hidden by the rewind.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hidden: Option<u64>,
    /// Conversation revision the client confirmed against; a mismatch is a stale confirmation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_revision: Option<String>,
}

/// `session.rewind` result: the current durable rewind marker.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub struct SessionRewindView {
    /// The session whose rewind marker was read or written.
    pub session: SessionId,
    /// Kept message identifier, when rewound.
    pub kept_id: Option<String>,
    /// Number of hidden later messages.
    pub hidden: u64,
    /// Rewind time in milliseconds since the Unix epoch.
    pub rewound_at_ms: Option<i64>,
    /// Current deterministic revision of the active conversation.
    pub revision: String,
    /// New session created by a fork action.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub forked: Option<SessionId>,
}

/// session.attachment params: list, upload or read session attachments.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SessionAttachment {
    /// The session owning the attachment store.
    pub session: SessionId,
    /// One of `list`, `put`, `get`, `gc`, `upload_begin`, `upload_chunk`, `upload_commit` or `upload_abort`.
    pub action: String,
    /// Display filename for put.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Base64 payload for put.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data: Option<String>,
    /// Attachment digest id for get.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    /// Upload session identifier for chunked upload actions.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub upload_id: Option<String>,
    /// Byte offset for the next chunk in a resumable upload.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub offset: Option<u64>,
    /// Expected Blake3 digest verified when committing an upload.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_id: Option<String>,
    /// Extra attachment ids to keep during a garbage-collection action.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub keep: Vec<String>,
}

/// Metadata for one stored attachment.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub struct AttachmentView {
    /// Blake3 digest id.
    pub id: String,
    /// Sanitised display filename.
    pub name: String,
    /// Sniffed MIME type.
    pub mime: String,
    /// image, video, text or file.
    pub kind: String,
    /// Byte length.
    pub bytes: u64,
    /// Image width in pixels, when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub width: Option<u32>,
    /// Image height in pixels, when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub height: Option<u32>,
    /// Video duration in milliseconds, when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<u64>,
    /// Creation time in milliseconds since the Unix epoch.
    pub created_at_ms: i64,
}

/// session.attachment result.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub struct SessionAttachmentView {
    /// The session owning the attachment store.
    pub session: SessionId,
    /// Stored attachments, newest first.
    pub items: Vec<AttachmentView>,
    /// The uploaded or read attachment metadata, when one was selected.
    pub attachment: Option<AttachmentView>,
    /// Base64 bytes for get.
    pub data: Option<String>,
    /// Current byte length of a chunked upload session.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub offset: Option<u64>,
}

/// `session.repl` params: execute one cell outside a model turn.
///
/// The same confined kernel and event vocabulary `repl` uses inside a run:
/// the daemon starts a run with no provider call, publishes the cell's
/// `tool_call.started` / `cell.finished` facts and ends it with `run.finished`.
/// `rerun_of` is an optional client label carried through to the events.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SessionRepl {
    /// The session whose sandboxed kernel runs the cell.
    pub session: SessionId,
    /// The Python source to execute.
    pub code: String,
    /// The earlier cell number a client attributes this run to, when it is a rerun.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rerun_of: Option<usize>,
}

/// `kernel.status` params: the session whose kernel is asked about.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct KernelStatusGet {
    /// The session whose kernel state is read.
    pub session: SessionId,
}

/// `kernel.status` result: the supervised kernel's lifecycle.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct KernelStatusView {
    /// The session the kernel serves.
    pub session: SessionId,
    /// `starting`, `running`, `restarting`, `error` or `crashed`.
    pub state: String,
    /// Child process id while running.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pid: Option<u32>,
    /// The last error or crash message, when there is one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// How many automatic restarts this session's kernel has performed.
    #[serde(default)]
    pub restarts: u64,
    /// Whether the last error was a hard crash (process exit).
    #[serde(default)]
    pub crashed: bool,
    /// Monotonic change counter for client popup de-duplication.
    #[serde(default)]
    pub generation: u64,
}

/// `session.cancel` params.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SessionCancel {
    /// The session.
    pub session: SessionId,
    /// The run to cancel. Absent means the session's in-flight run.
    ///
    /// With `job` present this narrows the job's owner instead: a job id is
    /// unique per run because call ids restart with every kernel.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run: Option<RunId>,
    /// One deferred job to cancel instead of the run, by the call id
    /// `job.started` named.
    ///
    /// Present means this request stops that job and leaves the run alone.
    /// Absent means the request keeps its original meaning and stops the run.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub job: Option<String>,
}

/// `session.cancel` result.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CancelResult {
    /// Whether a run was actually cancelled.
    pub cancelled: bool,
}

/// `effort` params: read or set one session's reasoning effort.
///
/// `level` absent reads the session's current choice; present sets it.
/// The word is `level`, not a provider spelling: the daemon validates it
/// against the catalogue of the model it will actually call and refuses a
/// level outside that list naming both.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SessionEffort {
    /// The session whose effort is read or set.
    pub session: SessionId,
    /// The level to set, as the catalogue spells it. Absent reads.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub level: Option<String>,
}

/// `effort` result: the session's choice after the call.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SessionEffortView {
    /// The session.
    pub session: SessionId,
    /// The session's chosen level, or `None` when it has chosen none.
    pub level: Option<String>,
    /// The model the choice was validated against: the model this daemon
    /// will actually call for the session's turns.
    pub model: String,
    /// The levels that model's catalogue entry offers. Empty when the
    /// entry declares none.
    pub offered: Vec<String>,
    /// Why no level is offered, in the daemon's own words, when
    /// `offered` is empty. Absent when the model offers levels: a
    /// picker with rows needs no reason, and a picker without rows
    /// draws this sentence instead of inventing one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    /// The endpoint-reported default effort, when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default: Option<String>,
}

/// `session.model` params: read or set one session's model choice.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SessionModel {
    /// The session whose model is read or set.
    pub session: SessionId,
    /// The model id or routing.models key to select. Absent reads.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
}

/// One model offered by the session model picker.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ModelOption {
    /// The routing.models key / model id used to select it.
    pub id: String,
    /// Provider name from the model route.
    pub provider: String,
    /// Effective context window (endpoint/profile wins over config).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context: Option<u32>,
    /// Where the context value came from: endpoint, probe, config, unknown.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_source: Option<String>,
    /// Maximum output tokens, when the endpoint stated one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_output: Option<u32>,
    /// Effective effort levels.
    #[serde(default)]
    pub efforts: Vec<String>,
    /// Where the effort list came from.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub efforts_source: Option<String>,
    /// Endpoint-reported default effort, when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_effort: Option<String>,
    /// Whether the model accepts images.
    #[serde(default)]
    pub vision: bool,
    /// Capabilities measured true (tools, streaming, reasoning, ...).
    #[serde(default)]
    pub capabilities: Vec<String>,
    /// Configured values that disagreed with endpoint facts.
    #[serde(default)]
    pub conflicts: Vec<String>,
}

/// `session.model` result.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SessionModelView {
    /// The session.
    pub session: SessionId,
    /// The model the session's next turn will use.
    pub model: String,
    /// Provider of the selected model, when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
    /// The models configured in routing.models.
    pub offered: Vec<ModelOption>,
}

/// `session.agent` params: read or set one session's agent role.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SessionAgent {
    /// The session whose agent is read or set.
    pub session: SessionId,
    /// The role id to select. Absent reads.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
}

/// One agent role option.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AgentOption {
    /// Role id (`plan`, `implementer`, ...).
    pub id: String,
    /// Display label (`Plan`, `Build`, ...).
    pub label: String,
    /// Short description.
    #[serde(default)]
    pub description: String,
}

/// `session.agent` result.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SessionAgentView {
    /// The session.
    pub session: SessionId,
    /// The active agent role id.
    pub agent: String,
    /// Display label for the active role.
    pub label: String,
    /// Roles offered by this build.
    pub offered: Vec<AgentOption>,
}

/// `session.goal` params: read or control one session's durable goal.
///
/// `action` is `get` (the default), `set`, `pause`, `resume`, `complete`
/// or `clear`. `set` requires a non-empty `objective` and accepts optional
/// `tokens` and `turns` budgets; `complete` requires non-empty `evidence`.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SessionGoal {
    /// The session whose goal is read or changed.
    pub session: SessionId,
    /// The action; absent reads the goal.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub action: Option<String>,
    /// The objective to set.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub objective: Option<String>,
    /// Weighted-token budget for the goal.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tokens: Option<u64>,
    /// Turn budget for the goal.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turns: Option<u32>,
    /// Evidence proving a completed goal; required for `complete`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub evidence: Option<String>,
}

/// One session goal as a client draws it.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GoalView {
    /// What the goal must achieve.
    pub objective: String,
    /// One of `active`, `paused`, `complete`, `budget_limited`.
    pub status: String,
    /// Weighted tokens spent toward the goal.
    #[serde(default)]
    pub tokens_used: u64,
    /// Weighted-token budget.
    pub token_budget: u64,
    /// Turns spent toward the goal.
    #[serde(default)]
    pub turns_used: u32,
    /// Turn budget.
    pub turn_budget: u32,
    /// The completion evidence, when completed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub evidence: Option<String>,
}

/// `session.goal` result.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SessionGoalView {
    /// The session.
    pub session: SessionId,
    /// The goal after the call, or `None` when cleared.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub goal: Option<GoalView>,
}

/// `session.pause` params: read or set one session's harness pause state.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SessionPause {
    /// The session whose harness is read or paused.
    pub session: SessionId,
    /// `Some(true)` pauses, `Some(false)` resumes, `None` reads.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub paused: Option<bool>,
}

/// `session.pause` result.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SessionPauseView {
    /// The session.
    pub session: SessionId,
    /// Whether the harness is paused after the call.
    pub paused: bool,
}

/// `session.list` params. The method takes none, so the object is empty.
///
/// Its `Deserialize` is written by hand and reads only the object form `{}`.
/// The derive it replaced also accepted the array form `[]` through serde's
/// struct `visit_seq`; that form is now an invalid type.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Serialize)]
pub struct SessionList {}

/// Deserialize an empty params object, refusing every member by name.
///
/// The params types that take no members cannot derive `Deserialize` with
/// `deny_unknown_fields`: serde generates an uninhabited field enum, and
/// clippy reads it as an empty enum. This visitor keeps the same strictness
/// without that generated enum.
///
/// It reads a map only. A derived struct decoder also reads the array form
/// `[]` through `visit_seq`, so that form is the one answer that differs from
/// the derive.
pub(crate) fn deserialize_empty_object<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<(), D::Error> {
    struct EmptyVisitor;

    impl<'de> serde::de::Visitor<'de> for EmptyVisitor {
        type Value = ();

        fn expecting(&self, formatter: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
            formatter.write_str("an empty params object")
        }

        fn visit_map<A: serde::de::MapAccess<'de>>(
            self,
            mut map: A,
        ) -> Result<Self::Value, A::Error> {
            if let Some(field) = map.next_key::<String>()? {
                return Err(serde::de::Error::unknown_field(&field, &[]));
            }
            Ok(())
        }
    }

    deserializer.deserialize_map(EmptyVisitor)
}

impl<'de> Deserialize<'de> for SessionEnsure {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserialize_empty_object(deserializer)?;
        Ok(Self {})
    }
}

impl<'de> Deserialize<'de> for SessionList {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserialize_empty_object(deserializer)?;
        Ok(Self {})
    }
}

/// One row of `session.list`.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SessionSummary {
    /// The session.
    pub session: SessionId,
    /// Its label, if it has one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// The highest event sequence the session has. A client resumes from here.
    pub last_seq: u64,
}

/// `session.list` result.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SessionListResult {
    /// The sessions, oldest first.
    pub sessions: Vec<SessionSummary>,
}

/// `session.resume` params.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SessionResume {
    /// The session to resume.
    pub session: SessionId,
}

/// `session.resume` result.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SessionResumed {
    /// The session.
    pub session: SessionId,
    /// Its label, if it has one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// The highest event sequence the session has.
    pub last_seq: u64,
}

// ---------------------------------------------------------------------- plan

/// `plan.get` params.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlanGet {
    /// The session whose plan is asked for.
    pub session: SessionId,
}

/// `plan.get` result.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlanView {
    /// The session.
    pub session: SessionId,
    /// The plan projection, owned and versioned by `replen-plan`, or absent when
    /// the session has no plan.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plan: Option<Value>,
}

// --------------------------------------------------------------------- board

/// `board.status` params. The method takes none, so the object is empty.
///
/// The daemon knows the checkout it serves; a client that could name a board
/// path could ask one daemon about another tree. Its `Deserialize` is written
/// by hand and reads only the object form `{}`.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Serialize)]
pub struct BoardStatusGet {}

impl<'de> Deserialize<'de> for BoardStatusGet {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserialize_empty_object(deserializer)?;
        Ok(Self {})
    }
}

/// Why the board could not be read.
///
/// The three arms are distinct on purpose: an absent board is a checkout that
/// has no board, an unreadable one has a board whose reader cannot run or whose
/// read failed at the OS boundary, and a malformed one answered and was not a
/// board. Collapsing them would make a missing `dispatch.py` look like an empty
/// board, which a client would draw as a plausible zero.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BoardProblem {
    /// No board directory under the checkout.
    Absent,
    /// The board exists but its reader could not run, or the read failed.
    Unreadable,
    /// The reader ran and its answer is not a board.
    Malformed,
}

impl BoardProblem {
    /// The word a client draws and the daemon puts in `details.reason`.
    #[must_use]
    pub const fn text(self) -> &'static str {
        match self {
            Self::Absent => "absent",
            Self::Unreadable => "unreadable",
            Self::Malformed => "malformed",
        }
    }

    /// Parse the wire word back, `None` when it names no arm.
    ///
    /// A client reads `details.reason` with this rather than matching strings
    /// itself, so a word the daemon did not name stays `None` instead of
    /// becoming a fourth arm.
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "absent" => Some(Self::Absent),
            "unreadable" => Some(Self::Unreadable),
            "malformed" => Some(Self::Malformed),
            _ => None,
        }
    }
}

/// Why no more lane may start, when `BoardStatus::available` is zero.
///
/// Load is not a variant: it is reported, never a gate, because it lags while
/// existing lanes build. A caller's own ceiling is not a variant either: the
/// board read has no caller, and `plan --lanes N` reports its free count
/// without a wire reason.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LaneLimit {
    /// The free-memory floor, or the memory capacity estimate.
    Memory,
    /// The configured maximum, or the core ceiling, is reached.
    Cap,
}

impl LaneLimit {
    /// The word the status line draws.
    #[must_use]
    pub const fn text(self) -> &'static str {
        match self {
            Self::Memory => "memory",
            Self::Cap => "cap",
        }
    }
}

/// `board.status` result: the coordinator board's queue, read-only.
///
/// Every member is the board's own: `running`, `ready`, `held_by_cap` and
/// `weight` are item states and sizes, and `cap`/`available` are the same
/// `available_lanes` arithmetic `dispatch.py plan` prints. The daemon adds
/// `age_seconds` from its cache; the board never states an age.
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BoardStatus {
    /// Lanes an in-progress item holds right now.
    pub running: u32,
    /// Open, dependency-free items that take a lane.
    pub ready: u32,
    /// Ready items the lane cap keeps waiting.
    pub held_by_cap: u32,
    /// The size weight of the in-progress items.
    pub weight: u32,
    /// The lane cap: `min(max_subagents, cores)`, lowered by memory.
    pub cap: u32,
    /// How many more implementers may start.
    pub available: u32,
    /// Why `available` is zero, when it is.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<LaneLimit>,
    /// The core count the board read.
    pub cores: u32,
    /// The one-minute load the board read. Reported, never a gate.
    pub load: f64,
    /// Total physical memory, in GiB.
    pub memory_gib: u32,
    /// Free plus reclaimable memory, in GiB.
    pub free_memory_gib: u32,
    /// How old the daemon's cached answer is, in seconds.
    #[serde(default)]
    pub age_seconds: u64,
    /// The effort the running work is briefed at, when one item is running.
    ///
    /// The board's own `effort` field for the item in progress, so a client can
    /// draw "what is working, and how hard it was asked to think" beside the
    /// model and the agent. Absent when nothing runs, or when two running items
    /// disagree - the board answers `None` rather than pick one, because a
    /// value a reader acts on must be the board's and not the client's guess.
    ///
    /// This is not `reasoning_effort`: that is a per-provider request control
    /// and the table below forbids it. This is the board's planning word.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    /// The item the effort belongs to, when one is running.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort_item: Option<String>,
}

// ---------------------------------------------------------------------- runs

/// Where a run is in its life.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RunState {
    /// Accepted, not started.
    Queued,
    /// In flight.
    Running,
    /// Finished successfully.
    Done,
    /// Cancelled by a client or by policy.
    Cancelled,
    /// Finished with a failure.
    Failed,
}

/// One row of `run.list`, and the result of `run.get`.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RunSummary {
    /// The run.
    pub run: RunId,
    /// The session it belongs to.
    pub session: SessionId,
    /// Where it is in its life.
    pub state: RunState,
}

/// `run.list` params.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RunList {
    /// The session whose runs are asked for.
    pub session: SessionId,
}

/// `run.list` result.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RunListResult {
    /// The runs, oldest first.
    pub runs: Vec<RunSummary>,
}

/// `run.get` params.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RunGet {
    /// The run to read.
    pub run: RunId,
}

// --------------------------------------------------------------------- money

/// `budget.get` params.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BudgetGet {
    /// The session whose spend is asked for. The pool comes with it.
    pub session: SessionId,
}

/// The pool as a report sees it.
///
/// The credit figures are the ledger's own: `credits_committed` is the whole
/// credits the pool has promised or paid, floored on the credit, so a client
/// never subtracts `available` from `credits` and gets a different answer from
/// the pool.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PoolView {
    /// The configured size of the pool in credits.
    pub credits: u64,
    /// The whole credits the pool has committed, floored.
    pub credits_committed: u64,
    /// The whole credits still available, floored.
    pub credits_available: u64,
    /// What one credit is worth, in weighted tokens.
    pub tokens_per_credit: u64,
    /// The whole pool, in weighted tokens.
    pub capacity: u64,
    /// Everything settled, charged in full.
    pub spent: u64,
    /// Everything held by live reservations.
    pub reserved: u64,
    /// What a reservation may still take.
    pub available: u64,
    /// How far the committed spend exceeds the capacity.
    pub deficit: u64,
    /// How many reservations are live.
    pub live: u64,
}

/// Tokens in, out and cached, and the weighted charge.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TotalsView {
    /// How many model calls settled.
    pub turns: u64,
    /// Prompt tokens, cached reads and writes included.
    pub input: u64,
    /// Prompt tokens served from a cache.
    pub cache_read: u64,
    /// Prompt tokens written to a cache.
    pub cache_write: u64,
    /// Output tokens, reasoning included.
    pub output: u64,
    /// Reasoning tokens, a subset of [`TotalsView::output`].
    pub reasoning: u64,
    /// The weighted tokens the pool charged.
    pub weighted: u64,
    /// How many of the turns carried a price.
    pub priced_turns: u64,
    /// How many carried none, which is why the money total is absent.
    pub unpriced_turns: u64,
}

/// The spend under one model.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ModelSpend {
    /// The model, or absent when the run recorded no route.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// The provider the route named, when it named one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
    /// Its tokens and charge.
    pub totals: TotalsView,
}

/// The spend under one agent.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AgentSpend {
    /// The agent name, as the attribution spells it.
    pub agent: String,
    /// The models this agent's turns were billed to, in name order.
    ///
    /// From the ledger's all-turn `(agent, model)` tally, not from the bounded
    /// per-turn window: a model whose only turn fell out of the window is still
    /// a model the agent used.
    pub models: Vec<String>,
    /// Its tokens and charge.
    pub totals: TotalsView,
}

/// One settled model call.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TurnSpend {
    /// The ledger-local turn number, from one.
    pub index: u64,
    /// The agent the call belonged to.
    pub agent: String,
    /// The model, when the run recorded a route.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// Pricing provenance for this call (`endpoint`, `config`,
    /// `provider_discovery`, `models_dev`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub price_source: Option<String>,
    /// The provider, when the route named one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
    /// The routing reason, when the caller recorded one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// Prompt tokens, cached included.
    pub input: u64,
    /// Prompt tokens served from a cache.
    pub cache_read: u64,
    /// Prompt tokens written to a cache.
    pub cache_write: u64,
    /// Output tokens.
    pub output: u64,
    /// Reasoning tokens.
    pub reasoning: u64,
    /// The weighted tokens the pool charged.
    pub weighted: u64,
    /// The reservation the call held when it settled.
    pub reserved: u64,
    /// How far the charge exceeded the reservation.
    pub overrun: u64,
}

/// The routing decision recorded for one agent.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RouteView {
    /// The agent the route was recorded for.
    pub agent: String,
    /// The model the run was started on.
    pub model: String,
    /// The provider the model is reached through, when named.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
    /// Why this model, in the routing decision's own words.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// The model the decision fell back to, when it needed one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fallback: Option<String>,
}

/// How full the conversation is against the model's window.
///
/// `used` is the prompt token count of the session's last model call, which is
/// the request the provider measured; `window` is the model's configured
/// context. Both are the daemon's: the client prints the fraction, it does not
/// measure a request.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ContextView {
    /// The last request's prompt tokens.
    pub used: u64,
    /// The model's configured context window.
    pub window: u64,
    /// The model the window belongs to.
    pub model: String,
}

/// Where a present provider key was found.
///
/// A source is a place, never a value: the three arms name the OS keyring, the
/// credentials file, and the environment variable a provider entry declares.
/// There is no member that could carry the key itself, a prefix of it or its
/// length, so a `Present` answer cannot leak one by construction.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum KeySource {
    /// The operating system's secret store.
    Keyring,
    /// `~/.config/replen/credentials.toml`.
    CredentialsFile,
    /// The environment variable the provider entry declares.
    Environment {
        /// The variable's name, never its value.
        variable: String,
    },
}

impl core::fmt::Display for KeySource {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::Keyring => f.write_str("keyring"),
            Self::CredentialsFile => f.write_str("credentials.toml"),
            Self::Environment { variable } => write!(f, "env:{variable}"),
        }
    }
}

/// Whether a provider key is present, and never its value.
///
/// The value is never on the wire, in a frame, in an error or in a log. The
/// daemon answers this from the tree's one credential resolver; a daemon that
/// has no presence query (an older build) sends [`KeyPresence::NotReported`],
/// which is not the same as [`KeyPresence::Absent`].
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum KeyPresence {
    /// The daemon proved a key is configured, and where it came from.
    Present {
        /// The source that produced the key.
        source: KeySource,
    },
    /// The daemon proved no key is configured.
    Absent,
    /// A source could not be asked, so presence could not be established.
    ///
    /// The reason is the credential resolver's typed refusal, rendered in the
    /// daemon through `SecretError`'s `Display`, which carries the provider,
    /// the path, the mode, the owner and the line number and never the value.
    /// That is a rule the daemon keeps, not a shape this type forbids: `reason`
    /// is a `String`, and a daemon that put a value in it would compile. The
    /// line is held by a test, `a_locked_store_is_unknown_with_a_reason_not_absent`
    /// in `crates/replen-daemon/src/key_presence.rs`, which plants a canary in a
    /// refused credentials file and asserts it reaches neither the answer's
    /// JSON nor its `Debug`; `redaction_covers_all_paths` in
    /// `crates/replen-secrets/tests/canary.rs` proves the `Display` half.
    Unknown {
        /// Why presence could not be established.
        reason: String,
    },
    /// No producer reported either, which is not the same as absent.
    NotReported,
}

/// One provider in the resolved catalogue.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProviderView {
    /// The catalogue name.
    pub name: String,
    /// The adapter kind, or `-` when the entry names none.
    pub kind: String,
    /// The default model, or `-` when the entry names none.
    pub default_model: String,
    /// Whether a key is present; never its value.
    pub key: KeyPresence,
}

/// Money the ledger reports for the scope, when it reports any.
///
/// The amount is present only when every contributing turn was priced; an
/// unpriced turn makes the total unknown and the field absent, never a partial
/// sum. The currency is US dollars and it is stated here because the ledger
/// does no conversion: a second currency would be a promise this harness cannot
/// keep. The two turn counts are what let a reader see why a number is absent:
/// `unpriced_turns` above zero is the reason.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Money {
    /// The currency the amount is in. Always `USD`.
    pub currency: String,
    /// The amount, in millionths of the currency's unit.
    pub micros: u64,
    /// How many contributing turns carried a price.
    pub priced_turns: u64,
    /// How many carried none.
    pub unpriced_turns: u64,
}

/// One resolved model rate card with its provenance.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PricingEntry {
    /// The routing model name.
    pub model: String,
    /// Provenance: `config`, `provider_discovery`, `models_dev` or `endpoint`.
    pub source: String,
    /// Millionths of USD per million fresh prompt tokens.
    pub input: u64,
    /// Millionths of USD per million cached prompt tokens.
    pub cache_read: u64,
    /// Millionths of USD per million cache-write prompt tokens.
    pub cache_write: u64,
    /// Millionths of USD per million output tokens.
    pub output: u64,
}

/// Exact spend of one child agent, included in the parent session total.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ChildSpend {
    /// Child session id.
    pub session: String,
    /// Child role.
    pub role: String,
    /// Model the child ran on, when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// Tokens and weighted charge for the child's settled calls.
    pub totals: TotalsView,
    /// Exact money for the child, absent when any call was unpriced.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub money: Option<Money>,
}

/// Billed hidden calls under one bucket (title, summary or compaction).
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HiddenSpend {
    /// Bucket word: `title`, `summary` or `compaction`.
    pub kind: String,
    /// Tokens and weighted charge for this bucket.
    pub totals: TotalsView,
    /// Money for this bucket, absent when any call was unpriced.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub money: Option<Money>,
}

/// `budget.get` result: the pool, the session's spend and its routes.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BudgetReport {
    /// The session this report is scoped to.
    pub session: SessionId,
    /// The pool that pays for it.
    pub pool: PoolView,
    /// The session's totals.
    pub totals: TotalsView,
    /// The session's per-model totals, in model order.
    pub models: Vec<ModelSpend>,
    /// The session's per-agent totals, in agent order.
    pub agents: Vec<AgentSpend>,
    /// Billed hidden calls (title, summary, compaction), in bucket order.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub hidden: Vec<HiddenSpend>,
    /// Child agent spend included in the totals above, one row per child.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub children: Vec<ChildSpend>,
    /// The per-turn rows, newest last, capped by the daemon.
    pub turns: Vec<TurnSpend>,
    /// How many turns the session settled.
    pub turns_total: u64,
    /// How many of them the bounded per-turn window dropped.
    pub turns_dropped: u64,
    /// The routing recorded for the session's agents, in record order.
    pub routes: Vec<RouteView>,
    /// The conversation's fill against its model's window, when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context: Option<ContextView>,
    /// The resolved provider catalogue, with key presence only.
    pub providers: Vec<ProviderView>,
    /// Money the ledger reports, absent when it reports none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub money: Option<Money>,
    /// Resolved model rate cards and where each came from.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pricing: Vec<PricingEntry>,
    /// What the producers do not report, in their own words.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<String>,
}

// -------------------------------------------------------------------- agents

/// `agent.card` params.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AgentCard {
    /// The session whose agent is described.
    pub session: SessionId,
    /// A role to describe instead of the session's own agent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role: Option<String>,
}

/// `agent.card` result: one role's read-only card.
///
/// Every field is the resolver's: the role and its prompt come from
/// `replen-roles`, the mode is the role's declared invocation, and the tools and
/// permissions are the grant's own capability names. The task is the session's
/// title; a brief exists only for a delegate, and this daemon publishes none.
/// The skills are the installed registry's names, which the client already
/// reads for the palette; the card does not copy that list onto the wire.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AgentCardView {
    /// The role name.
    pub role: String,
    /// `main`, `subagent` or `both`, the role's declared invocation.
    pub mode: String,
    /// The prompt's opening paragraph, which is what the run is told it is.
    pub description: String,
    /// The prompt file, relative to the repository root.
    pub prompt_file: String,
    /// The version the prompt file declares.
    pub prompt_version: u32,
    /// The fingerprint of the prompt's bytes.
    pub prompt_hash: String,
    /// The whole prompt, read-only.
    pub instructions: String,
    /// The model the role is configured with, when routing names one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// The read and run capabilities the role holds.
    pub tools: Vec<String>,
    /// The write grant and the question right, in the role's own words.
    pub permissions: Vec<String>,
    /// The session's title, when it has one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task: Option<String>,
    /// The delegate brief; `None` until the delegate runtime publishes one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub brief: Option<String>,
}

// ------------------------------------------------------------------ workflow

/// `workflow.graph` params.
///
/// The graph is a workspace definition, but the run it is drawn with belongs
/// to a session, so the session names which run is asked for. The daemon
/// resolves the workflow layer; a client never names a file or a document.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkflowGraph {
    /// The session whose current workflow run is asked for.
    pub session: SessionId,
}

/// One node of the workflow graph, as the card a client draws.
///
/// The card is the workflow layer's node plus the run trace's last entry for
/// it: the id and label, the kind, the command or role, the state word, the
/// retries spent of the bound, the elapsed time, the cost the ledger recorded
/// and the artifacts the node consumes and produces.
#[derive(Clone, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkflowNodeView {
    /// The node id the edges use.
    pub id: String,
    /// Its human label: `label` when the document has one, the id otherwise.
    pub label: String,
    /// `script`, `agent`, `gate`, `human` or `record`.
    pub kind: String,
    /// `pending`, `running`, `ok`, `failed`, `skipped` or `waiting`.
    pub state: String,
    /// The one line that says what the node does: its command, its role and
    /// model, its question, or a record's note.
    pub detail: String,
    /// The command, on a script or a gate.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
    /// The role, on an agent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role: Option<String>,
    /// The model routing gives the role, when it names one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// How many times a declared `retry` or `loop` edge leaving this node was
    /// taken.
    pub retries: u32,
    /// The sum of the bounds on those edges; zero when none leaves the node.
    pub max_retries: u32,
    /// The elapsed time of the node's last entry, when the host stamped it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub elapsed_ms: Option<u64>,
    /// The weighted tokens the node's entries cost, when the ledger has one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost: Option<u64>,
    /// The names the node's actions read: `{name}` placeholders and `from`.
    #[serde(default)]
    pub inputs: Vec<String>,
    /// The artifacts the node's actions produce.
    #[serde(default)]
    pub outputs: Vec<String>,
    /// The typed code and message that stopped the node, when one did.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// When the node's last entry started, when the host stamped it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started_at_ms: Option<u64>,
    /// When it ended, when the host stamped it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finished_at_ms: Option<u64>,
}

/// One named edge of the workflow graph.
#[derive(Clone, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkflowEdgeView {
    /// Where it leaves.
    pub from: String,
    /// Where it goes.
    pub to: String,
    /// Its name: `on_success`, `on_error`, `on_refusal`, `verdict pass`,
    /// `verdict fail`, `retry`, `loop`, `on_timeout` or `always`.
    pub name: String,
    /// The condition it is taken under, rendered by the layer that owns the
    /// type.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub condition: Option<String>,
    /// The declared bound, on a `retry` or a `loop`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_retries: Option<u32>,
    /// Whether the trace took this edge.
    pub taken: bool,
    /// How many times the trace took it. Zero when it did not; more than one
    /// when a declared loop is spun. The count belongs to this edge, not to a
    /// name shared with another edge, so two retry edges taken once each are
    /// two `1/m` lines rather than two `2/m` lines.
    pub taken_count: u32,
    /// Whether the branch is drawn dashed: the error, refusal, timeout, retry,
    /// loop and failing-verdict branches.
    pub dashed: bool,
}

/// One node the run entered, and the edge it arrived by.
#[derive(Clone, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkflowPathEntry {
    /// The node.
    pub node: String,
    /// The edge taken into it, when one was.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub edge: Option<String>,
}

/// The run the graph is drawn with.
///
/// Every field is the executor's record plus the host's clock and ledger: the
/// daemon does not decide what a step means, it reads the run report it was
/// given. `state` is the run's word; a node's own word is on its card.
#[derive(Clone, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkflowRunView {
    /// `running`, `ok`, `failed`, `refused`, `timed_out`, `completed` or
    /// `stopped`.
    pub state: String,
    /// The node the run is at, when it has not finished.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current: Option<String>,
    /// When the run started, when the host stamped it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started_at_ms: Option<u64>,
    /// When it ended, when the host stamped it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finished_at_ms: Option<u64>,
    /// Every node entered, in order, with the edge that led there.
    #[serde(default)]
    pub path: Vec<WorkflowPathEntry>,
    /// The typed code and message that stopped the run, when one did.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

/// `workflow.graph` result: the bounded graph of the session's current run.
///
/// The document is the daemon's projection of the one workflow type and the
/// one run report. `total_nodes` and `total_edges` are what the layer holds;
/// when they exceed the bounded page, `cut` is true and the client says so on
/// the line that draws the graph.
#[derive(Clone, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkflowGraphView {
    /// The workflow's name.
    pub workflow: String,
    /// The content hash of the document that won its layer.
    pub hash: String,
    /// Whether the loaded graph keeps the shipped procedure.
    pub sealed: bool,
    /// The layer the document came from: `built-in`, `global`, `workspace` or
    /// `project`.
    pub layer: String,
    /// The node execution starts at.
    pub entry: String,
    /// The run, when the host has one for this session.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run: Option<WorkflowRunView>,
    /// The node cards, in identifier order.
    pub nodes: Vec<WorkflowNodeView>,
    /// The edges, in canonical name order.
    pub edges: Vec<WorkflowEdgeView>,
    /// How many nodes the document holds, before the page was cut.
    pub total_nodes: usize,
    /// How many edges the document holds, before the page was cut.
    pub total_edges: usize,
    /// Whether the page dropped nodes or edges. The client never draws a cut
    /// silently.
    pub cut: bool,
}

// -------------------------------------------------------------------- config

/// `config.explain` params.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ConfigExplain {
    /// The dotted key, as `workspace.toml` spells it, for example `git.history`.
    pub key: String,
}

/// One layer's contribution to a configuration key.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ConfigSetting {
    /// The layer that set it.
    pub layer: String,
    /// The value that layer set, rendered.
    pub value: String,
}

/// `config.explain` result: the effective value and where it came from.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ConfigExplanation {
    /// The key that was asked about.
    pub key: String,
    /// The effective value, rendered.
    pub value: String,
    /// The layer that set the effective value.
    pub layer: String,
    /// Whether that layer is above the workspace layer, so a save to the
    /// workspace would not change what the daemon uses.
    ///
    /// The daemon computes it from the layer it resolved, not from the
    /// displayed path: a workspace whose own directory is named `projects` is
    /// still the workspace layer, and a project layer is named by its
    /// directory in the resolved layer set rather than by a path substring.
    #[serde(default)]
    pub overrides_workspace: bool,
    /// The values it overrode, lowest precedence first.
    #[serde(default)]
    pub overrode: Vec<ConfigSetting>,
    /// The content hash a `config.set` for this key must send, drawn from the
    /// workspace layer.
    ///
    /// Absent when the key is not in the workspace layer and the file a write
    /// would create does not exist. A client never reads the file: this is the
    /// value it sends back, and the daemon refuses the write when the file has
    /// moved since. It is a conflict check, not a secret and not a version.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hash: Option<String>,
}

/// The layer a `config.set` writes.
///
/// One variant, deliberately. ADR-0012 decision 4 says a client writes the
/// workspace layer and only the workspace layer; a type with no other variant
/// cannot be made to write the global layer, a project layer or the credentials
/// file by a caller, which is a structural guarantee rather than a check that
/// could be forgotten. The CLI's `--global` is a different surface and does not
/// travel as this type.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConfigLayer {
    /// `<workspace>/<marker>/*.toml`, the only layer a client may write.
    Workspace,
}

/// A value written by `config.set`.
///
/// The variants are the TOML shapes the settings surface offers. There is no
/// constant and no table variant: a constant cannot be written somewhere else,
/// and a table is a shape the surgical writer would have to re-serialize. There
/// is also no credential, provider or secret variant - a value is a setting,
/// and a secret is not a setting.
///
/// The contents of `Text` and `List` are **not inspected**. A pane cannot tell
/// a secret from a policy string, and `git.lane_prefix` may legitimately hold
/// any word; the guarantee is about naming, not about the bytes a setting
/// carries. No member can name a destination, and a credential-shaped key path
/// is refused by name at the daemon.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "kind", content = "value")]
pub enum ConfigValue {
    /// A boolean.
    Bool(bool),
    /// A signed integer.
    Integer(i64),
    /// A string.
    Text(String),
    /// A list of strings. Arrays replace rather than merge in the layer, which
    /// is why a list is written whole.
    List(Vec<String>),
}

/// `config.set` params.
///
/// The four members are exactly the write: the key, the value, the one layer a
/// client may write, and the hash the caller read with `config.explain`. No
/// member names a file or a source, so the payload has nowhere to put a
/// destination; a key path that names a credential is refused by name, and a
/// value that merely looks like a secret is written as the setting it was
/// typed as, because the value is not inspected.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ConfigSet {
    /// The dotted key path, as the layer spells it.
    pub key: String,
    /// The value to write.
    pub value: ConfigValue,
    /// The layer to write. Only `workspace` exists.
    pub layer: ConfigLayer,
    /// The hash `config.explain` reported, absent when it reported no file.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hash: Option<String>,
}

/// `config.set` result: the write, and the effective value it produced.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ConfigSetResult {
    /// The key that was written.
    pub key: String,
    /// The file that changed, relative to the workspace root when it can be.
    pub path: String,
    /// The new content hash of that file.
    pub hash: String,
    /// The effective value after the write, rendered.
    pub value: String,
    /// The layer that now sets the effective value.
    pub layer: String,
    /// Whether that layer is above the workspace layer. See
    /// [`ConfigExplanation::overrides_workspace`].
    #[serde(default)]
    pub overrides_workspace: bool,
    /// The values it overrode, lowest precedence first.
    #[serde(default)]
    pub overrode: Vec<ConfigSetting>,
}

// -------------------------------------------------------------- credentials

/// `credential.list` params. The method takes none: the daemon lists the store
/// the global layer names, and a client cannot redirect it.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Serialize)]
pub struct CredentialList {}

impl<'de> Deserialize<'de> for CredentialList {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserialize_empty_object(deserializer)?;
        Ok(Self {})
    }
}

/// One stored credential as the list reports it.
///
/// The members are the provider, the last four characters and the source.
/// There is deliberately no field a value could travel in: the value is read by
/// the daemon from the store and never sent, and `last_four` is the tail
/// `replen auth list` prints.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CredentialView {
    /// The provider the value is filed under.
    pub provider: String,
    /// The last four characters, or the mask when the value is too short.
    pub last_four: String,
    /// Where the credential came from, never its value.
    pub source: KeySource,
}

/// `credential.list` result: every provider the store holds.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CredentialListResult {
    /// One row per provider.
    pub credentials: Vec<CredentialView>,
    /// The credentials file the list read.
    ///
    /// The daemon names the file so a client can show the store it is about to
    /// edit without resolving a second path of its own. The path is not a
    /// value, and no member of a row can carry one.
    pub file: String,
}

/// `credential.set` params: a provider and the value to store.
///
/// The value is the one secret the protocol carries, and it travels in exactly
/// one direction. The result has no member that could echo it back, and the
/// daemon publishes no event for the call: the type is the whole guarantee that
/// the value reaches no frame, log or event payload.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CredentialSet {
    /// The provider to file the value under.
    pub provider: String,
    /// The value to store. Never echoed.
    pub value: String,
}

/// `credential.set` result: the provider and the tail, never the value.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CredentialSetResult {
    /// The provider the value was filed under.
    pub provider: String,
    /// The last four characters, or the mask when the value is too short.
    pub last_four: String,
}

/// `credential.remove` params: the provider whose entry is deleted.
///
/// The provider name is the store's key. It is not a value, and the result
/// cannot carry one: removing is the one credential write that has no value at
/// all.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CredentialRemove {
    /// The provider to delete.
    pub provider: String,
}

/// `credential.remove` result: what was removed and the file it edited.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CredentialRemoveResult {
    /// The provider the removal named.
    pub provider: String,
    /// Whether the store held an entry for it.
    pub removed: bool,
    /// The credentials file the removal read and wrote.
    pub file: String,
}

// ------------------------------------------------------------ skills

/// `skills.validate` params. The method takes none: the daemon validates the
/// workspace's layers, and a client cannot name a directory to read.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Serialize)]
pub struct SkillsValidate {}

impl<'de> Deserialize<'de> for SkillsValidate {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserialize_empty_object(deserializer)?;
        Ok(Self {})
    }
}

/// `skills.validate` result: the CLI's report and one row per refusal.
///
/// Each refusal is the parser's own `Display`, which names the file and the
/// key. The summary is `text`'s last line, kept separately so a surface can
/// draw it without parsing the report.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SkillsValidateResult {
    /// Whether every declaration parsed.
    pub clean: bool,
    /// The full report `replen skills validate` prints.
    pub text: String,
    /// One sentence per refusal, each naming its file and key.
    pub refusals: Vec<String>,
}

/// `skills.install` params: the package directory to copy.
///
/// The path names a source directory, never a destination. The daemon writes
/// under the workspace's own skills directory, so a client cannot choose where
/// the copy lands.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SkillsInstall {
    /// The directory a `SKILL.toml` sits in, as an absolute path.
    pub path: String,
}

/// `skills.install` result: the name the manifest declared and the directory
/// the package landed in.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SkillsInstallResult {
    /// The skill's manifest name.
    pub name: String,
    /// The directory the package was copied into.
    pub destination: String,
}

/// `skills.remove` params: the skill name to deprecate and delete.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SkillsRemove {
    /// The skill's name, as its directory and manifest spell it.
    pub name: String,
}

/// `skills.remove` result: the package that left the layer and the history
/// that stayed.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SkillsRemoveResult {
    /// The skill's name.
    pub name: String,
    /// The package directory that was removed.
    pub package: String,
    /// Whether the lifecycle journal kept the removal.
    pub history_kept: bool,
}

// -------------------------------------------------------------- addons

/// `addons.list` params. The method takes none: the daemon reads the workspace
/// registry, and a client cannot name a directory to read.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Serialize)]
pub struct AddonsList {}

impl<'de> Deserialize<'de> for AddonsList {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserialize_empty_object(deserializer)?;
        Ok(Self {})
    }
}

/// `addons.list` result: one row per installed addon, in id order.
///
/// A row carries the state, the pinned digest and the load order, which is the
/// whole of what `replen addons list` prints; the client draws the row and can
/// show its detail without a second read.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AddonsListResult {
    /// One row per installed addon, in id order.
    pub addons: Vec<AddonRowView>,
}

/// One addon row: the same facts `replen addons list` prints.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AddonRowView {
    /// The addon's id.
    pub id: String,
    /// The pinned version.
    pub version: String,
    /// How it is loaded: `wasm`, `lua` or whatever the manifest declares.
    pub kind: String,
    /// Its state: `enabled`, `disabled` or `failed`.
    pub state: String,
    /// Its position in the load order, when it is loaded.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub order: Option<usize>,
    /// The content hash the pin vouches for.
    pub digest: String,
    /// The capabilities it may ask the harness for.
    pub capabilities: Vec<String>,
    /// The addons that must load before it.
    pub requires: Vec<String>,
}

/// `addons.doctor` params. The method takes none.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Serialize)]
pub struct AddonsDoctor {}

impl<'de> Deserialize<'de> for AddonsDoctor {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserialize_empty_object(deserializer)?;
        Ok(Self {})
    }
}

/// `addons.doctor` result: one finding per addon, with the CLI's vocabulary.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AddonsDoctorResult {
    /// One finding per installed addon, in id order.
    pub findings: Vec<AddonFindingView>,
    /// Whether any addon is `failed`.
    pub failed: bool,
}

/// One `doctor` finding: the same words `replen addons doctor` prints.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AddonFindingView {
    /// The addon's id.
    pub id: String,
    /// The CLI's verdict word: `ok`, `skip` or `fail`.
    pub status: String,
    /// One sentence, the CLI's detail column.
    pub detail: String,
    /// The addon's version.
    pub version: String,
    /// The addon's state: `enabled`, `disabled` or `failed`.
    pub state: String,
    /// The content hash the pin vouches for.
    pub digest: String,
}

/// `addons.install` params: the directory a vendored addon declares itself in.
///
/// The path names a source directory, never a destination. The daemon copies
/// into the workspace's own addons directory, so a client cannot choose where
/// the copy lands.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AddonsInstall {
    /// The directory holding `addon.toml` and the entry it names.
    pub path: String,
}

/// `addons.install` result: the identity and the digest the pin recorded.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AddonsInstallResult {
    /// The addon's id.
    pub id: String,
    /// The version that was pinned.
    pub version: String,
    /// The state the pin records.
    pub state: String,
    /// The content hash the pin recorded.
    pub digest: String,
}

/// `addons.remove` params: the addon to unpin and delete.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AddonsRemove {
    /// The addon's id.
    pub id: String,
}

/// `addons.remove` result: the addon that left and how many remain.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AddonsRemoveResult {
    /// The addon's id.
    pub id: String,
    /// How many addons remain installed.
    pub remaining: usize,
}

// -------------------------------------------------------------- diagnostics

/// `diagnostics.doctor` params. The method takes none: it reports the workspace
/// the daemon was started in, which is the only workspace a client may ask it
/// about.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Serialize)]
pub struct DiagnosticsQuery {}

impl<'de> Deserialize<'de> for DiagnosticsQuery {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserialize_empty_object(deserializer)?;
        Ok(Self {})
    }
}

/// One doctor check and its verdict.
///
/// `status` is the CLI's own vocabulary - `ok`, `warn`, `fail`, `skipped` - so
/// the sheet draws the word the terminal prints rather than a translation of
/// it. `detail` is the finding's sentence, which for anything but `ok` ends
/// with the command or item that fixes it.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DoctorCheck {
    /// The check's stable name, such as `config` or `tools.git`.
    pub check: String,
    /// The verdict: `ok`, `warn`, `fail` or `skipped`.
    pub status: String,
    /// What the operator should know, and what fixes it.
    pub detail: String,
}

/// `diagnostics.doctor` result.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DoctorReport {
    /// Every check, in the order `replen doctor` prints them.
    pub checks: Vec<DoctorCheck>,
    /// The CLI's tally line, word for word: `doctor: 8 ok, 7 warn, 1 fail, 0 skipped`.
    pub summary: String,
    /// How many checks failed, which is what makes `replen doctor` exit 1.
    pub failed: usize,
}

/// One decision record, as `records check` reports it.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RecordCheckRow {
    /// The frontmatter id, or `-`.
    pub id: String,
    /// The file name.
    pub name: String,
    /// The frontmatter status, or `-`.
    pub status: String,
    /// `ok` for a valid record, `fail` for one carrying a defect.
    pub verdict: String,
    /// The defect for a `fail` row, empty for `ok`.
    pub detail: String,
}

/// `diagnostics.records` result.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RecordsReport {
    /// One row per record, in file order.
    pub rows: Vec<RecordCheckRow>,
    /// The tally line: `N records valid` or `N records, M malformed`.
    pub summary: String,
    /// How many records carry a defect.
    pub malformed: usize,
    /// How many record files were read.
    pub total: usize,
}

/// `config.check` result: the resolve result and the files it read.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ConfigCheckReport {
    /// The files the resolver read, in consultation order.
    pub origins: Vec<String>,
    /// How many keys are in force.
    pub keys: usize,
    /// Whether the configuration resolved. `false` carries the refusal in
    /// `detail` and no origins.
    pub valid: bool,
    /// `configuration is valid`, or the resolver's sentence naming the file,
    /// the line and the key.
    pub detail: String,
}

/// `models.explain` params: exactly one of the two forms.
///
/// `role` asks which model routing chooses for a role at a weight; `entry`
/// names one catalogue entry whose admission is explained. They are mutually
/// exclusive, and the daemon refuses a request that names both or neither.
///
/// The field is `entry`, not `provider`: the table forbids a field named
/// `provider` so a client cannot name one to route around the budget. This
/// method is read-only - naming an entry changes no route, it explains the
/// admission of the entry the operator already named - but the lexical guard
/// stays whole, and `entry` is what the value is: a key of
/// `[providers.catalog]`.
#[derive(Clone, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ModelsExplain {
    /// The role to route for, with `replen models explain --role`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role: Option<String>,
    /// The board weight, `S=1, M=2, L=4, XL=6`. Defaults to `2` when absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size: Option<u8>,
    /// The catalogue entry to explain, the value `replen models explain
    /// --provider` names.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub entry: Option<String>,
}

/// One model routing rejected, and why.
///
/// U6 reads these instead of parsing the report text: the reason is the
/// router's own sentence, so the catalogue marks a ruled-out model with the
/// same words `replen models explain` prints.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RejectedCandidate {
    /// The catalogue name of the model.
    pub name: String,
    /// Why it was not chosen, the router's own sentence.
    pub reason: String,
}

/// `models.explain` result.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ModelsExplainResult {
    /// `role` or `provider`, which form was answered.
    pub mode: String,
    /// The weight a role answer was asked at, when one was named.
    ///
    /// Echoed so a client that asked more than one weight can tell the
    /// answers apart without parsing the report text. Absent for the provider
    /// form, which names no weight.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size: Option<u8>,
    /// Whether a model was chosen, or the provider admitted.
    pub chosen: bool,
    /// The whole report, verbatim from the router or the provider renderer.
    pub report: String,
    /// Every rejected candidate, in routing order. Empty for the provider form.
    pub rejected: Vec<RejectedCandidate>,
    /// The catalogue entry the provider form explains; absent for the role form.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub entry: Option<String>,
}

// --------------------------------------------------------------- permissions
/// What a permission rule decided.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Decision {
    /// Allowed without asking.
    Allow,
    /// Refused.
    Deny,
}

/// `permissions.explain` params.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PermissionsExplain {
    /// The action, for example `fs.write`.
    pub action: String,
    /// The resource the action would touch.
    pub resource: String,
}

/// `permissions.explain` result: the decision, the rule that made it, and the
/// request the daemon was asked about.
///
/// The request is echoed because an answer that cannot say what it is about is
/// half an answer: two explanations in a transcript would otherwise read the
/// same, and a refused question would not say which question failed. The echo
/// is the request params the daemon received, not a copy the client kept.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PermissionExplanation {
    /// What the rules decided.
    pub decision: Decision,
    /// The rule that decided, when a rule did.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rule: Option<String>,
    /// The scope the rule belongs to, when it has one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scope: Option<String>,
    /// The action the daemon was asked about, as the request spelled it. It
    /// survives a request that did not parse.
    pub action: String,
    /// The resource the daemon was asked about, as the request spelled it. It
    /// survives a request that did not parse, which is the case that needs it;
    /// the daemon copies the params rather than the broker's normalized match
    /// text.
    pub resource: String,
    /// Why the request could not be answered, when it could not.
    ///
    /// This is the broker's sentence and stable code, drawn as data. A denial
    /// with no rule, no scope, no refusal and no authority is the class default
    /// answering, which is a different statement and must not be given these
    /// words.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refusal: Option<String>,
    /// Why the action was refused to this principal before a rule was read,
    /// when it was.
    ///
    /// This is the broker's `Explanation::authority` sentence, drawn as data:
    /// today `only a human may perform this action`. A client draws it in the
    /// rule's place, after `refusal` and before the winning rule.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub authority: Option<String>,
}

/// One answer to a trust request.
///
/// The answer names the exact bytes the person read: the client sends back the
/// pin the daemon reported, and the daemon refuses an answer whose pin no
/// longer matches the file. That closes the window between the delta and the
/// decision, which is the window a `git pull` fits in.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TrustAnswer {
    /// The artifact, `workflow:board`, `skill:pdf-tools` or `prompt:reviewer`.
    pub artifact: String,
    /// Whether the person accepted it. `false` records a decline.
    pub accept: bool,
    /// The blake3 pin the request reported for these bytes.
    pub hash: String,
}

/// `workspace.trust.request` params.
///
/// An empty `answers` list asks what the checkout would run and what is
/// restricted. A non-empty one is a set of decisions, applied atomically: one
/// stale pin refuses the whole set rather than accepting half of it.
///
/// The params name no workspace. The daemon answers for the workspace it owns,
/// so a client cannot ask about a directory it is not attached to; the result
/// carries the canonical path.
#[derive(Clone, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkspaceTrustRequest {
    /// The decisions, empty when the client is asking.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub answers: Vec<TrustAnswer>,
}

/// What the record says about one artifact.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TrustState {
    /// No entry, or the bytes changed since the entry: ask again.
    Pending,
    /// These bytes were accepted.
    Accepted,
    /// These bytes were declined, and the decline is remembered.
    Declined,
    /// Refused, and no answer here can unlock it: a checkout skill's Python is
    /// loaded by S5.6's overlay, which does not read this record yet.
    Refused,
}

/// One artifact in the request's delta: what it is, what it costs, and what the
/// record says.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TrustArtifactView {
    /// `workflow:board`.
    pub artifact: String,
    /// `workflow`, `skill` or `prompt`.
    pub kind: String,
    /// The name inside the kind.
    pub id: String,
    /// The document, relative to the workspace.
    pub path: String,
    /// The blake3 pin of the bytes on disk, hex.
    pub hash: String,
    /// The risk, on the same line: `carries 11 commands`.
    pub risk: String,
    /// The record's answer.
    pub state: TrustState,
}

/// What a kind runs meanwhile: everything unaccepted is restricted.
///
/// The flags are `true` when at least one artifact of that kind is pending or
/// declined. A timeout does not flip them: silence leaves the workspace
/// restricted, and only an acceptance narrows the set.
///
/// The JSON is one flat object of seven booleans; the Rust fields are grouped
/// by what the artifact is, and each group flattens into that object.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Serialize)]
pub struct TrustRestriction {
    /// Document kinds that can be restricted.
    #[serde(flatten)]
    pub documents: RestrictedDocuments,
    /// Extension surfaces that can be restricted.
    #[serde(flatten)]
    pub extensions: RestrictedExtensions,
    /// Provider and routing overrides that can be restricted.
    #[serde(flatten)]
    pub overrides: RestrictedOverrides,
}

/// Document kinds a checkout can leave restricted.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Serialize)]
pub struct RestrictedDocuments {
    /// Workflows from the checkout.
    pub workflows: bool,
    /// Skills with a Python `tools` section.
    pub skills: bool,
    /// Prompt documents.
    pub prompts: bool,
}

/// Extension surfaces a checkout can leave restricted.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Serialize)]
pub struct RestrictedExtensions {
    /// A workspace `lsp.toml` under the marker, as a server entry.
    pub servers: bool,
    /// A checkout Go plugin manifest awaiting acceptance.
    pub plugins: bool,
}

/// Provider and routing overrides a checkout can leave restricted.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Serialize)]
pub struct RestrictedOverrides {
    /// A checkout provider endpoint override awaiting acceptance.
    pub providers: bool,
    /// A checkout routing override awaiting acceptance.
    pub routes: bool,
}

/// The seven restriction keys, in wire order.
const RESTRICTION_FIELDS: [&str; 7] = [
    "workflows",
    "skills",
    "prompts",
    "servers",
    "plugins",
    "providers",
    "routes",
];

impl TrustRestriction {
    /// Whether any kind is restricted.
    #[must_use]
    pub const fn any(self) -> bool {
        self.documents.workflows
            || self.documents.skills
            || self.documents.prompts
            || self.extensions.servers
            || self.extensions.plugins
            || self.overrides.providers
            || self.overrides.routes
    }
}

impl<'de> Deserialize<'de> for TrustRestriction {
    /// Parse the flat wire object, refusing unknown and duplicate keys.
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        struct RestrictionVisitor;

        impl<'de> serde::de::Visitor<'de> for RestrictionVisitor {
            type Value = TrustRestriction;

            fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                formatter.write_str("a trust restriction object")
            }

            fn visit_map<A>(self, mut map: A) -> Result<Self::Value, A::Error>
            where
                A: serde::de::MapAccess<'de>,
            {
                let mut value = TrustRestriction::default();
                let mut seen = [false; 7];
                while let Some(key) = map.next_key::<String>()? {
                    let index = RESTRICTION_FIELDS
                        .iter()
                        .position(|field| *field == key)
                        .ok_or_else(|| {
                            serde::de::Error::unknown_field(&key, &RESTRICTION_FIELDS)
                        })?;
                    if seen[index] {
                        return Err(serde::de::Error::duplicate_field(RESTRICTION_FIELDS[index]));
                    }
                    seen[index] = true;
                    let flag: bool = map.next_value()?;
                    match index {
                        0 => value.documents.workflows = flag,
                        1 => value.documents.skills = flag,
                        2 => value.documents.prompts = flag,
                        3 => value.extensions.servers = flag,
                        4 => value.extensions.plugins = flag,
                        5 => value.overrides.providers = flag,
                        _ => value.overrides.routes = flag,
                    }
                }
                Ok(value)
            }
        }

        deserializer.deserialize_map(RestrictionVisitor)
    }
}

/// `workspace.trust.request` result: the delta, the restriction, the window.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TrustRequestView {
    /// The canonical workspace path the daemon answered for.
    pub workspace: String,
    /// The artifacts a person may answer for: pending or declined.
    pub delta: Vec<TrustArtifactView>,
    /// The artifacts that stay refused and are not offered as answers.
    ///
    /// Today that is a checkout skill with a Python `tools` section: the
    /// record cannot unlock it because `replen-skills`' overlay has no branch for
    /// it, and S5.6 owns that load. Listing it here says so instead of asking a
    /// person to accept something that would not run.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub refused: Vec<TrustArtifactView>,
    /// What each kind runs meanwhile.
    pub restricted: TrustRestriction,
    /// Whether any artifact still has no decision.
    pub pending: bool,
    /// Whether the answer window closed without a decision. Silence restricts.
    pub expired: bool,
    /// The window's length, in milliseconds.
    pub timeout_ms: u64,
    /// How long the window has left, when one is open.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_in_ms: Option<u64>,
}

// -------------------------------------------------------------- the workflow

/// `session.workflow` params: start a workflow for a session.
///
/// The workflow is a workspace definition, resolved by the daemon against the
/// workflow layer and the trust record; the client names no file. The item is
/// the board item the run is for, and its own state picks the node the
/// executor enters: `open` starts at the entry, `in-progress` at `implement`,
/// `in-review` at `review`, `closed` at `closed`.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SessionWorkflow {
    /// The session that runs the workflow.
    pub session: SessionId,
    /// The board item, as the board spells it.
    pub item: String,
    /// The workflow's name; `board` when absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workflow: Option<String>,
}

/// `session.workflow` result: the run that carries the graph.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkflowAccepted {
    /// The session.
    pub session: SessionId,
    /// The run that was started; its events follow on the subscription.
    pub run: RunId,
    /// The document's name.
    pub workflow: String,
    /// `crate::replen_config::content_hash` of the document that won its layer.
    pub hash: String,
    /// Whether the loaded graph keeps the shipped procedure.
    pub sealed: bool,
}

// -------------------------------------------------------------- the question

/// `session.question` params: read a workflow's open question, or answer it.
///
/// The method is client-only, like `workspace.trust.request`: no capability is
/// declared for it, so a cell cannot answer a question that is waiting on a
/// person. An empty `answer` asks for the question; a `question` and an
/// `answer` together record the answer. The question id is the one the
/// `question.asked` event announced.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SessionQuestion {
    /// The session whose run is waiting.
    pub session: SessionId,
    /// The question to answer, when the client is answering.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub question: Option<String>,
    /// The answer, when the client is answering.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub answer: Option<QuestionAnswer>,
}

/// One answer to a workflow question.
///
/// Exactly one of `index` and `decline` is set. The index is the option's
/// position in the action's closed answer set, as the question carried it; an
/// index outside the set is refused, never clamped. A decline is not an option:
/// it stops the action with the refusal edge.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct QuestionAnswer {
    /// The chosen option, by position.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub index: Option<usize>,
    /// Whether the person declined the question.
    #[serde(default)]
    pub decline: bool,
}

/// One workflow question, as the client draws it.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct QuestionView {
    /// The log-assigned id, such as `q_7`.
    pub id: String,
    /// The question the node asked.
    pub prompt: String,
    /// The action's closed answer set, in order.
    pub options: Vec<String>,
    /// `open`, `answered`, `declined` or `cancelled`.
    pub state: String,
    /// The option that was chosen, when one was.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub index: Option<usize>,
}

/// `session.question` result.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SessionQuestionResult {
    /// The question, when the session has one open or the answer named one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub question: Option<QuestionView>,
    /// Whether the answer was recorded. `false` on a read.
    pub accepted: bool,
}

// ------------------------------------------------------------- the agent ask

/// One answer to the question an agent put to the operator.
///
/// Exactly one of `index`, `decline` and `text` is set. `index` is the
/// position in the closed set the ask offered; an index outside it is refused,
/// never clamped. `decline` says the question itself was wrong. `text` is the
/// answer to an open question that offered no choices.
///
/// This type exists on the **client** method `ask.answer` only. No capability
/// takes it, so a cell cannot answer the question it just asked: the answer is
/// a human turn, and a tool that could write one would be a permission system
/// that grants itself.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AskAnswerReply {
    /// The chosen option, by position in the ask's closed set.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub index: Option<usize>,
    /// Whether the person declined the question.
    #[serde(default)]
    pub decline: bool,
    /// The answer to an open question, when the ask offered no choices.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
}

/// `ask.answer` params.
///
/// The method is client-only, like `permissions.answer` and
/// `session.question`: it is a protocol method and no capability is declared
/// for it, so a cell cannot answer an ask. The `question` is the id the
/// `ask.asked` event announced.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AskAnswerParams {
    /// The session whose run is waiting on the ask.
    pub session: SessionId,
    /// The ask to answer, as `ask.asked` named it.
    pub question: String,
    /// The answer.
    pub answer: AskAnswerReply,
}

/// `ask.answer` result.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AskAnswerResult {
    /// Whether the ask was still open and the answer was recorded.
    pub accepted: bool,
    /// The ask's state after the call: `answered` or `declined`.
    pub state: String,
    /// The answer the log now holds, when one was recorded.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub answer: Option<String>,
}

// --------------------------------------------------------------- the map

/// The filters the knowledge map pushes into its graph query.
///
/// The strings are the graph's own vocabulary tags; the daemon parses them
/// with the graph crate's closed sets and refuses a word that is not one, so a
/// client cannot invent a second vocabulary. `depth` is the walk depth the map
/// offers (`1` to `3`); zero means the default, one hop, and a larger value is
/// clamped by the query budget and reported in its `Summary`.
#[derive(Clone, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct GraphFilters {
    /// Node kinds: `file`, `symbol`, `note`.
    pub kinds: Vec<String>,
    /// Symbol kinds; a non-symbol node is excluded when this is non-empty.
    pub symbol_kinds: Vec<String>,
    /// Labels, any of.
    pub labels: Vec<String>,
    /// Symbol visibilities.
    pub visibility: Vec<String>,
    /// Coverage statuses: `fresh`, `stale`, `orphaned`, `unknown`.
    pub coverage: Vec<String>,
    /// Categories, the map's cluster keys.
    pub categories: Vec<String>,
    /// Walk depth, `1` to `3`; zero is one hop.
    pub depth: u8,
}

/// `graph.overview` params.
#[derive(Clone, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GraphOverview {
    /// The filters the map is drawing.
    #[serde(default)]
    pub filters: GraphFilters,
    /// The cluster page, clamped by the daemon; absent is the default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<usize>,
}

/// `graph.view` params.
#[derive(Clone, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GraphView {
    /// The cluster key, as `graph.overview` spelled it.
    pub cluster: String,
    /// The filters the map is drawing.
    #[serde(default)]
    pub filters: GraphFilters,
    /// The node page, clamped by the daemon; absent is the default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<usize>,
}

/// `graph.node` params.
#[derive(Clone, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GraphNode {
    /// The stable node identity, as a `graph.overview` top node or a
    /// `graph.view` node spelled it.
    pub node: String,
    /// The filters the ego is drawn under.
    #[serde(default)]
    pub filters: GraphFilters,
    /// The route's target, when the reader asked for a path.
    ///
    /// It is a node identity like `node`, and the daemon refuses one that is
    /// not a symbol: a route is a walk over `edges`, and only symbols have
    /// edges. The answer's `path` member carries the steps and their envelope.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path_to: Option<String>,
    /// Whether the answer also carries the node's reverse closure.
    ///
    /// The walk depth and the row cap are `filters.depth` and the daemon's
    /// node page; the answer's `impact` member carries the rows and their
    /// envelope. Omit it when false, so a plain node page carries neither lens
    /// member.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub impact: bool,
}

/// `graph.rebuild` params. The method takes none: the daemon walks the
/// workspace it serves, and a client cannot name another tree.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Serialize)]
pub struct GraphRebuild {}

impl<'de> Deserialize<'de> for GraphRebuild {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserialize_empty_object(deserializer)?;
        Ok(Self {})
    }
}

/// `graph.rebuild` result: what the pass found, parsed and refused.
///
/// The words are `replen graph rebuild`'s own: a client draws the same counts and
/// the same refusal sentences rather than inventing a report.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GraphRebuildResult {
    /// How many files discovery found.
    pub discovered: usize,
    /// How many files the pass parsed.
    pub parsed: usize,
    /// How many files the pass skipped because their hash matched.
    pub skipped: usize,
    /// The files the extractor refused, with the reason it gave.
    pub failed: Vec<GraphFailureView>,
    /// Symbols written.
    pub symbols: usize,
    /// Edges written.
    pub edges: usize,
    /// Node-label rows written.
    pub labels: usize,
    /// References the pass could not resolve.
    pub unresolved: usize,
    /// The commit the pass stamped, when it stamped one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub commit: Option<String>,
}

/// One file the rebuild's extractor refused.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GraphFailureView {
    /// The file.
    pub file: String,
    /// What the extractor said.
    pub reason: String,
}

/// `vault.report` params. The method takes none: the daemon writes under the
/// vault's own `_meta` folder, and a client cannot redirect the output.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Serialize)]
pub struct VaultReport {}

impl<'de> Deserialize<'de> for VaultReport {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserialize_empty_object(deserializer)?;
        Ok(Self {})
    }
}

/// `vault.report` result: where the generated files landed and what was written.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VaultReportResult {
    /// The directory the generated files were written under.
    pub out: String,
    /// How many coverage cards were written.
    pub cards: usize,
    /// How many generated files the manifest names.
    pub files: usize,
    /// The manifest's path.
    pub manifest: String,
    /// The source commit the report was generated from, when git answered.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub commit: Option<String>,
}

/// `plan.edit` params: the item id and the whole content to write back.
///
/// The content is the item file as the reader edited it. The daemon writes it
/// only after the board's own `dispatch.py validate` accepts it; a refusal
/// leaves the file byte-identical.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlanEdit {
    /// The item id.
    pub item: String,
    /// The complete new content of `<item>.md`.
    pub content: String,
}

/// `plan.edit` result: the item and the file that changed.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlanEditResult {
    /// The item id that was edited.
    pub item: String,
    /// The item file that was written.
    pub written: String,
}
// ------------------------------------------------------------- test selection

/// `tests` params: the changed paths, and how far to walk from them.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Tests {
    /// The changed paths, workspace-relative or project-relative. The daemon
    /// answers for its own checkout, so a client names no root.
    pub paths: Vec<String>,
}

/// `symbols` params: one test, and how far its reach is read.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Symbols {
    /// The test, as `<project>:<key>`.
    pub test: String,
    /// How many hops to walk. Absent means the graph's default depth of two.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub depth: Option<u32>,
}

/// One test row's identity, with the line it is declared at.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TestRefView {
    /// The symbol identity, `<project>:<key>`.
    pub symbol: String,
    /// The file the test is defined in.
    pub file: String,
    /// The name a human calls it.
    pub name: String,
    /// The runner its language implies: `cargo`, `pytest`, `node` or `unknown`.
    pub runner: String,
    /// The declaration's start line, zero-based as the graph stores ranges. A
    /// client that opens an editor adds one.
    pub line: u32,
}

/// One attributed test: how it reaches the change and how far away it is.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TestRowView {
    /// The test.
    pub test: TestRefView,
    /// The edge kind that starts the path.
    pub via: String,
    /// How many edges lie between the test and the changed symbol.
    pub hops: u32,
    /// The worst confidence on that path.
    pub confidence: String,
}

/// One symbol a test reaches, for the inverse view.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SymbolRowView {
    /// The symbol identity, `<project>:<key>`.
    pub symbol: String,
    /// Its file.
    pub file: String,
    /// What a human calls it.
    pub name: String,
    /// Its symbol kind.
    pub kind: String,
    /// The edge kind that leaves the test on the way to it.
    pub via: String,
    /// How many edges lie between the test and the symbol.
    pub hops: u32,
    /// The worst confidence on that path.
    pub confidence: String,
    /// The declaration's start line, zero-based as the graph stores ranges.
    pub line: u32,
}

/// One blind spot: a way the static answer can be wrong, named.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BlindSpotView {
    /// The kind, in the graph's vocabulary.
    pub kind: String,
    /// The test, symbol or path it is about; absent for the ones that always
    /// apply.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subject: Option<String>,
    /// Why nothing reaches the path, or what the graph saw.
    pub detail: String,
}

/// Why an answer was cut.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CutView {
    /// The cap that produced it.
    pub reason: String,
    /// How many attributed rows the answer carries.
    pub kept: usize,
    /// How many attributed rows the cap dropped.
    pub dropped: usize,
}

/// The warning `no_limit` produces when the set is most of the suite.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WholeSuiteView {
    /// How many attributed tests the answer carries.
    pub selected: usize,
    /// How many tests the graph holds.
    pub suite: usize,
    /// The sentence to show.
    pub message: String,
}

/// `tests` result: every reachable test and every blind spot.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TestsResult {
    /// The changed paths the selection was computed from.
    pub changed: Vec<String>,
    /// The tests one attributed edge from a changed symbol.
    pub direct: Vec<TestRowView>,
    /// The tests further away, within the depth.
    pub transitive: Vec<TestRowView>,
    /// The tests the graph attributes to nothing. These always run.
    pub unattributed: Vec<TestRefView>,
    /// The blind spots this answer leaves open, named with their reason.
    pub unknown: Vec<BlindSpotView>,
    /// The commit the index was built from, when it recorded one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub graph_commit: Option<String>,
    /// When the graph file was last written, in epoch milliseconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub indexed_at_ms: Option<u64>,
    /// How old the graph file is, in milliseconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub age_ms: Option<u64>,
    /// The depth the walk used.
    pub depth: u32,
    /// Whether the caller's depth was clamped.
    pub clamped: bool,
    /// How many tests the graph holds.
    pub suite: usize,
    /// The named cut, when one applied.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cut: Option<CutView>,
    /// The warning `no_limit` produces when the set is most of the suite.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub warn: Option<WholeSuiteView>,
    /// The sentence every answer carries.
    pub claim: String,
}

/// `symbols` result: one test's reach, nearest first.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SymbolsResult {
    /// The test whose reach was read.
    pub test: TestRefView,
    /// The symbols it reaches within the depth, nearest first.
    pub reached: Vec<SymbolRowView>,
    /// Whether the graph attributes nothing to this test, so it always runs.
    pub unattributed: bool,
    /// The blind spots this answer leaves open, named with their reason.
    pub unknown: Vec<BlindSpotView>,
    /// The commit the index was built from, when it recorded one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub graph_commit: Option<String>,
    /// When the graph file was last written, in epoch milliseconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub indexed_at_ms: Option<u64>,
    /// How old the graph file is, in milliseconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub age_ms: Option<u64>,
    /// The depth the walk used.
    pub depth: u32,
    /// The sentence every answer carries.
    pub claim: String,
}

// ----------------------------------------------------------- session verbs

/// `replay` params: the session whose log is folded twice.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Replay {
    /// The session to replay. The daemon resolves it under its own workspace.
    pub session: String,
}

/// Where two replays of one log first differ.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DivergenceView {
    /// The one-based line number both replays reach before they differ.
    pub line: u64,
    /// The line the first replay rendered.
    pub first: String,
    /// The line the second replay rendered.
    pub second: String,
}

/// `replay` result: the two fingerprints, the verdict, and the first
/// divergence when the fold is not reproducible.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReplayResult {
    /// The session that was replayed.
    pub session: String,
    /// How many events the log holds.
    pub events: u64,
    /// The last sequence applied, or `-` when the log is empty.
    pub head: String,
    /// The first replay's fingerprint, as sixteen hex digits.
    pub first: String,
    /// The second replay's fingerprint, as sixteen hex digits.
    pub second: String,
    /// Whether the two folds produced the same state.
    pub identical: bool,
    /// Where the two canonical renderings first differ, when they do.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub divergence: Option<DivergenceView>,
}

/// `improve` params: none. The daemon reads its own workspace.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Serialize)]
pub struct Improve {}

impl<'de> Deserialize<'de> for Improve {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserialize_empty_object(deserializer)?;
        Ok(Self {})
    }
}

/// `improve` result: the ledger that was written and where it landed.
///
/// The ledger text is the document `replen improve analyse` writes, carried
/// verbatim so the client shows it rather than deriving a second one.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ImproveResult {
    /// The ledger file that was written.
    pub path: String,
    /// How many entries the ledger holds.
    pub entries: u64,
    /// The ledger document, exactly as it was written.
    pub ledger: String,
}

/// `finish` params: the session to finish, and the one step it refuses.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Finish {
    /// The session to finish. The daemon resolves it under its own workspace.
    pub session: String,
    /// Whether the client is asking for a promotion. It must be false: the
    /// daemon answers the sentence `replen finish --promote` is refused with,
    /// under `protocol.invalid_params`.
    #[serde(default)]
    pub promote: bool,
}

/// One command in the report's raw distribution.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FinishCommand {
    /// The command's name, as the session's rows spell it.
    pub name: String,
    /// How many times it was called.
    pub calls: u64,
}

/// One failure the log recorded.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FinishFailure {
    /// The command the failure is attributed to.
    pub command: String,
    /// The typed code the row carries, verbatim.
    pub code: String,
    /// The position of the row, so a reader can find it.
    pub seq: u64,
}

/// One outcome verdict, with the model's claim and the harness's check.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FinishVerdict {
    /// The outcome's name.
    pub label: String,
    /// What the model claimed.
    pub claim: bool,
    /// What the harness's own check found.
    pub check: bool,
    /// What was checked, as `kind:detail`.
    pub evidence: String,
}

/// The session-end pairwise preference, when one was recorded.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FinishPreference {
    /// The first approach.
    pub left: String,
    /// The second approach.
    pub right: String,
    /// Which of the two needed fewer calls.
    pub chosen: String,
}

/// `finish` result: the report the log folded into, and the proposal.
///
/// `proposal` is absent when the session proposed nothing: a clean session
/// writes its report and no draft, and the client says so rather than drawing
/// an empty diff.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FinishResult {
    /// The session that was finished.
    pub session: String,
    /// The `finish.toml` that was written.
    pub report_path: String,
    /// The `finish-prompt.md` that was written.
    pub prompt_path: String,
    /// How many model requests the session made.
    pub requests: u64,
    /// The raw `tool_call.started` distribution by tool name.
    pub commands: Vec<FinishCommand>,
    /// Every failure row, in log order.
    pub failures: Vec<FinishFailure>,
    /// The outcome verdicts the session recorded.
    pub verdicts: Vec<FinishVerdict>,
    /// The verdicts whose claim and check disagree, as the engine derived them.
    pub disagreements: Vec<FinishVerdict>,
    /// The session-end pairwise preference, when one was recorded.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preference: Option<FinishPreference>,
    /// The proposed diff that was written, when the model made one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub proposal: Option<FinishProposal>,
}

/// The proposed diff `finish` wrote, and where it waits.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FinishProposal {
    /// The proposal kind: `skill`, `prompt` or `workflow`.
    pub kind: String,
    /// The proposal's kebab-case name.
    pub name: String,
    /// The file or skill the proposal changes.
    pub target: String,
    /// The target prompt's declared version, for a prompt revision.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<u32>,
    /// The directory the proposal waits in.
    pub directory: String,
    /// The proposed text, exactly as it was written.
    pub body: String,
}

/// `subscribe` params.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Subscribe {
    /// Deliver events with a `seq` strictly greater than this cursor. Absent
    /// means from the beginning of the log.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from: Option<u64>,
    /// Deliver only these sessions. Absent means every session.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sessions: Option<Vec<SessionId>>,
}

/// `subscribe` result.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Subscription {
    /// The sequence of the last event delivered by this page, or `from` when the
    /// page carried nothing. It is **filter-relative**: it is the last event
    /// this subscriber may receive, not the head of the whole log, so a client
    /// whose filter hides the log's tail still reaches a fixed point.
    pub cursor: u64,
    /// Whether the log holds further events matching this filter past `cursor`.
    ///
    /// A direct answer to "is there another page", so a client does not have to
    /// infer it from two numbers that measure different things. `false` means
    /// the client has every event matching its filter as of registration; live
    /// events still follow on the subscription.
    pub more: bool,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::replen_proto::error::Code;

    #[test]
    fn every_method_name_is_unique_ascii_and_looked_up() {
        let mut names: Vec<&str> = Method::ALL.iter().map(|method| method.name()).collect();
        assert_eq!(names.len(), 65, "the table changed without a test");
        names.sort_unstable();
        let total = names.len();
        names.dedup();
        assert_eq!(names.len(), total, "two methods share a name");
        for method in Method::ALL {
            assert!(method.name().is_ascii());
            assert_eq!(Method::parse(method.name()), Ok(*method));
        }
    }

    #[test]
    fn the_method_table_and_the_protocol_document_agree_in_order() {
        // The document's table is the contract a client author reads; the
        // enum is what the daemon answers. A method added to one and not the
        // other is the drift this test exists to catch, in both directions.
        let document = include_str!("../tests/fixtures/protocol.md");
        let mut rows = Vec::new();
        let mut in_table = false;
        for line in document.lines() {
            let trimmed = line.trim();
            if trimmed.starts_with("| Method")
                && trimmed.contains("Params")
                && trimmed.contains("Result")
            {
                in_table = true;
                continue;
            }
            if in_table {
                if !trimmed.starts_with('|') {
                    break;
                }
                let mut cells = trimmed.split('|').skip(1);
                let Some(first) = cells.next() else {
                    break;
                };
                let method = first.trim();
                if method.starts_with("---") {
                    continue;
                }
                let Some(name) = method.strip_prefix('`') else {
                    break;
                };
                let Some((name, _)) = name.split_once('`') else {
                    break;
                };
                rows.push(name.to_owned());
            }
        }
        let listed: Vec<String> = Method::ALL
            .iter()
            .map(|method| method.name().to_owned())
            .collect();
        assert_eq!(
            rows, listed,
            "docs/protocol.md and Method::ALL disagree: update both in the same change"
        );
    }

    #[test]
    fn an_unknown_method_is_a_typed_refusal_naming_it() {
        let refusal = Method::parse("session.delete").err();
        assert!(
            matches!(refusal, Some(ref refusal) if refusal.code == Code::UnknownMethod),
            "unexpected: {refusal:?}"
        );
        if let Some(refusal) = refusal {
            assert!(
                refusal.message.contains("session.delete"),
                "{}",
                refusal.message
            );
        }
    }

    #[test]
    fn budget_get_and_agent_card_decode_their_one_read_shape() {
        let session = crate::replen_core::SessionId::parse("sess_0000000000000000000000000a")
            .map_err(|error| error.to_string());
        let session = match session {
            Ok(session) => session,
            Err(error) => panic!("{error}"),
        };
        let params = serde_json::json!({"session": session.to_string()});
        let decoded = Method::BudgetGet.decode::<BudgetGet>(Some(&params));
        assert!(matches!(decoded, Ok(BudgetGet { session: found }) if found == session));

        // `role` is optional, and absent means the session's own agent.
        let params = serde_json::json!({"session": session.to_string()});
        let decoded = Method::AgentCard.decode::<AgentCard>(Some(&params));
        assert!(
            matches!(decoded, Ok(AgentCard { role: None, session: found }) if found == session)
        );
        let params = serde_json::json!({"session": session.to_string(), "role": "reviewer"});
        let decoded = Method::AgentCard.decode::<AgentCard>(Some(&params));
        assert!(matches!(decoded, Ok(AgentCard { role: Some(role), .. }) if role == "reviewer"));

        // And an unknown member is still refused before the decode.
        let params = serde_json::json!({"session": session.to_string(), "model": "x"});
        let decoded = Method::BudgetGet.decode::<BudgetGet>(Some(&params));
        assert!(
            matches!(
                decoded,
                Err(Refusal {
                    code: Code::UnknownField,
                    ..
                })
            ),
            "unexpected: {decoded:?}"
        );
    }

    #[test]
    fn workflow_graph_names_one_session_and_its_document_has_the_graph() {
        let session = crate::replen_core::SessionId::parse("sess_0000000000000000000000000a")
            .map_err(|error| error.to_string());
        let session = match session {
            Ok(session) => session,
            Err(error) => panic!("{error}"),
        };
        let params = serde_json::json!({"session": session.to_string()});
        let decoded = Method::WorkflowGraph.decode::<WorkflowGraph>(Some(&params));
        assert!(matches!(decoded, Ok(WorkflowGraph { session: found }) if found == session));
        assert_eq!(Method::WorkflowGraph.allowed_fields(), &["session"]);

        let view = WorkflowGraphView {
            workflow: "board".to_owned(),
            hash: "0123456789abcdef".to_owned(),
            sealed: true,
            layer: "built-in".to_owned(),
            entry: "open".to_owned(),
            run: Some(WorkflowRunView {
                state: "failed".to_owned(),
                current: None,
                started_at_ms: Some(1),
                finished_at_ms: Some(2),
                path: vec![WorkflowPathEntry {
                    node: "open".to_owned(),
                    edge: None,
                }],
                reason: Some("workflow-gate-red: red".to_owned()),
            }),
            nodes: vec![WorkflowNodeView {
                id: "open".to_owned(),
                label: "open".to_owned(),
                kind: "human".to_owned(),
                state: "ok".to_owned(),
                detail: "start?".to_owned(),
                command: None,
                role: None,
                model: None,
                retries: 0,
                max_retries: 0,
                elapsed_ms: Some(1),
                cost: None,
                inputs: vec!["id".to_owned()],
                outputs: vec!["answer".to_owned()],
                reason: None,
                started_at_ms: Some(1),
                finished_at_ms: Some(2),
            }],
            edges: vec![WorkflowEdgeView {
                from: "open".to_owned(),
                to: "start".to_owned(),
                name: "on_success".to_owned(),
                condition: Some("answer = start".to_owned()),
                max_retries: None,
                taken: true,
                taken_count: 1,
                dashed: false,
            }],
            total_nodes: 1,
            total_edges: 1,
            cut: false,
        };
        let encoded = serde_json::to_value(&view).map_err(|error| error.to_string());
        let encoded = match encoded {
            Ok(encoded) => encoded,
            Err(error) => panic!("{error}"),
        };
        assert_eq!(encoded["nodes"][0]["state"], "ok");
        assert_eq!(encoded["edges"][0]["name"], "on_success");
        assert_eq!(encoded["run"]["path"][0]["node"], "open");
        assert_eq!(encoded["cut"], false);
    }

    #[test]
    fn a_budget_report_carries_no_key_value_only_presence() {
        // The type has no field a provider key could travel in, and the
        // presence enum has no value a key could be read out of. The test
        // proves the wire names the states and a source, and nothing else.
        let encoded = serde_json::to_string(&KeyPresence::NotReported);
        assert_eq!(encoded.ok().as_deref(), Some("\"not_reported\""));
        let encoded = serde_json::to_string(&KeyPresence::Absent);
        assert_eq!(encoded.ok().as_deref(), Some("\"absent\""));
        let encoded = serde_json::to_string(&KeyPresence::Present {
            source: KeySource::Keyring,
        });
        assert_eq!(
            encoded.ok().as_deref(),
            Some("{\"present\":{\"source\":\"keyring\"}}")
        );
        let encoded = serde_json::to_string(&KeyPresence::Present {
            source: KeySource::Environment {
                variable: "OPENAI_API_KEY".to_owned(),
            },
        });
        assert_eq!(
            encoded.ok().as_deref(),
            Some("{\"present\":{\"source\":{\"environment\":{\"variable\":\"OPENAI_API_KEY\"}}}}")
        );
        // The three source words a frame draws, and no path and no value.
        assert_eq!(KeySource::Keyring.to_string(), "keyring");
        assert_eq!(KeySource::CredentialsFile.to_string(), "credentials.toml");

        // And the provider row's members are exactly these four. A fifth
        // member is how a credential reaches a frame, an error or a log, so
        // the list is the redaction.
        let provider = ProviderView {
            name: "synthetic".to_owned(),
            kind: "openai".to_owned(),
            default_model: "deepseek-v4.1-flash".to_owned(),
            key: KeyPresence::Present {
                source: KeySource::CredentialsFile,
            },
        };
        let encoded = serde_json::to_value(&provider).ok();
        let mut members: Vec<String> = match encoded {
            Some(Value::Object(map)) => map.keys().cloned().collect(),
            other => panic!("a provider row is not an object: {other:?}"),
        };
        members.sort();
        assert_eq!(
            members,
            vec!["default_model", "key", "kind", "name"],
            "a provider row grew a member a key could travel in"
        );
        let rendered = serde_json::to_string(&provider).unwrap_or_default();
        assert!(!rendered.contains("sk-"), "{rendered}");
    }

    #[test]
    fn credential_list_carries_provider_tail_and_source_never_a_value() {
        let listed = CredentialListResult {
            credentials: vec![CredentialView {
                provider: "synthetic".to_owned(),
                last_four: "****cdef".to_owned(),
                source: KeySource::CredentialsFile,
            }],
            file: "/home/me/.config/replen/credentials.toml".to_owned(),
        };
        let encoded = serde_json::to_value(&listed);
        let encoded = match encoded {
            Ok(encoded) => encoded,
            Err(error) => panic!("{error}"),
        };
        assert_eq!(encoded["credentials"][0]["provider"], "synthetic");
        assert_eq!(encoded["credentials"][0]["last_four"], "****cdef");
        assert_eq!(
            encoded["credentials"][0]["source"],
            serde_json::json!("credentials_file")
        );
        let mut members: Vec<String> = encoded["credentials"][0].as_object().map_or_else(
            || panic!("a credential row is not an object"),
            |map| map.keys().cloned().collect(),
        );
        members.sort();
        assert_eq!(
            members,
            vec!["last_four", "provider", "source"],
            "a credential row grew a member a value could travel in"
        );
        assert_eq!(Method::CredentialList.allowed_fields(), [] as [&str; 0]);
        // The request cannot name a path or a store: the daemon lists the one
        // the global layer names.
        let params = serde_json::json!({"path": "/etc/credentials.toml"});
        assert!(
            Method::CredentialList
                .decode::<CredentialList>(Some(&params))
                .is_err(),
            "credential.list accepted a path"
        );
    }

    #[test]
    fn credential_set_carries_a_provider_and_value_and_the_result_carries_only_the_tail() {
        assert_eq!(
            Method::CredentialSet.allowed_fields(),
            ["provider", "value"]
        );
        let result = CredentialSetResult {
            provider: "synthetic".to_owned(),
            last_four: "****cdef".to_owned(),
        };
        let encoded = serde_json::to_value(&result);
        let encoded = match encoded {
            Ok(encoded) => encoded,
            Err(error) => panic!("{error}"),
        };
        let mut members: Vec<String> = encoded.as_object().map_or_else(
            || panic!("a set result is not an object"),
            |map| map.keys().cloned().collect(),
        );
        members.sort();
        assert_eq!(
            members,
            vec!["last_four", "provider"],
            "the set result grew a member that could echo the value"
        );
        // A result cannot be made to carry the value by a caller: there is no
        // member to put it in.
        let frame = serde_json::json!({
            "provider": "synthetic",
            "last_four": "****cdef",
            "value": "sk-canary",
        });
        assert!(
            serde_json::from_value::<CredentialSetResult>(frame).is_err(),
            "the result accepted a value member"
        );
    }

    #[test]
    fn credential_remove_carries_a_provider_and_names_the_file_it_edits() {
        assert_eq!(Method::CredentialRemove.allowed_fields(), ["provider"]);
        assert_eq!(Method::CredentialRemove.name(), "credential.remove");
        let result = CredentialRemoveResult {
            provider: "synthetic".to_owned(),
            removed: true,
            file: "/home/me/.config/replen/credentials.toml".to_owned(),
        };
        let encoded = serde_json::to_value(&result);
        let encoded = match encoded {
            Ok(encoded) => encoded,
            Err(error) => panic!("{error}"),
        };
        let mut members: Vec<String> = encoded.as_object().map_or_else(
            || panic!("a remove result is not an object"),
            |map| map.keys().cloned().collect(),
        );
        members.sort();
        assert_eq!(
            members,
            vec!["file", "provider", "removed"],
            "the remove result grew a member that could echo a value"
        );
        let frame = serde_json::json!({
            "provider": "synthetic",
            "removed": true,
            "file": "/home/me/.config/replen/credentials.toml",
            "value": "sk-canary",
        });
        assert!(
            serde_json::from_value::<CredentialRemoveResult>(frame).is_err(),
            "the remove result accepted a value member"
        );
        // The params name the store's key and nothing that could redirect it.
        let params = serde_json::json!({"provider": "synthetic", "path": "/etc/credentials.toml"});
        assert!(
            Method::CredentialRemove
                .decode::<CredentialRemove>(Some(&params))
                .is_err(),
            "credential.remove accepted a path"
        );
    }

    #[test]
    fn workspace_trust_request_decodes_a_set_of_answers() {
        let params = serde_json::json!({
            "answers": [
                {"artifact": "workflow:board", "accept": true, "hash": "aa"},
                {"artifact": "prompt:reviewer", "accept": false, "hash": "bb"}
            ]
        });
        let decoded = Method::WorkspaceTrustRequest.decode::<WorkspaceTrustRequest>(Some(&params));
        let decoded = match decoded {
            Ok(decoded) => decoded,
            Err(error) => panic!("the request must decode: {error}"),
        };
        assert_eq!(decoded.answers.len(), 2);
        assert_eq!(decoded.answers[0].artifact, "workflow:board");
        assert!(decoded.answers[0].accept);
        assert_eq!(decoded.answers[1].artifact, "prompt:reviewer");
        assert!(!decoded.answers[1].accept);

        // An empty request is the question, and it names no workspace: the
        // daemon answers for the checkout it owns.
        let decoded = Method::WorkspaceTrustRequest.decode::<WorkspaceTrustRequest>(None);
        assert_eq!(decoded, Ok(WorkspaceTrustRequest::default()));
        assert_eq!(
            Method::WorkspaceTrustRequest.allowed_fields(),
            &["answers"],
            "a client cannot name a workspace through this method"
        );
    }

    #[test]
    fn the_trust_restriction_round_trips_every_kind_it_names() {
        // The wire shape a client parses is the four flags, and a pending
        // language-server entry is one of them. Serialise and parse the same
        // value, because a field that only serialises is half a wire field.
        let servers = TrustRestriction {
            extensions: RestrictedExtensions {
                servers: true,
                ..RestrictedExtensions::default()
            },
            ..TrustRestriction::default()
        };
        let rendered = serde_json::to_value(servers);
        let rendered = match rendered {
            Ok(value) => value,
            Err(error) => panic!("the restriction must serialise: {error}"),
        };
        assert_eq!(rendered["servers"], serde_json::json!(true));
        let parsed = match serde_json::from_value::<TrustRestriction>(rendered) {
            Ok(parsed) => parsed,
            Err(error) => panic!("the restriction must parse: {error}"),
        };
        assert_eq!(parsed, servers, "the parsed restriction is the value");

        // A payload written before the fourth flag existed still parses, and
        // the flag defaults to false rather than refusing the whole request.
        let old = serde_json::json!({
            "workflows": false,
            "skills": false,
            "prompts": false
        });
        let parsed = match serde_json::from_value::<TrustRestriction>(old) {
            Ok(parsed) => parsed,
            Err(error) => panic!("an older payload must still parse: {error}"),
        };
        assert_eq!(
            parsed,
            TrustRestriction::default(),
            "a missing `servers` names no restriction"
        );
    }

    #[test]
    fn the_restriction_summary_covers_every_kind() {
        // `any` is the one conversion a client uses to ask "is anything
        // restricted". A kind it forgets is a kind that silently stops
        // restricting, so each flag is true on its own and makes `any` true.
        let kinds = [
            TrustRestriction {
                documents: RestrictedDocuments {
                    workflows: true,
                    ..RestrictedDocuments::default()
                },
                ..TrustRestriction::default()
            },
            TrustRestriction {
                documents: RestrictedDocuments {
                    skills: true,
                    ..RestrictedDocuments::default()
                },
                ..TrustRestriction::default()
            },
            TrustRestriction {
                documents: RestrictedDocuments {
                    prompts: true,
                    ..RestrictedDocuments::default()
                },
                ..TrustRestriction::default()
            },
            TrustRestriction {
                extensions: RestrictedExtensions {
                    servers: true,
                    ..RestrictedExtensions::default()
                },
                ..TrustRestriction::default()
            },
            TrustRestriction {
                extensions: RestrictedExtensions {
                    plugins: true,
                    ..RestrictedExtensions::default()
                },
                ..TrustRestriction::default()
            },
            TrustRestriction {
                overrides: RestrictedOverrides {
                    providers: true,
                    ..RestrictedOverrides::default()
                },
                ..TrustRestriction::default()
            },
            TrustRestriction {
                overrides: RestrictedOverrides {
                    routes: true,
                    ..RestrictedOverrides::default()
                },
                ..TrustRestriction::default()
            },
        ];
        for restriction in kinds {
            assert!(
                restriction.any(),
                "a restricted kind must make `any` true: {restriction:?}"
            );
        }
        assert!(!TrustRestriction::default().any(), "nothing is restricted");
    }

    #[test]
    fn session_workflow_names_one_item_and_an_optional_document() {
        let session = match crate::replen_core::SessionId::parse("sess_0000000000000000000000000a")
        {
            Ok(session) => session,
            Err(error) => panic!("{error}"),
        };
        let params = serde_json::json!({"session": session.to_string(), "item": "A6.20d"});
        let decoded = Method::SessionWorkflow.decode::<SessionWorkflow>(Some(&params));
        match decoded {
            Ok(SessionWorkflow {
                item,
                workflow: None,
                ..
            }) => assert_eq!(item, "A6.20d"),
            other => panic!("unexpected: {other:?}"),
        }
        let params = serde_json::json!({
            "session": session.to_string(),
            "item": "A6.20d",
            "workflow": "audit",
        });
        let decoded = Method::SessionWorkflow.decode::<SessionWorkflow>(Some(&params));
        match decoded {
            Ok(SessionWorkflow {
                workflow: Some(name),
                ..
            }) => assert_eq!(name, "audit"),
            other => panic!("unexpected: {other:?}"),
        }
        assert_eq!(
            Method::SessionWorkflow.allowed_fields(),
            &["session", "item", "workflow"]
        );
    }

    #[test]
    fn session_question_reads_and_answers_one_question() {
        let session = match crate::replen_core::SessionId::parse("sess_0000000000000000000000000a")
        {
            Ok(session) => session,
            Err(error) => panic!("{error}"),
        };
        let read = serde_json::json!({"session": session.to_string()});
        let decoded = Method::SessionQuestion.decode::<SessionQuestion>(Some(&read));
        assert!(
            matches!(
                decoded,
                Ok(SessionQuestion {
                    question: None,
                    answer: None,
                    ..
                })
            ),
            "unexpected: {decoded:?}"
        );
        assert_eq!(
            Method::SessionQuestion.allowed_fields(),
            &["session", "question", "answer"]
        );

        let answer = serde_json::json!({
            "session": session.to_string(),
            "question": "q_7",
            "answer": {"index": 1},
        });
        let decoded = Method::SessionQuestion.decode::<SessionQuestion>(Some(&answer));
        assert!(
            matches!(
                decoded,
                Ok(SessionQuestion {
                    answer: Some(QuestionAnswer {
                        index: Some(1),
                        decline: false
                    }),
                    ..
                })
            ),
            "unexpected: {decoded:?}"
        );

        let decline = serde_json::json!({
            "session": session.to_string(),
            "question": "q_7",
            "answer": {"decline": true},
        });
        let decoded = Method::SessionQuestion.decode::<SessionQuestion>(Some(&decline));
        assert!(
            matches!(
                decoded,
                Ok(SessionQuestion {
                    answer: Some(QuestionAnswer {
                        index: None,
                        decline: true
                    }),
                    ..
                })
            ),
            "unexpected: {decoded:?}"
        );
    }

    #[test]
    fn ask_answer_carries_an_index_a_decline_or_free_text() {
        let session = match crate::replen_core::SessionId::parse("sess_0000000000000000000000000a")
        {
            Ok(session) => session,
            Err(error) => panic!("{error}"),
        };
        let index = serde_json::json!({
            "session": session.to_string(),
            "question": "ask_7",
            "answer": {"index": 2},
        });
        match Method::AskAnswer.decode::<AskAnswerParams>(Some(&index)) {
            Ok(AskAnswerParams {
                question,
                answer:
                    AskAnswerReply {
                        index: Some(2),
                        decline: false,
                        text: None,
                    },
                ..
            }) => assert_eq!(question, "ask_7"),
            other => panic!("unexpected: {other:?}"),
        }
        assert_eq!(
            Method::AskAnswer.allowed_fields(),
            &["session", "question", "answer"]
        );
        let text = serde_json::json!({
            "session": session.to_string(),
            "question": "ask_8",
            "answer": {"text": "use the dev database"},
        });
        match Method::AskAnswer.decode::<AskAnswerParams>(Some(&text)) {
            Ok(AskAnswerParams {
                answer: AskAnswerReply {
                    text: Some(text), ..
                },
                ..
            }) => assert_eq!(text, "use the dev database"),
            other => panic!("unexpected: {other:?}"),
        }
        let decline = serde_json::json!({
            "session": session.to_string(),
            "question": "ask_9",
            "answer": {"decline": true},
        });
        match Method::AskAnswer.decode::<AskAnswerParams>(Some(&decline)) {
            Ok(AskAnswerParams {
                answer: AskAnswerReply { decline: true, .. },
                ..
            }) => {}
            other => panic!("unexpected: {other:?}"),
        }
    }

    #[test]
    fn an_unknown_param_member_is_refused_before_the_decode() {
        let params = serde_json::json!({"session": "sess_x", "text": "hi", "prompt": "hi"});
        let decoded = Method::SessionPrompt.decode::<SessionPrompt>(Some(&params));
        assert!(
            matches!(
                decoded,
                Err(Refusal {
                    code: Code::UnknownField,
                    ..
                })
            ),
            "unexpected: {decoded:?}"
        );
    }

    #[test]
    fn a_missing_required_member_is_invalid_params() {
        let params = serde_json::json!({"session": "sess_x"});
        let decoded = Method::SessionPrompt.decode::<SessionPrompt>(Some(&params));
        assert!(
            matches!(
                decoded,
                Err(Refusal {
                    code: Code::InvalidParams,
                    ..
                })
            ),
            "unexpected: {decoded:?}"
        );
    }

    #[test]
    fn a_method_with_no_params_accepts_an_absent_object() {
        let decoded = Method::SessionList.decode::<SessionList>(None);
        assert_eq!(decoded, Ok(SessionList {}));
        let decoded = Method::BoardStatus.decode::<BoardStatusGet>(None);
        assert_eq!(decoded, Ok(BoardStatusGet {}));
    }

    #[test]
    fn an_empty_params_type_refuses_a_member_in_its_own_decode() -> Result<(), serde_json::Error> {
        // `SessionEnsure` and `SessionList` decode by hand rather than by
        // derive, so the strictness `deny_unknown_fields` gave them is
        // asserted here and not assumed from the method layer's check.
        let empty: SessionList = serde_json::from_str("{}")?;
        assert_eq!(empty, SessionList {});
        let refused = serde_json::from_str::<SessionEnsure>(r#"{"session":"x"}"#);
        assert!(refused.is_err(), "an unknown member must be refused");
        let null = serde_json::from_str::<SessionList>("null");
        assert!(null.is_err(), "the params object is not a null");
        assert_eq!(
            serde_json::from_str::<BoardStatusGet>("{}")?,
            BoardStatusGet {}
        );
        let refused = serde_json::from_str::<BoardStatusGet>(r#"{"session":"x"}"#);
        assert!(refused.is_err(), "an unknown member must be refused");
        Ok(())
    }

    #[test]
    fn an_empty_params_type_refuses_the_array_form_the_derive_accepted()
    -> Result<(), serde_json::Error> {
        // The old answer: the derived `Deserialize` read `[]` as the array
        // form of a zero-field struct, through serde's `visit_seq`. The new
        // answer: the hand-written visitor reads a map only, so `[]` is an
        // invalid type. This is the one behaviour change in the slice.
        let refused = serde_json::from_str::<SessionEnsure>("[]");
        assert!(
            refused.is_err(),
            "the derive accepted `[]`; the hand-written visitor must refuse it"
        );
        let refused = serde_json::from_str::<SessionList>("[]");
        assert!(
            refused.is_err(),
            "the derive accepted `[]`; the hand-written visitor must refuse it"
        );
        assert_eq!(
            serde_json::from_str::<SessionEnsure>("{}")?,
            SessionEnsure {}
        );
        assert_eq!(serde_json::from_str::<SessionList>("{}")?, SessionList {});
        assert!(serde_json::from_str::<BoardStatusGet>("[]").is_err());
        Ok(())
    }

    #[test]
    fn a_graph_node_omits_impact_unless_it_is_true() -> Result<(), serde_json::Error> {
        let params = GraphNode {
            node: "sym_x".to_owned(),
            filters: GraphFilters::default(),
            path_to: None,
            impact: false,
        };
        let plain = serde_json::to_value(&params)?;
        assert!(plain.get("impact").is_none(), "false is omitted: {plain}");
        let params = GraphNode {
            impact: true,
            ..params
        };
        let with_impact = serde_json::to_value(&params)?;
        assert_eq!(with_impact["impact"], true);
        Ok(())
    }

    #[test]
    fn the_protocol_carries_no_provider_specific_detail() {
        // The rule from the item: a field only one model provider has belongs
        // in an event payload, never in the protocol. The check is a negative
        // one over the whole table, so a field added later is caught here.
        //
        // Amended deliberately for U16b: the `effort` method carries a
        // `level`, and `level` is not in the forbidden list below. `effort`
        // is the harness's own neutral word for how hard a turn thinks - the
        // board already briefs items at an effort - while `reasoning` and
        // `reasoning_effort` stay forbidden: those are provider wire
        // spellings, and no client may name one. The daemon owns the mapping
        // from the catalogue string to the wire, validates against the model
        // it will call, and refuses an unoffered level by name, so the
        // client picks from the model's own list rather than routing around
        // anything. The assertion after the loop pins the one method's
        // fields so a second effort-shaped field cannot slip in beside it.
        let forbidden = [
            "model",
            "provider",
            "temperature",
            "top_p",
            "top_k",
            "max_tokens",
            "max_output_tokens",
            "reasoning",
            "reasoning_effort",
            "thinking",
            "stream",
            "cache_control",
            "stop",
            "seed",
            "logprobs",
            "tool_choice",
        ];
        for method in Method::ALL {
            // `credential.set` and `credential.remove` name a provider because
            // that is the store's key, not a route the client chose: the rule
            // this test holds is that no method lets a client route around the
            // budget, and a credential is filed under the provider whose key
            // it is.
            if matches!(
                method,
                Method::CredentialSet | Method::CredentialRemove | Method::SessionModel
            ) {
                continue;
            }
            for field in method.allowed_fields() {
                assert!(
                    !forbidden.contains(field),
                    "{} carries the provider field `{field}`",
                    method.name()
                );
            }
        }
        assert_eq!(
            Method::Effort.allowed_fields(),
            &["session", "level"],
            "the one effort method carries only the session and the neutral level"
        );
        assert_eq!(
            Method::SessionModel.allowed_fields(),
            &["session", "model"],
            "session.model deliberately carries only the session and the selected catalogue key"
        );
        assert_eq!(
            Method::SessionAgent.allowed_fields(),
            &["session", "agent"],
            "session.agent carries only the session and the role id"
        );
    }

    #[test]
    fn the_enums_have_the_wire_spelling_their_docs_promise() -> Result<(), serde_json::Error> {
        assert_eq!(
            serde_json::to_value(Decision::Allow)?,
            serde_json::json!("allow")
        );
        assert_eq!(
            serde_json::to_value(RunState::Cancelled)?,
            serde_json::json!("cancelled")
        );
        Ok(())
    }

    #[test]
    fn a_permission_explanation_carries_what_was_asked_and_why_it_was_refused()
    -> Result<(), serde_json::Error> {
        // The literal frame a daemon sends for `fs.write ../escape`: a denial
        // whose request did not parse. The echo and the refusal are the parts
        // that make the answer usable; without them two explanations read the
        // same and a refusal does not say what arrived.
        let frame = serde_json::json!({
            "decision": "deny",
            "action": "fs.write",
            "resource": "../escape",
            "refusal": "the path `../escape` contains `..`; use a path relative to the \
                        workspace root (path.invalid)",
        });
        let decoded: PermissionExplanation = serde_json::from_value(frame)?;
        assert_eq!(decoded.decision, Decision::Deny);
        assert_eq!(decoded.rule, None);
        assert_eq!(decoded.scope, None);
        assert_eq!(decoded.action, "fs.write");
        assert_eq!(decoded.resource, "../escape");
        assert!(
            decoded
                .refusal
                .as_deref()
                .is_some_and(|refusal| refusal.contains("path.invalid")),
            "the broker's refusal survives the frame: {decoded:?}"
        );

        // The literal frame a daemon sends for a human-only action as the
        // agent: denied before a rule is read, with the authority sentence.
        let human_only = serde_json::json!({
            "decision": "deny",
            "action": "plan.write",
            "resource": "demo",
            "authority": "only a human may perform this action",
        });
        let decoded: PermissionExplanation = serde_json::from_value(human_only)?;
        assert_eq!(decoded.decision, Decision::Deny);
        assert_eq!(decoded.rule, None);
        assert_eq!(decoded.scope, None);
        assert_eq!(decoded.action, "plan.write");
        assert_eq!(decoded.resource, "demo");
        assert_eq!(decoded.refusal, None);
        assert_eq!(
            decoded.authority.as_deref(),
            Some("only a human may perform this action")
        );

        // A ruled answer has no refusal or authority, and each member is absent
        // rather than null: a client that sees neither is seeing a rule, an
        // authority denial or the class default, not an empty reason.
        let ruled = PermissionExplanation {
            decision: Decision::Allow,
            rule: Some("fs.read allow for `**` (workspace, any)".to_owned()),
            scope: Some("workspace".to_owned()),
            action: "fs.read".to_owned(),
            resource: "notes.md".to_owned(),
            refusal: None,
            authority: None,
        };
        let value = serde_json::to_value(&ruled)?;
        assert_eq!(value["action"], serde_json::json!("fs.read"));
        assert_eq!(value["resource"], serde_json::json!("notes.md"));
        assert!(
            value.get("refusal").is_none(),
            "the refusal is omitted when there is none: {value}"
        );
        assert!(
            value.get("authority").is_none(),
            "the authority is omitted when there is none: {value}"
        );
        assert_eq!(
            serde_json::from_value::<PermissionExplanation>(value)?,
            ruled
        );
        Ok(())
    }

    #[test]
    fn config_set_carries_the_four_members_and_nothing_that_could_name_a_credential() {
        assert_eq!(
            Method::ConfigSet.allowed_fields(),
            ["key", "value", "layer", "hash"]
        );
        // The structural guarantee: a caller cannot add a member to the params
        // object, so there is nowhere to put a secret or a different file.
        for forbidden in ["secret", "credentials", "token", "file", "path", "provider"] {
            let params = serde_json::json!({
                "key": "git.history",
                "value": {"kind": "text", "value": "rebase"},
                "layer": "workspace",
                forbidden: "x",
            });
            let decoded = Method::ConfigSet.decode::<ConfigSet>(Some(&params));
            assert!(
                matches!(
                    decoded,
                    Err(Refusal {
                        code: Code::UnknownField,
                        ..
                    })
                ),
                "`{forbidden}` was accepted: {decoded:?}"
            );
        }
    }

    #[test]
    fn config_set_has_only_the_workspace_layer() {
        let params = serde_json::json!({
            "key": "git.history",
            "value": {"kind": "text", "value": "rebase"},
            "layer": "global",
        });
        let decoded = Method::ConfigSet.decode::<ConfigSet>(Some(&params));
        assert!(
            matches!(
                decoded,
                Err(Refusal {
                    code: Code::InvalidParams,
                    ..
                })
            ),
            "a client must not be able to express the global layer: {decoded:?}"
        );
    }

    #[test]
    fn config_set_round_trips_and_its_value_is_typed() -> Result<(), Box<dyn std::error::Error>> {
        let params = ConfigSet {
            key: "providers.catalog.groq.kind".to_owned(),
            value: ConfigValue::Text("openai".to_owned()),
            layer: ConfigLayer::Workspace,
            hash: Some("e71fa2190541574b".to_owned()),
        };
        let value = serde_json::to_value(&params)?;
        assert_eq!(value["layer"], serde_json::json!("workspace"));
        assert_eq!(
            value["value"],
            serde_json::json!({"kind": "text", "value": "openai"})
        );
        assert_eq!(serde_json::from_value::<ConfigSet>(value)?, params);
        assert_eq!(
            serde_json::to_value(ConfigValue::List(vec!["a".to_owned()]))?,
            serde_json::json!({"kind": "list", "value": ["a"]})
        );
        Ok(())
    }

    #[test]
    fn a_subscribe_params_object_round_trips() -> Result<(), serde_json::Error> {
        let session = SessionId::generate();
        let subscribe = Subscribe {
            from: Some(41),
            sessions: Some(vec![session]),
        };
        let text = serde_json::to_string(&subscribe)?;
        assert_eq!(serde_json::from_str::<Subscribe>(&text)?, subscribe);

        let absent = Subscribe {
            from: None,
            sessions: None,
        };
        assert_eq!(serde_json::to_string(&absent)?, "{}");
        assert_eq!(serde_json::from_str::<Subscribe>("{}")?, absent);
        Ok(())
    }
}
