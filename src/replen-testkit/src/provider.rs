//! The fake provider: a scripted transcript, and a name for every quirk.
//!
//! `replen-provider` (P1.1) has not written the real provider trait yet, so this
//! module defines the one the fake scripts against. That is deliberate: a fake
//! written against a stub would be a fake of nothing, and P1.10 needs a fake
//! that can already say what the adapters must survive. When the real trait
//! lands, [`Provider`] is the shape it has to match, and the change is visible
//! in one file.
//!
//! # Two layers, on purpose
//!
//! - [`Frame`] is the *wire*: the frames a streaming adapter receives. It is
//!   allowed to be wrong, ambiguous, incomplete or duplicated, because real
//!   providers are.
//! - [`Completion`] is what a *correct adapter* must produce from those frames.
//!   The fixture declares it, because the wire alone does not say it: a stream
//!   that reports `stop` after two tool calls does not tell you the turn is not
//!   over, and a wire that reports a reasoning count does not tell you whether
//!   that count is a subset of the output count or a figure beside it. `P1.1`
//!   declared a reasoning count the wire never carried, which no adapter could
//!   have produced; `P1.10` settled both that fixture and the truncated one by
//!   making them say what a correct adapter actually does.
//!
//! A conformance fixture is therefore a [`Turn`]: the frames to feed the
//! adapter and the result to compare against. P1.10 is the item that builds the
//! adapters and compares; this module is where the fixtures come from.
//!
//! # The quirk list
//!
//! [`Quirk`] has one variant per entry of the list in `SPEC.md` section 7.1,
//! plus the two the item names and the spec does not (an error mid-stream, and
//! a request refused with 429). [`Quirk::script`] turns each into steps, and
//! [`Quirk::exhibited_by`] says whether a step really shows it -- which is what
//! `tests/quirks.rs` uses to prove that a fixture is not a fixture of nothing.

use core::fmt;
use std::collections::VecDeque;

use crate::replen_testkit::guard::GuardError;

/// What the caller asks a provider for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Request {
    /// The provider's name, as the routing layer recorded it.
    pub provider: String,
    /// The model's name.
    pub model: String,
    /// The wire body. A `serde_json::Value` rather than a typed struct: the
    /// adapter under test is the thing that decides the body, and a fake that
    /// pre-shaped it would be testing itself.
    pub body: serde_json::Value,
}

impl Request {
    /// A non-streaming request for `model`.
    #[must_use]
    pub fn new(model: &str) -> Self {
        Self {
            provider: String::from("mock"),
            model: model.to_owned(),
            body: serde_json::json!({ "stream": false }),
        }
    }

    /// A streaming request for `model`.
    #[must_use]
    pub fn streaming(model: &str) -> Self {
        Self {
            provider: String::from("mock"),
            model: model.to_owned(),
            body: serde_json::json!({ "stream": true }),
        }
    }

    /// A short form for a guard message.
    #[must_use]
    pub fn label(&self) -> String {
        format!("{}:{}", self.provider, self.model)
    }
}

/// A frame on the wire, exactly as a provider sent it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Frame {
    /// Text.
    Delta {
        /// The fragment.
        text: String,
    },
    /// A delta that carried nothing. Providers send these at chunk boundaries.
    EmptyDelta,
    /// An SSE comment. Not data, and not a reason to end the stream.
    KeepAlive,
    /// A tool call begins. `id` is `None` when the provider has no call ids.
    ToolCallStart {
        /// The provider's call id, if it has one.
        id: Option<String>,
        /// The tool's name.
        name: String,
    },
    /// A fragment of the call's JSON arguments.
    ToolCallArguments {
        /// The call this fragment belongs to, when the wire says.
        id: Option<String>,
        /// The fragment. Concatenation across fragments yields the arguments.
        fragment: String,
    },
    /// A tool call ends.
    ToolCallEnd {
        /// The call this ends, when the wire says.
        id: Option<String>,
    },
    /// Token counts, as reported.
    Usage {
        /// Input tokens.
        input_tokens: u64,
        /// Output tokens.
        output_tokens: u64,
        /// Cache reads, when the provider reports them.
        cache_read_tokens: Option<u64>,
    },
    /// Reasoning tokens, in a frame of their own.
    ///
    /// A count, not a classification: whether the figure sits *inside* the
    /// output count or *beside* it is arithmetic the adapter does, not a fact
    /// the frame carries. Ten of forty is a subset, so the output total stays
    /// forty; forty of thirty cannot be, so the total is the sum. That rule is
    /// [`crate::replen_testkit::Completion::tokens`]'s, and it is why
    /// [`Quirk::ReasoningInsideOutput`] and [`Quirk::ReasoningSeparate`] differ
    /// in their numbers rather than in their frames.
    Reasoning {
        /// How many.
        tokens: u64,
    },
    /// The stream ends.
    Finish {
        /// The reason the wire gave, which is not always the truth.
        reason: StopReason,
    },
    /// The stream reported a failure after it had started.
    Error {
        /// The HTTP status the provider would have sent.
        status: u16,
        /// Its message.
        message: String,
    },
}

/// Why a turn ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StopReason {
    /// The model finished speaking.
    Stop,
    /// The model wants tools run.
    ToolCalls,
    /// The output hit its limit.
    Length,
    /// The provider's own filter cut it off.
    ContentFilter,
}

impl StopReason {
    /// The name a provider uses on the wire.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Stop => "stop",
            Self::ToolCalls => "tool_calls",
            Self::Length => "length",
            Self::ContentFilter => "content_filter",
        }
    }
}

impl fmt::Display for StopReason {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.label())
    }
}

/// A tool call, as a correct adapter must understand it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ToolCall {
    /// The identifier to answer with. Equals the name when the provider has no
    /// call ids.
    pub id: String,
    /// The tool's name.
    pub name: String,
    /// The arguments, as JSON text. `{}` for a tool that takes none.
    pub arguments: String,
}

/// Token counts, as a correct adapter must count them.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Tokens {
    /// Input tokens billed.
    pub input: u64,
    /// Output tokens billed, reasoning included when the provider counted it
    /// there and not counted twice when it did not.
    pub output: u64,
    /// Reasoning tokens, as a number the harness can report. Zero when the
    /// provider said nothing.
    pub reasoning: u64,
    /// Cache reads. Counted once, whether the wire said it once or twice.
    pub cache_read: u64,
}

/// What a correct adapter must produce from a [`Turn`]'s frames.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Completion {
    /// The text, all deltas concatenated.
    pub text: String,
    /// The tool calls, in the order they were requested.
    pub tool_calls: Vec<ToolCall>,
    /// The counts.
    pub tokens: Tokens,
    /// Why the turn ended, after normalisation.
    pub stop: StopReason,
    /// Whether the stream was cut off mid-value. An adapter must not dispatch a
    /// call from a truncated stream.
    pub truncated: bool,
}

impl Completion {
    /// A completion with nothing in it.
    #[must_use]
    pub fn empty() -> Self {
        Self {
            text: String::new(),
            tool_calls: Vec::new(),
            tokens: Tokens::default(),
            stop: StopReason::Stop,
            truncated: false,
        }
    }
}

/// One scripted turn: the frames, and what they mean.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Turn {
    /// The frames, in the order the adapter receives them.
    pub frames: Vec<Frame>,
    /// What a correct adapter must produce.
    pub completion: Completion,
}

impl Turn {
    /// A turn from its frames and its meaning.
    #[must_use]
    pub const fn new(frames: Vec<Frame>, completion: Completion) -> Self {
        Self { frames, completion }
    }

    /// Whether the frames carry any tool call.
    #[must_use]
    pub fn has_tool_call(&self) -> bool {
        self.frames
            .iter()
            .any(|frame| matches!(frame, Frame::ToolCallStart { .. }))
    }
}

/// Why a request failed before any frame was produced.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ProviderError {
    /// The provider refused with 429.
    RateLimited {
        /// What it asked the caller to wait, when it said.
        retry_after_ms: u64,
    },
    /// The provider refused with a 5xx.
    Server {
        /// The status.
        status: u16,
        /// Its message.
        message: String,
    },
    /// The connection failed.
    Transport {
        /// The message.
        message: String,
    },
    /// The script ran out: the test asked for one more turn than it recorded.
    ScriptExhausted {
        /// How many turns were consumed.
        calls: u64,
    },
}

impl fmt::Display for ProviderError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::RateLimited { retry_after_ms } => {
                write!(formatter, "rate limited, retry after {retry_after_ms} ms")
            }
            Self::Server { status, message } => write!(formatter, "{status}: {message}"),
            Self::Transport { message } => write!(formatter, "transport failed: {message}"),
            Self::ScriptExhausted { calls } => {
                write!(
                    formatter,
                    "the script held {calls} turn(s) and was asked for more"
                )
            }
        }
    }
}

impl std::error::Error for ProviderError {}

/// One entry of a script: a turn, or a refusal.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Step {
    /// The provider answered with these frames.
    Turn(Turn),
    /// The provider refused before sending anything.
    Fail(ProviderError),
}

/// What a caller needs from a model.
///
/// The shape P1.1's trait has to match. Object-safe, so a test can hold a
/// `Box<dyn Provider>`.
pub trait Provider {
    /// Ask for one turn.
    ///
    /// # Errors
    ///
    /// [`ProviderError`] when the provider refuses the request.
    fn complete(&mut self, request: &Request) -> Result<Turn, ProviderError>;
}

/// A provider that plays a recorded script.
#[derive(Clone, Debug)]
pub struct ScriptedProvider {
    steps: VecDeque<Step>,
    requests: Vec<Request>,
}

impl ScriptedProvider {
    /// A provider that will answer with `steps`, in order.
    #[must_use]
    pub fn new(steps: Vec<Step>) -> Self {
        Self {
            steps: steps.into(),
            requests: Vec::new(),
        }
    }

    /// A provider that answers with one turn and then refuses.
    #[must_use]
    pub fn once(turn: Turn) -> Self {
        Self::new(vec![Step::Turn(turn)])
    }

    /// A provider that plays `quirk`'s script.
    #[must_use]
    pub fn for_quirk(quirk: Quirk) -> Self {
        Self::new(quirk.script())
    }

    /// The requests it was asked, in order. What the adapter under test sent.
    #[must_use]
    pub fn requests(&self) -> &[Request] {
        &self.requests
    }

    /// How many steps are left unplayed.
    #[must_use]
    pub fn remaining(&self) -> usize {
        self.steps.len()
    }
}

impl Provider for ScriptedProvider {
    fn complete(&mut self, request: &Request) -> Result<Turn, ProviderError> {
        self.requests.push(request.clone());
        let calls = u64::try_from(self.requests.len()).unwrap_or(u64::MAX);
        match self.steps.pop_front() {
            Some(Step::Turn(turn)) => Ok(turn),
            Some(Step::Fail(error)) => Err(error),
            None => Err(ProviderError::ScriptExhausted { calls }),
        }
    }
}

/// A provider that counts, so a test can assert that nothing was called.
///
/// Wrapping rather than instrumenting the fake is the point: the guard has to
/// work over *any* provider, including the real one, or it only proves
/// something about the fake.
#[derive(Clone, Debug)]
pub struct CountingProvider<P> {
    inner: P,
    calls: u64,
    first: Option<String>,
}

impl<P> CountingProvider<P> {
    /// Wrap `inner`.
    pub const fn new(inner: P) -> Self {
        Self {
            inner,
            calls: 0,
            first: None,
        }
    }

    /// How many turns were asked for.
    pub const fn calls(&self) -> u64 {
        self.calls
    }

    /// Assert that no model was called at all.
    ///
    /// The guard. A test that drives a code path which must not consult a model
    /// ends here, and the assertion is the point of the wrapper.
    ///
    /// # Errors
    ///
    /// [`GuardError::ModelCall`] with the call count and the first request's
    /// label when the provider was called.
    pub fn finish_zero(self) -> Result<(), GuardError> {
        if self.calls == 0 {
            return Ok(());
        }
        Err(GuardError::ModelCall {
            calls: self.calls,
            first: self.first.unwrap_or_else(|| String::from("<unknown>")),
        })
    }

    /// The provider underneath.
    pub const fn inner(&self) -> &P {
        &self.inner
    }
}

impl<P: Provider> Provider for CountingProvider<P> {
    fn complete(&mut self, request: &Request) -> Result<Turn, ProviderError> {
        self.calls = self.calls.saturating_add(1);
        if self.first.is_none() {
            self.first = Some(request.label());
        }
        self.inner.complete(request)
    }
}

/// One entry of the provider conformance list, and the two the item adds.
///
/// The first eight mirror `SPEC.md` section 7.1's "known quirks" list in order,
/// one variant per bullet; a bullet that enumerates several shapes has one
/// variant per shape, so a fixture names exactly one thing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Quirk {
    /// `finish_reason: "stop"` on a stream that carried tool calls.
    StopReasonAfterToolCalls,
    /// A zero-parameter tool whose `arguments` field is absent.
    MissingToolArguments,
    /// A zero-parameter tool whose `arguments` field is `null`.
    NullToolArguments,
    /// Tool results identified by name instead of call id.
    ToolIdentifiedByName,
    /// Parallel calls that the provider serialised.
    SerializedParallelCalls,
    /// Reasoning tokens reported inside output tokens.
    ///
    /// The wire says how many of the output tokens were reasoning, and the
    /// adapter must report that figure *without* adding it to the output count.
    /// `P1.1` declared a figure the wire never sent, which no adapter could
    /// have produced; `P1.10` fixed the fixture rather than the adapter. See
    /// [`Quirk::turn`] for what the frames now carry.
    ReasoningInsideOutput,
    /// Reasoning tokens reported separately.
    ///
    /// The other half of the pair with [`Quirk::ReasoningInsideOutput`]: the
    /// figure is larger than the output count, so it cannot be a subset of it
    /// and the output total is the sum. The arithmetic is the rule.
    ReasoningSeparate,
    /// Cache reads reported.
    ///
    /// This is the benign shape of a dimension the list gives three values:
    /// reported, unreported, double-counted. It is a fixture like the other
    /// two because the adapter has to read it correctly, not because anything
    /// is wrong with it.
    CacheReported,
    /// Cache reads not reported at all.
    CacheUnreported,
    /// Cache reads reported twice.
    CacheDoubleCounted,
    /// SSE keepalives, and deltas that carried nothing.
    KeepAliveAndEmptyDelta,
    /// JSON arguments truncated across deltas.
    ///
    /// The turn is *truncated*: the stream stopped inside a string literal, so
    /// there is nothing dispatchable and the completion says so. `P1.1`
    /// declared the cut call as if it had parsed, which no correct adapter
    /// would produce; `P1.10` fixed the fixture rather than the adapter.
    TruncatedArguments,
    /// An error after the stream had started.
    ErrorMidStream,
    /// A refusal with 429 before the stream started.
    RateLimited,
}

impl Quirk {
    /// Every quirk, so a test can loop and miss none.
    #[must_use]
    pub const fn all() -> &'static [Self] {
        &[
            Self::StopReasonAfterToolCalls,
            Self::MissingToolArguments,
            Self::NullToolArguments,
            Self::ToolIdentifiedByName,
            Self::SerializedParallelCalls,
            Self::ReasoningInsideOutput,
            Self::ReasoningSeparate,
            Self::CacheReported,
            Self::CacheUnreported,
            Self::CacheDoubleCounted,
            Self::KeepAliveAndEmptyDelta,
            Self::TruncatedArguments,
            Self::ErrorMidStream,
            Self::RateLimited,
        ]
    }

    /// The quirk's name, as a fixture file would.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::StopReasonAfterToolCalls => "stop-reason-after-tool-calls",
            Self::MissingToolArguments => "missing-tool-arguments",
            Self::NullToolArguments => "null-tool-arguments",
            Self::ToolIdentifiedByName => "tool-identified-by-name",
            Self::SerializedParallelCalls => "serialized-parallel-calls",
            Self::ReasoningInsideOutput => "reasoning-inside-output",
            Self::ReasoningSeparate => "reasoning-separate",
            Self::CacheReported => "cache-reported",
            Self::CacheUnreported => "cache-unreported",
            Self::CacheDoubleCounted => "cache-double-counted",
            Self::KeepAliveAndEmptyDelta => "keepalive-and-empty-delta",
            Self::TruncatedArguments => "truncated-arguments",
            Self::ErrorMidStream => "error-mid-stream",
            Self::RateLimited => "rate-limited",
        }
    }

    /// The steps that exhibit this quirk.
    ///
    /// One step, except for [`Quirk::RateLimited`]: a 429 is a refusal before
    /// any frame, so it is a [`ProviderError`] and not a [`Turn`].
    #[must_use]
    pub fn script(self) -> Vec<Step> {
        match self {
            Self::RateLimited => vec![Step::Fail(ProviderError::RateLimited {
                retry_after_ms: 2_000,
            })],
            _ => vec![Step::Turn(self.turn())],
        }
    }

    /// The turn that exhibits this quirk.
    ///
    /// For [`Quirk::RateLimited`] the turn is the one that would have followed
    /// the refusal, because the refusal itself is a [`ProviderError`] and not a
    /// frame; [`Quirk::script`] is the form a test drives.
    #[must_use]
    pub fn turn(self) -> Turn {
        match self {
            Self::StopReasonAfterToolCalls => turn_stop_reason_after_tool_calls(),
            Self::MissingToolArguments => turn_missing_tool_arguments(),
            Self::NullToolArguments => turn_null_tool_arguments(),
            Self::ToolIdentifiedByName => turn_tool_identified_by_name(),
            Self::SerializedParallelCalls => turn_serialized_parallel_calls(),
            Self::ReasoningInsideOutput => turn_reasoning_inside_output(),
            Self::ReasoningSeparate => turn_reasoning_separate(),
            Self::CacheReported => turn_cache_reported(),
            Self::CacheUnreported => turn_cache_unreported(),
            Self::CacheDoubleCounted => turn_cache_double_counted(),
            Self::KeepAliveAndEmptyDelta => turn_keep_alive_and_empty_delta(),
            Self::TruncatedArguments => turn_truncated_arguments(),
            Self::ErrorMidStream => turn_error_mid_stream(),
            Self::RateLimited => turn_rate_limited(),
        }
    }

    /// Whether `step` really exhibits this quirk.
    ///
    /// Structural, not a label check: it reads the frames and the declared
    /// completion, so a fixture whose frames stopped showing the quirk would
    /// fail here instead of passing on its name.
    #[must_use]
    pub fn exhibited_by(self, step: &Step) -> bool {
        if self == Self::RateLimited {
            return matches!(step, Step::Fail(ProviderError::RateLimited { .. }));
        }
        let Step::Turn(turn) = step else {
            return false;
        };
        match self {
            Self::RateLimited => exhibits_rate_limited(turn),
            Self::StopReasonAfterToolCalls => exhibits_stop_reason_after_tool_calls(turn),
            Self::MissingToolArguments => exhibits_missing_tool_arguments(turn),
            Self::NullToolArguments => exhibits_null_tool_arguments(turn),
            Self::ToolIdentifiedByName => exhibits_tool_identified_by_name(turn),
            Self::SerializedParallelCalls => exhibits_serialized_parallel_calls(turn),
            Self::ReasoningInsideOutput => exhibits_reasoning_inside_output(turn),
            Self::ReasoningSeparate => exhibits_reasoning_separate(turn),
            Self::CacheReported => exhibits_cache_reported(turn),
            Self::CacheUnreported => exhibits_cache_unreported(turn),
            Self::CacheDoubleCounted => exhibits_cache_double_counted(turn),
            Self::KeepAliveAndEmptyDelta => exhibits_keep_alive_and_empty_delta(turn),
            Self::TruncatedArguments => exhibits_truncated_arguments(turn),
            Self::ErrorMidStream => exhibits_error_mid_stream(turn),
        }
    }
}

fn turn_stop_reason_after_tool_calls() -> Turn {
    let frames = vec![
        Frame::Delta {
            text: String::from("looking"),
        },
        Frame::ToolCallStart {
            id: Some(String::from("call_1")),
            name: String::from("repl"),
        },
        Frame::ToolCallArguments {
            id: Some(String::from("call_1")),
            fragment: String::from("{\"code\":\"1 + 1\"}"),
        },
        Frame::ToolCallEnd {
            id: Some(String::from("call_1")),
        },
        // The lie: a stream that carried a call ends with `stop`.
        Frame::Finish {
            reason: StopReason::Stop,
        },
    ];
    let completion = Completion {
        text: String::from("looking"),
        tool_calls: vec![ToolCall {
            id: String::from("call_1"),
            name: String::from("repl"),
            arguments: String::from("{\"code\":\"1 + 1\"}"),
        }],
        // The adapter must not believe the wire: a pending call
        // means the turn is not over.
        stop: StopReason::ToolCalls,
        ..Completion::empty()
    };
    Turn::new(frames, completion)
}

fn turn_missing_tool_arguments() -> Turn {
    let frames = vec![
        Frame::ToolCallStart {
            id: Some(String::from("call_1")),
            name: String::from("list_files"),
        },
        Frame::ToolCallEnd {
            id: Some(String::from("call_1")),
        },
        Frame::Finish {
            reason: StopReason::ToolCalls,
        },
    ];
    let completion = Completion {
        tool_calls: vec![ToolCall {
            id: String::from("call_1"),
            name: String::from("list_files"),
            arguments: String::from("{}"),
        }],
        stop: StopReason::ToolCalls,
        ..Completion::empty()
    };
    Turn::new(frames, completion)
}

fn turn_null_tool_arguments() -> Turn {
    let frames = vec![
        Frame::ToolCallStart {
            id: Some(String::from("call_1")),
            name: String::from("list_files"),
        },
        Frame::ToolCallArguments {
            id: Some(String::from("call_1")),
            fragment: String::from("null"),
        },
        Frame::ToolCallEnd {
            id: Some(String::from("call_1")),
        },
        Frame::Finish {
            reason: StopReason::ToolCalls,
        },
    ];
    let completion = Completion {
        tool_calls: vec![ToolCall {
            id: String::from("call_1"),
            name: String::from("list_files"),
            arguments: String::from("{}"),
        }],
        stop: StopReason::ToolCalls,
        ..Completion::empty()
    };
    Turn::new(frames, completion)
}

fn turn_tool_identified_by_name() -> Turn {
    let frames = vec![
        Frame::ToolCallStart {
            id: None,
            name: String::from("repl"),
        },
        Frame::ToolCallArguments {
            id: None,
            fragment: String::from("{\"code\":\"2 + 2\"}"),
        },
        Frame::ToolCallEnd { id: None },
        Frame::Finish {
            reason: StopReason::ToolCalls,
        },
    ];
    let completion = Completion {
        tool_calls: vec![ToolCall {
            // No id on the wire: the name is the only handle, and
            // the answer has to quote it.
            id: String::from("repl"),
            name: String::from("repl"),
            arguments: String::from("{\"code\":\"2 + 2\"}"),
        }],
        stop: StopReason::ToolCalls,
        ..Completion::empty()
    };
    Turn::new(frames, completion)
}

fn turn_serialized_parallel_calls() -> Turn {
    let frames = vec![
        Frame::ToolCallStart {
            id: Some(String::from("call_1")),
            name: String::from("repl"),
        },
        Frame::ToolCallArguments {
            id: Some(String::from("call_1")),
            fragment: String::from("{\"code\":\"1\"}"),
        },
        Frame::ToolCallEnd {
            id: Some(String::from("call_1")),
        },
        // The second call only starts once the first is complete,
        // although the request asked for both at once.
        Frame::ToolCallStart {
            id: Some(String::from("call_2")),
            name: String::from("repl"),
        },
        Frame::ToolCallArguments {
            id: Some(String::from("call_2")),
            fragment: String::from("{\"code\":\"2\"}"),
        },
        Frame::ToolCallEnd {
            id: Some(String::from("call_2")),
        },
        Frame::Finish {
            reason: StopReason::ToolCalls,
        },
    ];
    let completion = Completion {
        tool_calls: vec![
            ToolCall {
                id: String::from("call_1"),
                name: String::from("repl"),
                arguments: String::from("{\"code\":\"1\"}"),
            },
            ToolCall {
                id: String::from("call_2"),
                name: String::from("repl"),
                arguments: String::from("{\"code\":\"2\"}"),
            },
        ],
        stop: StopReason::ToolCalls,
        ..Completion::empty()
    };
    Turn::new(frames, completion)
}

fn turn_reasoning_inside_output() -> Turn {
    let frames = vec![
        Frame::Delta {
            text: String::from("thinking"),
        },
        // The wire reports how many of the output tokens were
        // reasoning, in a frame of its own. What it does not say is
        // whether that figure sits inside the output count or
        // beside it; the arithmetic decides, and 10 of 40 is
        // inside. `P1.1` declared the 10 with no frame carrying it,
        // which is the defect this fixture no longer has.
        Frame::Usage {
            input_tokens: 100,
            output_tokens: 40,
            cache_read_tokens: None,
        },
        Frame::Reasoning { tokens: 10 },
        Frame::Finish {
            reason: StopReason::Stop,
        },
    ];
    let completion = Completion {
        text: String::from("thinking"),
        tokens: Tokens {
            input: 100,
            // Not 50: the reasoning is already in the 40, and a
            // count billed twice is a count the ledger overcharges.
            output: 40,
            reasoning: 10,
            cache_read: 0,
        },
        ..Completion::empty()
    };
    Turn::new(frames, completion)
}

fn turn_reasoning_separate() -> Turn {
    let frames = vec![
        Frame::Delta {
            text: String::from("thinking"),
        },
        Frame::Usage {
            input_tokens: 100,
            output_tokens: 30,
            cache_read_tokens: None,
        },
        // Reported apart, and the figure is larger than the output
        // count, so it cannot be a subset of it. This is the other
        // half of the pair with `ReasoningInsideOutput`, and the
        // arithmetic is the whole rule: 40 of 30 is outside, 10 of
        // 40 is inside.
        Frame::Reasoning { tokens: 40 },
        Frame::Finish {
            reason: StopReason::Stop,
        },
    ];
    let completion = Completion {
        text: String::from("thinking"),
        tokens: Tokens {
            input: 100,
            // The sum: the provider counted the two apart, so a
            // caller that wanted the output total has to add them.
            output: 70,
            reasoning: 40,
            cache_read: 0,
        },
        ..Completion::empty()
    };
    Turn::new(frames, completion)
}

fn turn_cache_reported() -> Turn {
    let frames = vec![
        Frame::Delta {
            text: String::from("cached"),
        },
        Frame::Usage {
            input_tokens: 100,
            output_tokens: 20,
            cache_read_tokens: Some(64),
        },
        Frame::Finish {
            reason: StopReason::Stop,
        },
    ];
    let completion = Completion {
        text: String::from("cached"),
        tokens: Tokens {
            input: 100,
            output: 20,
            reasoning: 0,
            cache_read: 64,
        },
        ..Completion::empty()
    };
    Turn::new(frames, completion)
}

fn turn_cache_unreported() -> Turn {
    let frames = vec![
        Frame::Delta {
            text: String::from("cached"),
        },
        Frame::Usage {
            input_tokens: 100,
            output_tokens: 20,
            cache_read_tokens: None,
        },
        Frame::Finish {
            reason: StopReason::Stop,
        },
    ];
    let completion = Completion {
        text: String::from("cached"),
        tokens: Tokens {
            input: 100,
            output: 20,
            reasoning: 0,
            // Unreported is zero, not unknown: a count the harness
            // cannot see is a count it must not invent.
            cache_read: 0,
        },
        ..Completion::empty()
    };
    Turn::new(frames, completion)
}

fn turn_cache_double_counted() -> Turn {
    let frames = vec![
        Frame::Delta {
            text: String::from("cached"),
        },
        Frame::Usage {
            input_tokens: 100,
            output_tokens: 20,
            cache_read_tokens: Some(64),
        },
        // The same figure again, in the trailer.
        Frame::Usage {
            input_tokens: 0,
            output_tokens: 0,
            cache_read_tokens: Some(64),
        },
        Frame::Finish {
            reason: StopReason::Stop,
        },
    ];
    let completion = Completion {
        text: String::from("cached"),
        tokens: Tokens {
            input: 100,
            output: 20,
            reasoning: 0,
            // Once. Summing the frames would bill 128.
            cache_read: 64,
        },
        ..Completion::empty()
    };
    Turn::new(frames, completion)
}

fn turn_keep_alive_and_empty_delta() -> Turn {
    let frames = vec![
        Frame::KeepAlive,
        Frame::EmptyDelta,
        Frame::Delta {
            text: String::from("hello"),
        },
        Frame::KeepAlive,
        Frame::EmptyDelta,
        Frame::Finish {
            reason: StopReason::Stop,
        },
    ];
    let completion = Completion {
        text: String::from("hello"),
        ..Completion::empty()
    };
    Turn::new(frames, completion)
}

fn turn_truncated_arguments() -> Turn {
    let frames = vec![
        Frame::ToolCallStart {
            id: Some(String::from("call_1")),
            name: String::from("write_file"),
        },
        Frame::ToolCallArguments {
            id: Some(String::from("call_1")),
            fragment: String::from("{\"path\": \"/tmp/x\","),
        },
        Frame::ToolCallArguments {
            id: Some(String::from("call_1")),
            fragment: String::from("\"contents\": \"half a fi"),
        },
        // The stream stops inside a string literal.
        Frame::Finish {
            reason: StopReason::Length,
        },
    ];
    let completion = Completion {
        // No call at all. The turn is a typed fact - it was cut off
        // - and a half-written `write_file` is exactly the call
        // that must never run. `P1.1` kept the cut call with
        // arguments that do not parse, which is not something a
        // correct adapter produces and not something a loop may
        // dispatch.
        tool_calls: Vec::new(),
        stop: StopReason::Length,
        truncated: true,
        ..Completion::empty()
    };
    Turn::new(frames, completion)
}

fn turn_error_mid_stream() -> Turn {
    let frames = vec![
        Frame::Delta {
            text: String::from("half an ans"),
        },
        Frame::Error {
            status: 500,
            message: String::from("upstream reset"),
        },
    ];
    let completion = Completion {
        text: String::from("half an ans"),
        stop: StopReason::Stop,
        truncated: true,
        ..Completion::empty()
    };
    Turn::new(frames, completion)
}

fn turn_rate_limited() -> Turn {
    Turn::new(
        vec![Frame::Finish {
            reason: StopReason::Stop,
        }],
        Completion::empty(),
    )
}

const fn exhibits_rate_limited(_turn: &Turn) -> bool {
    false
}

fn exhibits_stop_reason_after_tool_calls(turn: &Turn) -> bool {
    turn.has_tool_call()
        && turn
            .frames
            .iter()
            .any(|frame| matches!(frame, Frame::Finish { reason } if *reason == StopReason::Stop))
        && turn.completion.stop == StopReason::ToolCalls
}

fn exhibits_missing_tool_arguments(turn: &Turn) -> bool {
    turn.has_tool_call()
        && !turn
            .frames
            .iter()
            .any(|frame| matches!(frame, Frame::ToolCallArguments { .. }))
        && turn
            .completion
            .tool_calls
            .iter()
            .all(|call| call.arguments == "{}")
}

fn exhibits_null_tool_arguments(turn: &Turn) -> bool {
    turn.frames.iter().any(
        |frame| matches!(frame, Frame::ToolCallArguments { fragment, .. } if fragment == "null"),
    ) && turn
        .completion
        .tool_calls
        .iter()
        .all(|call| call.arguments == "{}")
}

fn exhibits_tool_identified_by_name(turn: &Turn) -> bool {
    turn.frames
        .iter()
        .any(|frame| matches!(frame, Frame::ToolCallStart { id: None, .. }))
        && turn
            .completion
            .tool_calls
            .iter()
            .all(|call| call.id == call.name)
}

fn exhibits_serialized_parallel_calls(turn: &Turn) -> bool {
    // Two calls, and the first one is closed before the second
    // opens: that is what "serialised" means, and an interleaved
    // pair would not match.
    let mut open: Option<Option<String>> = None;
    let mut closed = 0_u32;
    for frame in &turn.frames {
        match frame {
            Frame::ToolCallStart { id, .. } => {
                if open.is_some() {
                    return false;
                }
                open = Some(id.clone());
            }
            Frame::ToolCallEnd { .. } => {
                if open.take().is_none() {
                    return false;
                }
                closed = closed.saturating_add(1);
            }
            _ => {}
        }
    }
    closed == 2 && turn.completion.tool_calls.len() == 2
}

fn exhibits_reasoning_inside_output(turn: &Turn) -> bool {
    // The figure has to come from the wire - that is the half
    // `P1.1` got wrong - and it has to be *inside* the output
    // count, so the output count must not grow by it.
    let reported = reasoning_reported(turn);
    let output = usage_output(turn);
    reported > 0
        && reported <= output
        && turn.completion.tokens.reasoning == reported
        && turn.completion.tokens.output == output
}

fn exhibits_reasoning_separate(turn: &Turn) -> bool {
    // The other half of the same arithmetic rule: a figure larger
    // than the output count cannot be a subset of it, so the
    // provider counted the two apart and the output total is the
    // sum. `tests/quirks.rs` proves the adapter agrees.
    let reported = reasoning_reported(turn);
    let output = usage_output(turn);
    reported > output
        && turn.completion.tokens.reasoning == reported
        && turn.completion.tokens.output == output.saturating_add(reported)
}

fn exhibits_cache_reported(turn: &Turn) -> bool {
    let reported: Vec<u64> = turn
        .frames
        .iter()
        .filter_map(|frame| match frame {
            Frame::Usage {
                cache_read_tokens: Some(tokens),
                ..
            } => Some(*tokens),
            _ => None,
        })
        .collect();
    reported.len() == 1 && reported.first() == Some(&turn.completion.tokens.cache_read)
}

fn exhibits_cache_unreported(turn: &Turn) -> bool {
    let reported = turn.frames.iter().any(|frame| {
        matches!(
            frame,
            Frame::Usage {
                cache_read_tokens: Some(_),
                ..
            }
        )
    });
    !reported
        && turn.completion.tokens.cache_read == 0
        && turn
            .frames
            .iter()
            .any(|frame| matches!(frame, Frame::Usage { .. }))
}

fn exhibits_cache_double_counted(turn: &Turn) -> bool {
    let reported: Vec<u64> = turn
        .frames
        .iter()
        .filter_map(|frame| match frame {
            Frame::Usage {
                cache_read_tokens: Some(tokens),
                ..
            } => Some(*tokens),
            _ => None,
        })
        .collect();
    // The same figure twice, and the count is still one of it.
    reported.len() >= 2
        && reported.iter().all(|tokens| *tokens == reported[0])
        && turn.completion.tokens.cache_read == reported[0]
}

fn exhibits_keep_alive_and_empty_delta(turn: &Turn) -> bool {
    turn.frames
        .iter()
        .any(|frame| matches!(frame, Frame::KeepAlive))
        && turn
            .frames
            .iter()
            .any(|frame| matches!(frame, Frame::EmptyDelta))
        && !turn.completion.text.is_empty()
}

fn exhibits_truncated_arguments(turn: &Turn) -> bool {
    // The typed fact is the truncation: the stream stopped inside a
    // value, so there is nothing to dispatch and the loop can
    // retry or stop. A fixture that declared a parsed call would be
    // asserting the one thing that must not happen.
    turn.completion.truncated
        && turn.completion.tool_calls.is_empty()
        && turn.frames.iter().any(|frame| {
            matches!(
                frame,
                Frame::ToolCallArguments { fragment, .. } if !fragment.is_empty()
            )
        })
        && turn
            .frames
            .iter()
            .any(|frame| matches!(frame, Frame::Finish { reason } if *reason == StopReason::Length))
}

fn exhibits_error_mid_stream(turn: &Turn) -> bool {
    let error_at = turn
        .frames
        .iter()
        .position(|frame| matches!(frame, Frame::Error { .. }));
    error_at.is_some_and(|index| {
        turn.frames
            .get(..index)
            .is_some_and(|before| before.iter().any(|f| matches!(f, Frame::Delta { .. })))
    })
}

/// The reasoning tokens the wire reported, summed over every frame that did.
///
/// Zero when the wire said nothing, which is what a fixture that declares a
/// reasoning count must not do: a count the wire did not carry is a count the
/// fixture invented, and no adapter can produce it.
fn reasoning_reported(turn: &Turn) -> u64 {
    turn.frames
        .iter()
        .filter_map(|frame| match frame {
            Frame::Reasoning { tokens } => Some(*tokens),
            _ => None,
        })
        .sum()
}

/// The output tokens the wire reported, summed over every usage frame.
///
/// Summed because a provider may send a trailer; the arithmetic here is about
/// the count the wire stated, not about how many frames carried it.
fn usage_output(turn: &Turn) -> u64 {
    turn.frames
        .iter()
        .filter_map(|frame| match frame {
            Frame::Usage { output_tokens, .. } => Some(*output_tokens),
            _ => None,
        })
        .sum()
}

#[cfg(test)]
mod tests {
    use super::{
        Completion, CountingProvider, Frame, Provider, ProviderError, Quirk, Request,
        ScriptedProvider, Step, StopReason, Turn,
    };

    #[test]
    fn a_request_new_is_a_non_streaming_request() {
        let request = Request::new("mock-1");
        assert_eq!(request.provider, "mock");
        assert_eq!(request.model, "mock-1");
        assert_eq!(request.body, serde_json::json!({ "stream": false }));
        assert_eq!(request.label(), "mock:mock-1");
        assert_eq!(
            Request::streaming("mock-1").body,
            serde_json::json!({ "stream": true }),
            "the two constructors must not mean the same thing"
        );
    }

    #[test]
    fn server_and_transport_failures_reach_the_caller() -> Result<(), Box<dyn std::error::Error>> {
        for error in [
            ProviderError::Server {
                status: 503,
                message: String::from("upstream unavailable"),
            },
            ProviderError::Transport {
                message: String::from("connection reset"),
            },
        ] {
            let mut provider = ScriptedProvider::new(vec![Step::Fail(error.clone())]);
            let played = provider.complete(&Request::new("mock-1")).err();
            assert_eq!(played, Some(error.clone()));
            let displayed = error.to_string();
            match &error {
                ProviderError::Server { status, message } => {
                    assert!(displayed.contains(&status.to_string()), "{displayed}");
                    assert!(displayed.contains(message), "{displayed}");
                }
                ProviderError::Transport { message } => {
                    assert!(displayed.contains(message), "{displayed}");
                }
                _ => unreachable!("the loop holds two failure variants"),
            }
        }
        Ok(())
    }

    #[test]
    fn a_content_filter_stop_is_named_on_the_wire() {
        assert_eq!(StopReason::ContentFilter.label(), "content_filter");
        assert_eq!(StopReason::ContentFilter.to_string(), "content_filter");
        let turn = Turn::new(
            vec![Frame::Finish {
                reason: StopReason::ContentFilter,
            }],
            Completion {
                stop: StopReason::ContentFilter,
                ..Completion::empty()
            },
        );
        let mut provider = ScriptedProvider::once(turn);
        let played = provider.complete(&Request::new("mock-1"));
        assert_eq!(
            played.map(|turn| turn.completion.stop),
            Ok(StopReason::ContentFilter)
        );
    }

    #[test]
    fn once_plays_exactly_one_turn() -> Result<(), Box<dyn std::error::Error>> {
        let mut provider = ScriptedProvider::once(Quirk::CacheReported.turn());
        assert_eq!(provider.remaining(), 1);
        assert!(provider.complete(&Request::new("mock-1")).is_ok());
        assert_eq!(provider.remaining(), 0);
        let error = provider.complete(&Request::new("mock-1")).err();
        assert!(
            matches!(error, Some(ProviderError::ScriptExhausted { calls: 2 })),
            "unexpected: {error:?}"
        );
        Ok(())
    }

    #[test]
    fn the_script_runs_out_with_a_named_error() -> Result<(), Box<dyn std::error::Error>> {
        let mut provider = ScriptedProvider::for_quirk(Quirk::CacheReported);
        let request = Request::streaming("mock-1");
        let first = provider.complete(&request);
        assert!(first.is_ok(), "the one scripted turn must play: {first:?}");
        let second = provider.complete(&request).err();
        assert!(
            matches!(
                second,
                Some(super::ProviderError::ScriptExhausted { calls: 2 })
            ),
            "unexpected: {second:?}"
        );
        assert_eq!(provider.requests().len(), 2);
        Ok(())
    }

    #[test]
    fn every_quirk_has_a_distinct_label() {
        let mut labels: Vec<&str> = Quirk::all().iter().map(|quirk| quirk.label()).collect();
        let count = labels.len();
        labels.sort_unstable();
        labels.dedup();
        assert_eq!(labels.len(), count, "two quirks share a label");
    }

    #[test]
    fn a_quirk_script_is_one_step() {
        for quirk in Quirk::all() {
            assert_eq!(quirk.script().len(), 1, "{}", quirk.label());
        }
    }

    #[test]
    fn the_guard_counts_and_then_fails() -> Result<(), Box<dyn std::error::Error>> {
        let mut provider = CountingProvider::new(ScriptedProvider::for_quirk(Quirk::CacheReported));
        let request = Request::streaming("mock-1");
        assert!(provider.complete(&request).is_ok());
        assert_eq!(provider.calls(), 1);
        assert!(
            provider.finish_zero().is_err(),
            "one call must fail the guard"
        );
        Ok(())
    }

    #[test]
    fn the_guard_passes_when_nothing_was_called() -> Result<(), Box<dyn std::error::Error>> {
        let provider: CountingProvider<ScriptedProvider> =
            CountingProvider::new(ScriptedProvider::new(Vec::new()));
        assert_eq!(provider.calls(), 0);
        provider.finish_zero()?;
        Ok(())
    }

    #[test]
    fn a_rate_limit_is_a_refusal_and_not_a_turn() {
        let steps = Quirk::RateLimited.script();
        assert!(
            matches!(steps.first(), Some(Step::Fail(_))),
            "a 429 happens before the first frame"
        );
    }
}
