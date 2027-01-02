//! The provider records: one per row of the matrix in `docs/providers.md`.
//!
//! A record is a provider's *deviations*, and a fixture is what those deviations
//! look like on the wire. The two are kept apart on purpose:
//!
//! - [`Provider`] holds the facts somebody established about a provider - it has
//!   no call ids, it repeats its cache count, it cannot run two tools at once -
//!   and nothing about how the adapter is written;
//! - [`Fixture`] is the bytes those facts produce, plus what a correct adapter
//!   must make of them.
//!
//! A quirk the provider does not have is [`Cell::Uncovered`]: nobody has a
//! recording, so nobody claims anything. A quirk its protocol cannot express is
//! [`Cell::NotApplicable`], and the reason is carried rather than implied. The
//! matrix renders those three differently, which is why a reader can tell a
//! measurement from a hole.
//!
//! # The numbers are fixed on purpose
//!
//! Every fixture uses the same prompt, output and cache figures, so the
//! expectation can be read against one table instead of being re-derived per
//! provider. A fixture that needed its own arithmetic would be a fixture whose
//! failure nobody could check by hand.

use serde_json::{Value, json};

use replen_base::replen_provider::{
    AnthropicProvider, CacheReporting, Capability, CapabilityTable, CompatibleProvider, Completion,
    Error, EventStream, GeminiProvider, Protocol, Provider as ProviderTrait, Reasoning,
    ReasoningBlock, Scripted, ScriptedTransport, ToolCall, ToolDefinition, TurnEnd, Usage,
};

/// The model every fixture registers.
pub const MODEL: &str = "conformance-model";

/// The base URL every fixture uses. Nothing is ever sent to it.
const BASE_URL: &str = "https://conformance.invalid/v1";

// ---------------------------------------------------------------- the quirks

/// One entry of the conformance list, `SPEC.md` section 7.1 plus the two
/// failures the item adds.
///
/// Transcribed from `replen_base::replen_testkit::provider::Quirk` rather than linked, because
/// `crates/replen-provider`'s census row has no `replen-testkit` dev-dependency. The
/// transcription is not free: a variant added there and not here would be a
/// quirk this suite silently stopped covering, and nothing in this file would
/// notice. What is checked here is that every variant below has a fixture
/// somewhere and a row in the published matrix; making the two lists one list
/// is a manifest change and is recorded as a follow-up rather than smuggled in.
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
    ReasoningInsideOutput,
    /// Reasoning tokens reported separately from output tokens.
    ReasoningSeparate,
    /// Cache reads reported.
    CacheReported,
    /// Cache reads not reported at all.
    CacheUnreported,
    /// Cache reads reported twice.
    CacheDoubleCounted,
    /// SSE keepalives, and deltas that carried nothing.
    KeepAliveAndEmptyDelta,
    /// JSON arguments truncated across deltas.
    TruncatedArguments,
    /// An error after the stream had started.
    ErrorMidStream,
    /// A refusal with 429 before the stream started.
    RateLimited,
}

impl Quirk {
    /// Every quirk, in the order the matrix's columns appear.
    pub const ALL: &'static [Self] = &[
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
    ];

    /// The short key the matrix's column header uses.
    pub const fn key(self) -> &'static str {
        match self {
            Self::StopReasonAfterToolCalls => "stop",
            Self::MissingToolArguments => "noargs",
            Self::NullToolArguments => "nullargs",
            Self::ToolIdentifiedByName => "byname",
            Self::SerializedParallelCalls => "serial",
            Self::ReasoningInsideOutput => "r-in",
            Self::ReasoningSeparate => "r-out",
            Self::CacheReported => "cache",
            Self::CacheUnreported => "nocache",
            Self::CacheDoubleCounted => "x2cache",
            Self::KeepAliveAndEmptyDelta => "ping",
            Self::TruncatedArguments => "cut",
            Self::ErrorMidStream => "mid-err",
            Self::RateLimited => "429",
        }
    }

    /// The bullet of `SPEC.md` section 7.1 this answers, or the item that added
    /// it when the spec does not list it.
    pub const fn bullet(self) -> &'static str {
        match self {
            Self::StopReasonAfterToolCalls => {
                "`finish_reason: \"stop\"` on a stream that carried tool calls"
            }
            Self::MissingToolArguments | Self::NullToolArguments => {
                "missing or `null` `arguments` for zero-parameter tools"
            }
            Self::ToolIdentifiedByName => "tool results identified by name instead of call id",
            Self::SerializedParallelCalls => "parallel calls the provider serialised",
            Self::ReasoningInsideOutput | Self::ReasoningSeparate => {
                "reasoning tokens reported inside output tokens or separately"
            }
            Self::CacheReported | Self::CacheUnreported | Self::CacheDoubleCounted => {
                "cache reads reported, unreported, or double-counted"
            }
            Self::KeepAliveAndEmptyDelta => "SSE keepalives and empty deltas",
            Self::TruncatedArguments => "truncated JSON arguments across deltas",
            Self::ErrorMidStream => "an error after the stream had started (P1.10)",
            Self::RateLimited => "a refusal with 429 before the stream started (P1.10)",
        }
    }
}

// ------------------------------------------------------------- the fixtures

/// One fixture: the bytes, and what a correct adapter must make of them.
pub enum Fixture {
    /// The transport plays `body`, and the adapter must produce `expected`.
    Turn {
        /// The wire bytes, exactly as the provider sends them.
        body: String,
        /// The normalised turn.
        expected: Completion,
    },
    /// The transport plays `body`, and the stream must fail with `status` after
    /// carrying `text`.
    MidStream {
        /// The wire bytes.
        body: String,
        /// The status the provider would have sent.
        status: u16,
        /// The text that arrived before the failure.
        text: String,
    },
    /// The transport refuses before the first frame.
    Refusal(Error),
}

/// What a provider does with one quirk.
pub enum Cell {
    /// A recording, and the proof that the adapter handles it.
    Proven(Fixture),
    /// The protocol cannot produce this shape, and here is why.
    NotApplicable(&'static str),
    /// Nobody has a recording. A task, not a fact.
    Uncovered,
}

// ------------------------------------------------------------ the providers

/// How a provider's wire shapes one tool call.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Calls {
    /// Whether the wire carries a call id with every tool call.
    pub ids: bool,
    /// Whether the provider closes each call before opening the next.
    pub serialises: bool,
    /// Whether a zero-parameter call omits `arguments` rather than sending null.
    pub omits_arguments: bool,
}

/// How a provider's stream keeps itself alive and ends a turn.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Stream {
    /// Whether the stream says `stop` after carrying tool calls.
    pub lies_about_stop: bool,
    /// Whether the provider sends keepalives and empty deltas.
    pub keepalives: bool,
}

/// One row of the matrix.
pub struct Provider {
    /// The name `docs/providers.md` uses.
    pub name: &'static str,
    /// The wire format its adapter speaks.
    pub protocol: Protocol,
    /// What a reader needs to know to interpret the row.
    pub note: &'static str,
    /// How the wire shapes a tool call.
    pub calls: Calls,
    /// Whether the provider reports a reasoning count at all.
    pub reports_reasoning: bool,
    /// The reasoning control the provider's wire offers.
    ///
    /// A response body proves how a provider *reports* reasoning, not which
    /// control it takes, so the control is a declared fact of this record and
    /// the published row must repeat it. `[OI]` takes an effort, the messages
    /// protocol a budget, and a provider with no control is `None` - in which
    /// case `reports_reasoning` is false as well. A row that disagreed with
    /// this field would be a measurement the fixtures do not support.
    pub reasoning: Reasoning,
    /// Which cache field names the provider uses.
    pub cache: CacheShape,
    /// How the stream keeps itself alive and ends a turn.
    pub stream: Stream,
    /// Whether the provider reports a cache figure twice.
    pub double_counts_cache: bool,
}

/// How a provider reports its cache counters.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum CacheShape {
    /// It reports none at all.
    None,
    /// `prompt_tokens_details.cached_tokens`, the [OI] shape.
    Details,
    /// `prompt_cache_hit_tokens` and `prompt_cache_miss_tokens`.
    DeepSeek,
    /// `cache_read_input_tokens` and `cache_creation_input_tokens`, which are
    /// outside this protocol's `input_tokens` and are added back in at the edge.
    Explicit,
    /// `cachedContentTokenCount`, Gemini's implicit cache report.
    Implicit,
}

impl CacheShape {
    /// The capability value this shape measures.
    ///
    /// The two counter shapes - `Details` and `DeepSeek` - are figures the
    /// provider keeps and reports itself, so both are `Automatic`. `Explicit`
    /// is a region the caller marks, and `None` is silence.
    pub const fn reporting(self) -> CacheReporting {
        match self {
            Self::None => CacheReporting::None,
            Self::Details | Self::DeepSeek => CacheReporting::Automatic,
            Self::Explicit => CacheReporting::Explicit,
            Self::Implicit => CacheReporting::Implicit,
        }
    }
}

/// The seven rows of `docs/providers.md`, in the order the document lists them.
pub const PROVIDERS: &[Provider] = &[
    Provider {
        name: "[OI]",
        protocol: Protocol::ChatCompletions,
        note: "the reference implementation",
        calls: Calls {
            ids: true,
            serialises: true,
            omits_arguments: true,
        },
        reports_reasoning: true,
        reasoning: Reasoning::Effort,
        cache: CacheShape::Details,
        stream: Stream {
            lies_about_stop: true,
            keepalives: true,
        },
        double_counts_cache: false,
    },
    Provider {
        name: "Anthropic",
        protocol: Protocol::Messages,
        note: "messages protocol, explicit cache markers",
        calls: Calls {
            ids: true,
            serialises: false,
            omits_arguments: true,
        },
        reports_reasoning: true,
        reasoning: Reasoning::Budget,
        cache: CacheShape::Explicit,
        stream: Stream {
            lies_about_stop: false,
            keepalives: true,
        },
        double_counts_cache: false,
    },
    Provider {
        name: "Gemini",
        protocol: Protocol::Gemini,
        note: "native Gemini generateContent adapter",
        calls: Calls {
            ids: false,
            serialises: true,
            omits_arguments: true,
        },
        reports_reasoning: true,
        reasoning: Reasoning::Budget,
        cache: CacheShape::Implicit,
        stream: Stream {
            lies_about_stop: true,
            keepalives: true,
        },
        double_counts_cache: false,
    },
    Provider {
        name: "DeepSeek",
        protocol: Protocol::ChatCompletions,
        note: "[OI]-compatible, cache hit and miss fields",
        calls: Calls {
            ids: true,
            serialises: true,
            omits_arguments: true,
        },
        reports_reasoning: false,
        reasoning: Reasoning::None,
        cache: CacheShape::DeepSeek,
        stream: Stream {
            lies_about_stop: true,
            keepalives: true,
        },
        double_counts_cache: true,
    },
    Provider {
        name: "vLLM",
        protocol: Protocol::ChatCompletions,
        note: "[OI]-compatible, null arguments, no cache reporting",
        calls: Calls {
            ids: true,
            serialises: true,
            omits_arguments: false,
        },
        reports_reasoning: false,
        reasoning: Reasoning::None,
        cache: CacheShape::None,
        stream: Stream {
            lies_about_stop: true,
            keepalives: true,
        },
        double_counts_cache: false,
    },
    Provider {
        name: "Ollama",
        protocol: Protocol::ChatCompletions,
        note: "[OI]-compatible, tool ids are names",
        calls: Calls {
            ids: false,
            serialises: false,
            omits_arguments: true,
        },
        reports_reasoning: false,
        reasoning: Reasoning::None,
        cache: CacheShape::None,
        stream: Stream {
            lies_about_stop: true,
            keepalives: true,
        },
        double_counts_cache: false,
    },
    Provider {
        name: "llama.cpp",
        protocol: Protocol::ChatCompletions,
        note: "[OI]-compatible, no parallel tools",
        calls: Calls {
            ids: true,
            // The note and `docs/providers.md` say this provider has no
            // parallel tools, so it cannot have a `serial` recording: a fixture
            // that showed two calls in one turn would contradict the fact this
            // row declares.
            serialises: false,
            omits_arguments: true,
        },
        reports_reasoning: false,
        reasoning: Reasoning::None,
        cache: CacheShape::None,
        stream: Stream {
            lies_about_stop: true,
            keepalives: true,
        },
        double_counts_cache: false,
    },
];

impl Provider {
    /// Whether this build has an adapter that can speak this provider's
    /// protocol.
    pub const fn has_adapter(&self) -> bool {
        matches!(
            self.protocol,
            Protocol::ChatCompletions | Protocol::Responses | Protocol::Messages | Protocol::Gemini
        )
    }

    /// The fixture this provider has for `quirk`.
    pub fn cell(&self, quirk: Quirk) -> Cell {
        if !self.has_adapter() {
            return Cell::Uncovered;
        }
        match self.protocol {
            Protocol::Messages => messages_cell(self, quirk),
            Protocol::Gemini => gemini_cell(self, quirk),
            Protocol::ChatCompletions | Protocol::Responses => chat_cell(self, quirk),
        }
    }

    /// The real adapter, over a transport scripted with `fixture`.
    pub fn adapter(&self, fixture: &Fixture) -> Adapter {
        let transport = match fixture {
            Fixture::Refusal(error) => {
                ScriptedTransport::new(vec![Scripted::refuse(error.clone())])
            }
            Fixture::Turn { body, .. } | Fixture::MidStream { body, .. } => {
                ScriptedTransport::once(body.clone())
            }
        };
        match self.protocol {
            Protocol::Messages => Adapter::Messages(AnthropicProvider::new(
                transport,
                BASE_URL,
                CapabilityTable::new()
                    .with(MODEL, replen_base::replen_provider::anthropic::capability()),
            )),
            Protocol::Gemini => Adapter::Gemini(GeminiProvider::new(
                transport,
                BASE_URL,
                CapabilityTable::new()
                    .with(MODEL, replen_base::replen_provider::gemini::capability()),
            )),
            Protocol::ChatCompletions | Protocol::Responses => Adapter::Chat(
                CompatibleProvider::new(
                    transport,
                    BASE_URL,
                    CapabilityTable::new().with(MODEL, Capability::reference()),
                )
                .with_name(self.name),
            ),
        }
    }
}

/// The two adapters, behind one trait, so a fixture is run the same way whatever
/// protocol it speaks.
pub enum Adapter {
    /// The [OI] spectrum.
    Chat(CompatibleProvider<ScriptedTransport>),
    /// The messages protocol.
    Messages(AnthropicProvider<ScriptedTransport>),
    /// The Gemini native protocol.
    Gemini(GeminiProvider<ScriptedTransport>),
}

impl ProviderTrait for Adapter {
    fn capabilities(&self, model: &str) -> Result<Capability, Error> {
        match self {
            Self::Chat(provider) => provider.capabilities(model),
            Self::Messages(provider) => provider.capabilities(model),
            Self::Gemini(provider) => provider.capabilities(model),
        }
    }

    fn stream(
        &self,
        request: &replen_base::replen_provider::CompletionRequest,
    ) -> Result<EventStream, Error> {
        match self {
            Self::Chat(provider) => provider.stream(request),
            Self::Messages(provider) => provider.stream(request),
            Self::Gemini(provider) => provider.stream(request),
        }
    }
}

// ------------------------------------------------------------------ helpers

/// The tools every fixture's request offers, so a call in a body names one that
/// the adapter was shown.
pub fn tools() -> Vec<ToolDefinition> {
    vec![
        ToolDefinition::new("repl", "run python in the kernel"),
        ToolDefinition::new("list_files", "list the files in the workspace"),
        ToolDefinition::new("write_file", "write a file"),
    ]
}

/// A JSON string literal holding `text`, ready to embed in a body.
fn quoted(text: &str) -> String {
    serde_json::Value::String(text.to_owned()).to_string()
}

/// A turn with `text`, ending in `end`.
pub fn answer(text: &str, end: TurnEnd) -> Completion {
    Completion {
        text: text.to_owned(),
        end,
        ..Completion::empty()
    }
}

/// A turn that was cut off: `end`, and `truncated` set.
///
/// The flag is the typed fact the loop acts on, so a fixture that expects a
/// truncation has to say so rather than rely on the end reason alone.
pub fn truncated(end: TurnEnd) -> Completion {
    Completion {
        end,
        truncated: true,
        ..Completion::empty()
    }
}

/// A turn carrying one call and nothing else.
fn one_call(id: &str, name: &str, arguments: &str, end: TurnEnd) -> Completion {
    Completion {
        tool_calls: vec![ToolCall::new(id, name, arguments)],
        end,
        ..Completion::empty()
    }
}

/// The usage a fixture's body reported, in the harness's shape.
const fn usage(input: u64, output: u64, reasoning: u64, cache_read: u64) -> Usage {
    Usage {
        input,
        output,
        reasoning,
        cache_read,
        ..Usage::ZERO
    }
}

// ------------------------------------------------------------- chat bodies

/// One `data:` line, terminated the way SSE requires.
fn chat(data: &str) -> String {
    ["data: ", data, "\n\n"].concat()
}

/// A text delta.
fn chat_text(text: &str) -> String {
    chat(
        &[
            "{\"choices\":[{\"index\":0,\"delta\":{\"content\":",
            &quoted(text),
            "}}]}",
        ]
        .concat(),
    )
}

/// A tool call, opened and complete in one delta.
fn chat_call(index: u32, id: Option<&str>, name: &str, arguments: &str) -> String {
    chat(
        &[
            "{\"choices\":[{\"index\":0,\"delta\":{\"tool_calls\":[{\"index\":",
            &index.to_string(),
            ",",
            &id.map_or_else(String::new, |id| ["\"id\":", &quoted(id), ","].concat()),
            "\"function\":{\"name\":",
            &quoted(name),
            ",\"arguments\":",
            &quoted(arguments),
            "}}]},\"finish_reason\":null}]}",
        ]
        .concat(),
    )
}

/// A fragment of one call's arguments.
fn chat_arguments(index: u32, id: Option<&str>, fragment: &str) -> String {
    chat(
        &[
            "{\"choices\":[{\"index\":0,\"delta\":{\"tool_calls\":[{\"index\":",
            &index.to_string(),
            ",",
            &id.map_or_else(String::new, |id| ["\"id\":", &quoted(id), ","].concat()),
            "\"function\":{\"arguments\":",
            &quoted(fragment),
            "}}]},\"finish_reason\":null}]}",
        ]
        .concat(),
    )
}

/// A tool call whose `arguments` member is absent entirely.
fn chat_call_bare(index: u32, id: Option<&str>, name: &str) -> String {
    chat(
        &[
            "{\"choices\":[{\"index\":0,\"delta\":{\"tool_calls\":[{\"index\":",
            &index.to_string(),
            ",",
            &id.map_or_else(String::new, |id| ["\"id\":", &quoted(id), ","].concat()),
            "\"function\":{\"name\":",
            &quoted(name),
            "}}]},\"finish_reason\":null}]}",
        ]
        .concat(),
    )
}

/// A tool call whose `arguments` member is `raw`, which is `null` in the shape
/// this exists for.
fn chat_call_with(index: u32, id: Option<&str>, name: &str, raw: &str) -> String {
    chat(
        &[
            "{\"choices\":[{\"index\":0,\"delta\":{\"tool_calls\":[{\"index\":",
            &index.to_string(),
            ",",
            &id.map_or_else(String::new, |id| ["\"id\":", &quoted(id), ","].concat()),
            "\"function\":{\"name\":",
            &quoted(name),
            ",\"arguments\":",
            raw,
            "}}]},\"finish_reason\":null}]}",
        ]
        .concat(),
    )
}

/// The chunk that names the finish reason.
fn chat_finish(reason: &str) -> String {
    chat(
        &[
            "{\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":",
            &quoted(reason),
            "}]}",
        ]
        .concat(),
    )
}

/// The usage trailer, with `fields` as the members of the `usage` object.
fn chat_usage(fields: &str) -> String {
    chat(&["{\"choices\":[],\"usage\":{", fields, "}}"].concat())
}

/// The sentinel every chat stream ends with.
const CHAT_DONE: &str = "data: [DONE]\n\n";

/// A whole chat body from its lines.
fn chat_body(lines: &[String]) -> String {
    let mut body = String::new();
    for line in lines {
        body.push_str(line);
    }
    body.push_str(CHAT_DONE);
    body
}

/// The cache members a chat provider puts in its usage object.
const fn chat_cache_fields(provider: &Provider) -> &'static str {
    match provider.cache {
        // The messages protocol is the only explicit one, and it never reaches
        // this function; the `None` arm shares the empty answer.
        CacheShape::None | CacheShape::Explicit | CacheShape::Implicit => "",
        CacheShape::Details => ",\"prompt_tokens_details\":{\"cached_tokens\":64}",
        CacheShape::DeepSeek => ",\"prompt_cache_hit_tokens\":64,\"prompt_cache_miss_tokens\":36",
    }
}

// --------------------------------------------------------- messages bodies

/// One named SSE event, which is how the messages protocol frames everything.
fn named(event: &str, data: &str) -> String {
    ["event: ", event, "\ndata: ", data, "\n\n"].concat()
}

/// The opening event, carrying the prompt counts.
fn msg_start(usage: &str) -> String {
    named(
        "message_start",
        &[
            "{\"type\":\"message_start\",\"message\":{\"id\":\"msg_1\",\"usage\":{",
            usage,
            "}}}",
        ]
        .concat(),
    )
}

/// A `tool_use` block, which is the messages protocol's way of opening a call.
fn msg_tool_start(index: u32, id: &str, name: &str) -> String {
    named(
        "content_block_start",
        &[
            "{\"type\":\"content_block_start\",\"index\":",
            &index.to_string(),
            ",\"content_block\":{\"type\":\"tool_use\",\"id\":",
            &quoted(id),
            ",\"name\":",
            &quoted(name),
            ",\"input\":{}}}",
        ]
        .concat(),
    )
}

/// A fragment of one call's arguments.
fn msg_arguments(index: u32, fragment: &str) -> String {
    named(
        "content_block_delta",
        &[
            "{\"type\":\"content_block_delta\",\"index\":",
            &index.to_string(),
            ",\"delta\":{\"type\":\"input_json_delta\",\"partial_json\":",
            &quoted(fragment),
            "}}",
        ]
        .concat(),
    )
}

/// A text fragment.
fn msg_text(index: u32, text: &str) -> String {
    named(
        "content_block_delta",
        &[
            "{\"type\":\"content_block_delta\",\"index\":",
            &index.to_string(),
            ",\"delta\":{\"type\":\"text_delta\",\"text\":",
            &quoted(text),
            "}}",
        ]
        .concat(),
    )
}

/// The end of a content block.
fn msg_block_stop(index: u32) -> String {
    named(
        "content_block_stop",
        &[
            "{\"type\":\"content_block_stop\",\"index\":",
            &index.to_string(),
            "}",
        ]
        .concat(),
    )
}

/// The closing event: the stop reason and the output count.
fn msg_delta(stop_reason: &str, output_tokens: u64) -> String {
    named(
        "message_delta",
        &[
            "{\"type\":\"message_delta\",\"delta\":{\"stop_reason\":",
            &quoted(stop_reason),
            "},\"usage\":{\"output_tokens\":",
            &output_tokens.to_string(),
            "}}",
        ]
        .concat(),
    )
}

/// The terminal event.
const MSG_STOP: &str = "event: message_stop\ndata: {\"type\":\"message_stop\"}\n\n";

/// A whole messages body from its lines.
fn msg_body(lines: &[String]) -> String {
    let mut body = String::new();
    for line in lines {
        body.push_str(line);
    }
    body.push_str(MSG_STOP);
    body
}

// --------------------------------------------------------------- the cells

/// The [OI] spectrum's fixtures.
fn chat_cell(provider: &Provider, quirk: Quirk) -> Cell {
    match quirk {
        Quirk::StopReasonAfterToolCalls
        | Quirk::ToolIdentifiedByName
        | Quirk::SerializedParallelCalls => chat_tool_shape_cell(provider, quirk),
        Quirk::MissingToolArguments | Quirk::NullToolArguments | Quirk::TruncatedArguments => {
            chat_arguments_cell(provider, quirk)
        }
        Quirk::ReasoningInsideOutput | Quirk::ReasoningSeparate => {
            chat_reasoning_cell(provider, quirk)
        }
        Quirk::CacheReported | Quirk::CacheUnreported | Quirk::CacheDoubleCounted => {
            chat_cache_cell(provider, quirk)
        }
        Quirk::KeepAliveAndEmptyDelta | Quirk::ErrorMidStream | Quirk::RateLimited => {
            chat_stream_cell(provider, quirk)
        }
    }
}

/// The chat wire's tool-call shapes: the stop lie, the name-keyed call and
/// the serialised pair.
fn chat_tool_shape_cell(provider: &Provider, quirk: Quirk) -> Cell {
    match quirk {
        Quirk::StopReasonAfterToolCalls => {
            if !provider.stream.lies_about_stop {
                return Cell::Uncovered;
            }
            let id = provider.calls.ids.then_some("call_1");
            let body = chat_body(&[
                chat_text("looking"),
                chat_call(0, id, "repl", "{\"code\":\"1 + 1\"}"),
                // The lie: a stream that carried a call ends with `stop`.
                chat_finish("stop"),
            ]);
            let expected = one_call(
                if provider.calls.ids { "call_1" } else { "repl" },
                "repl",
                "{\"code\":\"1 + 1\"}",
                TurnEnd::ToolCalls,
            );
            Cell::Proven(Fixture::Turn {
                body,
                expected: Completion {
                    text: String::from("looking"),
                    ..expected
                },
            })
        }
        Quirk::ToolIdentifiedByName => {
            if provider.calls.ids {
                return Cell::NotApplicable(
                    "this wire sends a call id with every tool call, so a result is \
                     never keyed by name",
                );
            }
            Cell::Proven(Fixture::Turn {
                body: chat_body(&[
                    chat_call(0, None, "repl", "{\"code\":\"2 + 2\"}"),
                    chat_finish("tool_calls"),
                ]),
                // No id on the wire: the name is the only handle, and the
                // answer has to quote it.
                expected: one_call("repl", "repl", "{\"code\":\"2 + 2\"}", TurnEnd::ToolCalls),
            })
        }
        Quirk::SerializedParallelCalls => {
            if !provider.calls.serialises {
                return Cell::Uncovered;
            }
            let id = provider.calls.ids.then_some("call_1");
            let second = provider.calls.ids.then_some("call_2");
            let body = chat_body(&[
                // The first call is closed before the second opens, although
                // the request asked for both at once.
                chat_call(0, id, "repl", "{\"code\":\"1\"}"),
                chat_call(1, second, "repl", "{\"code\":\"2\"}"),
                chat_finish("tool_calls"),
            ]);
            // With no call ids on the wire, both calls are keyed by the name,
            // which is the only handle the provider gave.
            let (first, second) = if provider.calls.ids {
                ("call_1", "call_2")
            } else {
                ("repl", "repl")
            };
            Cell::Proven(Fixture::Turn {
                body,
                expected: Completion {
                    tool_calls: vec![
                        ToolCall::new(first, "repl", "{\"code\":\"1\"}"),
                        ToolCall::new(second, "repl", "{\"code\":\"2\"}"),
                    ],
                    end: TurnEnd::ToolCalls,
                    ..Completion::empty()
                },
            })
        }
        _ => unreachable!("not a chat_cell cell: {quirk:?}"),
    }
}

/// The chat wire's argument shapes: omitted, null, and cut mid-fragment.
fn chat_arguments_cell(provider: &Provider, quirk: Quirk) -> Cell {
    match quirk {
        Quirk::MissingToolArguments => {
            if !provider.calls.omits_arguments {
                return Cell::Uncovered;
            }
            let id = provider.calls.ids.then_some("call_1");
            // The `arguments` member is absent, not empty: an empty string is a
            // different wire and a different bug.
            let body = chat_body(&[
                chat_call_bare(0, id, "list_files"),
                chat_finish("tool_calls"),
            ]);
            Cell::Proven(Fixture::Turn {
                body,
                expected: one_call(
                    if provider.calls.ids {
                        "call_1"
                    } else {
                        "list_files"
                    },
                    "list_files",
                    "{}",
                    TurnEnd::ToolCalls,
                ),
            })
        }
        Quirk::NullToolArguments => {
            if provider.calls.omits_arguments {
                // This provider omits the field rather than sending null, which
                // is the missing case above; the null shape is a different wire
                // and gets a fixture only where it is the one observed.
                return Cell::Uncovered;
            }
            Cell::Proven(Fixture::Turn {
                body: chat_body(&[
                    chat_call_with(
                        0,
                        provider.calls.ids.then_some("call_1"),
                        "list_files",
                        "null",
                    ),
                    chat_finish("tool_calls"),
                ]),
                expected: one_call("call_1", "list_files", "{}", TurnEnd::ToolCalls),
            })
        }
        Quirk::TruncatedArguments => Cell::Proven(Fixture::Turn {
            body: chat_body(&[
                // The call is named first, then its arguments stream in and
                // stop inside a string literal.
                chat_call_bare(0, provider.calls.ids.then_some("call_1"), "write_file"),
                chat_arguments(
                    0,
                    provider.calls.ids.then_some("call_1"),
                    "{\"path\": \"/tmp/x\",",
                ),
                chat_arguments(0, None, "\"contents\": \"half a fi"),
                chat_finish("length"),
            ]),
            // Nothing dispatchable: a half-written `write_file` is exactly the
            // call that must never run.
            expected: truncated(TurnEnd::Length),
        }),
        _ => unreachable!("not a chat_cell cell: {quirk:?}"),
    }
}

/// The chat wire's two reasoning readings: inside output and beside it.
fn chat_reasoning_cell(provider: &Provider, quirk: Quirk) -> Cell {
    match quirk {
        Quirk::ReasoningInsideOutput => {
            if !provider.reports_reasoning {
                return Cell::NotApplicable("this provider has no reasoning field");
            }
            Cell::Proven(Fixture::Turn {
                body: chat_body(&[
                    chat_text("thinking"),
                    chat_usage(
                        "\"prompt_tokens\":100,\"completion_tokens\":40,\
                         \"completion_tokens_details\":{\"reasoning_tokens\":10}",
                    ),
                ]),
                // Ten of forty: a subset, so the output count stays forty.
                expected: Completion {
                    text: String::from("thinking"),
                    usage: usage(100, 40, 10, 0),
                    ..Completion::empty()
                },
            })
        }
        Quirk::ReasoningSeparate => {
            if !provider.reports_reasoning {
                return Cell::NotApplicable("this provider has no reasoning field");
            }
            Cell::Proven(Fixture::Turn {
                body: chat_body(&[chat_usage(
                    "\"prompt_tokens\":100,\"completion_tokens\":30,\"reasoning_tokens\":40",
                )]),
                // Forty of thirty cannot be a subset, so the two were counted
                // apart and the total is the sum.
                //
                // The wire is synthetic on purpose: no provider in this build
                // reports a reasoning count on a field the chat adapter reads
                // separately from output, so this body exists to prove the
                // arithmetic rule rather than to record a provider. The cell is
                // `ok` because the adapter's answer is right, and
                // `docs/providers.md` says which part of it is constructed.
                expected: Completion {
                    usage: usage(100, 70, 40, 0),
                    ..Completion::empty()
                },
            })
        }
        _ => unreachable!("not a chat_cell cell: {quirk:?}"),
    }
}

/// The chat wire's cache readings: reported, silent, and reported twice.
fn chat_cache_cell(provider: &Provider, quirk: Quirk) -> Cell {
    match quirk {
        Quirk::CacheReported => match provider.cache {
            CacheShape::None => Cell::NotApplicable("this provider reports no cache fields"),
            CacheShape::Explicit | CacheShape::Implicit => {
                Cell::NotApplicable("this provider speaks another protocol")
            }
            CacheShape::Details | CacheShape::DeepSeek => Cell::Proven(Fixture::Turn {
                body: chat_body(&[
                    chat_text("cached"),
                    chat_usage(
                        &[
                            "\"prompt_tokens\":100,\"completion_tokens\":20",
                            chat_cache_fields(provider),
                        ]
                        .concat(),
                    ),
                ]),
                expected: Completion {
                    text: String::from("cached"),
                    usage: usage(100, 20, 0, 64),
                    ..Completion::empty()
                },
            }),
        },
        Quirk::CacheUnreported => match provider.cache {
            CacheShape::None => Cell::NotApplicable("this provider reports no cache fields"),
            CacheShape::Explicit | CacheShape::Implicit => Cell::NotApplicable(
                "this protocol always reports its cache counters, so a zero is a miss \
                 rather than a silence",
            ),
            CacheShape::Details | CacheShape::DeepSeek => Cell::Proven(Fixture::Turn {
                body: chat_body(&[
                    chat_text("cached"),
                    chat_usage("\"prompt_tokens\":100,\"completion_tokens\":20"),
                ]),
                // Unreported is zero, not unknown, and not invented.
                expected: Completion {
                    text: String::from("cached"),
                    usage: usage(100, 20, 0, 0),
                    ..Completion::empty()
                },
            }),
        },
        Quirk::CacheDoubleCounted => {
            if !provider.double_counts_cache {
                return Cell::Uncovered;
            }
            Cell::Proven(Fixture::Turn {
                body: chat_body(&[
                    chat_text("cached"),
                    chat_usage(
                        &[
                            "\"prompt_tokens\":100,\"completion_tokens\":20",
                            chat_cache_fields(provider),
                        ]
                        .concat(),
                    ),
                    // The same figure again, in the trailer.
                    chat_usage(chat_cache_fields(provider).trim_start_matches(',')),
                ]),
                expected: Completion {
                    text: String::from("cached"),
                    // Once. Summing the two reports would bill 128.
                    usage: usage(100, 20, 0, 64),
                    ..Completion::empty()
                },
            })
        }
        _ => unreachable!("not a chat_cell cell: {quirk:?}"),
    }
}

/// The chat wire's stream shapes: keepalives, a mid-stream error and a 429.
fn chat_stream_cell(provider: &Provider, quirk: Quirk) -> Cell {
    match quirk {
        Quirk::KeepAliveAndEmptyDelta => {
            if !provider.stream.keepalives {
                return Cell::Uncovered;
            }
            Cell::Proven(Fixture::Turn {
                body: chat_body(&[
                    String::from(": keepalive\n\n"),
                    chat("{\"choices\":[{\"index\":0,\"delta\":{\"content\":\"\"}}]}"),
                    String::from("\n\n"),
                    chat_text("hello"),
                    String::from(": ping\n\n"),
                    chat_finish("stop"),
                ]),
                expected: answer("hello", TurnEnd::Answer),
            })
        }
        Quirk::ErrorMidStream => Cell::Proven(Fixture::MidStream {
            body: [
                chat_text("half an ans"),
                chat("{\"error\":{\"message\":\"upstream reset\",\"code\":500}}"),
            ]
            .concat(),
            status: 500,
            text: String::from("half an ans"),
        }),
        Quirk::RateLimited => Cell::Proven(Fixture::Refusal(Error::RateLimited {
            retry_after: Some(std::time::Duration::from_secs(2)),
        })),
        _ => unreachable!("not a chat_cell cell: {quirk:?}"),
    }
}

/// The Gemini native protocol's fixtures.
fn gemini_cell(_provider: &Provider, quirk: Quirk) -> Cell {
    match quirk {
        Quirk::StopReasonAfterToolCalls
        | Quirk::ToolIdentifiedByName
        | Quirk::SerializedParallelCalls
        | Quirk::MissingToolArguments
        | Quirk::NullToolArguments
        | Quirk::TruncatedArguments => gemini_tool_cell(quirk),
        Quirk::ReasoningInsideOutput | Quirk::ReasoningSeparate => gemini_reasoning_cell(quirk),
        Quirk::CacheReported | Quirk::CacheUnreported | Quirk::CacheDoubleCounted => {
            gemini_cache_cell(quirk)
        }
        Quirk::KeepAliveAndEmptyDelta => Cell::Proven(Fixture::Turn {
            body: [
                String::from(": keepalive\n\n"),
                gemini_event(&gemini_text("hello")),
                gemini_event(&gemini_finish(gemini_text(""), "STOP")),
            ]
            .concat(),
            expected: answer("hello", TurnEnd::Answer),
        }),
        Quirk::ErrorMidStream => Cell::Proven(Fixture::MidStream {
            body: [
                gemini_event(&gemini_text("half an ans")),
                gemini_event(&json!({"error":{"code":500,"message":"upstream reset"}})),
            ]
            .concat(),
            status: 500,
            text: String::from("half an ans"),
        }),
        Quirk::RateLimited => Cell::Proven(Fixture::Refusal(Error::RateLimited {
            retry_after: Some(std::time::Duration::from_secs(2)),
        })),
    }
}

/// One Gemini SSE frame for a payload.
fn gemini_event(json: &Value) -> String {
    format!("data: {json}\n\n")
}

/// One Gemini text part.
fn gemini_text(value: &str) -> Value {
    json!({"candidates":[{"content":{"role":"model","parts":[{"text":value}]}}]})
}

/// One Gemini function-call part.
fn gemini_call(name: &str, args: Option<Value>) -> Value {
    let mut function = serde_json::Map::new();
    function.insert(String::from("name"), json!(name));
    if let Some(args) = args {
        function.insert(String::from("args"), args);
    }
    json!({"candidates":[{"content":{"role":"model","parts":[{"functionCall":Value::Object(function)}]}}]})
}

/// The body with a finish reason on its first candidate.
fn gemini_finish(mut body: Value, reason: &str) -> Value {
    if let Some(candidate) = body
        .get_mut("candidates")
        .and_then(Value::as_array_mut)
        .and_then(|items| items.first_mut())
    {
        candidate["finishReason"] = json!(reason);
    }
    body
}

/// The Gemini tool-call fixtures.
fn gemini_tool_cell(quirk: Quirk) -> Cell {
    match quirk {
        Quirk::StopReasonAfterToolCalls => Cell::Proven(Fixture::Turn {
            body: [
                gemini_event(&gemini_text("looking")),
                gemini_event(&gemini_finish(
                    gemini_call("repl", Some(json!({"code":"1 + 1"}))),
                    "STOP",
                )),
            ]
            .concat(),
            expected: Completion {
                text: String::from("looking"),
                ..one_call("repl", "repl", "{\"code\":\"1 + 1\"}", TurnEnd::ToolCalls)
            },
        }),
        Quirk::ToolIdentifiedByName => Cell::Proven(Fixture::Turn {
            body: gemini_event(&gemini_finish(
                gemini_call("repl", Some(json!({"code":"2 + 2"}))),
                "STOP",
            )),
            expected: one_call("repl", "repl", "{\"code\":\"2 + 2\"}", TurnEnd::ToolCalls),
        }),
        Quirk::SerializedParallelCalls => Cell::Proven(Fixture::Turn {
            body: gemini_event(&gemini_finish(
                json!({"candidates":[{"content":{"role":"model","parts":[
                    {"functionCall":{"name":"repl","args":{"code":"1"}}},
                    {"functionCall":{"name":"repl","args":{"code":"2"}}}
                ]}}]}),
                "STOP",
            )),
            expected: Completion {
                tool_calls: vec![
                    ToolCall::new("repl", "repl", "{\"code\":\"1\"}"),
                    ToolCall::new("repl", "repl", "{\"code\":\"2\"}"),
                ],
                end: TurnEnd::ToolCalls,
                ..Completion::empty()
            },
        }),
        Quirk::MissingToolArguments => Cell::Proven(Fixture::Turn {
            body: gemini_event(&gemini_finish(gemini_call("list_files", None), "STOP")),
            expected: one_call("list_files", "list_files", "{}", TurnEnd::ToolCalls),
        }),
        Quirk::NullToolArguments => Cell::Proven(Fixture::Turn {
            body: gemini_event(&gemini_finish(
                gemini_call("list_files", Some(Value::Null)),
                "STOP",
            )),
            expected: one_call("list_files", "list_files", "{}", TurnEnd::ToolCalls),
        }),
        Quirk::TruncatedArguments => Cell::NotApplicable(
            "Gemini functionCall args arrive as one JSON object, not fragmented deltas",
        ),
        _ => unreachable!("not a Gemini tool cell: {quirk:?}"),
    }
}

/// The Gemini reasoning fixtures.
fn gemini_reasoning_cell(quirk: Quirk) -> Cell {
    match quirk {
        Quirk::ReasoningInsideOutput => {
            let mut body = gemini_finish(gemini_text("thinking"), "STOP");
            body["usageMetadata"] = json!({
                "promptTokenCount": 100,
                "candidatesTokenCount": 40,
                "thoughtsTokenCount": 10
            });
            Cell::Proven(Fixture::Turn {
                body: gemini_event(&body),
                expected: Completion {
                    text: String::from("thinking"),
                    usage: usage(100, 40, 10, 0),
                    ..Completion::empty()
                },
            })
        }
        Quirk::ReasoningSeparate => {
            let mut body = gemini_finish(gemini_text(""), "STOP");
            body["usageMetadata"] = json!({
                "promptTokenCount": 100,
                "candidatesTokenCount": 30,
                "thoughtsTokenCount": 40
            });
            Cell::Proven(Fixture::Turn {
                body: gemini_event(&body),
                expected: Completion {
                    usage: usage(100, 70, 40, 0),
                    ..Completion::empty()
                },
            })
        }
        _ => unreachable!("not a Gemini reasoning cell: {quirk:?}"),
    }
}

/// The Gemini cache-accounting fixtures.
fn gemini_cache_cell(quirk: Quirk) -> Cell {
    match quirk {
        Quirk::CacheReported => {
            let mut body = gemini_finish(gemini_text("cached"), "STOP");
            body["usageMetadata"] = json!({
                "promptTokenCount": 100,
                "candidatesTokenCount": 20,
                "cachedContentTokenCount": 64
            });
            Cell::Proven(Fixture::Turn {
                body: gemini_event(&body),
                expected: Completion {
                    text: String::from("cached"),
                    usage: usage(100, 20, 0, 64),
                    ..Completion::empty()
                },
            })
        }
        Quirk::CacheUnreported => {
            let mut body = gemini_finish(gemini_text("cached"), "STOP");
            body["usageMetadata"] = json!({
                "promptTokenCount": 100,
                "candidatesTokenCount": 20
            });
            Cell::Proven(Fixture::Turn {
                body: gemini_event(&body),
                expected: Completion {
                    text: String::from("cached"),
                    usage: usage(100, 20, 0, 0),
                    ..Completion::empty()
                },
            })
        }
        Quirk::CacheDoubleCounted => Cell::Uncovered,
        _ => unreachable!("not a Gemini cache cell: {quirk:?}"),
    }
}

/// The messages protocol's fixtures.
fn messages_cell(provider: &Provider, quirk: Quirk) -> Cell {
    match quirk {
        Quirk::StopReasonAfterToolCalls
        | Quirk::MissingToolArguments
        | Quirk::NullToolArguments
        | Quirk::ToolIdentifiedByName
        | Quirk::SerializedParallelCalls
        | Quirk::TruncatedArguments => messages_tool_cell(provider, quirk),
        Quirk::ReasoningInsideOutput | Quirk::ReasoningSeparate => {
            messages_reasoning_cell(provider, quirk)
        }
        Quirk::CacheReported | Quirk::CacheUnreported | Quirk::CacheDoubleCounted => {
            messages_cache_cell(provider, quirk)
        }
        Quirk::KeepAliveAndEmptyDelta | Quirk::ErrorMidStream | Quirk::RateLimited => {
            messages_stream_cell(provider, quirk)
        }
    }
}

/// The messages protocol's tool shapes: the shapes it declares and the
/// ones it cannot express.
fn messages_tool_cell(_provider: &Provider, quirk: Quirk) -> Cell {
    match quirk {
        Quirk::StopReasonAfterToolCalls => {
            // The messages protocol names the turn's purpose in its stop
            // reason, so it cannot say `end_turn` after carrying a call without
            // being wrong in a way the protocol forbids.
            Cell::NotApplicable("this protocol reports `tool_use`, not a lie, for a tool turn")
        }
        Quirk::MissingToolArguments => Cell::Proven(Fixture::Turn {
            body: msg_body(&[
                msg_start(""),
                msg_tool_start(1, "toolu_1", "list_files"),
                msg_block_stop(1),
                msg_delta("tool_use", 0),
            ]),
            expected: one_call("toolu_1", "list_files", "{}", TurnEnd::ToolCalls),
        }),
        Quirk::NullToolArguments => Cell::Proven(Fixture::Turn {
            body: msg_body(&[
                msg_start(""),
                msg_tool_start(1, "toolu_1", "list_files"),
                msg_arguments(1, "null"),
                msg_block_stop(1),
                msg_delta("tool_use", 0),
            ]),
            expected: one_call("toolu_1", "list_files", "{}", TurnEnd::ToolCalls),
        }),
        Quirk::ToolIdentifiedByName => Cell::NotApplicable(
            "this wire sends a `tool_use` id with every call, so a result is never \
             keyed by name",
        ),
        Quirk::SerializedParallelCalls => Cell::NotApplicable(
            "this protocol has no notion of parallel calls to serialise: each block is \
             closed before the next opens by construction",
        ),
        Quirk::TruncatedArguments => Cell::Proven(Fixture::Turn {
            body: msg_body(&[
                msg_start(""),
                msg_tool_start(1, "toolu_1", "write_file"),
                msg_arguments(1, "{\"path\": \"/tmp/x\","),
                msg_arguments(1, "\"contents\": \"half a fi"),
                msg_delta("max_tokens", 0),
            ]),
            expected: truncated(TurnEnd::Length),
        }),
        _ => unreachable!("not a messages_cell cell: {quirk:?}"),
    }
}

/// The messages protocol's two reasoning readings: a thinking block and a
/// separate count.
fn messages_reasoning_cell(provider: &Provider, quirk: Quirk) -> Cell {
    match quirk {
        Quirk::ReasoningInsideOutput => {
            if !provider.reports_reasoning {
                return Cell::NotApplicable("this provider has no reasoning field");
            }
            Cell::Proven(Fixture::Turn {
                body: msg_body(&[
                    // Thinking is a block, and its text is not the answer.
                    named(
                        "content_block_start",
                        "{\"type\":\"content_block_start\",\"index\":0,\
                         \"content_block\":{\"type\":\"thinking\",\"thinking\":\"\"}}",
                    ),
                    named(
                        "content_block_delta",
                        "{\"type\":\"content_block_delta\",\"index\":0,\
                         \"delta\":{\"type\":\"thinking_delta\",\"thinking\":\"secret\"}}",
                    ),
                    msg_block_stop(0),
                    msg_start("\"input_tokens\":10,\"output_tokens\":30,\"thinking_tokens\":10"),
                    msg_text(1, "thinking"),
                    msg_delta("end_turn", 30),
                ]),
                expected: Completion {
                    // The thinking block is preserved as opaque continuation
                    // state, never merged into answer text.
                    text: String::from("thinking"),
                    reasoning: vec![ReasoningBlock {
                        kind: String::from("thinking"),
                        text: String::from("secret"),
                        signature: String::new(),
                    }],
                    usage: usage(10, 30, 10, 0),
                    ..Completion::empty()
                },
            })
        }
        Quirk::ReasoningSeparate => {
            if !provider.reports_reasoning {
                return Cell::NotApplicable("this provider has no reasoning field");
            }
            Cell::Proven(Fixture::Turn {
                body: msg_body(&[
                    msg_start("\"input_tokens\":10,\"output_tokens\":5,\"thinking_tokens\":40"),
                    msg_text(0, "thinking"),
                    msg_delta("end_turn", 5),
                ]),
                // More thinking than output cannot be a subset, so the two were
                // counted apart.
                expected: Completion {
                    text: String::from("thinking"),
                    usage: usage(10, 45, 40, 0),
                    ..Completion::empty()
                },
            })
        }
        _ => unreachable!("not a messages_cell cell: {quirk:?}"),
    }
}

/// The messages protocol's cache shapes: read and created counters, and the
/// silences it does not have.
fn messages_cache_cell(_provider: &Provider, quirk: Quirk) -> Cell {
    match quirk {
        Quirk::CacheReported => Cell::Proven(Fixture::Turn {
            body: msg_body(&[
                // This protocol's `input_tokens` excludes the cached part, and
                // the decoder adds it back in at the edge.
                msg_start(
                    "\"input_tokens\":36,\"output_tokens\":1,\
                     \"cache_read_input_tokens\":64,\"cache_creation_input_tokens\":0",
                ),
                msg_text(0, "cached"),
                msg_delta("end_turn", 20),
            ]),
            expected: Completion {
                text: String::from("cached"),
                usage: usage(100, 20, 0, 64),
                ..Completion::empty()
            },
        }),
        Quirk::CacheUnreported => Cell::NotApplicable(
            "this protocol always reports its cache counters, so a zero is a miss \
             rather than a silence",
        ),
        Quirk::CacheDoubleCounted => Cell::Uncovered,
        _ => unreachable!("not a messages_cell cell: {quirk:?}"),
    }
}

/// The messages protocol's stream shapes: keepalives, a mid-stream error and
/// a 429.
fn messages_stream_cell(_provider: &Provider, quirk: Quirk) -> Cell {
    match quirk {
        Quirk::KeepAliveAndEmptyDelta => Cell::Proven(Fixture::Turn {
            body: msg_body(&[
                named("ping", "{\"type\":\"ping\"}"),
                String::from(": keepalive\n\n"),
                msg_start("\"input_tokens\":10,\"output_tokens\":1"),
                msg_text(0, "hello"),
                named("ping", "{\"type\":\"ping\"}"),
                msg_delta("end_turn", 5),
            ]),
            expected: Completion {
                text: String::from("hello"),
                usage: usage(10, 5, 0, 0),
                ..Completion::empty()
            },
        }),
        Quirk::ErrorMidStream => Cell::Proven(Fixture::MidStream {
            body: [
                msg_start("\"input_tokens\":10,\"output_tokens\":1"),
                msg_text(0, "half an ans"),
                named(
                    "error",
                    "{\"type\":\"error\",\"error\":{\"type\":\"overloaded_error\",\
                     \"message\":\"upstream reset\"}}",
                ),
            ]
            .concat(),
            // The API has a status of its own for an overloaded deployment, and
            // it is not a 500.
            status: 529,
            text: String::from("half an ans"),
        }),
        Quirk::RateLimited => Cell::Proven(Fixture::Refusal(Error::RateLimited {
            retry_after: Some(std::time::Duration::from_secs(2)),
        })),
        _ => unreachable!("not a messages_cell cell: {quirk:?}"),
    }
}
