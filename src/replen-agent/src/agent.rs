//! The turn loop: reserve, request, stream, dispatch, settle, stop.
//!
//! One run is a sequence of model calls. Each call reserves its worst case from
//! the budget, streams a turn, is settled at what the provider measured, and -
//! if the model asked for tools - has those calls dispatched before the next
//! call. The run ends when the model answers, when a bound is reached, when the
//! budget refuses the next reservation, or when somebody cancels.
//!
//! # The four properties, and where each is kept
//!
//! 1. **A cancel stops within one frame.** `Agent::pump` checks the token
//!    before it pulls each frame, so a cancel that arrives while a frame is
//!    being handled is observed before the next read. The stream is then
//!    dropped, which closes the transport's body: a blocking `Read` is the
//!    adapter's whole design, and closing it is what "the transport was told"
//!    means. Nothing waits for the stream to finish.
//! 2. **A retry is a spend.** Every attempt reserves from the ledger before it
//!    reaches the provider, and settles at what arrived - a turn that failed
//!    halfway was still billed for the tokens that arrived. So a retry that
//!    reserved nothing cannot happen: the reservation is in the same function as
//!    the request.
//! 3. **No unbounded loop.** There is no `loop` around the run. The outer
//!    `for` is bounded by [`Limits::turns`], the inner one by
//!    [`RetryPolicy::attempts`], and the one place a `loop` appears - the frame
//!    pump - has three exits and all of them are typed. When the outer `for`
//!    runs out, the run stops with [`StopReason::Limit`] naming turns.
//! 4. **A cancel leaves no running process.** The token is handed to every tool
//!    call ([`crate::replen_agent::ToolRequest::cancel`]) and to the waiter; and when a cancel
//!    is observed, or a tool reports [`crate::replen_agent::ToolError::Cancelled`],
//!    [`crate::replen_agent::Tools::abort`] is called for the call in flight. The loop does
//!    not take the tool's word for having cleaned up.
//!
//! # Why the budget reservation is per attempt and not per run
//!
//! `SPEC.md` section 6: "A credit is one ordinary agent turn". A run of eight
//! turns is eight turns of budget, and a retry is another turn: the provider
//! bills for it, so the pool must have promised it. Reserving once per run would
//! make the second turn of a run unbudgeted, which is the defect the item's
//! second property names.
//!
//! The reservation is the worst case, so it is the caller's figure: an input
//! estimate plus the output limit plus the reasoning budget, in weighted tokens.
//! [`Agent::with_reserve`] sets it, and the default is one credit at `SPEC.md`
//! section 6's denomination - `250_000` weighted tokens - because that is what
//! "one ordinary agent turn" means.
//!
//! # What happens to a failed reservation
//!
//! [`crate::replen_budget::BudgetError::Insufficient`] is not an error: the pool said "not
//! at this size", nothing was spent, and a human raising the pool is the
//! documented answer. It becomes [`StopReason::Budget`], with the requested and
//! available amounts, and the run returns normally. Every other refusal - an
//! unknown reservation, a zero reservation, a weight set that contradicts the
//! specification - is a bug, and becomes [`TurnError::Budget`].
//!
//! # The request is compiled, and compaction is a refusal before a spend
//!
//! A request is not the conversation. It is eight budgeted sections: the
//! instructions, the tool surface, the skills catalog, the plan, retrieval, the
//! transcript, this turn's tool results and the file slices the agent asked for.
//! `replen-context` decides what fits, in what order, and where the cache boundary
//! sits. So the loop does not send the conversation it was handed: it compiles
//! one from [`Context`] plus that conversation and sends
//! [`crate::replen_context::Compiled::request`]. Until `P1.19` it sent the conversation,
//! which meant the budget compiled nothing, no request carried a cache
//! breakpoint, and the ledger measured a request nobody had engineered.
//!
//! When the conversation outgrows the budget - a required section that does not
//! fit, or a transcript that was cut - the loop compacts **once**:
//! [`crate::replen_context::Compactor::plan`], a summarization call when the plan needs
//! one, then [`crate::replen_context::Compactor::finish`]. A second refusal is
//! [`TurnError::Compaction`] and the turn does not happen. A run that retried
//! until it fit would be a loop with no bound, and the point of a budget is that
//! the refusal arrives before the model is paid.
//!
//! The compaction is recorded on the [`Run`], not appended here: `replen-store` owns
//! the log and is not a dependency of this crate, so the loop produces the facts
//! and the caller writes them. [`CompactionRecord::boundary()`] is field for
//! field what the `context.compacted` event carries, and `replen-cli`'s
//! `run::record` copies it into that payload - which is the same copy it makes
//! of a [`TurnRecord`] into a model-call pair. What the loop guarantees is the
//! part that matters - a turn refused for want of room made no model call and
//! spent nothing - and `tests/compaction.rs` asserts both halves.
//!
//! # What is recorded about the budget, and why nothing is silent
//!
//! Three facts, all on the [`Run`], because a cut nobody can read is a cut
//! nobody can fix:
//!
//! - [`Run::compiles`] keeps the [`crate::replen_context::CompileReport`] of every request
//!   the loop sent, one per model call. `whole` decides whether a cut is worth
//!   compacting over - only the transcript and the tool results are - and that is
//!   a different question from whether the cut happened. A truncated plan or
//!   retrieval section is sent, so it is a fact the operator can read.
//! - [`Run::compactions`] keeps a [`CompactionRecord`] per repair, with the
//!   boundary the log appends and what the summary cost.
//! - [`Run::summary_spends`] keeps a summary that was bought and became no
//!   compaction at all - a cancel mid-stream, or a `finish` that refused after
//!   the model answered. The ledger was charged, so the run's totals carry it.

use crate::replen_budget::{Attribution, BudgetError, HiddenKind, Ledger, Reservation};
use crate::replen_context::{
    CompactionError, Compiled, ContextBlock, ContextError, Input, Plan, SectionKind,
};
use crate::replen_provider::{
    Completion, CompletionRequest, Content, Conversation, Error as ProviderError, Event,
    EventStream, Part, Provider, ReasoningEffort, ToolCall, ToolResult, TurnEnd, Usage,
};

use crate::replen_agent::cancel::Cancel;
use crate::replen_agent::clock::{Clock, Millis};
use crate::replen_agent::context::Context;
use crate::replen_agent::error::TurnError;
use crate::replen_agent::limits::{Limit, Limits, StopReason};
use crate::replen_agent::retry::{Classification, RetryPolicy, Waiter, classify};
use crate::replen_agent::run::{CompactionRecord, Run, TurnRecord};
use crate::replen_agent::schema;
use crate::replen_agent::sink::{NoSink, Sink};
use crate::replen_agent::tools::{NoTools, ToolError, ToolRequest, Tools};

/// One credit at `SPEC.md` section 6's denomination: one ordinary agent turn.
pub const ONE_TURN: u64 = 250_000;

/// The user turn appended when a run keeps going after a plain answer.
///
/// The wording gives the model both stop paths (the capability and the
/// directive line) so the loop is explicit rather than a guessing game.
pub const KEEP_RUNNING_PROMPT: &str = "The harness keeps running until you explicitly signal stop. If work remains, continue with tool calls now. Only when the task is fully complete, call ai.operator.stop(reason=...) or end your reply with a line containing only STOP.";

/// Recognise an explicit stop command in a model answer.
///
/// The strategy is an explicit termination signal plus bounded iteration: a
/// line that is only `STOP`, `EXIT`, `QUIT` or `DONE` (optionally wrapped in
/// brackets, backticks or emphasis, or written as a slash command such as
/// `/stop`), or a JSON object carrying `"stop": true`. Ordinary prose that
/// merely mentions the word stop does not match, so the harness cannot be
/// stopped by accident mid-sentence.
#[must_use]
pub fn explicit_stop_command(text: &str) -> Option<&str> {
    for line in text.lines().rev() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let cleaned = trimmed
            .trim_matches(|ch: char| {
                matches!(
                    ch,
                    '`' | '*' | '_' | '~' | '[' | ']' | '(' | ')' | '<' | '>' | '"' | '\''
                )
            })
            .trim()
            .trim_end_matches(['.', '!', ';', ':'])
            .trim();
        let lower = cleaned.to_ascii_lowercase();
        let exact = matches!(
            lower.as_str(),
            "stop"
                | "exit"
                | "quit"
                | "done"
                | "end"
                | "terminate"
                | "/stop"
                | "/exit"
                | "/quit"
                | "/done"
                | "/end"
                | "stop.answer"
        );
        if exact {
            return Some(cleaned);
        }
        if let Some(rest) = lower.strip_prefix('/')
            && let Some((command, _)) = rest.split_once(char::is_whitespace)
            && matches!(
                command,
                "stop" | "exit" | "quit" | "done" | "end" | "terminate"
            )
        {
            return Some(cleaned);
        }
        let compact: String = lower.chars().filter(|ch| !ch.is_whitespace()).collect();
        if compact.starts_with('{')
            && compact.ends_with('}')
            && (compact.contains("\"stop\":true")
                || compact.contains("\"exit\":true")
                || compact.contains("\"done\":true"))
        {
            return Some(cleaned);
        }
    }
    None
}

/// The run's wall-clock deadline, as two instants on the injected clock.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Deadline {
    start: Millis,
    end: Millis,
}

impl Deadline {
    /// A deadline `span` after `now`.
    const fn new(now: Millis, span: Millis) -> Self {
        Self {
            start: now,
            end: now.saturating_add(span),
        }
    }

    /// Whether `now` is at or past the deadline.
    const fn reached(&self, now: Millis) -> bool {
        now.as_millis() >= self.end.as_millis()
    }

    /// How much of the span is left.
    const fn remaining(&self, now: Millis) -> Millis {
        self.end.saturating_sub(now)
    }

    /// How much of the span has been used.
    const fn used(&self, now: Millis) -> Millis {
        now.saturating_sub(self.start)
    }
}

/// The answer of one attempt: a turn, or a reason to stop.
enum Attempted {
    /// The turn streamed to its end.
    Completion(Box<Completion>),
    /// The run must stop, with this reason.
    Stopped(StopReason),
}

/// What one turn is about to send, or why it will not.
enum Prepared {
    /// The compiled request, ready for the provider, and its labelled outline.
    Request {
        request: CompletionRequest,
        outline: Vec<ContextBlock>,
        report: Box<crate::replen_context::CompileReport>,
    },
    /// The run must stop, with this reason, before anything is sent.
    Stopped(StopReason),
}

/// The answer of a summarization call.
enum Summarized {
    /// The summary, what the call reported, and what the ledger charged.
    Summary {
        /// The summary text, filtered.
        text: String,
        /// What the provider reported.
        usage: Usage,
        /// What the ledger settled at.
        charged: u64,
    },
    /// The run must stop. Nothing was written.
    Stopped {
        /// Why.
        stop: StopReason,
        /// What the call cost when it was made and settled before the stop.
        ///
        /// `Some` on a cancel that arrives mid-stream: the ledger has charged
        /// the reservation, so the run's totals must carry it even though no
        /// compaction happened. `None` when the reservation was never taken.
        spend: Option<(Usage, u64)>,
    },
}

/// How the frame pump ended.
enum Pumped {
    /// The stream ended, normally or truncated.
    Ended,
    /// The cancel token fired.
    Cancelled,
    /// The stream failed. The tokens that arrived are still billed.
    Failed(ProviderError),
}

/// Validator for a final answer with no tool calls.
type AnswerValidator<'a> = &'a dyn Fn(&str) -> Result<(), String>;

/// The bounded continuation counters for one turn.
#[derive(Debug, Default)]
struct NoToolsCounters {
    /// Length continuations already spent.
    length: u32,
    /// Answer retries already spent.
    answer: u32,
    /// Keep-running continuations already spent.
    keep_running: u32,
    /// Empty-answer continuations already spent.
    empty: u32,
}

/// One agent's turn loop.
///
/// Borrowed, not owned: the provider, the ledger, the clock, the tools and the
/// waiter all outlive the run, and the loop writes to none of them except the
/// ledger, which is the one thing it is allowed to change.
pub struct Agent<'a> {
    provider: &'a dyn Provider,
    budget: &'a Ledger,
    clock: &'a dyn Clock,
    tools: &'a dyn Tools,
    waiter: &'a dyn Waiter,
    sink: &'a dyn Sink,
    cancel: Cancel,
    retry: RetryPolicy,
    limits: Limits,
    context: Context,
    who: Attribution,
    reserve: u64,
    model: String,
    reasoning: Option<ReasoningEffort>,
    /// How many times a `stop.length` turn may be followed by a continuation
    /// turn inside this run. Zero keeps the historical immediate stop.
    length_continuations: u32,
    /// Optional validator for a final answer with no tool calls. An
    /// `Err(message)` is fed back as a user turn so the model can repair the
    /// answer, at most `answer_retries` times.
    answer_validator: Option<AnswerValidator<'a>>,
    answer_retries: u32,
    /// Maximum automatic continuation turns after a plain answer that did not
    /// signal stop. Zero disables the keep-running rule.
    keep_running_turns: u32,
    /// Maximum time to wait for one decoded model event, regardless of SSE
    /// keepalives or empty deltas. `None` waits like the historical loop.
    content_timeout: Option<std::time::Duration>,
}

impl<'a> Agent<'a> {
    /// A run of `model`, attributed to `who`, spending from `budget`.
    ///
    /// The defaults are the documented ones: no tools, no waiter, a token that
    /// is never set, [`RetryPolicy::default`], [`Limits::default`] and one
    /// credit of reservation. The context is [`Context::new`] - no instructions,
    /// no plan, the compiler's default budget - so a caller that says nothing
    /// gets a request whose only content is the conversation and the format
    /// line. [`Agent::with_context`] is where the rest comes from.
    #[must_use]
    pub fn new(
        provider: &'a dyn Provider,
        budget: &'a Ledger,
        clock: &'a dyn Clock,
        who: Attribution,
        model: impl Into<String>,
    ) -> Self {
        Self {
            provider,
            budget,
            clock,
            tools: &NoTools,
            waiter: &crate::replen_agent::retry::SystemWait,
            sink: &NoSink,
            cancel: Cancel::new(),
            retry: RetryPolicy::default(),
            limits: Limits::default(),
            context: Context::new(),
            who,
            reserve: ONE_TURN,
            model: model.into(),
            reasoning: None,
            length_continuations: 0,
            answer_validator: None,
            answer_retries: 0,
            keep_running_turns: 0,
            content_timeout: Some(std::time::Duration::from_secs(120)),
        }
    }

    /// Bound the wait for the next content event (text, reasoning, tool call,
    /// usage or completion) independently of transport keepalive bytes.
    #[must_use]
    pub const fn with_content_timeout(mut self, timeout: Option<std::time::Duration>) -> Self {
        self.content_timeout = timeout;
        self
    }

    /// Keep the run going until the model explicitly stops it or this many
    /// automatic continuation turns have been spent.
    ///
    /// A plain final answer without an explicit stop command starts another
    /// turn inside the same run. The stop signal is either
    /// [`Tools::stop_requested`] (the operator.stop capability) or a stop
    /// command line in the answer itself. Bounds, cancellation and the pause
    /// gate still apply to every turn, so this cannot outrun the run's limits.
    #[must_use]
    pub const fn with_keep_running(mut self, turns: u32) -> Self {
        self.keep_running_turns = turns;
        self
    }

    /// Continue a `stop.length` turn up to `turns` more times inside the run.
    ///
    /// The continuation is a user turn asking the model to resume more
    /// briefly; it counts toward the run's turn and token limits like any other
    /// turn.
    #[must_use]
    pub const fn with_length_continuations(mut self, turns: u32) -> Self {
        self.length_continuations = turns;
        self
    }

    /// Validate a final answer and feed an error back for up to `retries`
    /// repair turns.
    #[must_use]
    pub fn with_answer_validator(
        mut self,
        validator: &'a dyn Fn(&str) -> Result<(), String>,
        retries: u32,
    ) -> Self {
        self.answer_validator = Some(validator);
        self.answer_retries = retries;
        self
    }

    /// The same run, compiling from `context`.
    #[must_use]
    pub fn with_context(mut self, context: Context) -> Self {
        self.context = context;
        self
    }

    /// The same run, dispatching to `tools`.
    #[must_use]
    pub fn with_tools(mut self, tools: &'a dyn Tools) -> Self {
        self.tools = tools;
        self
    }

    /// The same run, waiting through `waiter`.
    #[must_use]
    pub fn with_waiter(mut self, waiter: &'a dyn Waiter) -> Self {
        self.waiter = waiter;
        self
    }

    /// The same run, watched through `sink`.
    ///
    /// The sink is told each text frame as the provider streams it and the run's
    /// record when the loop stops, on every path. Not calling this changes
    /// nothing: the default is [`NoSink`], and [`crate::replen_agent::sink`]'s tests run the
    /// same request both ways and compare the records.
    #[must_use]
    pub fn with_sink(mut self, sink: &'a dyn Sink) -> Self {
        self.sink = sink;
        self
    }

    /// The same run, watching `cancel`.
    #[must_use]
    pub fn with_cancel(mut self, cancel: Cancel) -> Self {
        self.cancel = cancel;
        self
    }

    /// The same run, retrying under `retry`.
    #[must_use]
    pub const fn with_retry(mut self, retry: RetryPolicy) -> Self {
        self.retry = retry;
        self
    }

    /// The same run, bounded by `limits`.
    #[must_use]
    pub const fn with_limits(mut self, limits: Limits) -> Self {
        self.limits = limits;
        self
    }

    /// The same run, asking every model call to think at `reasoning`.
    ///
    /// `Some` is the session's chosen level: it is applied in
    /// `request_from` after the compile, so the
    /// [`CompletionRequest::reasoning`] a provider is asked with carries it
    /// on every attempt and every turn of the run. `None` asks for nothing
    /// specific, which is what a caller with no session choice passes: the
    /// provider's own default applies and no effort reaches the wire.
    #[must_use]
    pub const fn with_reasoning(mut self, reasoning: Option<ReasoningEffort>) -> Self {
        self.reasoning = reasoning;
        self
    }

    /// The same run, reserving `reserve` weighted tokens per model call.
    #[must_use]
    pub const fn with_reserve(mut self, reserve: u64) -> Self {
        self.reserve = reserve;
        self
    }

    /// The cancel token, so a caller can hand a clone to whoever cancels.
    #[must_use]
    pub const fn cancel(&self) -> &Cancel {
        &self.cancel
    }

    /// Run the loop over `conversation`, appending every turn and every tool
    /// result to it.
    ///
    /// `conversation` is taken by `&mut` rather than by value so that a run that
    /// failed still leaves its transcript with the caller: the turns that
    /// happened are facts, and a failed run that discarded them would lose the
    /// reason it failed.
    ///
    /// The request is compiled, so the loop holds the state it compiles from
    /// separately from the conversation: it starts as the conversation it was
    /// handed and grows with every message the run appends, and a compaction
    /// rewrites it. The conversation keeps the raw record either way - the
    /// compacted view is what the model reads, not what happened.
    ///
    /// The sink ([`Agent::with_sink`]) is told each text frame as it arrives and
    /// the run's record once the loop stops, **including on the error path**:
    /// the record of a failed run is not in the `Err`, and a caller that reports
    /// the run's counts would otherwise have none. The record is closed with the
    /// instant the loop stopped on every path, so a failure's elapsed time is
    /// the time it took rather than zero.
    ///
    /// # Errors
    ///
    /// [`TurnError`] when the run could not be carried out: a provider refusal a
    /// retry cannot fix, retries exhausted, a ledger bug, a conversation that
    /// refused a result, a configuration this loop cannot execute, or a
    /// conversation that cannot be compacted to fit its budget.
    pub fn run(&self, conversation: &mut Conversation) -> Result<Run, TurnError> {
        let mut run = Run::new(self.clock.now());
        let outcome = self.walk(conversation, &mut run);
        if outcome.is_err() {
            // `finish` is the stop path's; a failure never reached one, so the
            // record is closed here or its elapsed time would be zero.
            run.close(self.clock.now());
        }
        self.sink.finished(&run, outcome.as_ref().err());
        outcome.map(|()| run)
    }

    fn add_user_turn(
        &self,
        conversation: &mut Conversation,
        state: &mut Input,
        text: impl Into<String>,
    ) {
        conversation.user(text);
        mirror(conversation, state);
        self.context.refresh(state);
    }

    fn no_tools_stop(
        &self,
        completion: &Completion,
        conversation: &mut Conversation,
        state: &mut Input,
        counters: &mut NoToolsCounters,
    ) -> Option<StopReason> {
        if completion.end == TurnEnd::Length && counters.length < self.length_continuations {
            counters.length += 1;
            let prompt = "Your previous response was cut off by the output limit. Continue from where you left off, and be more concise.";
            self.sink.continuation(prompt);
            self.add_user_turn(conversation, state, prompt);
            return None;
        }
        if completion.end == TurnEnd::Answer
            && counters.answer < self.answer_retries
            && let Some(validator) = self.answer_validator
            && let Err(error) = validator(&completion.text)
        {
            counters.answer += 1;
            let prompt = format!(
                "Your closing was refused: {error}. Reply with the corrected closing JSON object only."
            );
            self.sink.continuation(&prompt);
            self.add_user_turn(conversation, state, prompt);
            return None;
        }
        // A reply with neither answer text nor a tool call is not an answer:
        // reasoning alone or a truncated stream must prompt the model back,
        // bounded so a model that never answers still stops.
        if completion.end == TurnEnd::Answer
            && completion.text.trim().is_empty()
            && !self.tools.stop_requested()
            && counters.empty < 2
        {
            counters.empty += 1;
            let prompt = "Your previous reply had no answer text and no tool call. Continue the task: call a tool or give the final answer.";
            self.sink.continuation(prompt);
            self.add_user_turn(conversation, state, prompt);
            return None;
        }
        if completion.end == TurnEnd::Answer
            && counters.keep_running < self.keep_running_turns
            && !self.tools.stop_requested()
            && explicit_stop_command(&completion.text).is_none()
        {
            counters.keep_running += 1;
            self.sink.continuation(KEEP_RUNNING_PROMPT);
            self.add_user_turn(conversation, state, KEEP_RUNNING_PROMPT);
            return None;
        }
        // `wants_tools` is `end == ToolCalls`, so the last arm cannot be
        // reached; it is mapped rather than matched with a panic because
        // a run must not die on a reason nobody can produce.
        Some(match completion.end {
            TurnEnd::Length => StopReason::Length,
            TurnEnd::Filtered => StopReason::Filtered,
            TurnEnd::Answer | TurnEnd::ToolCalls => StopReason::Answer,
        })
    }

    /// The loop itself: every exit either fills `run` with a stop or answers an
    /// error. The [`Run`] is owned by [`Agent::run`] so the sink can be handed
    /// the record on both paths.
    fn walk(&self, conversation: &mut Conversation, run: &mut Run) -> Result<(), TurnError> {
        if self.reserve == 0 {
            return Err(TurnError::invalid(
                "a model call must reserve at least one weighted token",
            ));
        }
        let deadline = Deadline::new(run.started(), self.limits.wall_clock);
        let mut state = self
            .context
            .input(self.tools.definitions(), conversation.messages());

        // Bounded, not `loop`: the run cannot outlive its turn limit by
        // construction, and the limit it stopped at is the reason it reports.
        let mut counters = NoToolsCounters::default();
        for call in 1..=self.limits.turns {
            self.tools.wait_while_paused();
            if let Some(stop) = self.check_before_turn(run, deadline) {
                run.finish(stop, self.clock.now());
                return Ok(());
            }
            let (request, outline, report) = match self.prepare(&mut state, run, call)? {
                Prepared::Request {
                    request,
                    outline,
                    report,
                } => (request, outline, report),
                Prepared::Stopped(stop) => {
                    run.finish(stop, self.clock.now());
                    return Ok(());
                }
            };
            let completion = match self.ask(&request, &outline, &report, run, call, deadline)? {
                Attempted::Completion(completion) => completion,
                Attempted::Stopped(stop) => {
                    run.finish(stop, self.clock.now());
                    return Ok(());
                }
            };
            conversation.assistant(&completion);
            mirror(conversation, &mut state);
            if !completion.wants_tools() {
                let Some(stop) =
                    self.no_tools_stop(&completion, conversation, &mut state, &mut counters)
                else {
                    continue;
                };
                run.finish(stop, self.clock.now());
                return Ok(());
            }
            for tool_call in &completion.tool_calls {
                self.tools.wait_while_paused();
                if let Some(stop) = self.check_before_call(run, deadline) {
                    run.finish(stop, self.clock.now());
                    return Ok(());
                }
                self.dispatch(tool_call, conversation, run, deadline)?;
                mirror(conversation, &mut state);
                self.context.refresh(&mut state);
            }
            // An operator's answer to an ask this round made is instruction, not
            // tool output: it is appended as a user turn before the next model
            // call. The loop holds the conversation here, so this is the boundary
            // that can append it; the answer was queued by the tool host when
            // the client answered.
            for text in self.tools.operator_turns() {
                self.add_user_turn(conversation, &mut state, text);
            }
            for text in self.tools.next_round_turns() {
                self.add_user_turn(conversation, &mut state, text);
            }
            if self.tools.stop_requested() {
                run.finish(StopReason::Answer, self.clock.now());
                return Ok(());
            }
            self.context.refresh(&mut state);
        }

        run.finish(
            StopReason::Limit {
                which: Limit::Turns,
                reached: u64::from(self.limits.turns),
                allowed: u64::from(self.limits.turns),
            },
            self.clock.now(),
        );
        Ok(())
    }

    /// The bounds that are checked before a model call.
    fn check_before_turn(&self, run: &Run, deadline: Deadline) -> Option<StopReason> {
        if self.cancel.is_cancelled() {
            return Some(StopReason::Cancelled);
        }
        let now = self.clock.now();
        if deadline.reached(now) {
            return Some(StopReason::Limit {
                which: Limit::WallClock,
                reached: deadline.used(now).as_millis(),
                allowed: self.limits.wall_clock.as_millis(),
            });
        }
        if run.weighted() >= self.limits.tokens {
            return Some(StopReason::Limit {
                which: Limit::Tokens,
                reached: run.weighted(),
                allowed: self.limits.tokens,
            });
        }
        None
    }

    /// The bounds that are checked before a tool call.
    fn check_before_call(&self, run: &Run, deadline: Deadline) -> Option<StopReason> {
        if self.cancel.is_cancelled() {
            return Some(StopReason::Cancelled);
        }
        let now = self.clock.now();
        if deadline.reached(now) {
            return Some(StopReason::Limit {
                which: Limit::WallClock,
                reached: deadline.used(now).as_millis(),
                allowed: self.limits.wall_clock.as_millis(),
            });
        }
        if run.tool_calls() >= self.limits.tool_calls {
            return Some(StopReason::Limit {
                which: Limit::ToolCalls,
                reached: u64::from(run.tool_calls()),
                allowed: u64::from(self.limits.tool_calls),
            });
        }
        None
    }

    /// One model call, retried under the policy.
    ///
    /// Every attempt reserves, so a retry is a spend; every attempt settles at
    /// what arrived, so a turn that failed halfway is charged for the tokens it
    /// produced. The request is built once by [`Agent::prepare`] and sent
    /// unchanged by every attempt: a retry is the same question asked again, and
    /// recompiling it could only make it a different one.
    fn ask(
        &self,
        request: &CompletionRequest,
        outline: &[ContextBlock],
        report: &crate::replen_context::CompileReport,
        run: &mut Run,
        call: u32,
        deadline: Deadline,
    ) -> Result<Attempted, TurnError> {
        let mut last: Option<ProviderError> = None;
        for attempt in 1..=self.retry.attempts() {
            if self.cancel.is_cancelled() {
                return Ok(Attempted::Stopped(StopReason::Cancelled));
            }
            let now = self.clock.now();
            if deadline.reached(now) {
                return Ok(Attempted::Stopped(StopReason::Limit {
                    which: Limit::WallClock,
                    reached: deadline.used(now).as_millis(),
                    allowed: self.limits.wall_clock.as_millis(),
                }));
            }

            let reservation = match self.budget.reserve(self.who.clone(), self.reserve) {
                Ok(reservation) => reservation,
                // The pool said "not at this size". Nothing was spent on the
                // attempt that did not happen.
                Err(BudgetError::Insufficient {
                    requested,
                    available,
                }) => {
                    return Ok(Attempted::Stopped(StopReason::Budget {
                        requested,
                        available,
                    }));
                }
                Err(error) => return Err(TurnError::Budget { error }),
            };

            // The reservation succeeded, so this attempt will be made. The
            // sink is told before the provider is asked: the frames that
            // follow are this attempt's, and a retry is a new announcement.
            self.sink.attempt(call, attempt);
            self.sink.compiled(call, attempt, report);
            self.sink.request(call, attempt, request, outline);
            let mut stream = match self.provider.stream(request) {
                Ok(stream) => stream,
                Err(error) => {
                    // The request never reached the provider, so nothing was
                    // spent and the pool gets the reservation back whole.
                    self.budget
                        .release(reservation)
                        .map_err(|error| TurnError::Budget { error })?;
                    run.record(TurnRecord {
                        call,
                        attempt,
                        end: None,
                        usage: Usage::ZERO,
                        settlement: None,
                    });
                    match classify(&error) {
                        Classification::Fatal => return Err(TurnError::Provider { error }),
                        Classification::Retryable => {
                            last = Some(error);
                            if let Some(stop) = self.pause(attempt, last.as_ref(), deadline) {
                                return Ok(Attempted::Stopped(stop));
                            }
                            continue;
                        }
                    }
                }
            };

            let (pumped, text) = self.pump(&mut stream, self.sink);
            // Recorded before the drop, and before the match below: the tokens
            // that arrived are billed whether the stream ended or failed.
            run.note_text(&text);
            let completion = stream.completion();
            // Dropping the stream closes the transport's body. On the cancel
            // path that is the point: nothing waits for the rest of the answer.
            drop(stream);

            self.settle_attempt(reservation, &pumped, &completion, call, attempt, run)?;

            match pumped {
                Pumped::Ended => return Ok(Attempted::Completion(Box::new(completion))),
                Pumped::Cancelled => return Ok(Attempted::Stopped(StopReason::Cancelled)),
                Pumped::Failed(error) => match classify(&error) {
                    Classification::Fatal => return Err(TurnError::Provider { error }),
                    Classification::Retryable => {
                        last = Some(error);
                        if let Some(stop) = self.pause(attempt, last.as_ref(), deadline) {
                            return Ok(Attempted::Stopped(stop));
                        }
                    }
                },
            }
        }

        let last = last.ok_or_else(|| {
            TurnError::invalid("the retry policy allowed no attempt, which it cannot do")
        })?;
        Err(TurnError::RetriesExhausted {
            attempts: self.retry.attempts(),
            last,
        })
    }

    /// Settle one attempt, record it and tell the sink.
    fn settle_attempt(
        &self,
        reservation: Reservation,
        pumped: &Pumped,
        completion: &Completion,
        call: u32,
        attempt: u32,
        run: &mut Run,
    ) -> Result<(), TurnError> {
        let settlement = self
            .budget
            .settle(reservation, budget_usage(completion.usage))
            .map_err(|error| TurnError::Budget { error })?;
        let end = match pumped {
            Pumped::Ended => Some(completion.end),
            Pumped::Cancelled | Pumped::Failed(_) => None,
        };
        let stop_label = match pumped {
            Pumped::Ended => match completion.end {
                crate::replen_provider::TurnEnd::Answer => "answer",
                crate::replen_provider::TurnEnd::ToolCalls => "tool_calls",
                crate::replen_provider::TurnEnd::Length => "length",
                crate::replen_provider::TurnEnd::Filtered => "filtered",
            },
            Pumped::Cancelled => "cancelled",
            Pumped::Failed(_) => "failed",
        };
        let weighted = settlement.actual;
        run.record(TurnRecord {
            call,
            attempt,
            end,
            usage: completion.usage,
            settlement: Some(settlement),
        });
        self.sink
            .settled(call, attempt, completion.usage, stop_label, weighted);
        Ok(())
    }

    /// Compile this turn's request, compacting once if the conversation has
    /// outgrown its budget.
    ///
    /// Three outcomes. The state compiles whole, and the request is the
    /// compiled one. The state does not fit - or a section of it was cut - and
    /// the repairs run once, after which the request is compiled from the
    /// compacted state. Or the repairs cannot make room, and the turn is
    /// refused **here**, before a reservation and before a model call: that is
    /// the property `P1.19` exists for, and it is why this is not inside
    /// [`Agent::ask`].
    ///
    /// Every compiled request is recorded on the [`Run`] before it is sent,
    /// whole or not. [`whole`] is the *repair* rule - only the transcript and
    /// the tool results are worth compacting over - and it is deliberately not
    /// the *reporting* rule: a plan section the budget truncated is sent, so it
    /// is a fact, and [`Run::compiles`] is where an operator reads it.
    fn prepare(&self, state: &mut Input, run: &mut Run, call: u32) -> Result<Prepared, TurnError> {
        let compiler = self
            .context
            .compiler()
            .map_err(|error| TurnError::Context { error })?;
        match compiler.compile(state) {
            Ok(candidate) if whole(&candidate) => {
                let report = candidate.report().clone();
                run.note_compile(call, report.clone());
                let outline = candidate.outline().to_vec();
                Ok(Prepared::Request {
                    request: self.request_from(candidate),
                    outline,
                    report: Box::new(report),
                })
            }
            Ok(_) => self.compact(state, run, call),
            Err(ContextError::DoesNotFit { .. }) => {
                // The section that does not fit is the reason to compact, not a
                // reason to fail: `plan` is what decides whether forgetting
                // anything can repair it.
                self.compact(state, run, call)
            }
            Err(error) => Err(TurnError::Context { error }),
        }
    }

    /// Run the repairs once, record them, and compile what is left.
    ///
    /// The order is `replen-context`'s: elision, then trimming, then a summary.
    /// [`Plan`] makes the first two without a model, so the only refusal that
    /// can arrive after a spend is a summary that does not fit; every other one
    /// arrives before the provider is asked anything.
    ///
    /// A summary that was bought and did not become a compaction - the cancel
    /// arm of [`Agent::summarize`] - is recorded as a [`crate::replen_agent::SummarySpend`]
    /// before the run stops, because the ledger settled it: a run that reported
    /// a `weighted` total smaller than the pool's spend would be a digest an
    /// operator could not reconcile.
    ///
    /// The spend is booked **the moment the summary returns**, not where the
    /// compaction is recorded, so no later refusal can drop it. Three refusals
    /// can follow a successful summary call - `finish` refusing the summary,
    /// the second compile refusing the repaired state, and the no-op case where
    /// no boundary is written at all - and each of them used to be a path on
    /// which the pool was charged and the run said nothing.
    fn compact(&self, state: &mut Input, run: &mut Run, call: u32) -> Result<Prepared, TurnError> {
        let compactor = self
            .context
            .compactor()
            .map_err(|error| TurnError::Context { error })?;
        let plan = compactor
            .plan(state)
            .map_err(|error| TurnError::Compaction { error })?;
        let (summary, spend) = if plan.needs_summary() {
            match self.summarize(&plan)? {
                Summarized::Summary {
                    text,
                    usage,
                    charged,
                } => {
                    run.note_summary_spend(usage, charged);
                    (text, Some((usage, charged)))
                }
                Summarized::Stopped { stop, spend } => {
                    if let Some((usage, charged)) = spend {
                        run.note_summary_spend(usage, charged);
                    }
                    return Ok(Prepared::Stopped(stop));
                }
            }
        } else {
            (String::new(), None)
        };
        let compaction = compactor
            .finish(&plan, &summary)
            .map_err(|error| TurnError::Compaction { error })?;
        if !compaction.is_noop() {
            // A compaction that changed nothing is not a fact about the
            // conversation, so it is not recorded. This one changed something:
            // `plan` only runs when the state did not fit.
            run.record_compaction(CompactionRecord::new(
                compaction.boundary().clone(),
                spend,
                call,
            ));
        }
        *state = compaction.into_input();

        // The second refusal. The repairs ran and the request still does not
        // fit, so the turn does not happen: a run that retried until it fit
        // would be a loop with no bound. The summary's spend is already booked,
        // so this refusal cannot lose it.
        let compiler = self
            .context
            .compiler()
            .map_err(|error| TurnError::Context { error })?;
        let candidate = compiler.compile(state).map_err(cannot_make_room)?;
        let report = candidate.report().clone();
        run.note_compile(call, report.clone());
        let outline = candidate.outline().to_vec();
        Ok(Prepared::Request {
            request: self.request_from(candidate),
            outline,
            report: Box::new(report),
        })
    }

    /// Ask for the summary the plan needs, and filter what comes back.
    ///
    /// This is the one request the loop builds itself rather than taking from
    /// the compiler, and therefore the one place the loop can run `SPEC.md`
    /// 7.2's egress filter without making the compiler's arithmetic a lie: the
    /// compiled request's bytes are what [`crate::replen_context::CompileReport::used`]
    /// counted, and a filter applied after the compile would leave the budget
    /// reporting a request that was not sent. So both halves of the summary are
    /// filtered - the span going out, which is conversation text, and the
    /// summary coming back, which is model output that will be re-sent every
    /// turn afterwards.
    ///
    /// The call is not retried. A repair that fails is a refusal the caller can
    /// act on, and a retry loop inside a repair is a second bounded loop this
    /// crate would have to argue about.
    fn summarize(&self, plan: &Plan) -> Result<Summarized, TurnError> {
        let request = filter(&self.context, plan.summary_request(self.model.clone()));
        let reservation = match self.budget.reserve(self.who.clone(), self.reserve) {
            Ok(reservation) => reservation,
            Err(BudgetError::Insufficient {
                requested,
                available,
            }) => {
                return Ok(Summarized::Stopped {
                    stop: StopReason::Budget {
                        requested,
                        available,
                    },
                    // Nothing was reserved, so nothing was spent.
                    spend: None,
                });
            }
            Err(error) => return Err(TurnError::Budget { error }),
        };
        let mut stream = match self.provider.stream(&request) {
            Ok(stream) => stream,
            Err(error) => {
                self.budget
                    .release(reservation)
                    .map_err(|error| TurnError::Budget { error })?;
                return Err(TurnError::Provider { error });
            }
        };
        let (pumped, text) = self.pump(&mut stream, &NoSink);
        let completion = stream.completion();
        drop(stream);
        let settlement = self
            .budget
            .settle_hidden(
                reservation,
                budget_usage(completion.usage),
                HiddenKind::Compaction,
            )
            .map_err(|error| TurnError::Budget { error })?;
        match pumped {
            Pumped::Ended => Ok(Summarized::Summary {
                text: self.context.redactor().redact(&text),
                usage: completion.usage,
                charged: settlement.actual,
            }),
            Pumped::Cancelled => Ok(Summarized::Stopped {
                stop: StopReason::Cancelled,
                // The reservation was settled above, so the pool has been
                // charged for a call that produced no boundary. Returning the
                // spend rather than the stop alone is what keeps the run's
                // totals reconcilable with the ledger.
                spend: Some((completion.usage, settlement.actual)),
            }),
            Pumped::Failed(error) => Err(TurnError::Provider { error }),
        }
    }

    /// The request a compiled turn is sent as.
    ///
    /// The messages and the cache plan come from the compile; the tool list is
    /// the provider's contract and only the caller holds both halves of it, so
    /// it is added here rather than in the compiler.
    fn request_from(&self, compiled: Compiled) -> CompletionRequest {
        let mut request = compiled.into_request(self.model.clone());
        request.tools = self.tools.definitions().to_vec();
        // The session choice is applied here, after the compile, because the
        // compiler knows messages and cache plans and the caller knows how
        // hard to think: neither half should overwrite the other. A retry
        // resends this one request, so the level cannot drift between
        // attempts either.
        request.reasoning = self.reasoning;
        request
    }

    /// Pull frames until the stream ends, fails, or the cancel fires.
    ///
    /// The text is returned rather than written into a [`Run`], because the
    /// summary call reads the same stream and its words are a summary, not the
    /// turn's answer: one pump, two destinations - and `sink` is which one. A
    /// turn passes [`Agent::sink`], so every text frame reaches the caller as it
    /// is pulled; the summary passes [`NoSink`], so a repair's prose never
    /// becomes the answer a client shows.
    ///
    /// The cancel check is before the pull, and that ordering is the one-frame
    /// bound: a cancel that arrives while a frame is being handled is seen
    /// before the next read, so at most one more frame is consumed after the
    /// token fires. A check after the pull would consume one frame per
    /// iteration *after* the cancel and would still be "within one frame", but
    /// it would read the transport once more for nothing, and on a blocking
    /// transport that read is the wait the item forbids.
    ///
    /// # The one thing this cannot do
    ///
    /// A read that never returns cannot be interrupted from here. The loop owns
    /// no thread and no timeout: the transport's `Read` is blocking by
    /// `replen-provider`'s design, and a peer that goes silent without closing the
    /// socket leaves the frame after the cancel unread rather than unreadable.
    /// The bound is therefore "one frame, once a frame is available", and the
    /// deadline on a silent socket belongs to the transport, which is where a
    /// socket timeout is set. What the loop guarantees is the part it can: it
    /// never *asks* for another frame after the token fires, and it drops the
    /// stream so the body closes.
    fn pump(&self, stream: &mut EventStream, sink: &dyn Sink) -> (Pumped, String) {
        let mut text = String::new();
        loop {
            if self.cancel.is_cancelled() {
                return (Pumped::Cancelled, text);
            }
            let next = match self.content_timeout {
                Some(timeout) => stream.next_with_timeout(timeout),
                None => stream.next(),
            };
            match next {
                None => return (Pumped::Ended, text),
                Some(Ok(Event::Text { fragment })) => {
                    // The caller sees the frame here, before the loop does
                    // anything else with it: this is the hook that makes a
                    // delta possible while the provider is still talking.
                    sink.text(&fragment);
                    text.push_str(&fragment);
                }
                Some(Ok(Event::Reasoning { fragment })) => {
                    sink.reasoning(&fragment);
                }
                Some(Ok(Event::ReasoningBlock(block))) => {
                    sink.reasoning_block(&block);
                }
                Some(Ok(Event::Usage(usage))) => {
                    sink.usage(usage);
                }
                Some(Ok(_)) => {}
                Some(Err(error)) => return (Pumped::Failed(error), text),
            }
        }
    }

    /// Wait before the next attempt, and say whether to stop instead.
    ///
    /// `None` means the wait finished and the next attempt may go. `Some(stop)`
    /// means a cancel cut the wait short, or the wait would have run past the
    /// run's own wall-clock deadline - waiting for longer than the run may live
    /// is the run exceeding its own bound.
    ///
    /// The last attempt never waits: there is no next attempt to wait for, and a
    /// backoff that runs after the final failure is a run that stops for a
    /// reason nobody asked for.
    fn pause(
        &self,
        attempt: u32,
        error: Option<&ProviderError>,
        deadline: Deadline,
    ) -> Option<StopReason> {
        if attempt >= self.retry.attempts() {
            return None;
        }
        let now = self.clock.now();
        if deadline.reached(now) {
            return Some(StopReason::Limit {
                which: Limit::WallClock,
                reached: deadline.used(now).as_millis(),
                allowed: self.limits.wall_clock.as_millis(),
            });
        }
        let delay = self
            .retry
            .delay(attempt, error)
            .min(deadline.remaining(now));
        if self.waiter.wait(delay, &self.cancel) {
            return None;
        }
        Some(StopReason::Cancelled)
    }

    /// Check one call's arguments, then run it, and append the result.
    ///
    /// A tool error never fails the run: it becomes the tool's result, with its
    /// code in it, so the model can repair the call on its next turn. That is
    /// the review checklist's "a tool error reaches the model as a typed result,
    /// not a panic".
    fn dispatch(
        &self,
        call: &ToolCall,
        conversation: &mut Conversation,
        run: &mut Run,
        deadline: Deadline,
    ) -> Result<(), TurnError> {
        run.note_tool_call();
        let text = if let Err(error) = self.check_arguments(call) {
            let documentation = self.documentation(call);
            error.as_tool_result_with(documentation.as_deref())
        } else {
            let request = ToolRequest::new(call, &self.cancel, deadline.end);
            match self.tools.call(&request) {
                Ok(output) => output.content,
                Err(error) => {
                    // A cancelled call, or a call that finished after the
                    // token fired, may have left work running. The loop
                    // stops it whether or not the tool says it did.
                    if matches!(error, ToolError::Cancelled) || self.cancel.is_cancelled() {
                        self.tools.abort(&call.id);
                    }
                    error.as_tool_result()
                }
            }
        };
        conversation
            .tool_result(ToolResult::for_call(call.id.clone(), text))
            .map_err(|error| TurnError::Transcript { error })?;
        Ok(())
    }

    /// The refused tool's documentation, for a usage error.
    ///
    /// A schema refusal carries the definition the model was offered: the
    /// description and the parameter schema, so a model that guessed an
    /// argument name sees the accepted ones in the same result. An unknown tool
    /// carries the offered names instead, because there is no definition to
    /// repeat and a listing is what lets the model pick one that exists.
    fn documentation(&self, call: &ToolCall) -> Option<String> {
        let definitions = self.tools.definitions();
        if let Some(definition) = definitions
            .iter()
            .find(|definition| definition.name == call.name)
        {
            return Some(format!(
                "{}\n{}\nparameters: {}",
                definition.name, definition.description, definition.parameters
            ));
        }
        let offered: Vec<&str> = definitions
            .iter()
            .map(|definition| definition.name.as_str())
            .collect();
        Some(format!("offered tools: [{}]", offered.join(", ")))
    }

    /// Refuse a call whose name is not offered or whose arguments do not match
    /// the schema the model was shown.
    fn check_arguments(&self, call: &ToolCall) -> Result<(), ToolError> {
        let definitions = self.tools.definitions();
        let Some(definition) = definitions
            .iter()
            .find(|definition| definition.name == call.name)
        else {
            return Err(ToolError::Unknown {
                name: call.name.clone(),
            });
        };
        let arguments =
            serde_json::from_str(&call.arguments).map_err(|error| ToolError::Schema {
                detail: format!("the arguments are not JSON: {error}"),
            })?;
        schema::check(&definition.parameters, &arguments).map_err(|error| ToolError::Schema {
            detail: error.to_string(),
        })
    }
}

/// The provider's usage, in the ledger's arithmetic.
///
/// A field-for-field copy, which is what `replen-budget` documents: the two crates
/// keep separate `Usage` types so that the arithmetic crate depends on nothing
/// else, and the adapter between them is a copy rather than a second set of
/// rules about what a cache read means.
const fn budget_usage(usage: Usage) -> crate::replen_budget::Usage {
    crate::replen_budget::Usage {
        input: usage.input,
        cache_read: usage.cache_read,
        cache_write: usage.cache_write,
        output: usage.output,
        reasoning: usage.reasoning,
        reported_cost_micros: usage.reported_cost_micros,
    }
}

/// Whether a compiled request lost nothing a repair could have kept.
///
/// The two sections a compaction repairs are the transcript and the tool
/// results: elision and trimming only touch conversation material. A cut of
/// `tools`, `skills`, `plan`, `retrieval` or `artifacts` is a budget the
/// operator set and a repair that forgot a turn would not change, so compacting
/// over one would be a loss for no gain.
///
/// This is the **repair** rule, not the reporting rule. A request with a
/// truncated plan section is still sent, so it is still a fact:
/// [`Agent::prepare`] records the [`crate::replen_context::CompileReport`] of every request
/// it sends on [`Run::compiles`], whole or not, and `whole` only decides whether
/// the loop first tries to compact.
fn whole(compiled: &Compiled) -> bool {
    !compiled.report().section(SectionKind::History).lost()
        && !compiled.report().section(SectionKind::ToolResults).lost()
}

/// A compile failure, as the refusal the caller acts on.
///
/// [`ContextError::DoesNotFit`] after the repairs is
/// [`CompactionError::CannotMakeRoom`], because that is what it means: every
/// repair ran and the section still does not fit. Anything else is a budget that
/// could never have produced a request, which is a configuration mistake and
/// keeps its own code.
const fn cannot_make_room(error: ContextError) -> TurnError {
    match error {
        ContextError::DoesNotFit {
            kind,
            need,
            allowance,
            ..
        } => TurnError::Compaction {
            error: CompactionError::CannotMakeRoom {
                kind,
                need,
                allowance,
            },
        },
        other => TurnError::Context { error: other },
    }
}

/// Run `SPEC.md` 7.2's filter over every text in `request`.
///
/// Images are left alone: a `data:` URI is not a string a model wrote, and
/// rewriting one would corrupt the payload rather than protect it.
fn filter(context: &Context, mut request: CompletionRequest) -> CompletionRequest {
    let redactor = context.redactor();
    for message in &mut request.messages {
        message.content = match &message.content {
            Content::Text(text) => Content::Text(redactor.redact(text)),
            Content::Parts(parts) => Content::Parts(
                parts
                    .iter()
                    .map(|part| match part {
                        Part::Text(text) => Part::Text(redactor.redact(text)),
                        Part::Image { url } => Part::Image { url: url.clone() },
                    })
                    .collect(),
            ),
        };
    }
    request
}

/// Copy the message the conversation just gained into the state the loop
/// compiles from.
///
/// One message, not the whole conversation: the state may have been compacted,
/// so its length no longer matches the conversation's, and re-seeding it from
/// the conversation would undo every compaction the run made. The message is
/// taken from the conversation rather than rebuilt, because the conversation is
/// what resolved a tool result to its call id.
fn mirror(conversation: &Conversation, state: &mut Input) {
    if let Some(message) = conversation.messages().last() {
        state.push_history(message.clone());
    }
}
