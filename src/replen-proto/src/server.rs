//! The server: one hub, many connections, one ordered event log.
//!
//! The hub is the whole protocol server. It owns four things and delegates
//! everything else:
//!
//! - **the frame loop**, one per connection, which reads a line, parses it,
//!   dispatches it and writes the answer;
//! - **the handshake**, which must happen before any other method;
//! - **the event log and its cursor**, which is what makes a reconnect exact;
//! - **the subscribers**, each with a filter, a cursor and a bounded queue.
//!
//! Everything about the workspace itself - sessions, runs, plans, configuration
//! and permissions - is behind [`Backend`]. The protocol crate does not know
//! what a plan is; it knows how a client asks for one.
//!
//! ## Threads, and why there are two per connection
//!
//! A connection reads and writes at the same time: the client sends requests
//! while the daemon pushes events. So each connection is a reader thread and a
//! writer thread joined by an `Outbox`, a bounded queue with a condition
//! variable. The reader never blocks on the socket write, and the writer never
//! takes the hub lock, so neither can wedge the other.
//!
//! ## Exactly once, in order
//!
//! A subscription is registered and its backlog replayed inside one critical
//! section on the same lock `publish` takes. That is what makes the guarantee
//! exact: an event is either in the replay (assigned before the registration)
//! or in the live fan-out (assigned after it), never both, never neither.
//!
//! ## Backpressure
//!
//! The queue is bounded, and a subscription's replay is one page of it rather
//! than the whole backlog: the result names the head of the log, so a client
//! that is further behind sees the gap, reconnects from its last event, and
//! reads the next page. Nothing is refused and nothing is skipped. A subscriber
//! that stops draining is disconnected: its cursor is still in the log, so the
//! client reconnects from it and the gap is filled from the log. Both halves
//! are tested in `server::backpressure`, over a transport that can be made to
//! stop reading on purpose.
//!
//! What a connection costs is stated plainly rather than optimised away: a
//! reader thread and a writer thread, plus one bounded queue. A client that
//! connects and stays silent therefore parks two threads - the ordinary price
//! of a blocking accept loop - and an overflowing client costs its queue and
//! then nothing, because [`Disconnect`] unblocks the read and the connection
//! ends. There is no idle timeout: a client waiting between prompts is not
//! misbehaving, and reaping it for being quiet would be the wrong trade.

use std::collections::{BTreeMap, VecDeque};
use std::io::{BufReader, Read, Write};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread::{self, JoinHandle};

use crate::replen_core::{PROTOCOL, Version};
use serde::Serialize;
use serde_json::Value;

use crate::replen_proto::app::{
    AppAct, AppActed, AppDescribe, AppDescribed, AppInspect, AppList, AppListResult, AppObserve,
    AppObserved, AppSnapshot, AppSnapshotTaken, AppStep, AppStepped, AppTree, AppWaitFor,
    AppWaited,
};
use crate::replen_proto::auth::{
    self, AuthAudit, AuthFailure, Authenticator, Principal, SCOPE_ADMIN,
};
use crate::replen_proto::error::Refusal;
use crate::replen_proto::event::{EVENT_METHOD, EventEnvelope, PendingEvent, SubscriptionFilter};
use crate::replen_proto::frame::{self, FrameError};
use crate::replen_proto::handshake::{ClientInfo, FeatureSet, Hello, ServerIdentity, Welcome};
use crate::replen_proto::message::{Message, Notification, Request, RequestId, Response};
use crate::replen_proto::method::{
    AddonsDoctor, AddonsDoctorResult, AddonsInstall, AddonsInstallResult, AddonsList,
    AddonsListResult, AddonsRemove, AddonsRemoveResult, AgentCard, AgentCardView, AskAnswerParams,
    AskAnswerResult, BoardStatus, BoardStatusGet, BudgetGet, BudgetReport, CancelResult,
    ConfigCheckReport, ConfigExplain, ConfigExplanation, ConfigSet, ConfigSetResult,
    CredentialList, CredentialListResult, CredentialRemove, CredentialRemoveResult, CredentialSet,
    CredentialSetResult, DiagnosticsQuery, DoctorReport, Finish, FinishResult, GraphNode,
    GraphOverview, GraphRebuild, GraphRebuildResult, GraphView, Improve, ImproveResult,
    KernelStatusGet, KernelStatusView, Method, ModelsExplain, ModelsExplainResult,
    PermissionExplanation, PermissionsExplain, PlanEdit, PlanEditResult, PlanGet, PlanView,
    PromptAccepted, RecordsReport, Replay, ReplayResult, RunGet, RunList, RunListResult,
    RunSummary, SessionAgent, SessionAgentView, SessionAttachment, SessionAttachmentView,
    SessionCancel, SessionCreate, SessionCreated, SessionEffort, SessionEffortView, SessionEnsure,
    SessionGoal, SessionGoalView, SessionList, SessionListResult, SessionModel, SessionModelView,
    SessionPause, SessionPauseView, SessionPrompt, SessionQuestion, SessionQuestionResult,
    SessionQueue, SessionQueueView, SessionRepl, SessionResume, SessionResumed, SessionRewind,
    SessionRewindView, SessionWorkflow, SkillsInstall, SkillsInstallResult, SkillsRemove,
    SkillsRemoveResult, SkillsValidate, SkillsValidateResult, Subscribe, Subscription, Symbols,
    SymbolsResult, Tests, TestsResult, TrustRequestView, VaultReport, VaultReportResult,
    WorkflowAccepted, WorkflowGraph, WorkflowGraphView, WorkspaceTrustRequest,
};

/// The bounds a hub runs under.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Limits {
    /// The longest frame accepted, in bytes.
    pub max_frame_bytes: usize,
    /// The most messages queued for one client before it is disconnected.
    pub max_queue: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_frame_bytes: frame::MAX_FRAME_BYTES,
            max_queue: 256,
        }
    }
}

/// How the hub tells a transport to stop reading.
///
/// The reader thread is blocked in a read when a client overflows its queue;
/// without this hook it would wait until the peer chose to close. The daemon
/// passes a socket whose `shutdown` unblocks the read; a test passes a hook
/// that records the call.
pub trait Disconnect: Send + Sync {
    /// Close the transport from the reading side.
    fn disconnect(&self);
}

#[cfg(unix)]
impl Disconnect for std::os::unix::net::UnixStream {
    fn disconnect(&self) {
        // The reader is blocked on this socket; shutting it down is what makes
        // the read return instead of waiting for a peer that is not reading.
        let _ = Self::shutdown(self, std::net::Shutdown::Both);
    }
}

/// A sink that observes every event after the hub assigns its cursor.
///
/// The daemon installs one to mirror the protocol stream into its durable
/// session logs, so a restarted hub can seed its log from what was published
/// before. The hook runs after the hub's state lock is released; it must not
/// call back into the same hub.
pub trait EventRecorder: Send + Sync {
    /// Record one published envelope.
    fn record(&self, envelope: &EventEnvelope);
}

/// What a backend may do while serving a call.
///
/// The publisher is an [`Arc`] rather than a borrow because a backend may start
/// work that outlives the call: an agent turn streams its events from its own
/// thread while the client that prompted waits, and a borrow of the hub would
/// end when `session.prompt` returned. The clone is cheap and the hub stays the
/// one place that assigns a cursor.
#[derive(Clone)]
pub struct CallContext<'a> {
    /// Publish an event to every subscriber. The hub assigns the cursor.
    pub events: Arc<dyn Publisher>,
    /// The client that made the call, once the handshake has happened.
    pub client: Option<&'a ClientInfo>,
}

impl core::fmt::Debug for CallContext<'_> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("CallContext")
            .field("client", &self.client)
            .finish_non_exhaustive()
    }
}

/// The event sink a backend writes through.
///
/// `Send + Sync` because a turn publishes from the thread that runs it: the
/// hub's log, cursor and subscribers are behind one lock, and a run thread that
/// could not share the sink would have no way to stream anything.
pub trait Publisher: Send + Sync {
    /// Append an event and deliver it. Returns the assigned cursor.
    ///
    /// The refusal is a producer bug: an empty kind, a kind that is not a
    /// dotted lowercase name, or an envelope that cannot be encoded.
    ///
    /// # Errors
    ///
    /// Returns [`Refusal`] with [`crate::replen_proto::error::Code::Internal`] when the
    /// event's kind is not a dotted lowercase name, or when the event
    /// notification cannot be encoded.
    fn publish(&self, event: PendingEvent) -> Result<u64, Refusal>;

    /// The highest cursor assigned so far.
    fn head(&self) -> u64;
}

/// Everything the hub delegates: the workspace behind the protocol.
///
/// Every method has a default that refuses with [`Code::UnsupportedMethod`](crate::replen_proto::Code::UnsupportedMethod), so
/// a daemon that has not implemented a method says so with a code instead of
/// panicking, and a test backend implements only what it exercises.
pub trait Backend: Send + Sync + 'static {
    /// `session.create`.
    ///
    /// # Errors
    ///
    /// Returns the backend's [`Refusal`] when it cannot serve the call; the
    /// default implementation answers [`crate::replen_proto::error::Code::UnsupportedMethod`].
    fn session_create(
        &self,
        ctx: &CallContext<'_>,
        params: SessionCreate,
    ) -> Result<SessionCreated, Refusal> {
        let _ = (ctx, params);
        Err(Refusal::unsupported(Method::SessionCreate.name()))
    }

    /// `session.prompt`.
    ///
    /// # Errors
    ///
    /// Returns the backend's [`Refusal`] when it cannot serve the call; the
    /// default implementation answers [`crate::replen_proto::error::Code::UnsupportedMethod`].
    fn session_prompt(
        &self,
        ctx: &CallContext<'_>,
        params: SessionPrompt,
    ) -> Result<PromptAccepted, Refusal> {
        let _ = (ctx, params);
        Err(Refusal::unsupported(Method::SessionPrompt.name()))
    }

    /// `session.repl`.
    ///
    /// # Errors
    ///
    /// Returns the backend's [`Refusal`] when it cannot serve the call; the
    /// default implementation answers [`crate::replen_proto::error::Code::UnsupportedMethod`].
    fn session_repl(
        &self,
        ctx: &CallContext<'_>,
        params: SessionRepl,
    ) -> Result<PromptAccepted, Refusal> {
        let _ = (ctx, params);
        Err(Refusal::unsupported(Method::SessionRepl.name()))
    }

    /// `session.queue`: read or mutate the daemon-owned durable prompt queue.
    ///
    /// # Errors
    ///
    /// Returns the backend's [`Refusal`] when it cannot serve the call; the
    /// default implementation answers [`crate::replen_proto::error::Code::UnsupportedMethod`].
    fn session_queue(
        &self,
        ctx: &CallContext<'_>,
        params: SessionQueue,
    ) -> Result<SessionQueueView, Refusal> {
        let _ = (ctx, params);
        Err(Refusal::unsupported(Method::SessionQueue.name()))
    }

    /// `session.rewind`: read or write the durable rewind marker.
    ///
    /// # Errors
    ///
    /// Returns the backend's [`Refusal`] when it cannot serve the call; the
    /// default implementation answers [`crate::replen_proto::error::Code::UnsupportedMethod`].
    fn session_rewind(
        &self,
        ctx: &CallContext<'_>,
        params: SessionRewind,
    ) -> Result<SessionRewindView, Refusal> {
        let _ = (ctx, params);
        Err(Refusal::unsupported(Method::SessionRewind.name()))
    }

    /// `session.attachment`: list, upload or read session attachments.
    ///
    /// # Errors
    ///
    /// Returns the backend's [`Refusal`] when it cannot serve the call; the
    /// default implementation answers [`crate::replen_proto::error::Code::UnsupportedMethod`].
    fn session_attachment(
        &self,
        ctx: &CallContext<'_>,
        params: SessionAttachment,
    ) -> Result<SessionAttachmentView, Refusal> {
        let _ = (ctx, params);
        Err(Refusal::unsupported(Method::SessionAttachment.name()))
    }

    /// `kernel.status`: the session kernel's supervised state.
    ///
    /// # Errors
    ///
    /// Returns the backend's [`Refusal`] when it cannot serve the call; the
    /// default implementation answers [`crate::replen_proto::error::Code::UnsupportedMethod`].
    fn kernel_status(
        &self,
        ctx: &CallContext<'_>,
        params: KernelStatusGet,
    ) -> Result<KernelStatusView, Refusal> {
        let _ = (ctx, params);
        Err(Refusal::unsupported(Method::KernelStatus.name()))
    }

    /// `session.cancel`.
    ///
    /// # Errors
    ///
    /// Returns the backend's [`Refusal`] when it cannot serve the call; the
    /// default implementation answers [`crate::replen_proto::error::Code::UnsupportedMethod`].
    fn session_cancel(
        &self,
        ctx: &CallContext<'_>,
        params: SessionCancel,
    ) -> Result<CancelResult, Refusal> {
        let _ = (ctx, params);
        Err(Refusal::unsupported(Method::SessionCancel.name()))
    }

    /// `effort`: read or set one session's reasoning effort.
    ///
    /// # Errors
    ///
    /// Returns the backend's [`Refusal`] when it cannot serve the call; the
    /// default implementation answers [`crate::replen_proto::error::Code::UnsupportedMethod`].
    fn effort(
        &self,
        ctx: &CallContext<'_>,
        params: SessionEffort,
    ) -> Result<SessionEffortView, Refusal> {
        let _ = (ctx, params);
        Err(Refusal::unsupported(Method::Effort.name()))
    }

    /// `session.model`: read or set one session's model choice.
    ///
    /// # Errors
    ///
    /// Returns the backend's [`Refusal`] when it cannot serve the call; the
    /// default implementation answers [`crate::replen_proto::error::Code::UnsupportedMethod`].
    fn session_model(
        &self,
        ctx: &CallContext<'_>,
        params: SessionModel,
    ) -> Result<SessionModelView, Refusal> {
        let _ = (ctx, params);
        Err(Refusal::unsupported(Method::SessionModel.name()))
    }

    /// `session.agent`: read or set one session's agent role.
    ///
    /// # Errors
    ///
    /// Returns the backend's [`Refusal`] when it cannot serve the call; the
    /// default implementation answers [`crate::replen_proto::error::Code::UnsupportedMethod`].
    fn session_agent(
        &self,
        ctx: &CallContext<'_>,
        params: SessionAgent,
    ) -> Result<SessionAgentView, Refusal> {
        let _ = (ctx, params);
        Err(Refusal::unsupported(Method::SessionAgent.name()))
    }

    /// `session.goal`: read or control one session's durable goal.
    ///
    /// # Errors
    ///
    /// Returns the backend's [`Refusal`] when it cannot serve the call; the
    /// default implementation answers [`crate::replen_proto::error::Code::UnsupportedMethod`].
    fn session_goal(
        &self,
        ctx: &CallContext<'_>,
        params: SessionGoal,
    ) -> Result<SessionGoalView, Refusal> {
        let _ = (ctx, params);
        Err(Refusal::unsupported(Method::SessionGoal.name()))
    }

    /// `session.pause`: read or set one session's harness pause state.
    ///
    /// # Errors
    ///
    /// Returns the backend's [`Refusal`] when it cannot serve the call; the
    /// default implementation answers [`crate::replen_proto::error::Code::UnsupportedMethod`].
    fn session_pause(
        &self,
        ctx: &CallContext<'_>,
        params: SessionPause,
    ) -> Result<SessionPauseView, Refusal> {
        let _ = (ctx, params);
        Err(Refusal::unsupported(Method::SessionPause.name()))
    }

    /// `session.list`.
    ///
    /// # Errors
    ///
    /// Returns the backend's [`Refusal`] when it cannot serve the call; the
    /// default implementation answers [`crate::replen_proto::error::Code::UnsupportedMethod`].
    fn session_list(
        &self,
        ctx: &CallContext<'_>,
        params: SessionList,
    ) -> Result<SessionListResult, Refusal> {
        let _ = (ctx, params);
        Err(Refusal::unsupported(Method::SessionList.name()))
    }

    /// `session.resume`.
    ///
    /// # Errors
    ///
    /// Returns the backend's [`Refusal`] when it cannot serve the call; the
    /// default implementation answers [`crate::replen_proto::error::Code::UnsupportedMethod`].
    fn session_resume(
        &self,
        ctx: &CallContext<'_>,
        params: SessionResume,
    ) -> Result<SessionResumed, Refusal> {
        let _ = (ctx, params);
        Err(Refusal::unsupported(Method::SessionResume.name()))
    }

    /// `plan.get`.
    ///
    /// # Errors
    ///
    /// Returns the backend's [`Refusal`] when it cannot serve the call; the
    /// default implementation answers [`crate::replen_proto::error::Code::UnsupportedMethod`].
    fn plan_get(&self, ctx: &CallContext<'_>, params: PlanGet) -> Result<PlanView, Refusal> {
        let _ = (ctx, params);
        Err(Refusal::unsupported(Method::PlanGet.name()))
    }

    /// `board.status`: the coordinator board's lane read.
    ///
    /// Read-only: the board is the coordinator's, and a client may not change a
    /// lane, a state or a wave through this method. The daemon runs the board's
    /// own reader and returns its numbers, so a client draws no count it
    /// computed for itself.
    ///
    /// # Errors
    ///
    /// Returns the backend's [`Refusal`] when it cannot serve the call; the
    /// default implementation answers [`crate::replen_proto::error::Code::UnsupportedMethod`].
    fn board_status(
        &self,
        ctx: &CallContext<'_>,
        params: BoardStatusGet,
    ) -> Result<BoardStatus, Refusal> {
        let _ = (ctx, params);
        Err(Refusal::unsupported(Method::BoardStatus.name()))
    }

    /// `run.list`.
    ///
    /// # Errors
    ///
    /// Returns the backend's [`Refusal`] when it cannot serve the call; the
    /// default implementation answers [`crate::replen_proto::error::Code::UnsupportedMethod`].
    fn run_list(&self, ctx: &CallContext<'_>, params: RunList) -> Result<RunListResult, Refusal> {
        let _ = (ctx, params);
        Err(Refusal::unsupported(Method::RunList.name()))
    }

    /// `run.get`.
    ///
    /// # Errors
    ///
    /// Returns the backend's [`Refusal`] when it cannot serve the call; the
    /// default implementation answers [`crate::replen_proto::error::Code::UnsupportedMethod`].
    fn run_get(&self, ctx: &CallContext<'_>, params: RunGet) -> Result<RunSummary, Refusal> {
        let _ = (ctx, params);
        Err(Refusal::unsupported(Method::RunGet.name()))
    }

    /// `credential.list`: every stored provider, its tail and its source.
    ///
    /// Read-only, and answered from the daemon's one credential store: a client
    /// cannot name a path or a store to list.
    ///
    /// # Errors
    ///
    /// Returns the backend's [`Refusal`] when it cannot serve the call; the
    /// default implementation answers [`crate::replen_proto::error::Code::UnsupportedMethod`].
    fn credential_list(
        &self,
        ctx: &CallContext<'_>,
        params: CredentialList,
    ) -> Result<CredentialListResult, Refusal> {
        let _ = (ctx, params);
        Err(Refusal::unsupported(Method::CredentialList.name()))
    }

    /// `credential.set`: store one provider's value, never echo it back.
    ///
    /// The value is the one secret on the wire and it travels one way. The
    /// default answer refuses rather than storing anything, so a backend that
    /// has not implemented the write cannot appear to have taken one.
    ///
    /// # Errors
    ///
    /// Returns the backend's [`Refusal`] when it cannot serve the call; the
    /// default implementation answers [`crate::replen_proto::error::Code::UnsupportedMethod`].
    fn credential_set(
        &self,
        ctx: &CallContext<'_>,
        params: CredentialSet,
    ) -> Result<CredentialSetResult, Refusal> {
        let _ = (ctx, params);
        Err(Refusal::unsupported(Method::CredentialSet.name()))
    }

    /// `credential.remove`: delete one provider's entry from the store.
    ///
    /// The default answer refuses rather than appearing to have removed
    /// anything, so a backend that has not implemented the write cannot be
    /// mistaken for one that did.
    ///
    /// # Errors
    ///
    /// Returns the backend's [`Refusal`] when it cannot serve the call; the
    /// default implementation answers [`crate::replen_proto::error::Code::UnsupportedMethod`].
    fn credential_remove(
        &self,
        ctx: &CallContext<'_>,
        params: CredentialRemove,
    ) -> Result<CredentialRemoveResult, Refusal> {
        let _ = (ctx, params);
        Err(Refusal::unsupported(Method::CredentialRemove.name()))
    }

    /// `skills.validate`: parse every skill and report every refusal.
    ///
    /// Read-only, and answered from the same catalog read `replen skills validate`
    /// performs: a client cannot name a directory to validate.
    ///
    /// # Errors
    ///
    /// Returns the backend's [`Refusal`] when it cannot serve the call; the
    /// default implementation answers [`crate::replen_proto::error::Code::UnsupportedMethod`].
    fn skills_validate(
        &self,
        ctx: &CallContext<'_>,
        params: SkillsValidate,
    ) -> Result<SkillsValidateResult, Refusal> {
        let _ = (ctx, params);
        Err(Refusal::unsupported(Method::SkillsValidate.name()))
    }

    /// `skills.install`: copy a package into the workspace skills layer and
    /// promote it.
    ///
    /// The daemon writes; a client never copies a file. The default answer
    /// refuses, so a backend that has not implemented the write cannot appear
    /// to have installed anything.
    ///
    /// # Errors
    ///
    /// Returns the backend's [`Refusal`] when it cannot serve the call; the
    /// default implementation answers [`crate::replen_proto::error::Code::UnsupportedMethod`].
    fn skills_install(
        &self,
        ctx: &CallContext<'_>,
        params: SkillsInstall,
    ) -> Result<SkillsInstallResult, Refusal> {
        let _ = (ctx, params);
        Err(Refusal::unsupported(Method::SkillsInstall.name()))
    }

    /// `skills.remove`: deprecate a skill, delete its package and keep its
    /// history.
    ///
    /// The daemon writes; the default answer refuses rather than appearing to
    /// have removed anything.
    ///
    /// # Errors
    ///
    /// Returns the backend's [`Refusal`] when it cannot serve the call; the
    /// default implementation answers [`crate::replen_proto::error::Code::UnsupportedMethod`].
    fn skills_remove(
        &self,
        ctx: &CallContext<'_>,
        params: SkillsRemove,
    ) -> Result<SkillsRemoveResult, Refusal> {
        let _ = (ctx, params);
        Err(Refusal::unsupported(Method::SkillsRemove.name()))
    }

    /// `addons.list`: every installed addon, its state, digest and load order.
    ///
    /// Read-only, and answered from the same registry read `replen addons list`
    /// performs: a client cannot name a directory to read.
    ///
    /// # Errors
    ///
    /// Returns the backend's [`Refusal`] when it cannot serve the call; the
    /// default implementation answers [`crate::replen_proto::error::Code::UnsupportedMethod`].
    fn addons_list(
        &self,
        ctx: &CallContext<'_>,
        params: AddonsList,
    ) -> Result<AddonsListResult, Refusal> {
        let _ = (ctx, params);
        Err(Refusal::unsupported(Method::AddonsList.name()))
    }

    /// `addons.install`: copy a vendored addon into the workspace and pin it.
    ///
    /// The daemon writes; a client never copies a file. The default answer
    /// refuses, so a backend that has not implemented the write cannot appear
    /// to have installed anything.
    ///
    /// # Errors
    ///
    /// Returns the backend's [`Refusal`] when it cannot serve the call; the
    /// default implementation answers [`crate::replen_proto::error::Code::UnsupportedMethod`].
    fn addons_install(
        &self,
        ctx: &CallContext<'_>,
        params: AddonsInstall,
    ) -> Result<AddonsInstallResult, Refusal> {
        let _ = (ctx, params);
        Err(Refusal::unsupported(Method::AddonsInstall.name()))
    }

    /// `addons.remove`: unpin an addon and delete its files.
    ///
    /// The refusal names the addon that requires it when another active addon
    /// does. The default answer refuses rather than appearing to have removed
    /// anything.
    ///
    /// # Errors
    ///
    /// Returns the backend's [`Refusal`] when it cannot serve the call; the
    /// default implementation answers [`crate::replen_proto::error::Code::UnsupportedMethod`].
    fn addons_remove(
        &self,
        ctx: &CallContext<'_>,
        params: AddonsRemove,
    ) -> Result<AddonsRemoveResult, Refusal> {
        let _ = (ctx, params);
        Err(Refusal::unsupported(Method::AddonsRemove.name()))
    }

    /// `addons.doctor`: one finding per addon, in the CLI's vocabulary.
    ///
    /// Read-only, and answered from the same registry load `replen addons doctor`
    /// performs.
    ///
    /// # Errors
    ///
    /// Returns the backend's [`Refusal`] when it cannot serve the call; the
    /// default implementation answers [`crate::replen_proto::error::Code::UnsupportedMethod`].
    fn addons_doctor(
        &self,
        ctx: &CallContext<'_>,
        params: AddonsDoctor,
    ) -> Result<AddonsDoctorResult, Refusal> {
        let _ = (ctx, params);
        Err(Refusal::unsupported(Method::AddonsDoctor.name()))
    }
    /// `budget.get`: the pool, one session's spend and the routing behind it.
    ///
    /// Read-only: the ledger is the daemon's and a client may not settle, reserve
    /// or refund through this method. The report is the ledger's own totals, so
    /// a client that draws it adds no row to another.
    ///
    /// # Errors
    ///
    /// Returns the backend's [`Refusal`] when it cannot serve the call; the
    /// default implementation answers [`crate::replen_proto::error::Code::UnsupportedMethod`].
    fn budget_get(
        &self,
        ctx: &CallContext<'_>,
        params: BudgetGet,
    ) -> Result<BudgetReport, Refusal> {
        let _ = (ctx, params);
        Err(Refusal::unsupported(Method::BudgetGet.name()))
    }

    /// `agent.card`: one role's prompt, grant, model and task.
    ///
    /// Read-only: the card is the resolver's, and nothing here changes a role,
    /// a prompt or a permission.
    ///
    /// # Errors
    ///
    /// Returns the backend's [`Refusal`] when it cannot serve the call; the
    /// default implementation answers [`crate::replen_proto::error::Code::UnsupportedMethod`].
    fn agent_card(
        &self,
        ctx: &CallContext<'_>,
        params: AgentCard,
    ) -> Result<AgentCardView, Refusal> {
        let _ = (ctx, params);
        Err(Refusal::unsupported(Method::AgentCard.name()))
    }

    /// `workflow.graph`: the workflow layer's graph, drawn with the session's
    /// run trace.
    ///
    /// Read-only: the daemon resolves the workflow layer and projects the run
    /// report it was given. A client cannot name a document, choose a layer or
    /// write a trace through this method.
    ///
    /// # Errors
    ///
    /// Returns the backend's [`Refusal`] when it cannot serve the call; the
    /// default implementation answers [`crate::replen_proto::error::Code::UnsupportedMethod`].
    fn workflow_graph(
        &self,
        ctx: &CallContext<'_>,
        params: WorkflowGraph,
    ) -> Result<WorkflowGraphView, Refusal> {
        let _ = (ctx, params);
        Err(Refusal::unsupported(Method::WorkflowGraph.name()))
    }

    /// `graph.overview`: the map's L0 cluster summary.
    ///
    /// The result is the serialized `crate::replen_graph::map::Overview`; the protocol
    /// carries it as a document because the graph crate is the one owner of the
    /// shape and the protocol does not depend on it.
    ///
    /// # Errors
    ///
    /// Returns the backend's [`Refusal`] when it cannot serve the call; the
    /// default implementation answers [`crate::replen_proto::error::Code::UnsupportedMethod`].
    fn graph_overview(
        &self,
        ctx: &CallContext<'_>,
        params: GraphOverview,
    ) -> Result<Value, Refusal> {
        let _ = (ctx, params);
        Err(Refusal::unsupported(Method::GraphOverview.name()))
    }

    /// `graph.view`: one cluster's bounded subgraph and subclusters.
    ///
    /// # Errors
    ///
    /// Returns the backend's [`Refusal`] when it cannot serve the call; the
    /// default implementation answers [`crate::replen_proto::error::Code::UnsupportedMethod`].
    fn graph_view(&self, ctx: &CallContext<'_>, params: GraphView) -> Result<Value, Refusal> {
        let _ = (ctx, params);
        Err(Refusal::unsupported(Method::GraphView.name()))
    }

    /// `graph.node`: one node's facts and ego.
    ///
    /// # Errors
    ///
    /// Returns the backend's [`Refusal`] when it cannot serve the call; the
    /// default implementation answers [`crate::replen_proto::error::Code::UnsupportedMethod`].
    fn graph_node(&self, ctx: &CallContext<'_>, params: GraphNode) -> Result<Value, Refusal> {
        let _ = (ctx, params);
        Err(Refusal::unsupported(Method::GraphNode.name()))
    }

    /// `graph.rebuild`: empty the graph and index the workspace again.
    ///
    /// The daemon runs the same pass `replen graph rebuild` runs. A file the
    /// extractor refuses is a row in the report, not a failed call.
    ///
    /// # Errors
    ///
    /// Returns the backend's [`Refusal`] when it cannot serve the call; the
    /// default implementation answers [`crate::replen_proto::error::Code::UnsupportedMethod`].
    fn graph_rebuild(
        &self,
        ctx: &CallContext<'_>,
        params: GraphRebuild,
    ) -> Result<GraphRebuildResult, Refusal> {
        let _ = (ctx, params);
        Err(Refusal::unsupported(Method::GraphRebuild.name()))
    }

    /// `tests`: the tests a set of changed paths can reach, and the blind
    /// spots a static graph cannot close.
    ///
    /// Read-only, and answered from the same shared CLI function `replen tests`
    /// runs: the selection semantics, the claim sentence and the blind spots
    /// are that function's, never a second copy here.
    ///
    /// # Errors
    ///
    /// Returns the backend's [`Refusal`] when it cannot serve the call; the
    /// default implementation answers [`crate::replen_proto::error::Code::UnsupportedMethod`].
    fn tests(&self, ctx: &CallContext<'_>, params: Tests) -> Result<TestsResult, Refusal> {
        let _ = (ctx, params);
        Err(Refusal::unsupported(Method::Tests.name()))
    }

    /// `symbols`: the symbols one test reaches.
    ///
    /// Read-only, and answered from the same shared CLI function `replen symbols`
    /// runs: the inverse walk and its blind spots are that function's.
    ///
    /// # Errors
    ///
    /// Returns the backend's [`Refusal`] when it cannot serve the call; the
    /// default implementation answers [`crate::replen_proto::error::Code::UnsupportedMethod`].
    fn symbols(&self, ctx: &CallContext<'_>, params: Symbols) -> Result<SymbolsResult, Refusal> {
        let _ = (ctx, params);
        Err(Refusal::unsupported(Method::Symbols.name()))
    }

    /// `replay`: fold one session's log twice and compare the states.
    ///
    /// Read-only, and answered from the same shared CLI function `replen replay`
    /// runs: the two fingerprints and the first divergence are that function's,
    /// never a second fold here.
    ///
    /// # Errors
    ///
    /// Returns the backend's [`Refusal`] when it cannot serve the call; the
    /// default implementation answers [`crate::replen_proto::error::Code::UnsupportedMethod`].
    fn replay(&self, ctx: &CallContext<'_>, params: Replay) -> Result<ReplayResult, Refusal> {
        let _ = (ctx, params);
        Err(Refusal::unsupported(Method::Replay.name()))
    }

    /// `improve`: read the four records and write the defect ledger.
    ///
    /// The daemon writes; the same shared CLI function `replen improve analyse`
    /// runs classifies the records and the ledger document is returned whole,
    /// so the client shows it rather than deriving a second one.
    ///
    /// # Errors
    ///
    /// Returns the backend's [`Refusal`] when it cannot serve the call; the
    /// default implementation answers [`crate::replen_proto::error::Code::UnsupportedMethod`].
    fn improve(&self, ctx: &CallContext<'_>, params: Improve) -> Result<ImproveResult, Refusal> {
        let _ = (ctx, params);
        Err(Refusal::unsupported(Method::Improve.name()))
    }

    /// `finish`: fold one session's log into its report and write the report,
    /// the prompt, and a proposed diff when the session holds one.
    ///
    /// The daemon writes; the same shared function `replen finish` runs folds the
    /// report and writes the draft, so a client draws the report that was
    /// written rather than a second fold. `promote` must be false: a client
    /// that asks for the promotion step is answered with the sentence
    /// `replen finish --promote` is refused with, under
    /// `protocol.invalid_params`.
    ///
    /// # Errors
    ///
    /// Returns the backend's [`Refusal`] when it cannot serve the call; the
    /// default implementation answers [`crate::replen_proto::error::Code::UnsupportedMethod`].
    fn finish(&self, ctx: &CallContext<'_>, params: Finish) -> Result<FinishResult, Refusal> {
        let _ = (ctx, params);
        Err(Refusal::unsupported(Method::Finish.name()))
    }

    /// `vault.report`: write the generated coverage files under the vault's
    /// `_meta` folder.
    ///
    /// The daemon writes; a client never names the output directory. No source
    /// note is touched.
    ///
    /// # Errors
    ///
    /// Returns the backend's [`Refusal`] when it cannot serve the call; the
    /// default implementation answers [`crate::replen_proto::error::Code::UnsupportedMethod`].
    fn vault_report(
        &self,
        ctx: &CallContext<'_>,
        params: VaultReport,
    ) -> Result<VaultReportResult, Refusal> {
        let _ = (ctx, params);
        Err(Refusal::unsupported(Method::VaultReport.name()))
    }

    /// `plan.edit`: validate one board item and write it back.
    ///
    /// The write is the board's own: the daemon validates the candidate with
    /// `dispatch.py validate` and refuses before touching the file. The default
    /// answer refuses rather than appearing to have written anything.
    ///
    /// # Errors
    ///
    /// Returns the backend's [`Refusal`] when it cannot serve the call; the
    /// default implementation answers [`crate::replen_proto::error::Code::UnsupportedMethod`].
    fn plan_edit(
        &self,
        ctx: &CallContext<'_>,
        params: PlanEdit,
    ) -> Result<PlanEditResult, Refusal> {
        let _ = (ctx, params);
        Err(Refusal::unsupported(Method::PlanEdit.name()))
    }
    /// `config.explain`.
    ///
    /// # Errors
    ///
    /// Returns the backend's [`Refusal`] when it cannot serve the call; the
    /// default implementation answers [`crate::replen_proto::error::Code::UnsupportedMethod`].
    fn config_explain(
        &self,
        ctx: &CallContext<'_>,
        params: ConfigExplain,
    ) -> Result<ConfigExplanation, Refusal> {
        let _ = (ctx, params);
        Err(Refusal::unsupported(Method::ConfigExplain.name()))
    }

    /// `config.set`.
    ///
    /// # Errors
    ///
    /// Returns the backend's [`Refusal`] when it cannot serve the call; the
    /// default implementation answers [`crate::replen_proto::error::Code::UnsupportedMethod`].
    fn config_set(
        &self,
        ctx: &CallContext<'_>,
        params: ConfigSet,
    ) -> Result<ConfigSetResult, Refusal> {
        let _ = (ctx, params);
        Err(Refusal::unsupported(Method::ConfigSet.name()))
    }

    /// `config.check`: resolve every layer and report what was read.
    ///
    /// Read-only: this resolves and returns the files consulted and the key
    /// count, never a write.
    ///
    /// # Errors
    ///
    /// Returns the backend's [`Refusal`] when it cannot serve the call; the
    /// default implementation answers [`crate::replen_proto::error::Code::UnsupportedMethod`].
    fn config_check(
        &self,
        ctx: &CallContext<'_>,
        params: DiagnosticsQuery,
    ) -> Result<ConfigCheckReport, Refusal> {
        let _ = (ctx, params);
        Err(Refusal::unsupported(Method::ConfigCheck.name()))
    }

    /// `diagnostics.doctor`: one row per check, with the CLI's verdict.
    ///
    /// Read-only: the report is the checks' own findings, so the sheet draws
    /// what `replen doctor` prints.
    ///
    /// # Errors
    ///
    /// Returns the backend's [`Refusal`] when it cannot serve the call; the
    /// default implementation answers [`crate::replen_proto::error::Code::UnsupportedMethod`].
    fn diagnostics_doctor(
        &self,
        ctx: &CallContext<'_>,
        params: DiagnosticsQuery,
    ) -> Result<DoctorReport, Refusal> {
        let _ = (ctx, params);
        Err(Refusal::unsupported(Method::DiagnosticsDoctor.name()))
    }

    /// `diagnostics.records`: one row per decision record.
    ///
    /// Read-only: the records are read, asserted and reported, never written.
    ///
    /// # Errors
    ///
    /// Returns the backend's [`Refusal`] when it cannot serve the call; the
    /// default implementation answers [`crate::replen_proto::error::Code::UnsupportedMethod`].
    fn diagnostics_records(
        &self,
        ctx: &CallContext<'_>,
        params: DiagnosticsQuery,
    ) -> Result<RecordsReport, Refusal> {
        let _ = (ctx, params);
        Err(Refusal::unsupported(Method::DiagnosticsRecords.name()))
    }

    /// `models.explain`: a routing decision or one provider's admission.
    ///
    /// Read-only: the report is the router's, and no member selects a model or
    /// changes routing.
    ///
    /// # Errors
    ///
    /// Returns the backend's [`Refusal`] when it cannot serve the call; the
    /// default implementation answers [`crate::replen_proto::error::Code::UnsupportedMethod`].
    fn models_explain(
        &self,
        ctx: &CallContext<'_>,
        params: ModelsExplain,
    ) -> Result<ModelsExplainResult, Refusal> {
        let _ = (ctx, params);
        Err(Refusal::unsupported(Method::ModelsExplain.name()))
    }

    /// `permissions.explain`.
    ///
    /// # Errors
    ///
    /// Returns the backend's [`Refusal`] when it cannot serve the call; the
    /// default implementation answers [`crate::replen_proto::error::Code::UnsupportedMethod`].
    fn permissions_explain(
        &self,
        ctx: &CallContext<'_>,
        params: PermissionsExplain,
    ) -> Result<PermissionExplanation, Refusal> {
        let _ = (ctx, params);
        Err(Refusal::unsupported(Method::PermissionsExplain.name()))
    }

    /// `workspace.trust.request`: the checkout delta and a set of decisions.
    ///
    /// Client-only by construction: it is a protocol method, not a capability,
    /// so a cell cannot call it. The backend answers for its own workspace; the
    /// request carries no path a client could point at another checkout.
    ///
    /// # Errors
    ///
    /// Returns the backend's [`Refusal`] when it cannot serve the call; the
    /// default implementation answers [`crate::replen_proto::error::Code::UnsupportedMethod`].
    fn workspace_trust_request(
        &self,
        ctx: &CallContext<'_>,
        params: WorkspaceTrustRequest,
    ) -> Result<TrustRequestView, Refusal> {
        let _ = (ctx, params);
        Err(Refusal::unsupported(Method::WorkspaceTrustRequest.name()))
    }

    /// `session.workflow`: start a workflow for a session and one board item.
    ///
    /// Client-only by construction: the daemon resolves the document, checks
    /// the trust record and runs the executor, so no capability is declared for
    /// it and a cell cannot start a graph.
    ///
    /// # Errors
    ///
    /// Returns the backend's [`Refusal`] when it cannot serve the call; the
    /// default implementation answers [`crate::replen_proto::error::Code::UnsupportedMethod`].
    fn session_workflow(
        &self,
        ctx: &CallContext<'_>,
        params: SessionWorkflow,
    ) -> Result<WorkflowAccepted, Refusal> {
        let _ = (ctx, params);
        Err(Refusal::unsupported(Method::SessionWorkflow.name()))
    }

    /// `session.question`: read a workflow's open question, or answer it.
    ///
    /// Client-only by construction: it is a protocol method, not a capability,
    /// so a cell cannot answer a question that is waiting on a person. The
    /// answer names an option by position in the action's closed set, or
    /// declines; an index outside the set is the daemon's refusal, not a clamp.
    ///
    /// # Errors
    ///
    /// Returns the backend's [`Refusal`] when it cannot serve the call; the
    /// default implementation answers [`crate::replen_proto::error::Code::UnsupportedMethod`].
    fn session_question(
        &self,
        ctx: &CallContext<'_>,
        params: SessionQuestion,
    ) -> Result<SessionQuestionResult, Refusal> {
        let _ = (ctx, params);
        Err(Refusal::unsupported(Method::SessionQuestion.name()))
    }

    /// `ask.answer`: answer the question an agent put to the operator.
    ///
    /// Client-only by construction, the same shape as `permissions.answer` and
    /// `session.question`: it is a protocol method and no capability is declared
    /// for it, so a cell cannot answer the question it just asked. The answer is
    /// recorded in the event log, so a replay uses it rather than asking again.
    ///
    /// # Errors
    ///
    /// Returns the backend's [`Refusal`] when it cannot serve the call; the
    /// default implementation answers [`crate::replen_proto::error::Code::UnsupportedMethod`].
    fn ask_answer(
        &self,
        ctx: &CallContext<'_>,
        params: AskAnswerParams,
    ) -> Result<AskAnswerResult, Refusal> {
        let _ = (ctx, params);
        Err(Refusal::unsupported(Method::AskAnswer.name()))
    }

    /// `app.list`: every application target this daemon can reach.
    ///
    /// Client-only by construction, like the other `app.*` methods: an adapter
    /// is a capability surface the broker decides on, so the vocabulary a
    /// target declares reaches a client through the protocol and never through
    /// a cell.
    ///
    /// # Errors
    ///
    /// Returns the backend's [`Refusal`] when it cannot serve the call; the
    /// default implementation answers [`crate::replen_proto::error::Code::UnsupportedMethod`].
    fn app_list(&self, ctx: &CallContext<'_>, params: AppList) -> Result<AppListResult, Refusal> {
        let _ = (ctx, params);
        Err(Refusal::unsupported(Method::AppList.name()))
    }

    /// `app.describe`: one target's actions, observations and permissions.
    ///
    /// # Errors
    ///
    /// Returns the backend's [`Refusal`] when it cannot serve the call; the
    /// default implementation answers [`crate::replen_proto::error::Code::UnsupportedMethod`].
    fn app_describe(
        &self,
        ctx: &CallContext<'_>,
        params: AppDescribe,
    ) -> Result<AppDescribed, Refusal> {
        let _ = (ctx, params);
        Err(Refusal::unsupported(Method::AppDescribe.name()))
    }

    /// `app.inspect`: one bounded read of a target's tree.
    ///
    /// # Errors
    ///
    /// Returns the backend's [`Refusal`] when it cannot serve the call; the
    /// default implementation answers [`crate::replen_proto::error::Code::UnsupportedMethod`].
    fn app_inspect(&self, ctx: &CallContext<'_>, params: AppInspect) -> Result<AppTree, Refusal> {
        let _ = (ctx, params);
        Err(Refusal::unsupported(Method::AppInspect.name()))
    }

    /// `app.act`: one action, and the typed postcondition that followed it.
    ///
    /// # Errors
    ///
    /// Returns the backend's [`Refusal`] when it cannot serve the call; the
    /// default implementation answers [`crate::replen_proto::error::Code::UnsupportedMethod`].
    fn app_act(&self, ctx: &CallContext<'_>, params: AppAct) -> Result<AppActed, Refusal> {
        let _ = (ctx, params);
        Err(Refusal::unsupported(Method::AppAct.name()))
    }

    /// `app.observe`: an artifact or a value from one target.
    ///
    /// # Errors
    ///
    /// Returns the backend's [`Refusal`] when it cannot serve the call; the
    /// default implementation answers [`crate::replen_proto::error::Code::UnsupportedMethod`].
    fn app_observe(
        &self,
        ctx: &CallContext<'_>,
        params: AppObserve,
    ) -> Result<AppObserved, Refusal> {
        let _ = (ctx, params);
        Err(Refusal::unsupported(Method::AppObserve.name()))
    }

    /// `app.step`: advance a steppable target.
    ///
    /// # Errors
    ///
    /// Returns the backend's [`Refusal`] when it cannot serve the call; the
    /// default implementation answers [`crate::replen_proto::error::Code::UnsupportedMethod`].
    fn app_step(&self, ctx: &CallContext<'_>, params: AppStep) -> Result<AppStepped, Refusal> {
        let _ = (ctx, params);
        Err(Refusal::unsupported(Method::AppStep.name()))
    }

    /// `app.snapshot`: a replayable artifact of one target's state.
    ///
    /// # Errors
    ///
    /// Returns the backend's [`Refusal`] when it cannot serve the call; the
    /// default implementation answers [`crate::replen_proto::error::Code::UnsupportedMethod`].
    fn app_snapshot(
        &self,
        ctx: &CallContext<'_>,
        params: AppSnapshot,
    ) -> Result<AppSnapshotTaken, Refusal> {
        let _ = (ctx, params);
        Err(Refusal::unsupported(Method::AppSnapshot.name()))
    }

    /// `app.wait_for`: the protocol's only wait, bounded by a deadline.
    ///
    /// # Errors
    ///
    /// Returns the backend's [`Refusal`] when it cannot serve the call; the
    /// default implementation answers [`crate::replen_proto::error::Code::UnsupportedMethod`].
    fn app_wait_for(
        &self,
        ctx: &CallContext<'_>,
        params: AppWaitFor,
    ) -> Result<AppWaited, Refusal> {
        let _ = (ctx, params);
        Err(Refusal::unsupported(Method::AppWaitFor.name()))
    }
}

/// A bounded outbound queue and the condition variable its writer waits on.
struct Outbox {
    state: Mutex<OutboxState>,
    signal: Condvar,
}

struct OutboxState {
    queue: VecDeque<Message>,
    closed: bool,
    limit: usize,
}

impl Outbox {
    fn new(limit: usize) -> Self {
        Self {
            state: Mutex::new(OutboxState {
                queue: VecDeque::new(),
                closed: false,
                limit: limit.max(1),
            }),
            signal: Condvar::new(),
        }
    }

    /// Queue a message. Returns false when the queue is full or closed.
    fn push(&self, message: Message) -> bool {
        let mut state = lock(&self.state);
        if state.closed {
            return false;
        }
        if state.queue.len() >= state.limit {
            state.closed = true;
            drop(state);
            self.signal.notify_all();
            return false;
        }
        state.queue.push_back(message);
        drop(state);
        self.signal.notify_all();
        true
    }

    /// Stop accepting messages; the writer drains what is queued and exits.
    fn close(&self) {
        let mut state = lock(&self.state);
        state.closed = true;
        drop(state);
        self.signal.notify_all();
    }
}

struct Subscriber {
    id: u64,
    filter: SubscriptionFilter,
    outbox: Arc<Outbox>,
    disconnect: Arc<dyn Disconnect>,
    principal: Option<String>,
    admin: bool,
}

/// How many envelopes the in-memory replay log keeps at most.
const MAX_LOG_EVENTS: usize = 4096;
/// Approximate byte budget of the in-memory replay log.
const MAX_LOG_BYTES: usize = 8 * 1024 * 1024;

/// Drop the oldest envelopes until the in-memory replay buffer fits.
fn trim_log(log: &mut Vec<Arc<EventEnvelope>>, log_bytes: &mut usize) {
    while log.len() > MAX_LOG_EVENTS || (*log_bytes > MAX_LOG_BYTES && log.len() > 1) {
        let Some(removed) = log.first() else {
            break;
        };
        *log_bytes = log_bytes.saturating_sub(approximate_event_bytes(removed));
        log.remove(0);
    }
}

/// Cheap approximate serialized size of one event payload, without allocating.
fn approximate_event_bytes(envelope: &EventEnvelope) -> usize {
    fn value_len(value: &Value) -> usize {
        match value {
            Value::Null | Value::Bool(_) => 4,
            Value::Number(number) => number.to_string().len(),
            Value::String(text) => text.len().saturating_add(2),
            Value::Array(items) => items
                .iter()
                .map(value_len)
                .fold(2usize, usize::saturating_add),
            Value::Object(map) => map
                .iter()
                .map(|(key, item)| key.len().saturating_add(value_len(item)).saturating_add(3))
                .fold(2usize, usize::saturating_add),
        }
    }
    envelope
        .kind
        .len()
        .saturating_add(value_len(&envelope.data))
        .saturating_add(48)
}

struct HubState {
    log: Vec<Arc<EventEnvelope>>,
    log_bytes: usize,
    head: u64,
    subscribers: Vec<Subscriber>,
    next_subscriber: u64,
    /// Session id to owning principal id, recorded for authenticated remote
    /// sessions. Sessions created by trusted local clients have no owner.
    owners: BTreeMap<String, String>,
    /// Run id to owning principal id, recorded when a prompt is accepted.
    run_owners: BTreeMap<String, String>,
}

/// The protocol server for one workspace.
pub struct Hub {
    limits: Limits,
    identity: ServerIdentity,
    backend: Arc<dyn Backend>,
    state: Mutex<HubState>,
    /// Serialises `session.ensure`: the get-or-create is one critical section.
    ///
    /// A list, then a create only if the list was empty, is three calls and
    /// two clients interleaving them would each see an empty workspace and each
    /// create a "first" session. The daemon has exactly one hub per workspace -
    /// `replend serve` builds one and attaches every connection to it - so this
    /// lock is the workspace's one answer to "which session is the first".
    ensures: Mutex<()>,
    /// The test seam [`EnsureHook`]; the daemon leaves it absent.
    ensure_hook: Option<Arc<EnsureHook>>,
    /// The durable mirror of published envelopes, when a host installed one.
    recorder: Option<Arc<dyn EventRecorder>>,
    /// Bearer-token verifier for authenticated connections. Absent on a
    /// loopback-only hub; remote listeners require every connection to present
    /// a token when this is installed.
    authenticator: Option<Arc<dyn Authenticator>>,
}

/// A seam `Hub::ensure` enters before it takes its lock.
///
/// Production never installs one: `replend serve` builds a plain [`Hub`]. It exists
/// for a test that has to put two `session.ensure` calls in flight together. A
/// barrier at the transport is not enough - after two request lines are
/// released, one frame can be parsed and reach this method while the other is
/// still being parsed - so the barrier belongs here, where both calls are
/// already inside the method the lock protects. It is public because a probe
/// daemon is a child of an integration-test binary, which compiles this crate
/// without `cfg(test)`.
pub type EnsureHook = dyn Fn() + Send + Sync;

impl Hub {
    /// Build a hub over a backend.
    #[must_use]
    pub fn new(backend: Arc<dyn Backend>, identity: ServerIdentity, limits: Limits) -> Self {
        Self {
            limits,
            identity,
            backend,
            state: Mutex::new(HubState {
                log: Vec::new(),
                log_bytes: 0,
                head: 0,
                subscribers: Vec::new(),
                next_subscriber: 1,
                owners: BTreeMap::new(),
                run_owners: BTreeMap::new(),
            }),
            ensures: Mutex::new(()),
            ensure_hook: None,
            recorder: None,
            authenticator: None,
        }
    }

    /// Install the bearer-token verifier used by authenticated attachments.
    #[must_use]
    pub fn with_authenticator(mut self, authenticator: Arc<dyn Authenticator>) -> Self {
        self.authenticator = Some(authenticator);
        self
    }

    /// Seed the hub log with envelopes a previous process persisted.
    ///
    /// The entries are sorted by their original cursor and the head becomes the
    /// highest cursor, so a client reconnecting with its last cursor receives
    /// the gap and new events continue after the restored head.
    #[must_use]
    pub fn with_history(mut self, history: Vec<EventEnvelope>) -> Self {
        let mut history: Vec<Arc<EventEnvelope>> = history.into_iter().map(Arc::new).collect();
        history.sort_by_key(|event| event.seq);
        history.dedup_by_key(|event| event.seq);
        let head = history.last().map_or(0, |event| event.seq);
        let mut log_bytes: usize = history
            .iter()
            .map(|event| approximate_event_bytes(event))
            .fold(0usize, usize::saturating_add);
        trim_log(&mut history, &mut log_bytes);
        let mut state = self
            .state
            .into_inner()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        state.log = history;
        state.log_bytes = log_bytes;
        state.head = head;
        self.state = Mutex::new(state);
        self
    }

    /// Install the host's durable event recorder.
    #[must_use]
    pub fn with_recorder(mut self, recorder: Arc<dyn EventRecorder>) -> Self {
        self.recorder = Some(recorder);
        self
    }

    /// The same hub with a hook every `session.ensure` enters first.
    ///
    /// A test seam and nothing more: the daemon builds a plain hub, so the hook
    /// is never installed in production. See [`EnsureHook`].
    #[must_use]
    pub fn with_ensure_hook(mut self, hook: Arc<EnsureHook>) -> Self {
        self.ensure_hook = Some(hook);
        self
    }

    /// The bounds this hub runs under.
    #[must_use]
    pub const fn limits(&self) -> Limits {
        self.limits
    }

    /// How many connections are currently subscribed.
    ///
    /// A subscriber that overflows its queue is removed, so this is also how a
    /// test observes that the backpressure rule ran.
    #[must_use]
    pub fn subscriber_count(&self) -> usize {
        lock(&self.state).subscribers.len()
    }

    /// Attach one connection and serve it on its own threads.
    ///
    /// `reader` and `writer` are the two halves of the transport; `disconnect`
    /// is how the hub unblocks a reader it is about to abandon.
    pub fn attach<R, W>(
        self: &Arc<Self>,
        reader: R,
        writer: W,
        disconnect: Arc<dyn Disconnect>,
    ) -> JoinHandle<()>
    where
        R: Read + Send + 'static,
        W: Write + Send + 'static,
    {
        let auth = if self.authenticator.is_some() {
            AuthMode::Required
        } else {
            AuthMode::Local
        };
        self.spawn_connection(reader, writer, disconnect, auth)
    }

    /// Attach a trusted local connection (peer-UID already checked) that does
    /// not present a bearer token even when remote auth is configured.
    pub fn attach_local<R, W>(
        self: &Arc<Self>,
        reader: R,
        writer: W,
        disconnect: Arc<dyn Disconnect>,
    ) -> JoinHandle<()>
    where
        R: Read + Send + 'static,
        W: Write + Send + 'static,
    {
        self.spawn_connection(reader, writer, disconnect, AuthMode::Local)
    }

    fn spawn_connection<R, W>(
        self: &Arc<Self>,
        reader: R,
        writer: W,
        disconnect: Arc<dyn Disconnect>,
        auth: AuthMode,
    ) -> JoinHandle<()>
    where
        R: Read + Send + 'static,
        W: Write + Send + 'static,
    {
        let hub = Arc::clone(self);
        let outbox = Arc::new(Outbox::new(self.limits.max_queue));
        thread::spawn(move || {
            let writer_outbox = Arc::clone(&outbox);
            let writer_thread = thread::spawn(move || write_loop(writer, &writer_outbox));
            serve_connection(&hub, reader, &outbox, &disconnect, auth);
            outbox.close();
            // The writer drains what was queued, then returns; a failed join
            // means the writer panicked, which closes the connection anyway.
            let _ = writer_thread.join();
        })
    }
}

impl Publisher for Hub {
    fn publish(&self, event: PendingEvent) -> Result<u64, Refusal> {
        if !event.has_well_formed_kind() {
            return Err(Refusal::internal(format!(
                "`{}` is not a dotted lowercase event kind",
                event.kind(),
            )));
        }
        let mut state = lock(&self.state);
        let seq = state.head + 1;
        let (session, kind, data) = event.into_parts();
        let envelope = Arc::new(EventEnvelope {
            seq,
            session,
            kind,
            data,
        });
        let mut abandoned: Vec<u64> = Vec::new();
        // Encode once, not once per subscriber: the envelope is identical for
        // every one of them, so N subscribers were N serializations of the same
        // bytes. The clone per subscriber is a shallow copy of a `Value`, and
        // nothing is encoded at all when no subscriber matches.
        let mut encoded: Option<Message> = None;
        for subscriber in &state.subscribers {
            if !subscriber.filter.matches(&envelope)
                || !event_visible(
                    Viewer {
                        principal: subscriber.principal.as_deref(),
                        admin: subscriber.admin,
                    },
                    &state.owners,
                    &envelope,
                )
            {
                continue;
            }
            let message = if let Some(message) = &encoded {
                message.clone()
            } else {
                let message = event_notification(&envelope)?;
                encoded = Some(message.clone());
                message
            };
            let pushed = subscriber.outbox.push(message);
            if !pushed {
                abandoned.push(subscriber.id);
            }
        }
        for id in &abandoned {
            if let Some(index) = state.subscribers.iter().position(|sub| sub.id == *id) {
                let subscriber = state.subscribers.remove(index);
                // The client is not reading. Its cursor is in the log, so the
                // recovery is to reconnect from it, and the read is unblocked
                // so the connection costs nothing while it waits to do that.
                subscriber.disconnect.disconnect();
            }
        }
        let envelope_bytes = approximate_event_bytes(&envelope);
        state.log_bytes = state.log_bytes.saturating_add(envelope_bytes);
        if envelope.kind == "run.finished"
            && let Some(run) = envelope.data.get("run").and_then(Value::as_str)
        {
            state.run_owners.remove(run);
        }
        {
            let state = &mut *state;
            state.log.push(Arc::clone(&envelope));
            trim_log(&mut state.log, &mut state.log_bytes);
        }
        state.head = seq;
        drop(state);
        if let Some(recorder) = &self.recorder {
            recorder.record(&envelope);
        }
        Ok(seq)
    }

    fn head(&self) -> u64 {
        lock(&self.state).head
    }
}

/// Per-connection state: the handshake and the subscription.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum AuthMode {
    Required,
    Local,
}

impl AuthMode {
    const fn requires_auth(self) -> bool {
        matches!(self, Self::Required)
    }
}

#[derive(Clone, Copy)]
struct Viewer<'a> {
    principal: Option<&'a str>,
    admin: bool,
}

struct ConnectionState {
    client: Option<ClientInfo>,
    features: FeatureSet,
    subscription: Option<u64>,
    require_auth: bool,
    principal: Option<Principal>,
    token: Option<String>,
}

impl ConnectionState {
    const fn new(auth: AuthMode) -> Self {
        Self {
            client: None,
            features: FeatureSet::new(),
            subscription: None,
            require_auth: auth.requires_auth(),
            principal: None,
            token: None,
        }
    }

    const fn handshaked(&self) -> bool {
        self.client.is_some()
    }
}

/// Whether one subscriber may see an event: local subscribers see everything,
/// admins see everything, and a scoped principal sees only sessions it owns.
fn event_visible(
    viewer: Viewer<'_>,
    owners: &BTreeMap<String, String>,
    envelope: &EventEnvelope,
) -> bool {
    let Some(principal) = viewer.principal else {
        return true;
    };
    if viewer.admin {
        return true;
    }
    envelope
        .session
        .as_ref()
        .and_then(|session| owners.get(&session.to_string()))
        .is_some_and(|owner| owner == principal)
}

/// Whether the connection keeps reading.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Control {
    Continue,
    Stop,
}

fn serve_connection<R: Read>(
    hub: &Arc<Hub>,
    reader: R,
    outbox: &Arc<Outbox>,
    disconnect: &Arc<dyn Disconnect>,
    auth: AuthMode,
) {
    let mut reader = BufReader::new(reader);
    let mut conn = ConnectionState::new(auth);
    loop {
        let frame = match frame::read_frame(&mut reader, hub.limits.max_frame_bytes) {
            Ok(Some(frame)) => frame,
            Ok(None) | Err(FrameError::Io(_) | FrameError::Encode(_)) => break,
            Err(FrameError::TooLong { limit }) => {
                outbox.push(Message::Response(Response::unattributed(
                    Refusal::frame_too_large(limit),
                )));
                // The stream is desynchronised: the rest of the oversized line
                // is still unread, so every later frame would be a fragment.
                break;
            }
            Err(FrameError::NotUtf8 { offset }) => {
                outbox.push(Message::Response(Response::unattributed(
                    Refusal::malformed_frame(format!("invalid UTF-8 at byte {offset}")),
                )));
                continue;
            }
        };
        if hub.handle_frame(&mut conn, &frame, outbox, disconnect) == Control::Stop {
            break;
        }
    }
    hub.detach(&conn);
    outbox.close();
    // No shutdown here: the writer drains what is still queued and then drops
    // its half, and this half is dropped when the function returns, which
    // closes the socket. Calling `disconnect` now would race the writer and
    // could discard the last refusal the client needs to see. It is only for
    // abandoning a reader that is still blocked, which is the overflow path.
}

impl Hub {
    fn audit(&self, event: AuthAudit<'_>) {
        if let Some(authenticator) = &self.authenticator {
            authenticator.audit(event);
        }
    }

    /// Revalidate the token and enforce scope plus session ownership.
    fn check_request(
        &self,
        conn: &mut ConnectionState,
        method: Method,
        params: Option<&Value>,
    ) -> Result<(), (Refusal, bool)> {
        if let Some(authenticator) = &self.authenticator
            && let (Some(token), Some(principal)) = (conn.token.as_deref(), conn.principal.as_ref())
        {
            match authenticator.authenticate(token) {
                Ok(grant) => {
                    if grant.principal.id != principal.id {
                        self.audit(AuthAudit {
                            action: "reauth",
                            principal: Some(principal.id.as_str()),
                            outcome: "denied",
                            reason: "identity_changed",
                        });
                        return Err((AuthFailure::Invalid.refusal(method.name()), true));
                    }
                    conn.principal = Some(grant.principal);
                }
                Err(failure) => {
                    self.audit(AuthAudit {
                        action: "reauth",
                        principal: Some(principal.id.as_str()),
                        outcome: "denied",
                        reason: failure.reason(),
                    });
                    return Err((failure.refusal(method.name()), true));
                }
            }
        }
        let Some(principal) = conn.principal.as_ref() else {
            return Ok(());
        };
        if let Err(failure) = auth::authorize(principal, method) {
            self.audit(AuthAudit {
                action: "authorize",
                principal: Some(principal.id.as_str()),
                outcome: "denied",
                reason: failure.reason(),
            });
            return Err((failure.refusal(method.name()), false));
        }
        let mut ids: Vec<String> = Vec::new();
        let mut runs: Vec<String> = Vec::new();
        if let Some(params) = params {
            if let Some(session) = params.get("session").and_then(Value::as_str) {
                ids.push(session.to_owned());
            }
            if let Some(sessions) = params.get("sessions").and_then(Value::as_array) {
                for session in sessions {
                    if let Some(session) = session.as_str() {
                        ids.push(session.to_owned());
                    }
                }
            }
            if let Some(run) = params.get("run").and_then(Value::as_str) {
                runs.push(run.to_owned());
            }
        }
        let admin = principal.has_scope(SCOPE_ADMIN);
        if (!ids.is_empty() || !runs.is_empty()) && !admin {
            let allowed = {
                let state = lock(&self.state);
                ids.iter().all(|id| {
                    state
                        .owners
                        .get(id)
                        .is_some_and(|owner| owner == &principal.id)
                }) && runs.iter().all(|id| {
                    state
                        .run_owners
                        .get(id)
                        .is_some_and(|owner| owner == &principal.id)
                })
            };
            if !allowed {
                let failure = AuthFailure::Session;
                self.audit(AuthAudit {
                    action: "authorize",
                    principal: Some(principal.id.as_str()),
                    outcome: "denied",
                    reason: failure.reason(),
                });
                return Err((failure.refusal(method.name()), false));
            }
        }
        Ok(())
    }

    /// Record or filter a backend result according to session ownership.
    fn apply_result(
        &self,
        conn: &ConnectionState,
        method: Method,
        value: &mut Value,
    ) -> Result<(), AuthFailure> {
        let Some(principal) = conn.principal.as_ref() else {
            return Ok(());
        };
        let admin = principal.has_scope(SCOPE_ADMIN);
        match method {
            Method::SessionCreate => {
                if let Some(session) = value.get("session").and_then(Value::as_str) {
                    let mut state = lock(&self.state);
                    match state.owners.get(session) {
                        Some(owner) if owner != &principal.id && !admin => {
                            return Err(AuthFailure::Session);
                        }
                        Some(_) => {}
                        None => {
                            state
                                .owners
                                .insert(session.to_owned(), principal.id.clone());
                        }
                    }
                }
            }
            Method::SessionEnsure => {
                if let Some(session) = value.get("session").and_then(Value::as_str) {
                    let owned = lock(&self.state)
                        .owners
                        .get(session)
                        .is_some_and(|owner| owner == &principal.id);
                    if !owned && !admin {
                        return Err(AuthFailure::Session);
                    }
                }
            }
            Method::SessionPrompt => {
                if let Some(run) = value.get("run").and_then(Value::as_str) {
                    let mut state = lock(&self.state);
                    state
                        .run_owners
                        .insert(run.to_owned(), principal.id.clone());
                }
            }
            Method::SessionList if !admin => {
                if let Some(sessions) = value.get_mut("sessions").and_then(Value::as_array_mut) {
                    let state = lock(&self.state);
                    sessions.retain(|item| {
                        item.get("session")
                            .and_then(Value::as_str)
                            .and_then(|session| state.owners.get(session))
                            .is_some_and(|owner| owner == &principal.id)
                    });
                }
            }
            _ => {}
        }
        Ok(())
    }

    /// Handle one frame. Returns whether the connection keeps reading.
    fn handle_frame(
        self: &Arc<Self>,
        conn: &mut ConnectionState,
        frame: &str,
        outbox: &Arc<Outbox>,
        disconnect: &Arc<dyn Disconnect>,
    ) -> Control {
        let message = match Message::parse(frame) {
            Ok(message) => message,
            Err(refusal) => {
                outbox.push(Message::Response(Response::unattributed(refusal)));
                return Control::Continue;
            }
        };
        match message {
            Message::Request(request) => self.handle_request(conn, request, outbox, disconnect),
            // A notification has no identifier, so a refusal cannot be
            // attributed to it, and JSON-RPC forbids replying at all. The
            // protocol defines no client notification, so nothing happens.
            Message::Notification(_) => Control::Continue,
            // A client has nothing to answer: the daemon is the only one that
            // pushes. Refuse it so a confused client learns, without letting it
            // touch state.
            Message::Response(response) => {
                outbox.push(Message::Response(Response::refusal(
                    response.id.unwrap_or(RequestId::Number(0)),
                    Refusal::invalid_request(
                        "a client sends requests, not responses; the daemon answers",
                    ),
                )));
                Control::Continue
            }
        }
    }

    fn handle_request(
        self: &Arc<Self>,
        conn: &mut ConnectionState,
        request: Request,
        outbox: &Arc<Outbox>,
        disconnect: &Arc<dyn Disconnect>,
    ) -> Control {
        let method = match Method::parse(&request.method) {
            Ok(method) => method,
            Err(refusal) => {
                push_refusal(outbox, request.id, refusal);
                return Control::Continue;
            }
        };
        if method == Method::Hello {
            return self.handle_hello(conn, request, outbox);
        }
        if !conn.handshaked() {
            push_refusal(outbox, request.id, Refusal::handshake_required());
            return Control::Continue;
        }
        if let Err((refusal, stop)) = self.check_request(conn, method, request.params.as_ref()) {
            push_refusal(outbox, request.id, refusal);
            return if stop {
                Control::Stop
            } else {
                Control::Continue
            };
        }
        if method == Method::Subscribe {
            return self.handle_subscribe(conn, request, outbox, disconnect);
        }
        match self.call_backend(method, request.params.as_ref(), conn.client.as_ref()) {
            Ok(mut value) => {
                if let Err(failure) = self.apply_result(conn, method, &mut value) {
                    self.audit(AuthAudit {
                        action: "authorize",
                        principal: conn.principal.as_ref().map(|p| p.id.as_str()),
                        outcome: "denied",
                        reason: failure.reason(),
                    });
                    push_refusal(outbox, request.id, failure.refusal(method.name()));
                } else {
                    push_result(outbox, request.id, value);
                }
            }
            Err(refusal) => push_refusal(outbox, request.id, refusal),
        }
        Control::Continue
    }

    fn handle_hello(
        &self,
        conn: &mut ConnectionState,
        request: Request,
        outbox: &Arc<Outbox>,
    ) -> Control {
        if conn.handshaked() {
            push_refusal(
                outbox,
                request.id,
                Refusal::invalid_request("the handshake already happened on this connection"),
            );
            return Control::Continue;
        }
        // The version gate runs before the params decode. A peer one minor away
        // may carry a member this build does not know; that frame is a version
        // mismatch, not `unknown_field`, because the member is evidence of the
        // version rather than a malformed request.
        let announced = match announced_protocol(request.params.as_ref()) {
            Ok(version) => version,
            Err(refusal) => {
                push_refusal(outbox, request.id, refusal);
                return Control::Continue;
            }
        };
        if let Err(mismatch) = announced.check_peer(PROTOCOL) {
            // Nothing after this can be trusted: the client decodes these bytes
            // under rules this build does not share.
            push_refusal(outbox, request.id, Refusal::version_mismatch(mismatch));
            return Control::Stop;
        }
        let hello: Hello = match Method::Hello.decode(request.params.as_ref()) {
            Ok(hello) => hello,
            Err(refusal) => {
                push_refusal(outbox, request.id, refusal);
                return Control::Continue;
            }
        };
        let mut issued_token = None;
        if conn.require_auth {
            let Some(authenticator) = &self.authenticator else {
                push_refusal(
                    outbox,
                    request.id,
                    Refusal::internal("an authenticated connection has no authenticator"),
                );
                return Control::Stop;
            };
            let Some(token) = hello.auth.as_deref() else {
                let failure = AuthFailure::Missing;
                self.audit(AuthAudit {
                    action: "handshake",
                    principal: None,
                    outcome: "denied",
                    reason: failure.reason(),
                });
                push_refusal(outbox, request.id, failure.refusal("handshake"));
                return Control::Stop;
            };
            match authenticator.authenticate(token) {
                Ok(grant) => {
                    let principal_id = grant.principal.id.clone();
                    issued_token.clone_from(&grant.issued_token);
                    conn.token = Some(grant.issued_token.unwrap_or_else(|| token.to_owned()));
                    conn.principal = Some(grant.principal);
                    self.audit(AuthAudit {
                        action: "handshake",
                        principal: Some(principal_id.as_str()),
                        outcome: "ok",
                        reason: "authenticated",
                    });
                }
                Err(failure) => {
                    self.audit(AuthAudit {
                        action: "handshake",
                        principal: None,
                        outcome: "denied",
                        reason: failure.reason(),
                    });
                    push_refusal(outbox, request.id, failure.refusal("handshake"));
                    return Control::Stop;
                }
            }
        }
        let welcome = Welcome::new(PROTOCOL, self.identity.clone(), FeatureSet::server())
            .with_auth_token(issued_token);
        conn.features = welcome.negotiated(&hello.features);
        conn.client = Some(hello.client);
        match to_value(&welcome) {
            Ok(value) => push_result(outbox, request.id, value),
            Err(refusal) => push_refusal(outbox, request.id, refusal),
        }
        Control::Continue
    }

    fn handle_subscribe(
        &self,
        conn: &mut ConnectionState,
        request: Request,
        outbox: &Arc<Outbox>,
        disconnect: &Arc<dyn Disconnect>,
    ) -> Control {
        if !conn.handshaked() {
            push_refusal(outbox, request.id, Refusal::handshake_required());
            return Control::Continue;
        }
        if conn.subscription.is_some() {
            // Two subscriptions on one connection would deliver an event twice
            // and break the "exactly once" a client counts on.
            push_refusal(
                outbox,
                request.id,
                Refusal::invalid_request(
                    "this connection already subscribes; a second one would deliver twice",
                ),
            );
            return Control::Continue;
        }
        let params: Subscribe = match Method::Subscribe.decode(request.params.as_ref()) {
            Ok(params) => params,
            Err(refusal) => {
                push_refusal(outbox, request.id, refusal);
                return Control::Continue;
            }
        };
        let filter = match params.sessions {
            None => SubscriptionFilter::all(),
            Some(sessions) => match SubscriptionFilter::sessions(sessions) {
                Ok(filter) => filter,
                Err(refusal) => {
                    push_refusal(outbox, request.id, refusal);
                    return Control::Continue;
                }
            },
        };
        let from = params.from.unwrap_or(0);
        let principal = conn
            .principal
            .as_ref()
            .map(|principal| principal.id.clone());
        let admin = conn
            .principal
            .as_ref()
            .is_some_and(|principal| principal.has_scope(SCOPE_ADMIN));

        // One critical section: count the backlog, answer, register and replay.
        // `publish` takes the same lock, so an event is either replayed or
        // fanned out, never both and never neither.
        let mut state = lock(&self.state);
        let head = state.head;
        if from > head {
            drop(state);
            push_refusal(
                outbox,
                request.id,
                Refusal::invalid_params(format!(
                    "`from` is {from} but the log ends at {head}: a cursor cannot be ahead of the log",
                )),
            );
            return Control::Continue;
        }
        // A cursor older than the retained log is served the retained suffix:
        // the oldest events were trimmed by the bounded replay buffer, and the
        // client catches up from the oldest event still available instead of
        // refusing and reconnecting forever.
        let capacity = self.limits.max_queue.saturating_sub(1).max(1);
        let viewer = Viewer {
            principal: principal.as_deref(),
            admin,
        };
        let (replay, cursor, more) = replay_page(&state, from, &filter, viewer, capacity);
        let replay = replay
            .iter()
            .map(|event| event_notification(event))
            .collect::<Result<Vec<_>, Refusal>>();
        let replay = match replay {
            Ok(replay) => replay,
            Err(refusal) => {
                drop(state);
                push_refusal(outbox, request.id, refusal);
                return Control::Continue;
            }
        };
        let subscription = Subscription { cursor, more };
        match to_value(subscription) {
            Ok(value) => push_result(outbox, request.id, value),
            Err(refusal) => {
                drop(state);
                push_refusal(outbox, request.id, refusal);
                return Control::Continue;
            }
        }
        let id = state.next_subscriber;
        state.next_subscriber += 1;
        state.subscribers.push(Subscriber {
            id,
            filter,
            outbox: Arc::clone(outbox),
            disconnect: Arc::clone(disconnect),
            principal,
            admin,
        });
        for message in replay {
            outbox.push(message);
        }
        drop(state);
        conn.subscription = Some(id);
        Control::Continue
    }

    /// Drop this connection's subscription, if it has one.
    fn detach(&self, conn: &ConnectionState) {
        let Some(id) = conn.subscription else {
            return;
        };
        let mut state = lock(&self.state);
        if let Some(index) = state.subscribers.iter().position(|sub| sub.id == id) {
            state.subscribers.remove(index);
        }
    }

    /// `session.ensure`: the workspace's first session, created when there is
    /// none.
    ///
    /// The unnamed attach cannot say "create" or "resume" in advance: a fresh
    /// daemon has nothing to resume and a used one must not be given a second
    /// "first" session. This method is that one decision, taken by the daemon.
    ///
    /// # Why the lock
    ///
    /// `session.list` followed by `session.create` is two calls, and two
    /// clients that interleave them both see an empty list and both create.
    /// The lock makes the whole get-or-create one critical section, so the
    /// second caller sees the session the first one created and is answered
    /// with it. It is held across the calls on purpose: the guarantee is about
    /// the sequence, not about any one of them.
    ///
    /// A named session never comes here. `session.resume` is the strict path
    /// and it does not create, so a client that named an unknown session is
    /// still refused.
    fn ensure(
        &self,
        ctx: &CallContext<'_>,
        _params: SessionEnsure,
    ) -> Result<SessionResumed, Refusal> {
        if let Some(hook) = &self.ensure_hook {
            hook();
        }
        let _guard = lock(&self.ensures);
        let listed = self.backend.session_list(ctx, SessionList {})?;
        // The list already carries the session's title and cursor, which is the
        // whole projection resume would answer with, so the common path is one
        // call to the backend. It also keeps a backend that serves a session
        // list honest without teaching it a second read of the same row.
        if let Some(first) = listed.sessions.first() {
            Ok(SessionResumed {
                session: first.session,
                title: first.title.clone(),
                last_seq: first.last_seq,
            })
        } else {
            let created = self.backend.session_create(
                ctx,
                SessionCreate {
                    title: None,
                    agent: None,
                },
            )?;
            // The creation is itself an event, so the cursor is read back
            // rather than assumed to be zero.
            self.backend.session_resume(
                ctx,
                SessionResume {
                    session: created.session,
                },
            )
        }
    }

    /// Answer one of the four diagnostics methods.
    ///
    /// Split out of [`Self::call_backend`] so that match stays within the
    /// function-length bound; the four share one dispatch because each decodes
    /// its own params and hands the answer to `to_value`.
    fn call_diagnostics(
        &self,
        ctx: &CallContext<'_>,
        method: Method,
        params: Option<&Value>,
    ) -> Result<Value, Refusal> {
        match method {
            Method::ConfigCheck => {
                to_value(&self.backend.config_check(ctx, method.decode(params)?)?)
            }
            Method::DiagnosticsDoctor => to_value(
                &self
                    .backend
                    .diagnostics_doctor(ctx, method.decode(params)?)?,
            ),
            Method::DiagnosticsRecords => to_value(
                &self
                    .backend
                    .diagnostics_records(ctx, method.decode(params)?)?,
            ),
            Method::ModelsExplain => {
                to_value(&self.backend.models_explain(ctx, method.decode(params)?)?)
            }
            _ => Err(Refusal::internal(format!(
                "`{}` is not a diagnostics method",
                method.name()
            ))),
        }
    }

    fn call_backend(
        self: &Arc<Self>,
        method: Method,
        params: Option<&Value>,
        client: Option<&ClientInfo>,
    ) -> Result<Value, Refusal> {
        let hub: Arc<Self> = Arc::clone(self);
        let events: Arc<dyn Publisher> = hub;
        let ctx = CallContext { events, client };
        let value = match method {
            Method::SessionCreate
            | Method::SessionEnsure
            | Method::SessionPrompt
            | Method::SessionRepl
            | Method::SessionQueue
            | Method::SessionRewind
            | Method::SessionAttachment
            | Method::SessionCancel
            | Method::SessionModel
            | Method::SessionAgent
            | Method::SessionGoal
            | Method::SessionPause
            | Method::SessionList
            | Method::SessionResume
            | Method::SessionWorkflow
            | Method::SessionQuestion => self.call_session(&ctx, method, params)?,
            Method::AppList
            | Method::AppDescribe
            | Method::AppInspect
            | Method::AppAct
            | Method::AppObserve
            | Method::AppStep
            | Method::AppSnapshot
            | Method::AppWaitFor => self.call_app(&ctx, method, params)?,
            Method::KernelStatus => {
                to_value(&self.backend.kernel_status(&ctx, method.decode(params)?)?)?
            }
            Method::Effort => to_value(&self.backend.effort(&ctx, method.decode(params)?)?)?,
            Method::BoardStatus => {
                to_value(&self.backend.board_status(&ctx, method.decode(params)?)?)?
            }
            Method::PlanGet => to_value(&self.backend.plan_get(&ctx, method.decode(params)?)?)?,
            Method::PlanEdit => to_value(&self.backend.plan_edit(&ctx, method.decode(params)?)?)?,
            Method::RunList => to_value(&self.backend.run_list(&ctx, method.decode(params)?)?)?,
            Method::RunGet => to_value(&self.backend.run_get(&ctx, method.decode(params)?)?)?,
            Method::BudgetGet => to_value(&self.backend.budget_get(&ctx, method.decode(params)?)?)?,
            Method::AgentCard => to_value(&self.backend.agent_card(&ctx, method.decode(params)?)?)?,
            Method::WorkflowGraph => {
                to_value(&self.backend.workflow_graph(&ctx, method.decode(params)?)?)?
            }
            Method::GraphOverview => {
                to_value(&self.backend.graph_overview(&ctx, method.decode(params)?)?)?
            }
            Method::GraphView => to_value(&self.backend.graph_view(&ctx, method.decode(params)?)?)?,
            Method::GraphNode => to_value(&self.backend.graph_node(&ctx, method.decode(params)?)?)?,
            Method::GraphRebuild => {
                to_value(&self.backend.graph_rebuild(&ctx, method.decode(params)?)?)?
            }
            Method::Tests => to_value(&self.backend.tests(&ctx, method.decode(params)?)?)?,
            Method::Symbols => to_value(&self.backend.symbols(&ctx, method.decode(params)?)?)?,
            Method::Replay => to_value(&self.backend.replay(&ctx, method.decode(params)?)?)?,
            Method::Improve => to_value(&self.backend.improve(&ctx, method.decode(params)?)?)?,
            Method::Finish => to_value(&self.backend.finish(&ctx, method.decode(params)?)?)?,
            Method::VaultReport => {
                to_value(&self.backend.vault_report(&ctx, method.decode(params)?)?)?
            }
            Method::ConfigExplain => {
                to_value(&self.backend.config_explain(&ctx, method.decode(params)?)?)?
            }
            Method::ConfigSet => to_value(&self.backend.config_set(&ctx, method.decode(params)?)?)?,
            Method::ConfigCheck
            | Method::DiagnosticsDoctor
            | Method::DiagnosticsRecords
            | Method::ModelsExplain => self.call_diagnostics(&ctx, method, params)?,
            Method::CredentialList
            | Method::CredentialSet
            | Method::CredentialRemove
            | Method::SkillsValidate
            | Method::SkillsInstall
            | Method::SkillsRemove
            | Method::AddonsList
            | Method::AddonsInstall
            | Method::AddonsRemove
            | Method::AddonsDoctor => self.call_surface(&ctx, method, params)?,
            Method::PermissionsExplain => to_value(
                &self
                    .backend
                    .permissions_explain(&ctx, method.decode(params)?)?,
            )?,
            Method::WorkspaceTrustRequest => to_value(
                &self
                    .backend
                    .workspace_trust_request(&ctx, method.decode(params)?)?,
            )?,
            Method::AskAnswer => to_value(&self.backend.ask_answer(&ctx, method.decode(params)?)?)?,
            Method::Hello | Method::Subscribe => {
                return Err(Refusal::internal(format!(
                    "`{}` is answered by the hub, not the backend",
                    method.name(),
                )));
            }
        };
        Ok(value)
    }

    /// Answer a session method against the backend.
    fn call_session(
        self: &Arc<Self>,
        ctx: &CallContext<'_>,
        method: Method,
        params: Option<&Value>,
    ) -> Result<Value, Refusal> {
        match method {
            Method::SessionCreate => {
                to_value(&self.backend.session_create(ctx, method.decode(params)?)?)
            }
            Method::SessionEnsure => to_value(&self.ensure(ctx, method.decode(params)?)?),
            Method::SessionPrompt => {
                to_value(&self.backend.session_prompt(ctx, method.decode(params)?)?)
            }
            Method::SessionRepl => {
                to_value(&self.backend.session_repl(ctx, method.decode(params)?)?)
            }
            Method::SessionQueue => {
                to_value(&self.backend.session_queue(ctx, method.decode(params)?)?)
            }
            Method::SessionRewind => {
                to_value(&self.backend.session_rewind(ctx, method.decode(params)?)?)
            }
            Method::SessionAttachment => to_value(
                &self
                    .backend
                    .session_attachment(ctx, method.decode(params)?)?,
            ),
            Method::SessionCancel => {
                to_value(&self.backend.session_cancel(ctx, method.decode(params)?)?)
            }
            Method::SessionModel => {
                to_value(&self.backend.session_model(ctx, method.decode(params)?)?)
            }
            Method::SessionAgent => {
                to_value(&self.backend.session_agent(ctx, method.decode(params)?)?)
            }
            Method::SessionGoal => {
                to_value(&self.backend.session_goal(ctx, method.decode(params)?)?)
            }
            Method::SessionPause => {
                to_value(&self.backend.session_pause(ctx, method.decode(params)?)?)
            }
            Method::SessionList => {
                to_value(&self.backend.session_list(ctx, method.decode(params)?)?)
            }
            Method::SessionResume => {
                to_value(&self.backend.session_resume(ctx, method.decode(params)?)?)
            }
            Method::SessionWorkflow => {
                to_value(&self.backend.session_workflow(ctx, method.decode(params)?)?)
            }
            Method::SessionQuestion => {
                to_value(&self.backend.session_question(ctx, method.decode(params)?)?)
            }
            other => Err(Refusal::internal(format!(
                "`{}` is not a session method",
                other.name()
            ))),
        }
    }

    /// Answer an app method against the backend.
    fn call_app(
        self: &Arc<Self>,
        ctx: &CallContext<'_>,
        method: Method,
        params: Option<&Value>,
    ) -> Result<Value, Refusal> {
        match method {
            Method::AppList => to_value(&self.backend.app_list(ctx, method.decode(params)?)?),
            Method::AppDescribe => {
                to_value(&self.backend.app_describe(ctx, method.decode(params)?)?)
            }
            Method::AppInspect => to_value(&self.backend.app_inspect(ctx, method.decode(params)?)?),
            Method::AppAct => to_value(&self.backend.app_act(ctx, method.decode(params)?)?),
            Method::AppObserve => to_value(&self.backend.app_observe(ctx, method.decode(params)?)?),
            Method::AppStep => to_value(&self.backend.app_step(ctx, method.decode(params)?)?),
            Method::AppSnapshot => {
                to_value(&self.backend.app_snapshot(ctx, method.decode(params)?)?)
            }
            Method::AppWaitFor => {
                to_value(&self.backend.app_wait_for(ctx, method.decode(params)?)?)
            }
            other => Err(Refusal::internal(format!(
                "`{}` is not an app method",
                other.name()
            ))),
        }
    }

    /// Answer a credential, skill or addon method against the backend.
    fn call_surface(
        self: &Arc<Self>,
        ctx: &CallContext<'_>,
        method: Method,
        params: Option<&Value>,
    ) -> Result<Value, Refusal> {
        match method {
            Method::CredentialList => {
                to_value(&self.backend.credential_list(ctx, method.decode(params)?)?)
            }
            Method::CredentialSet => {
                to_value(&self.backend.credential_set(ctx, method.decode(params)?)?)
            }
            Method::CredentialRemove => to_value(
                &self
                    .backend
                    .credential_remove(ctx, method.decode(params)?)?,
            ),
            Method::SkillsValidate => {
                to_value(&self.backend.skills_validate(ctx, method.decode(params)?)?)
            }
            Method::SkillsInstall => {
                to_value(&self.backend.skills_install(ctx, method.decode(params)?)?)
            }
            Method::SkillsRemove => {
                to_value(&self.backend.skills_remove(ctx, method.decode(params)?)?)
            }
            Method::AddonsList => to_value(&self.backend.addons_list(ctx, method.decode(params)?)?),
            Method::AddonsInstall => {
                to_value(&self.backend.addons_install(ctx, method.decode(params)?)?)
            }
            Method::AddonsRemove => {
                to_value(&self.backend.addons_remove(ctx, method.decode(params)?)?)
            }
            Method::AddonsDoctor => {
                to_value(&self.backend.addons_doctor(ctx, method.decode(params)?)?)
            }
            other => Err(Refusal::internal(format!(
                "`{}` is not a credential, skill or addon method",
                other.name()
            ))),
        }
    }
}
/// The replay page for one subscription cursor, and whether more follow.
///
/// A cursor older than the retained log is served the retained suffix: the
/// oldest events were trimmed by the bounded replay buffer, and the client
/// catches up from the oldest event still available instead of refusing and
/// reconnecting forever. The replay is one *page*, not the whole backlog: one
/// slot of the queue is the subscription result, so a page carries
/// `max_queue - 1` events, and `more` says whether another page exists.
/// Refusing instead would leave the documented remedy - "resume from a later
/// cursor" - as a cursor the client has to invent, and any cursor it invented
/// would skip events.
fn replay_page(
    state: &HubState,
    from: u64,
    filter: &SubscriptionFilter,
    viewer: Viewer<'_>,
    capacity: usize,
) -> (Vec<Arc<EventEnvelope>>, u64, bool) {
    let replay: Vec<Arc<EventEnvelope>> = state
        .log
        .iter()
        .filter(|event| {
            event.seq > from && filter.matches(event) && event_visible(viewer, &state.owners, event)
        })
        .take(capacity)
        .cloned()
        .collect();
    // `cursor` is the last sequence this page covers, and it has to be
    // filter-relative: the head of the whole log may be an event this
    // subscriber can never receive, and then a client comparing its last event
    // against it would page forever without ever catching up.
    let cursor = replay.last().map_or(from, |event| event.seq);
    // `more` asks the question directly, by counting what is left. The count
    // is bounded by one page plus one, because only the existence of another
    // event matters.
    let more = state
        .log
        .iter()
        .filter(|event| {
            event.seq > cursor
                && filter.matches(event)
                && event_visible(viewer, &state.owners, event)
        })
        .take(1)
        .count()
        > 0;
    (replay, cursor, more)
}

/// The writer thread: drain the outbox, one frame at a time.
fn write_loop<W: Write>(mut writer: W, outbox: &Arc<Outbox>) {
    loop {
        let message = {
            let mut state = lock(&outbox.state);
            loop {
                if let Some(message) = state.queue.pop_front() {
                    break Some(message);
                }
                if state.closed {
                    break None;
                }
                state = match outbox.signal.wait(state) {
                    Ok(guard) => guard,
                    Err(poisoned) => poisoned.into_inner(),
                };
            }
        };
        let Some(message) = message else {
            return;
        };
        let Ok(frame) = message.to_frame() else {
            outbox.close();
            return;
        };
        if frame::write_frame(&mut writer, &frame).is_err() {
            // The client is gone. Stop queueing for it; the reader will notice
            // the closed outbox on its next frame and drop the subscription.
            outbox.close();
            return;
        }
    }
}

/// Turn an envelope into the `event` notification that carries it.
///
/// The refusal is not dead weight: an earlier version returned `Option` and both
/// call sites skipped on `None`, so a stream that promises "never both and never
/// neither" could quietly drop an event. A `Result` forces every caller to say
/// what happens instead, and the compiler is what keeps it that way.
fn event_notification(event: &EventEnvelope) -> Result<Message, Refusal> {
    let params = serde_json::to_value(event).map_err(|error| {
        Refusal::internal(format!("event {} could not be encoded: {error}", event.seq))
    })?;
    Ok(Message::Notification(Notification {
        method: EVENT_METHOD.to_owned(),
        params: Some(params),
    }))
}

fn to_value<T: Serialize>(value: T) -> Result<Value, Refusal> {
    serde_json::to_value(value)
        .map_err(|error| Refusal::internal(format!("the result could not be encoded: {error}")))
}

/// The protocol version a `hello` announces, read before the rest of `params`
/// is decoded.
///
/// The version is the first fact the handshake needs: a peer one minor away is
/// refused as [`crate::replen_proto::error::Code::VersionMismatch`] even when its frame also
/// carries a member this build does not know. Decoding the whole [`Hello`]
/// first would report that member as `protocol.unknown_field` instead.
fn announced_protocol(params: Option<&Value>) -> Result<Version, Refusal> {
    let object = match params {
        None => None,
        Some(Value::Object(object)) => Some(object),
        Some(_) => {
            return Err(Refusal::invalid_params(
                "`params` is an object of named parameters, not a scalar or an array",
            ));
        }
    };
    let Some(value) = object.and_then(|object| object.get("protocol")) else {
        return Err(Refusal::invalid_params("missing field `protocol`"));
    };
    let Some(text) = value.as_str() else {
        return Err(Refusal::invalid_params(
            "`protocol` must be a `major.minor` string",
        ));
    };
    Version::parse(text).map_err(|error| Refusal::invalid_params(error.to_string()))
}

fn push_result(outbox: &Outbox, id: RequestId, value: Value) {
    outbox.push(Message::Response(Response::result(id, value)));
}

fn push_refusal(outbox: &Outbox, id: RequestId, refusal: Refusal) {
    outbox.push(Message::Response(Response::refusal(id, refusal)));
}

/// Lock a mutex, recovering from a poisoned one.
///
/// A panic while a lock is held is a bug, but the alternative to recovering is
/// a daemon that refuses every later call for the rest of its life.
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    match mutex.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::replen_core::{RunId, SessionId, WORKSPACE_MARKER};
    use crate::replen_proto::client::{Client, ClientError};
    use crate::replen_proto::handshake::ClientInfo;
    use crate::replen_proto::method::{ConfigSetting, RunState, SessionListResult, SessionSummary};
    use std::error::Error;
    use std::io::BufReader;
    use std::os::unix::net::UnixStream;
    use std::sync::Mutex as StdMutex;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;

    /// How long a test waits for a frame before calling it a failure. This is
    /// the transport's deadline, not a sleep: a test that reaches it is hung.
    const DEADLINE: Duration = Duration::from_secs(20);

    /// A backend with just enough state to be worth speaking to.
    #[derive(Default)]
    pub(super) struct RecordingBackend {
        sessions: StdMutex<Vec<SessionSummary>>,
        runs: StdMutex<Vec<RunSummary>>,
        prompts: StdMutex<Vec<String>>,
    }

    impl RecordingBackend {
        fn has_session(&self, session: SessionId) -> bool {
            lock(&self.sessions)
                .iter()
                .any(|row| row.session == session)
        }
    }

    impl Backend for RecordingBackend {
        fn session_create(
            &self,
            _ctx: &CallContext<'_>,
            params: SessionCreate,
        ) -> Result<SessionCreated, Refusal> {
            let session = SessionId::generate();
            lock(&self.sessions).push(SessionSummary {
                session,
                title: params.title,
                last_seq: 0,
            });
            Ok(SessionCreated { session })
        }

        fn session_prompt(
            &self,
            ctx: &CallContext<'_>,
            params: SessionPrompt,
        ) -> Result<PromptAccepted, Refusal> {
            if !self.has_session(params.session) {
                return Err(Refusal::unknown_session(params.session));
            }
            let run = RunId::generate();
            lock(&self.runs).push(RunSummary {
                run,
                session: params.session,
                state: RunState::Running,
            });
            lock(&self.prompts).push(params.text.clone());
            // Three events, in order, so a stream has a shape to compare.
            ctx.events.publish(
                PendingEvent::session(params.session, "run.started")
                    .with_data(serde_json::json!({"run": run.to_string(), "text": params.text})),
            )?;
            ctx.events.publish(
                PendingEvent::session(params.session, "turn.delta")
                    .with_data(serde_json::json!({"run": run.to_string(), "text": "..."})),
            )?;
            ctx.events.publish(
                PendingEvent::session(params.session, "run.finished")
                    .with_data(serde_json::json!({"run": run.to_string()})),
            )?;
            Ok(PromptAccepted {
                session: params.session,
                run,
            })
        }

        fn session_cancel(
            &self,
            _ctx: &CallContext<'_>,
            params: SessionCancel,
        ) -> Result<CancelResult, Refusal> {
            let mut runs = lock(&self.runs);
            let mut cancelled = false;
            for run in runs.iter_mut() {
                if run.session == params.session
                    && params.run.is_none_or(|wanted| wanted == run.run)
                    && run.state == RunState::Running
                {
                    run.state = RunState::Cancelled;
                    cancelled = true;
                }
            }
            drop(runs);
            Ok(CancelResult { cancelled })
        }

        fn session_list(
            &self,
            _ctx: &CallContext<'_>,
            _params: SessionList,
        ) -> Result<SessionListResult, Refusal> {
            Ok(SessionListResult {
                sessions: lock(&self.sessions).clone(),
            })
        }

        fn session_resume(
            &self,
            _ctx: &CallContext<'_>,
            params: SessionResume,
        ) -> Result<SessionResumed, Refusal> {
            let sessions = lock(&self.sessions);
            let row = sessions
                .iter()
                .find(|row| row.session == params.session)
                .ok_or_else(|| Refusal::unknown_session(params.session))?;
            let resumed = SessionResumed {
                session: row.session,
                title: row.title.clone(),
                last_seq: row.last_seq,
            };
            drop(sessions);
            Ok(resumed)
        }

        fn config_explain(
            &self,
            _ctx: &CallContext<'_>,
            params: ConfigExplain,
        ) -> Result<ConfigExplanation, Refusal> {
            Ok(ConfigExplanation {
                key: params.key,
                value: "true".to_owned(),
                layer: "workspace".to_owned(),
                overrides_workspace: false,
                overrode: vec![ConfigSetting {
                    layer: "defaults".to_owned(),
                    value: "false".to_owned(),
                }],
                hash: Some("0000000000000000".to_owned()),
            })
        }

        fn config_set(
            &self,
            _ctx: &CallContext<'_>,
            params: ConfigSet,
        ) -> Result<ConfigSetResult, Refusal> {
            Ok(ConfigSetResult {
                key: params.key,
                path: format!("{WORKSPACE_MARKER}/workspace.toml"),
                hash: "1111111111111111".to_owned(),
                value: "false".to_owned(),
                layer: "workspace".to_owned(),
                overrides_workspace: false,
                overrode: Vec::new(),
            })
        }
    }

    fn identity() -> ServerIdentity {
        ServerIdentity::new("replend", "test")
    }

    fn hub(limits: Limits) -> Arc<Hub> {
        Arc::new(Hub::new(
            Arc::new(RecordingBackend::default()),
            identity(),
            limits,
        ))
    }

    /// Attach one client to a hub over a real socket pair, with a deadline.
    fn attach(hub: &Arc<Hub>) -> Result<Client<BufReader<UnixStream>, UnixStream>, Box<dyn Error>> {
        let (server, client) = UnixStream::pair()?;
        client.set_read_timeout(Some(DEADLINE))?;
        client.set_write_timeout(Some(DEADLINE))?;
        let reader = server.try_clone()?;
        let disconnect: Arc<dyn Disconnect> = Arc::new(server.try_clone()?);
        hub.attach(reader, server, disconnect);
        Ok(Client::new(BufReader::new(client.try_clone()?), client))
    }

    fn hello(
        client: &mut Client<BufReader<UnixStream>, UnixStream>,
    ) -> Result<Welcome, ClientError> {
        client.handshake(Hello::new(
            PROTOCOL,
            ClientInfo::new("test-client", Some("0.1.0".to_owned())),
            FeatureSet::server(),
        ))
    }

    fn drain(
        client: &mut Client<BufReader<UnixStream>, UnixStream>,
        count: usize,
    ) -> Result<Vec<EventEnvelope>, ClientError> {
        let mut events = Vec::with_capacity(count);
        for _ in 0..count {
            events.push(client.next_event()?);
        }
        Ok(events)
    }

    fn subscribe(
        client: &mut Client<BufReader<UnixStream>, UnixStream>,
        params: &Subscribe,
    ) -> Result<Subscription, ClientError> {
        client.call(Method::Subscribe, params)
    }

    /// Subscribe from the beginning, asserting the empty log delivered nothing.
    fn subscribe_from_start(
        client: &mut Client<BufReader<UnixStream>, UnixStream>,
        sessions: Option<Vec<SessionId>>,
    ) -> Result<(), ClientError> {
        let subscription = subscribe(
            client,
            &Subscribe {
                from: None,
                sessions,
            },
        )?;
        assert_eq!(subscription.cursor, 0, "nothing has been published yet");
        Ok(())
    }

    /// Whether an error means the connection ended.
    ///
    /// A daemon that closes a socket with unread bytes makes the kernel send a
    /// reset instead of a FIN, so the peer sees `ConnectionReset` where a clean
    /// close would give end-of-stream. Both mean the same thing to a client and
    /// the test asserts the meaning, not the errno: the flake was a test that
    /// asserted the errno.
    fn connection_ended(error: &ClientError) -> bool {
        match error {
            ClientError::Closed => true,
            ClientError::Frame(FrameError::Io(io)) => matches!(
                io.kind(),
                std::io::ErrorKind::ConnectionReset
                    | std::io::ErrorKind::BrokenPipe
                    | std::io::ErrorKind::ConnectionAborted
            ),
            _ => false,
        }
    }

    /// Read the next message and take its refusal, failing on anything else.
    fn next_refusal(
        client: &mut Client<BufReader<UnixStream>, UnixStream>,
    ) -> Result<Refusal, Box<dyn Error>> {
        match client.read_message()? {
            Message::Response(response) => match response.outcome {
                Err(error) => Ok(error.data),
                Ok(value) => Err(format!("expected a refusal, got the result {value}").into()),
            },
            other => Err(format!("expected a refusal, got {other:?}").into()),
        }
    }

    #[test]
    fn two_clients_attach_to_one_session_and_see_the_same_stream() -> Result<(), Box<dyn Error>> {
        let hub = hub(Limits::default());
        let mut alice = attach(&hub)?;
        let mut bob = attach(&hub)?;
        hello(&mut alice)?;
        hello(&mut bob)?;

        let created: SessionCreated = alice.call(
            Method::SessionCreate,
            &SessionCreate {
                title: Some("shared".to_owned()),
                agent: None,
            },
        )?;
        let session = created.session;

        // Both clients watch the same session before anything happens.
        subscribe_from_start(&mut alice, None)?;
        subscribe_from_start(&mut bob, Some(vec![session]))?;

        // Bob prompts; the events reach both connections, live.
        let prompt = SessionPrompt {
            session,
            text: "first".to_owned(),
        };
        let accepted: PromptAccepted = bob.call(Method::SessionPrompt, &prompt)?;
        assert_eq!(accepted.session, session);

        let from_alice = drain(&mut alice, 3)?;
        let from_bob = drain(&mut bob, 3)?;
        assert_eq!(
            from_alice, from_bob,
            "two clients on one session must see the same stream"
        );
        assert_eq!(
            from_alice.iter().map(|event| event.seq).collect::<Vec<_>>(),
            vec![1, 2, 3],
            "the cursor is assigned once, in order"
        );
        assert_eq!(
            from_alice
                .iter()
                .map(|event| event.kind.as_str())
                .collect::<Vec<_>>(),
            vec!["run.started", "turn.delta", "run.finished"]
        );
        assert!(
            from_alice
                .iter()
                .all(|event| event.session == Some(session)),
            "every event carries its session"
        );

        // A third connection attaches late and replays from the beginning: the
        // replay is the same stream, byte for byte, and it stops at the head.
        let mut carol = attach(&hub)?;
        hello(&mut carol)?;
        let carol_subscription = subscribe(
            &mut carol,
            &Subscribe {
                from: Some(0),
                sessions: Some(vec![session]),
            },
        )?;
        assert_eq!(carol_subscription.cursor, 3);
        // A call after the subscription flushes the replay: the response cannot
        // overtake the events that were queued before it.
        let listed: SessionListResult = carol.call(Method::SessionList, &SessionList {})?;
        assert_eq!(listed.sessions.len(), 1);
        assert_eq!(
            carol.pending_events(),
            3,
            "the replay is complete and exact"
        );
        let replayed = drain(&mut carol, 3)?;
        assert_eq!(replayed, from_alice, "the replay is the same stream");

        // And a second prompt reaches every subscriber live, in order, once.
        let second: PromptAccepted = alice.call(
            Method::SessionPrompt,
            &SessionPrompt {
                session,
                text: "second".to_owned(),
            },
        )?;
        assert_eq!(second.session, session);
        let alice_rest = drain(&mut alice, 3)?;
        let bob_rest = drain(&mut bob, 3)?;
        assert_eq!(alice_rest, bob_rest);
        assert_eq!(
            alice_rest.iter().map(|event| event.seq).collect::<Vec<_>>(),
            vec![4, 5, 6],
            "the cursor never repeats and never skips"
        );
        assert_eq!(alice.pending_events(), 0, "no event arrived twice");
        assert_eq!(bob.pending_events(), 0, "no event arrived twice");
        let carol_rest = drain(&mut carol, 3)?;
        assert_eq!(
            carol_rest, alice_rest,
            "a replay subscriber keeps receiving live events"
        );
        Ok(())
    }

    #[test]
    fn session_ensure_takes_the_first_session_and_creates_it_once() -> Result<(), Box<dyn Error>> {
        // The unnamed attach has nothing to resume on a fresh workspace and
        // must not be given a second session on a used one. Both clients ask
        // the daemon for "the first session"; the daemon creates it once.
        let hub = hub(Limits::default());
        let mut first = attach(&hub)?;
        let mut second = attach(&hub)?;
        hello(&mut first)?;
        hello(&mut second)?;

        let ensured: SessionResumed = first.call(Method::SessionEnsure, &SessionEnsure {})?;
        let again: SessionResumed = second.call(Method::SessionEnsure, &SessionEnsure {})?;
        assert_eq!(
            ensured.session, again.session,
            "two ensures on a fresh daemon are one session, not two"
        );

        let listed: SessionListResult = first.call(Method::SessionList, &SessionList {})?;
        assert_eq!(
            listed.sessions.len(),
            1,
            "the ensure created the first session and the second one took it"
        );
        assert_eq!(listed.sessions[0].session, ensured.session);
        Ok(())
    }

    #[test]
    fn the_ensure_entry_hook_runs_for_every_ensure() -> Result<(), Box<dyn Error>> {
        // The hook is the seam the client test uses to put two ensures in
        // flight together; a hub that runs it once per call is what makes that
        // barrier meaningful. The two calls below also prove the hook did not
        // disturb the get-or-create: the second still takes the first session.
        let calls = Arc::new(AtomicUsize::new(0));
        let counted = Arc::clone(&calls);
        let hub = Arc::new(
            Hub::new(
                Arc::new(RecordingBackend::default()),
                identity(),
                Limits::default(),
            )
            .with_ensure_hook(Arc::new(move || {
                counted.fetch_add(1, Ordering::Relaxed);
            })),
        );
        let mut client = attach(&hub)?;
        hello(&mut client)?;

        let first: SessionResumed = client.call(Method::SessionEnsure, &SessionEnsure {})?;
        assert_eq!(
            calls.load(Ordering::Relaxed),
            1,
            "the hook runs once for the first ensure"
        );
        let second: SessionResumed = client.call(Method::SessionEnsure, &SessionEnsure {})?;
        assert_eq!(
            calls.load(Ordering::Relaxed),
            2,
            "the hook runs once for every ensure"
        );
        assert_eq!(first.session, second.session);
        Ok(())
    }

    #[test]
    fn a_reconnecting_client_receives_only_the_gap_from_its_cursor() -> Result<(), Box<dyn Error>> {
        let hub = hub(Limits::default());
        let mut first = attach(&hub)?;
        hello(&mut first)?;
        let created: SessionCreated = first.call(
            Method::SessionCreate,
            &SessionCreate {
                title: None,
                agent: None,
            },
        )?;
        let session = created.session;
        subscribe(
            &mut first,
            &Subscribe {
                from: None,
                sessions: None,
            },
        )?;
        let _: PromptAccepted = first.call(
            Method::SessionPrompt,
            &SessionPrompt {
                session,
                text: "one".to_owned(),
            },
        )?;
        let seen = drain(&mut first, 3)?;
        let cursor = seen.last().map_or(0, |event| event.seq);
        assert_eq!(cursor, 3);

        // The client drops its connection, the daemon keeps working, and the
        // client comes back with the cursor it had.
        drop(first);
        let mut worker = attach(&hub)?;
        hello(&mut worker)?;
        let _: PromptAccepted = worker.call(
            Method::SessionPrompt,
            &SessionPrompt {
                session,
                text: "two".to_owned(),
            },
        )?;

        let mut resumed = attach(&hub)?;
        hello(&mut resumed)?;
        let subscription = subscribe(
            &mut resumed,
            &Subscribe {
                from: Some(cursor),
                sessions: None,
            },
        )?;
        assert_eq!(subscription.cursor, 6);
        let _: SessionListResult = resumed.call(Method::SessionList, &SessionList {})?;
        assert_eq!(
            resumed.pending_events(),
            3,
            "only the events after the cursor are replayed"
        );
        let gap = drain(&mut resumed, 3)?;
        assert_eq!(
            gap.iter().map(|event| event.seq).collect::<Vec<_>>(),
            vec![4, 5, 6]
        );
        Ok(())
    }

    #[test]
    fn a_subscription_filter_delivers_only_its_session() -> Result<(), Box<dyn Error>> {
        let hub = hub(Limits::default());
        let mut client = attach(&hub)?;
        hello(&mut client)?;
        let wanted: SessionCreated = client.call(
            Method::SessionCreate,
            &SessionCreate {
                title: Some("wanted".to_owned()),
                agent: None,
            },
        )?;
        let other: SessionCreated = client.call(
            Method::SessionCreate,
            &SessionCreate {
                title: Some("other".to_owned()),
                agent: None,
            },
        )?;
        for text in ["one", "two"] {
            let _: PromptAccepted = client.call(
                Method::SessionPrompt,
                &SessionPrompt {
                    session: wanted.session,
                    text: text.to_owned(),
                },
            )?;
            let _: PromptAccepted = client.call(
                Method::SessionPrompt,
                &SessionPrompt {
                    session: other.session,
                    text: text.to_owned(),
                },
            )?;
        }
        assert_eq!(client.pending_events(), 0, "nobody is subscribed yet");

        subscribe(
            &mut client,
            &Subscribe {
                from: None,
                sessions: Some(vec![wanted.session]),
            },
        )?;
        let _: SessionListResult = client.call(Method::SessionList, &SessionList {})?;
        assert_eq!(
            client.pending_events(),
            6,
            "three events per prompt, one session"
        );
        let events = drain(&mut client, 6)?;
        assert!(
            events
                .iter()
                .all(|event| event.session == Some(wanted.session)),
            "the filter dropped the other session"
        );
        assert_eq!(
            events.iter().map(|event| event.seq).collect::<Vec<_>>(),
            vec![1, 2, 3, 7, 8, 9],
            "the cursor still counts the events the filter hides"
        );
        Ok(())
    }

    #[test]
    fn unknown_method_is_a_typed_refusal() -> Result<(), Box<dyn Error>> {
        let hub = hub(Limits::default());
        let mut client = attach(&hub)?;
        hello(&mut client)?;
        let error = client.call_raw(Method::SessionList, &serde_json::json!({}));
        assert!(error.is_ok(), "the known method still works: {error:?}");

        client.send_text(r#"{"jsonrpc":"2.0","id":99,"method":"session.delete","params":{}}"#)?;
        let refusal = next_refusal(&mut client)?;
        assert_eq!(
            refusal.code,
            crate::replen_proto::error::Code::UnknownMethod
        );
        assert!(refusal.message.contains("session.delete"));
        Ok(())
    }

    #[test]
    fn an_unknown_param_member_is_a_typed_refusal() -> Result<(), Box<dyn Error>> {
        let hub = hub(Limits::default());
        let mut client = attach(&hub)?;
        hello(&mut client)?;
        client.send_text(
            r#"{"jsonrpc":"2.0","id":4,"method":"session.create","params":{"title":"x","model":"gpt"}}"#,
        )?;
        let refusal = next_refusal(&mut client)?;
        assert_eq!(refusal.code, crate::replen_proto::error::Code::UnknownField);
        let details = refusal.details.unwrap_or(Value::Null);
        assert_eq!(details["field"], "model");
        assert_eq!(details["in"], "params");

        // An unknown envelope member is refused the same way.
        client.send_text(r#"{"jsonrpc":"2.0","id":5,"method":"session.list","prompt":"hi"}"#)?;
        let refusal = next_refusal(&mut client)?;
        assert_eq!(refusal.code, crate::replen_proto::error::Code::UnknownField);
        assert_eq!(refusal.details.unwrap_or(Value::Null)["in"], "envelope");
        Ok(())
    }

    #[test]
    fn a_malformed_frame_is_refused_and_the_connection_survives() -> Result<(), Box<dyn Error>> {
        let hub = hub(Limits::default());
        let mut client = attach(&hub)?;
        hello(&mut client)?;
        client.send_text("this is not json")?;
        let refusal = next_refusal(&mut client)?;
        assert_eq!(
            refusal.code,
            crate::replen_proto::error::Code::MalformedFrame
        );

        // The socket is still usable: the malformed line cost one refusal.
        let listed: SessionListResult = client.call(Method::SessionList, &SessionList {})?;
        assert_eq!(listed.sessions, []);
        Ok(())
    }

    #[test]
    fn a_frame_over_the_limit_is_refused_and_closes_the_connection() -> Result<(), Box<dyn Error>> {
        // The handshake has to fit, so the limit is well above its size and
        // well below the padded frame the test sends.
        let hub = hub(Limits {
            max_frame_bytes: 512,
            max_queue: 16,
        });
        let mut client = attach(&hub)?;
        hello(&mut client)?;
        let long = format!(
            r#"{{"jsonrpc":"2.0","id":7,"method":"session.list","params":{{"padding":"{}"}}}}"#,
            "x".repeat(2_000)
        );
        client.send_text(&long)?;
        let refusal = next_refusal(&mut client)?;
        assert_eq!(
            refusal.code,
            crate::replen_proto::error::Code::FrameTooLarge
        );
        assert!(
            client
                .read_message()
                .err()
                .is_some_and(|error| connection_ended(&error)),
            "an oversized frame desynchronises the stream, so the connection ends"
        );
        Ok(())
    }

    #[test]
    fn a_version_mismatch_names_both_versions_and_closes() -> Result<(), Box<dyn Error>> {
        let hub = hub(Limits::default());
        let mut client = attach(&hub)?;
        let refusal = client
            .handshake(Hello::new(
                crate::replen_core::Version::new(2, 0),
                ClientInfo::new("too-new", None),
                FeatureSet::new(),
            ))
            .err();
        let Some(ClientError::Refusal(refusal)) = refusal else {
            return Err("the handshake was expected to be refused".into());
        };
        assert_eq!(
            refusal.code,
            crate::replen_proto::error::Code::VersionMismatch
        );
        assert!(refusal.message.contains("2.0"), "{}", refusal.message);
        assert!(
            refusal.message.contains(PROTOCOL.to_string().as_str()),
            "{}",
            refusal.message
        );
        let details = refusal.details.unwrap_or(Value::Null);
        assert_eq!(details["client"], "2.0");
        assert_eq!(details["server"], PROTOCOL.to_string());
        assert!(
            client
                .read_message()
                .err()
                .is_some_and(|error| connection_ended(&error)),
            "a client on the wrong version is disconnected, not tolerated"
        );
        Ok(())
    }

    #[test]
    fn a_client_one_minor_behind_is_refused_at_the_handshake() -> Result<(), Box<dyn Error>> {
        let hub = hub(Limits::default());
        let mut client = attach(&hub)?;
        let behind = Version::new(
            PROTOCOL.major(),
            PROTOCOL
                .minor()
                .checked_sub(1)
                .ok_or("the protocol has no minor below it")?,
        );
        let refusal = client
            .handshake(Hello::new(
                behind,
                ClientInfo::new("one-minor-behind", None),
                FeatureSet::new(),
            ))
            .err();
        let Some(ClientError::Refusal(refusal)) = refusal else {
            return Err("an older minor was accepted by the handshake".into());
        };
        assert_eq!(
            refusal.code,
            crate::replen_proto::error::Code::VersionMismatch
        );
        assert!(
            refusal.message.contains(&behind.to_string()),
            "{}",
            refusal.message
        );
        assert!(
            refusal.message.contains(PROTOCOL.to_string().as_str()),
            "{}",
            refusal.message
        );
        let details = refusal.details.unwrap_or(Value::Null);
        assert_eq!(details["client"], behind.to_string());
        assert_eq!(details["server"], PROTOCOL.to_string());
        assert!(
            client
                .read_message()
                .err()
                .is_some_and(|error| connection_ended(&error)),
            "a peer one minor behind is disconnected, not tolerated"
        );
        Ok(())
    }

    #[test]
    fn a_client_one_minor_ahead_is_refused_at_the_handshake() -> Result<(), Box<dyn Error>> {
        let hub = hub(Limits::default());
        let mut client = attach(&hub)?;
        let ahead = Version::new(PROTOCOL.major(), PROTOCOL.minor() + 1);
        let refusal = client
            .handshake(Hello::new(
                ahead,
                ClientInfo::new("one-minor-ahead", None),
                FeatureSet::new(),
            ))
            .err();
        let Some(ClientError::Refusal(refusal)) = refusal else {
            return Err("a newer minor was accepted by the handshake".into());
        };
        assert_eq!(
            refusal.code,
            crate::replen_proto::error::Code::VersionMismatch
        );
        assert!(
            refusal.message.contains(&ahead.to_string()),
            "{}",
            refusal.message
        );
        assert!(
            refusal.message.contains(PROTOCOL.to_string().as_str()),
            "{}",
            refusal.message
        );
        Ok(())
    }

    #[test]
    fn a_version_mismatch_is_reported_before_an_unknown_hello_member() -> Result<(), Box<dyn Error>>
    {
        let hub = hub(Limits::default());
        let mut client = attach(&hub)?;
        let behind = Version::new(
            PROTOCOL.major(),
            PROTOCOL
                .minor()
                .checked_sub(1)
                .ok_or("the protocol has no minor below it")?,
        );
        let frame = format!(
            r#"{{"jsonrpc":"2.0","id":1,"method":"hello","params":{{"protocol":"{behind}","client":{{"name":"behind"}},"features":[],"model":"gpt"}}}}"#
        );
        client.send_text(&frame)?;
        let refusal = next_refusal(&mut client)?;
        assert_eq!(
            refusal.code,
            crate::replen_proto::error::Code::VersionMismatch,
            "the unknown member was reported instead of the version: {}",
            refusal.message
        );
        assert!(
            refusal.message.contains(&behind.to_string()),
            "{}",
            refusal.message
        );
        assert!(
            refusal.message.contains(PROTOCOL.to_string().as_str()),
            "{}",
            refusal.message
        );
        assert!(
            client
                .read_message()
                .err()
                .is_some_and(|error| connection_ended(&error)),
            "a peer on the wrong version is disconnected, not tolerated"
        );
        Ok(())
    }

    #[test]
    fn a_matched_hello_with_an_unknown_member_is_still_an_unknown_field()
    -> Result<(), Box<dyn Error>> {
        let hub = hub(Limits::default());
        let mut client = attach(&hub)?;
        let frame = format!(
            r#"{{"jsonrpc":"2.0","id":1,"method":"hello","params":{{"protocol":"{PROTOCOL}","client":{{"name":"same-version"}},"features":[],"model":"gpt"}}}}"#
        );
        client.send_text(&frame)?;
        let refusal = next_refusal(&mut client)?;
        assert_eq!(
            refusal.code,
            crate::replen_proto::error::Code::UnknownField,
            "a peer on this version must be decoded strictly: {}",
            refusal.message
        );
        // The refusal is a client bug, not a version: the connection survives
        // and a corrected hello still handshakes.
        let welcome = hello(&mut client)?;
        assert_eq!(welcome.protocol, PROTOCOL);
        Ok(())
    }

    #[test]
    fn a_method_before_the_handshake_is_refused() -> Result<(), Box<dyn Error>> {
        let hub = hub(Limits::default());
        let mut client = attach(&hub)?;
        client.send_text(r#"{"jsonrpc":"2.0","id":1,"method":"session.list","params":{}}"#)?;
        let refusal = next_refusal(&mut client)?;
        assert_eq!(
            refusal.code,
            crate::replen_proto::error::Code::HandshakeRequired
        );
        // And the handshake still works afterwards.
        let welcome = hello(&mut client)?;
        assert_eq!(welcome.protocol, PROTOCOL);
        Ok(())
    }

    #[test]
    fn the_handshake_advertises_the_flags_this_build_implements() -> Result<(), Box<dyn Error>> {
        let hub = hub(Limits::default());
        let mut client = attach(&hub)?;
        let mut features = FeatureSet::new();
        features.insert(FeatureSet::EVENT_CURSOR);
        features.insert("invented.by.a.future.client");
        let welcome = client.handshake(Hello::new(
            PROTOCOL,
            ClientInfo::new("partial", None),
            features,
        ))?;
        assert!(welcome.features.contains(FeatureSet::EVENT_CURSOR));
        assert!(welcome.features.contains(FeatureSet::EVENT_FILTER));
        assert!(welcome.features.contains(FeatureSet::SESSION_MULTIPLEX));
        assert!(
            !welcome.features.contains("invented.by.a.future.client"),
            "the daemon never advertises a flag it does not implement"
        );
        assert_eq!(welcome.server, identity());
        Ok(())
    }

    #[test]
    fn a_client_cannot_mutate_state_except_through_a_method() -> Result<(), Box<dyn Error>> {
        let hub = hub(Limits::default());
        let mut client = attach(&hub)?;
        hello(&mut client)?;

        // A response is not a way in: the daemon is the only side that answers.
        client.send_text(r#"{"jsonrpc":"2.0","id":9,"result":{"session":"sess_fake"}}"#)?;
        let refusal = next_refusal(&mut client)?;
        assert_eq!(
            refusal.code,
            crate::replen_proto::error::Code::InvalidRequest
        );

        // A notification gets no reply at all, and changes nothing. The proof
        // is ordering: the next response is the one for the call below, so no
        // reply to the notification slipped in between.
        client.send_text(
            r#"{"jsonrpc":"2.0","method":"session.create","params":{"title":"smuggled"}}"#,
        )?;
        let listed: SessionListResult = client.call(Method::SessionList, &SessionList {})?;
        assert!(
            listed.sessions.is_empty(),
            "a notification must not create a session"
        );
        assert_eq!(client.pending_events(), 0);
        Ok(())
    }

    #[test]
    fn a_second_subscription_on_one_connection_is_refused() -> Result<(), Box<dyn Error>> {
        let hub = hub(Limits::default());
        let mut client = attach(&hub)?;
        hello(&mut client)?;
        let first = subscribe(
            &mut client,
            &Subscribe {
                from: None,
                sessions: None,
            },
        )?;
        assert_eq!(first.cursor, 0);
        let second = subscribe(
            &mut client,
            &Subscribe {
                from: None,
                sessions: None,
            },
        );
        let Some(ClientError::Refusal(refusal)) = second.err() else {
            return Err("the second subscription was expected to be refused".into());
        };
        assert_eq!(
            refusal.code,
            crate::replen_proto::error::Code::InvalidRequest
        );
        assert!(refusal.message.contains("already subscribes"));
        Ok(())
    }

    #[test]
    fn a_large_backlog_is_delivered_in_pages() -> Result<(), Box<dyn Error>> {
        // Eight events, a queue of three: one slot is the subscription result,
        // so a page is two events. Nothing is refused and nothing is lost: each
        // page reports whether another one exists, and the client reconnects from
        // the cursor it was given until `more` is false.
        let hub = hub(Limits {
            max_frame_bytes: frame::MAX_FRAME_BYTES,
            max_queue: 3,
        });
        let mut producer = attach(&hub)?;
        hello(&mut producer)?;
        for index in 1..=8 {
            Publisher::publish(&*hub, PendingEvent::workspace(format!("test.event{index}")))?;
        }
        assert_eq!(hub.head(), 8);

        let mut seen: Vec<u64> = Vec::new();
        let mut from: Option<u64> = None;
        let mut pages = 0;
        loop {
            pages += 1;
            assert!(pages <= 8, "the loop must converge, and it did not");
            let mut client = attach(&hub)?;
            hello(&mut client)?;
            let subscription = subscribe(
                &mut client,
                &Subscribe {
                    from,
                    sessions: None,
                },
            )?;
            let _: SessionListResult = client.call(Method::SessionList, &SessionList {})?;
            let before = seen.len();
            while client.pending_events() > 0 {
                let event = client.next_event()?;
                seen.push(event.seq);
                from = Some(event.seq);
            }
            let delivered = seen.len() - before;
            assert_eq!(
                subscription.cursor,
                from.unwrap_or(0),
                "the cursor is the last event this page delivered"
            );
            assert!(
                delivered <= 2,
                "a queue of three carries a result and two events, got {delivered}"
            );
            if subscription.more {
                assert_eq!(
                    delivered, 2,
                    "`more` is only true when the page was full, so the next page is not empty"
                );
            }
            if !subscription.more {
                break;
            }
        }
        assert_eq!(pages, 4, "eight events at two per page is four pages");
        assert_eq!(
            seen,
            (1..=8).collect::<Vec<u64>>(),
            "every event exactly once, in order, across the pages"
        );
        Ok(())
    }

    #[test]
    fn a_filtered_subscription_reaches_a_fixed_point() -> Result<(), Box<dyn Error>> {
        // The property, stated as the invariant a client relies on: repeatedly
        // subscribing from the returned cursor with the same filter reaches a
        // fixed point. It has to hold when the log's tail belongs to a session
        // the filter hides, because then "the cursor is past what you received"
        // is true forever and a client following that rule never stops.
        let hub = hub(Limits::default());
        let wanted = SessionId::generate();
        let hidden = SessionId::generate();
        // 1 in `wanted`, 2 in `hidden`, 3 in `wanted`, 4 in `hidden`: the head
        // of the log is an event this subscriber can never receive.
        Publisher::publish(&*hub, PendingEvent::session(wanted, "test.event"))?;
        Publisher::publish(&*hub, PendingEvent::session(hidden, "test.event"))?;
        Publisher::publish(&*hub, PendingEvent::session(wanted, "test.event"))?;
        Publisher::publish(&*hub, PendingEvent::session(hidden, "test.event"))?;
        assert_eq!(hub.head(), 4);

        let filter = Some(vec![wanted]);
        let mut last_received: Option<u64> = None;
        let mut pages = 0;
        loop {
            pages += 1;
            assert!(pages <= 8, "the loop must converge, and it did not");
            let mut client = attach(&hub)?;
            hello(&mut client)?;
            let subscription = subscribe(
                &mut client,
                &Subscribe {
                    from: last_received,
                    sessions: filter.clone(),
                },
            )?;
            let _: SessionListResult = client.call(Method::SessionList, &SessionList {})?;
            let mut received = Vec::new();
            while client.pending_events() > 0 {
                let event = client.next_event()?;
                received.push(event.seq);
                last_received = Some(event.seq);
            }
            if pages == 1 {
                assert_eq!(
                    received,
                    vec![1, 3],
                    "the filter delivers every matching event, in order"
                );
            } else {
                assert!(
                    received.is_empty(),
                    "a page past the fixed point delivers nothing, got {received:?}"
                );
            }
            assert_eq!(
                subscription.cursor,
                last_received.unwrap_or(0),
                "a caught-up subscription's cursor is the last event it received, \
                 not the head of the whole log"
            );
            if pages == 1 {
                last_received = Some(subscription.cursor);
                continue;
            }
            break;
        }
        assert_eq!(pages, 2, "the first page caught up; the second confirms it");
        Ok(())
    }

    #[test]
    fn a_page_is_bounded_by_the_queue() -> Result<(), Box<dyn Error>> {
        // The page size is what keeps the promise that a subscription's replay
        // fits the queue: a page larger than that would overflow the outbox and
        // disconnect the client that had just asked for it.
        let hub = hub(Limits {
            max_frame_bytes: frame::MAX_FRAME_BYTES,
            max_queue: 4,
        });
        let mut producer = attach(&hub)?;
        hello(&mut producer)?;
        for index in 1..=6 {
            Publisher::publish(&*hub, PendingEvent::workspace(format!("test.event{index}")))?;
        }
        let mut client = attach(&hub)?;
        hello(&mut client)?;
        let subscription = subscribe(
            &mut client,
            &Subscribe {
                from: None,
                sessions: None,
            },
        )?;
        assert_eq!(
            subscription.cursor, 3,
            "the cursor is the last event this page delivered, not the head"
        );
        assert!(subscription.more, "two more events match past the page");
        let _: SessionListResult = client.call(Method::SessionList, &SessionList {})?;
        assert_eq!(
            client.pending_events(),
            3,
            "a queue of four carries a result and three events"
        );
        let page = drain(&mut client, 3)?;
        assert_eq!(
            page.iter().map(|event| event.seq).collect::<Vec<_>>(),
            vec![1, 2, 3],
            "the page starts at the oldest event the client has not seen"
        );
        assert_eq!(
            page.last().map(|event| event.seq),
            Some(subscription.cursor),
            "the cursor is the last event the page carried, so resuming from it skips nothing"
        );
        Ok(())
    }

    #[test]
    fn an_event_reaches_every_matching_subscriber_once() -> Result<(), Box<dyn Error>> {
        // The property the encode-once refactor had to preserve: one published
        // event is one message per matching subscriber, and none for a
        // subscriber whose filter excludes it.
        let hub = hub(Limits::default());
        let wanted = SessionId::generate();
        let hidden = SessionId::generate();
        let mut first = attach(&hub)?;
        let mut second = attach(&hub)?;
        let mut excluded = attach(&hub)?;
        hello(&mut first)?;
        hello(&mut second)?;
        hello(&mut excluded)?;
        subscribe(
            &mut first,
            &Subscribe {
                from: None,
                sessions: None,
            },
        )?;
        subscribe(
            &mut second,
            &Subscribe {
                from: None,
                sessions: None,
            },
        )?;
        subscribe(
            &mut excluded,
            &Subscribe {
                from: None,
                sessions: Some(vec![hidden]),
            },
        )?;

        Publisher::publish(&*hub, PendingEvent::session(wanted, "test.event"))?;

        for (label, client) in [("first", &mut first), ("second", &mut second)] {
            let _: SessionListResult = client.call(Method::SessionList, &SessionList {})?;
            assert_eq!(
                client.pending_events(),
                1,
                "{label} received the event exactly once"
            );
            let event = client.next_event()?;
            assert_eq!(event.seq, 1);
            assert_eq!(event.session, Some(wanted));
            assert_eq!(
                client.pending_events(),
                0,
                "{label} received it once, not twice"
            );
        }
        let _: SessionListResult = excluded.call(Method::SessionList, &SessionList {})?;
        assert_eq!(
            excluded.pending_events(),
            0,
            "the filter still excludes the event after the encode-once change"
        );
        Ok(())
    }

    #[test]
    fn a_filter_that_matches_nothing_catches_up_at_once() -> Result<(), Box<dyn Error>> {
        // The degenerate case of the fixed point: no event matches, so the first
        // page is empty and `more` is false. A client must not be told to look
        // again, because looking again would return the same nothing.
        let hub = hub(Limits::default());
        Publisher::publish(
            &*hub,
            PendingEvent::session(SessionId::generate(), "test.event"),
        )?;
        Publisher::publish(
            &*hub,
            PendingEvent::session(SessionId::generate(), "test.event"),
        )?;
        let mut client = attach(&hub)?;
        hello(&mut client)?;
        let subscription = subscribe(
            &mut client,
            &Subscribe {
                from: None,
                sessions: Some(vec![SessionId::generate()]),
            },
        )?;
        assert_eq!(
            subscription.cursor, 0,
            "nothing matched, so nothing was delivered"
        );
        assert!(!subscription.more, "and there is no page to ask for");
        let _: SessionListResult = client.call(Method::SessionList, &SessionList {})?;
        assert_eq!(client.pending_events(), 0);
        Ok(())
    }

    #[test]
    fn a_cursor_ahead_of_the_log_is_refused() -> Result<(), Box<dyn Error>> {
        let hub = hub(Limits::default());
        let mut client = attach(&hub)?;
        hello(&mut client)?;
        let refused = subscribe(
            &mut client,
            &Subscribe {
                from: Some(5),
                sessions: None,
            },
        );
        let Some(ClientError::Refusal(refusal)) = refused.err() else {
            return Err("a cursor ahead of the log was expected to be refused".into());
        };
        assert_eq!(
            refusal.code,
            crate::replen_proto::error::Code::InvalidParams
        );
        assert!(refusal.message.contains("ends at 0"), "{}", refusal.message);
        Ok(())
    }

    #[test]
    fn a_trimmed_log_replays_its_retained_suffix_from_an_older_cursor() -> Result<(), Box<dyn Error>>
    {
        let blob = "x".repeat(200_000);
        let history: Vec<EventEnvelope> = (1..=80)
            .map(|seq| EventEnvelope {
                seq,
                session: None,
                kind: "test.event".to_owned(),
                data: serde_json::json!({"blob": blob}),
            })
            .collect();
        let hub = Arc::new(
            Hub::new(
                Arc::new(RecordingBackend::default()),
                identity(),
                Limits {
                    max_frame_bytes: frame::MAX_FRAME_BYTES,
                    max_queue: 128,
                },
            )
            .with_history(history),
        );
        let (oldest, bytes) = {
            let state = lock(&hub.state);
            (
                state.log.first().map_or(0, |event| event.seq),
                state.log_bytes,
            )
        };
        assert!(oldest > 1, "the oldest events must be trimmed");
        assert!(bytes <= MAX_LOG_BYTES, "log bytes {bytes}");
        let mut client = attach(&hub)?;
        hello(&mut client)?;
        let accepted = subscribe(
            &mut client,
            &Subscribe {
                from: Some(0),
                sessions: None,
            },
        )?;
        assert!(accepted.cursor >= oldest);
        let event = client.next_event()?;
        assert_eq!(
            event.seq, oldest,
            "replay starts at the oldest retained event"
        );
        Ok(())
    }

    #[test]
    fn an_event_kind_that_is_not_a_dotted_name_is_refused_by_the_hub() {
        let hub = hub(Limits::default());
        let error = Publisher::publish(&*hub, PendingEvent::workspace("Not A Kind"));
        assert!(
            matches!(error, Err(ref refusal) if refusal.code == crate::replen_proto::error::Code::Internal),
            "unexpected: {error:?}"
        );
        assert_eq!(hub.head(), 0, "a refused event is not in the log");
    }

    #[test]
    fn an_envelope_becomes_the_event_notification() -> Result<(), Box<dyn Error>> {
        // The encode step is a `Result` so that no caller can skip a failure;
        // what a test can assert is the mapping it produces, and that the
        // payload is the envelope and not a reshaped copy of it.
        let envelope = EventEnvelope {
            seq: 12,
            session: None,
            kind: "turn.delta".to_owned(),
            data: serde_json::json!({"text": "hello"}),
        };
        let message = event_notification(&envelope)?;
        assert_eq!(message.method_name(), Some(EVENT_METHOD));
        let Message::Notification(notification) = message else {
            return Err("an event must be a notification".into());
        };
        let params = notification.params.ok_or("the envelope is missing")?;
        assert_eq!(params["seq"], 12);
        assert_eq!(params["kind"], "turn.delta");
        assert_eq!(params["data"]["text"], "hello");
        assert_eq!(
            serde_json::from_value::<EventEnvelope>(params)?,
            envelope,
            "the payload is the envelope itself, so a client can round-trip it"
        );
        Ok(())
    }

    #[test]
    fn an_outbox_that_fills_refuses_more_and_closes() {
        // The queue is the mechanism behind "a slow client costs no memory".
        // It is tested here rather than end to end because whether a live
        // socket absorbs the burst is the kernel's decision, not the hub's.
        let outbox = Outbox::new(1);
        let message = || {
            Message::Notification(Notification {
                method: EVENT_METHOD.to_owned(),
                params: Some(serde_json::json!({"seq": 1})),
            })
        };
        assert!(outbox.push(message()), "the first message fits");
        assert!(!outbox.push(message()), "the second message overflows");
        assert!(
            !outbox.push(message()),
            "an overflowing outbox stays closed"
        );
        let state = lock(&outbox.state);
        assert!(state.closed);
        assert_eq!(state.queue.len(), 1, "the queued message is still there");
    }
}

/// Backpressure and liveness, over an in-memory transport.
///
/// These tests need a client that deliberately stops reading, and a real
/// socket cannot express that: the kernel absorbs a burst into the send buffer
/// and the daemon never sees a full queue. So the transport here is a pair of
/// test doubles that a test drives step by step, and every wait is on an
/// observable event (a write happened, a subscriber was registered) with a
/// deadline, never on a duration.
#[cfg(test)]
mod backpressure {
    use super::*;
    use crate::replen_core::SessionId;
    use crate::replen_proto::handshake::{ClientInfo, FeatureSet, Hello};
    use crate::replen_proto::method::Subscribe;
    use std::collections::VecDeque;
    use std::io;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::{Duration, Instant};

    /// The deadline for every wait in this module. Reaching it is a hang, not a
    /// slow machine.
    const DEADLINE: Duration = Duration::from_secs(20);

    /// A backend that answers `session.create` and nothing else.
    #[derive(Default)]
    struct Quiet;

    impl Backend for Quiet {
        fn session_create(
            &self,
            _ctx: &CallContext<'_>,
            _params: SessionCreate,
        ) -> Result<SessionCreated, Refusal> {
            Ok(SessionCreated {
                session: SessionId::generate(),
            })
        }
    }

    fn hub(max_queue: usize) -> Arc<Hub> {
        Arc::new(Hub::new(
            Arc::new(Quiet),
            ServerIdentity::new("replend", "test"),
            Limits {
                max_frame_bytes: frame::MAX_FRAME_BYTES,
                max_queue,
            },
        ))
    }

    /// The reading half of an in-memory connection: bytes the test writes,
    /// blocking when there are none, and end of stream when the test closes it.
    #[derive(Clone)]
    struct PipeReader {
        shared: Arc<(Mutex<PipeState>, Condvar)>,
    }

    #[derive(Default)]
    struct PipeState {
        bytes: VecDeque<u8>,
        closed: bool,
    }

    impl PipeReader {
        fn new() -> Self {
            Self {
                shared: Arc::new((Mutex::new(PipeState::default()), Condvar::new())),
            }
        }

        /// Feed one frame, newline included.
        fn push(&self, frame: &str) {
            let (state, signal) = &*self.shared;
            let mut state = lock(state);
            state.bytes.extend(frame.bytes());
            state.bytes.push_back(b'\n');
            drop(state);
            signal.notify_all();
        }

        /// End the stream, which makes the connection finish.
        fn close(&self) {
            let (state, signal) = &*self.shared;
            lock(state).closed = true;
            signal.notify_all();
        }
    }

    impl Read for PipeReader {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            let (state, signal) = &*self.shared;
            let mut state = lock(state);
            loop {
                if !state.bytes.is_empty() {
                    let mut written = 0;
                    while written < buf.len() {
                        match state.bytes.pop_front() {
                            Some(byte) => {
                                buf[written] = byte;
                                written += 1;
                            }
                            None => break,
                        }
                    }
                    return Ok(written);
                }
                if state.closed {
                    return Ok(0);
                }
                state = match signal.wait(state) {
                    Ok(guard) => guard,
                    Err(poisoned) => poisoned.into_inner(),
                };
            }
        }
    }

    /// The writing half of an in-memory connection, which stops accepting
    /// writes after a chosen count: a client that has stopped reading.
    struct StalledWriter {
        shared: Arc<(Mutex<WriterState>, Condvar)>,
    }

    #[derive(Default)]
    struct WriterState {
        /// Messages handed to `write` so far.
        written: usize,
        /// After this many, `write` blocks until the test releases it.
        stall_after: usize,
        /// Whether the test has let the blocked write return.
        released: bool,
        /// How many bytes the daemon tried to send, for a sanity assertion.
        bytes: usize,
        /// The complete messages written, for a failure message worth reading.
        frames: Vec<String>,
    }

    impl StalledWriter {
        fn new(stall_after: usize) -> Self {
            let shared = Arc::new((
                Mutex::new(WriterState {
                    stall_after,
                    ..WriterState::default()
                }),
                Condvar::new(),
            ));
            Self { shared }
        }

        /// Wait until the daemon has written `count` messages.
        fn wait_for_writes(&self, count: usize) -> Result<(), String> {
            let (state, signal) = &*self.shared;
            let mut state = lock(state);
            let deadline = Instant::now() + DEADLINE;
            while state.written < count {
                let now = Instant::now();
                if now >= deadline {
                    return Err(format!(
                        "waited {DEADLINE:?} for {count} writes and saw {}",
                        state.written
                    ));
                }
                let (next, timeout) = match signal.wait_timeout(state, deadline - now) {
                    Ok(pair) => pair,
                    Err(poisoned) => {
                        let (guard, timeout) = poisoned.into_inner();
                        (guard, timeout)
                    }
                };
                state = next;
                if timeout.timed_out() && state.written < count {
                    return Err(format!(
                        "waited {DEADLINE:?} for {count} writes and saw {}",
                        state.written
                    ));
                }
            }
            drop(state);
            Ok(())
        }

        /// Take one message, then stall if this is the one that stops the client.
        ///
        /// Both `Write` handles share this body: two copies of it had already
        /// drifted apart once, which is exactly the bug a shared body prevents.
        fn accept(&self, buf: &[u8]) -> io::Result<usize> {
            let (state, signal) = &*self.shared;
            let mut state = lock(state);
            state.bytes += buf.len();
            // A message is one frame plus its terminating newline, which the
            // writer emits as two calls. Counting calls would count a message
            // and a half.
            let completes = buf.last() == Some(&b'\n');
            if completes {
                state.written += 1;
                state.frames.push(String::from_utf8_lossy(buf).into_owned());
            }
            let stall = completes && state.written >= state.stall_after;
            signal.notify_all();
            while stall && !state.released {
                state = match signal.wait(state) {
                    Ok(guard) => guard,
                    Err(poisoned) => poisoned.into_inner(),
                };
            }
            drop(state);
            Ok(buf.len())
        }

        /// Let a blocked write return.
        fn release(&self) {
            let (state, signal) = &*self.shared;
            lock(state).released = true;
            signal.notify_all();
        }
    }

    impl Write for StalledWriter {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            self.accept(buf)
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    /// A disconnect hook that records that it was called.
    #[derive(Default)]
    struct Recorded {
        calls: AtomicUsize,
    }

    impl Recorded {
        fn calls(&self) -> usize {
            self.calls.load(Ordering::SeqCst)
        }
    }

    impl Disconnect for Recorded {
        fn disconnect(&self) {
            self.calls.fetch_add(1, Ordering::SeqCst);
        }
    }

    /// One in-memory client: the reader the test feeds, the stalled writer, and
    /// the disconnect hook.
    struct Connection {
        reader: PipeReader,
        writer: Arc<StalledWriter>,
        recorded: Arc<Recorded>,
        thread: JoinHandle<()>,
    }

    impl Connection {
        fn attach(hub: &Arc<Hub>, stall_after: usize) -> Self {
            let reader = PipeReader::new();
            let writer = Arc::new(StalledWriter::new(stall_after));
            let recorded = Arc::new(Recorded::default());
            let writer_half = Arc::clone(&writer);
            let recorded_half: Arc<dyn Disconnect> = Arc::clone(&recorded) as Arc<dyn Disconnect>;
            let thread = hub.attach(reader.clone(), WriterHandle(writer_half), recorded_half);
            Self {
                reader,
                writer,
                recorded,
                thread,
            }
        }

        /// Finish the connection: end its stream and wait for its threads.
        fn finish(self) -> Result<(), Box<dyn std::error::Error>> {
            self.writer.release();
            self.reader.close();
            self.thread
                .join()
                .map_err(|_| "the connection thread panicked")?;
            Ok(())
        }
    }

    /// A `Write` handle that shares one `StalledWriter` across the threads.
    struct WriterHandle(Arc<StalledWriter>);

    impl Write for WriterHandle {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            // `Write` needs `&mut self`; the state is behind the mutex, so this
            // is the same object the test holds.
            let mut borrowed = Borrowed(&self.0);
            borrowed.write(buf)
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    struct Borrowed<'a>(&'a StalledWriter);

    impl Write for Borrowed<'_> {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            self.0.accept(buf)
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    fn hello_frame() -> String {
        let hello = Hello::new(
            PROTOCOL,
            ClientInfo::new("stalled-client", None),
            FeatureSet::new(),
        );
        serde_json::to_string(&Message::Request(Request {
            id: RequestId::Number(1),
            method: Method::Hello.name().to_owned(),
            params: serde_json::to_value(hello).ok(),
        }))
        .unwrap_or_default()
    }

    fn subscribe_frame() -> String {
        let params = Subscribe {
            from: None,
            sessions: None,
        };
        serde_json::to_string(&Message::Request(Request {
            id: RequestId::Number(2),
            method: Method::Subscribe.name().to_owned(),
            params: serde_json::to_value(params).ok(),
        }))
        .unwrap_or_default()
    }

    #[test]
    fn a_subscriber_that_stops_draining_is_disconnected() -> Result<(), Box<dyn std::error::Error>>
    {
        // The queue holds two messages. The writer accepts two (the welcome and
        // the subscribe result) and then stops reading, exactly like a client
        // that has wedged.
        let hub = hub(2);
        let connection = Connection::attach(&hub, 2);

        connection.reader.push(&hello_frame());
        connection.writer.wait_for_writes(1)?;
        connection.reader.push(&subscribe_frame());
        connection.writer.wait_for_writes(2)?;
        assert_eq!(
            hub.subscriber_count(),
            1,
            "the client is subscribed before anything is published"
        );
        assert_eq!(connection.recorded.calls(), 0);

        // Two events fill the queue; the third cannot be queued.
        for index in 1..=3 {
            Publisher::publish(&*hub, PendingEvent::workspace(format!("test.event{index}")))?;
        }

        assert_eq!(
            hub.subscriber_count(),
            0,
            "a subscriber that stops draining is removed, not buffered"
        );
        assert_eq!(
            connection.recorded.calls(),
            1,
            "and its transport is shut down so the read does not wait forever"
        );
        assert_eq!(
            hub.head(),
            3,
            "the events are still in the log, which is what makes reconnect exact"
        );

        connection.finish()?;
        Ok(())
    }

    #[test]
    fn a_silent_client_does_not_stop_the_others() -> Result<(), Box<dyn std::error::Error>> {
        // A client that connects and sends nothing holds a reader thread and a
        // writer thread, which is the ordinary cost of one thread per
        // connection. What it must not do is wedge the hub or the accept loop.
        let hub = hub(8);
        let silent = Connection::attach(&hub, 1);
        // High enough never to stall: this client is the one that keeps reading.
        let active = Connection::attach(&hub, 100);

        active.reader.push(&hello_frame());
        active.writer.wait_for_writes(1)?;
        active.reader.push(&subscribe_frame());
        active.writer.wait_for_writes(2)?;
        assert_eq!(hub.subscriber_count(), 1);

        Publisher::publish(&*hub, PendingEvent::workspace("test.event"))?;
        active.writer.wait_for_writes(3)?;
        assert_eq!(
            active.writer.shared.0.lock().map_or(0, |s| s.written),
            3,
            "the subscribed client receives the event while another client is silent"
        );
        assert_eq!(
            silent.recorded.calls(),
            0,
            "a silent client is not abandoned"
        );
        assert_eq!(silent.writer.shared.0.lock().map_or(0, |s| s.written), 0);

        silent.finish()?;
        active.finish()?;
        Ok(())
    }

    #[test]
    fn a_refused_subscription_names_the_reason() -> Result<(), Box<dyn std::error::Error>> {
        // `from` ahead of the log is a client bug, and the refusal says which.
        let hub = hub(8);
        let connection = Connection::attach(&hub, 100);
        connection.reader.push(&hello_frame());
        connection.writer.wait_for_writes(1)?;
        let frame = serde_json::to_string(&Message::Request(Request {
            id: RequestId::Number(3),
            method: Method::Subscribe.name().to_owned(),
            params: serde_json::to_value(Subscribe {
                from: Some(9),
                sessions: None,
            })
            .ok(),
        }))?;
        connection.reader.push(&frame);
        connection.writer.wait_for_writes(2)?;
        assert_eq!(
            hub.subscriber_count(),
            0,
            "a refused subscription is not registered"
        );
        connection.finish()?;
        Ok(())
    }
}

#[cfg(all(test, unix))]
mod auth_tests {
    use super::*;
    use crate::replen_core::PROTOCOL;
    use crate::replen_proto::auth::AuthGrant;
    use crate::replen_proto::client::{Client, ClientError};
    use crate::replen_proto::error::Code;
    use crate::replen_proto::handshake::{ClientInfo, FeatureSet, Hello};
    use crate::replen_proto::method::{
        PromptAccepted, SessionCreate, SessionCreated, SessionList, SessionListResult,
        SessionPrompt, Subscribe, Subscription,
    };
    use std::error::Error;
    use std::io::BufReader;
    use std::os::unix::net::UnixStream;
    use std::sync::Mutex as StdMutex;
    use std::time::Duration;

    const DEADLINE: Duration = Duration::from_secs(20);

    struct TokenAuth {
        revoked: Arc<StdMutex<Option<String>>>,
    }

    impl Authenticator for TokenAuth {
        fn authenticate(&self, token: &str) -> Result<AuthGrant, AuthFailure> {
            if lock(&self.revoked).as_deref() == Some(token) {
                return Err(AuthFailure::Revoked);
            }
            let principal = match token {
                "read" => Principal::new("reader", [crate::replen_proto::auth::SCOPE_READ]),
                "alice" => Principal::new(
                    "alice",
                    [
                        crate::replen_proto::auth::SCOPE_READ,
                        crate::replen_proto::auth::SCOPE_WRITE,
                    ],
                ),
                "bob" => Principal::new(
                    "bob",
                    [
                        crate::replen_proto::auth::SCOPE_READ,
                        crate::replen_proto::auth::SCOPE_WRITE,
                    ],
                ),
                "expired" => return Err(AuthFailure::Expired),
                "revoked" => return Err(AuthFailure::Revoked),
                _ => return Err(AuthFailure::Invalid),
            };
            Ok(AuthGrant::new(principal))
        }
    }

    fn backend() -> Arc<dyn Backend> {
        Arc::new(super::tests::RecordingBackend::default())
    }

    fn auth_hub() -> (Arc<Hub>, Arc<StdMutex<Option<String>>>) {
        let revoked = Arc::new(StdMutex::new(None));
        let auth: Arc<dyn Authenticator> = Arc::new(TokenAuth {
            revoked: Arc::clone(&revoked),
        });
        let hub = Arc::new(
            Hub::new(
                backend(),
                ServerIdentity::new("replend", "test"),
                Limits::default(),
            )
            .with_authenticator(auth),
        );
        (hub, revoked)
    }

    fn connect(
        hub: &Arc<Hub>,
    ) -> Result<Client<BufReader<UnixStream>, UnixStream>, Box<dyn Error>> {
        let (server, client) = UnixStream::pair()?;
        client.set_read_timeout(Some(DEADLINE))?;
        client.set_write_timeout(Some(DEADLINE))?;
        let reader = server.try_clone()?;
        let disconnect: Arc<dyn Disconnect> = Arc::new(server.try_clone()?);
        Hub::attach(hub, reader, server, disconnect);
        Ok(Client::new(BufReader::new(client.try_clone()?), client))
    }

    fn hello_with_auth(
        client: &mut Client<BufReader<UnixStream>, UnixStream>,
        token: Option<&str>,
    ) -> Result<Welcome, ClientError> {
        let mut hello = Hello::new(
            PROTOCOL,
            ClientInfo::new("test-client", Some("0.1.0".to_owned())),
            FeatureSet::server(),
        );
        if let Some(token) = token {
            hello = hello.with_auth(token);
        }
        client.handshake(hello)
    }

    #[test]
    fn remote_handshake_requires_a_valid_token() -> Result<(), Box<dyn Error>> {
        let (hub, _) = auth_hub();
        let mut missing = connect(&hub)?;
        let error = hello_with_auth(&mut missing, None)
            .err()
            .unwrap_or_else(|| panic!("{}", "missing token refused"));
        assert_eq!(error.code(), Some(Code::PermissionDenied));
        assert!(error.to_string().contains("bearer token"), "{error}");

        for (token, needle) in [
            ("bogus", "not valid"),
            ("expired", "expired"),
            ("revoked", "revoked"),
        ] {
            let mut client = connect(&hub)?;
            let error = hello_with_auth(&mut client, Some(token))
                .err()
                .unwrap_or_else(|| panic!("{}", "bad token must be refused"));
            assert_eq!(error.code(), Some(Code::PermissionDenied));
            assert!(error.to_string().contains(needle), "{token}: {error}");
        }
        let mut reader = connect(&hub)?;
        let welcome = hello_with_auth(&mut reader, Some("read"))?;
        assert_eq!(welcome.protocol, PROTOCOL);
        Ok(())
    }

    #[test]
    fn scoped_tokens_are_enforced_per_method() -> Result<(), Box<dyn Error>> {
        let (hub, _) = auth_hub();
        let mut read = connect(&hub)?;
        hello_with_auth(&mut read, Some("read"))?;
        let _listed: SessionListResult = read.call(Method::SessionList, &SessionList {})?;
        let refused = read.call::<_, SessionCreated>(
            Method::SessionCreate,
            &SessionCreate {
                title: Some("no".to_owned()),
                agent: None,
            },
        );
        let error = refused
            .err()
            .unwrap_or_else(|| panic!("{}", "read scope cannot create"));
        assert_eq!(error.code(), Some(Code::PermissionDenied));
        assert!(error.to_string().contains("scope 'write'"), "{error}");
        Ok(())
    }

    #[test]
    fn sessions_are_owned_by_their_principal() -> Result<(), Box<dyn Error>> {
        let (hub, _) = auth_hub();
        let mut alice = connect(&hub)?;
        let mut bob = connect(&hub)?;
        hello_with_auth(&mut alice, Some("alice"))?;
        hello_with_auth(&mut bob, Some("bob"))?;
        let alice_session: SessionCreated = alice.call(
            Method::SessionCreate,
            &SessionCreate {
                title: Some("alice".to_owned()),
                agent: None,
            },
        )?;
        let bob_session: SessionCreated = bob.call(
            Method::SessionCreate,
            &SessionCreate {
                title: Some("bob".to_owned()),
                agent: None,
            },
        )?;
        let alice_list: SessionListResult = alice.call(Method::SessionList, &SessionList {})?;
        let bob_list: SessionListResult = bob.call(Method::SessionList, &SessionList {})?;
        assert_eq!(alice_list.sessions.len(), 1);
        assert_eq!(alice_list.sessions[0].session, alice_session.session);
        assert_eq!(bob_list.sessions.len(), 1);
        assert_eq!(bob_list.sessions[0].session, bob_session.session);

        let cross = bob.call::<_, PromptAccepted>(
            Method::SessionPrompt,
            &SessionPrompt {
                session: alice_session.session,
                text: String::from("steal"),
            },
        );
        let error = cross
            .err()
            .unwrap_or_else(|| panic!("{}", "cross-principal prompt must be refused"));
        assert_eq!(error.code(), Some(Code::PermissionDenied));
        assert!(error.to_string().contains("another principal"), "{error}");

        let subscribe = bob.call::<_, Subscription>(
            Method::Subscribe,
            &Subscribe {
                from: None,
                sessions: Some(vec![alice_session.session]),
            },
        );
        let error = subscribe
            .err()
            .unwrap_or_else(|| panic!("{}", "cross-principal subscribe must be refused"));
        assert_eq!(error.code(), Some(Code::PermissionDenied));
        Ok(())
    }

    #[test]
    fn revoked_token_is_rejected_on_the_next_request() -> Result<(), Box<dyn Error>> {
        let (hub, revoked) = auth_hub();
        let mut alice = connect(&hub)?;
        hello_with_auth(&mut alice, Some("alice"))?;
        let _created: SessionCreated = alice.call(
            Method::SessionCreate,
            &SessionCreate {
                title: None,
                agent: None,
            },
        )?;
        *lock(&revoked) = Some(String::from("alice"));
        let error = alice
            .call::<_, SessionListResult>(Method::SessionList, &SessionList {})
            .err()
            .unwrap_or_else(|| panic!("{}", "revoked token must fail on reauth"));
        assert_eq!(error.code(), Some(Code::PermissionDenied));
        assert!(error.to_string().contains("revoked"), "{error}");
        Ok(())
    }

    #[test]
    fn event_replay_is_filtered_to_the_principals_sessions() -> Result<(), Box<dyn Error>> {
        let (hub, _) = auth_hub();
        let mut alice = connect(&hub)?;
        let mut bob = connect(&hub)?;
        hello_with_auth(&mut alice, Some("alice"))?;
        hello_with_auth(&mut bob, Some("bob"))?;
        let session: SessionCreated = alice.call(
            Method::SessionCreate,
            &SessionCreate {
                title: Some("private".to_owned()),
                agent: None,
            },
        )?;
        let _accepted: PromptAccepted = alice.call(
            Method::SessionPrompt,
            &SessionPrompt {
                session: session.session,
                text: String::from("secret"),
            },
        )?;
        let subscription = bob.call::<_, Subscription>(
            Method::Subscribe,
            &Subscribe {
                from: None,
                sessions: None,
            },
        )?;
        assert_eq!(subscription.cursor, 0, "bob sees no alice events");
        assert!(!subscription.more);
        assert_eq!(bob.pending_events(), 0);
        Ok(())
    }
}
