//! The Anthropic adapter: the messages protocol, and nothing else.
//!
//! `SPEC.md` section 7.1 gives Anthropic one row: protocol `messages`, streaming
//! tools, reasoning by budget, and cache reporting that is *explicit* - the
//! caller marks the cached region, the provider does not guess it. That row is
//! what this file adds to the `OI` adapter, and it adds only the parts that
//! cannot be expressed as an `OI` dialect:
//!
//! - a third wire module under the crate's private wire layer, which owns every
//!   field name: `content_block_delta`, `tool_use`, `input_json_delta`,
//!   `thinking`, `cache_control`, `cache_read_input_tokens`;
//! - the one header the API requires on every request, `anthropic-version`;
//! - the protocol's own pre-flight checks, which live in that wire module
//!   because they are the API's limits: four cache markers, and a thinking
//!   budget that fits inside the output limit.
//!
//! Everything else is the adapter that already exists. The capability check, the
//! refusal mapping, the transport and the turn builder are the same code, which
//! is the point: a second provider is a second *protocol*, not a second trait, a
//! second stream loop or a second set of quirks.
//!
//! # The boundaries come from the compiler
//!
//! This adapter never invents a `cache_control`. It reads
//! [`crate::replen_provider::CompletionRequest::cache_breakpoints`], which the context compiler
//! filled in, and puts a marker on the block each boundary names. The plan the
//! compiler hands it is the stable boundary, a rolling boundary at the last
//! transcript message, and older anchors when the lookback needs them; the
//! adapter emits every one, because on this protocol a marker is the only
//! place a cache entry is written and its lookback is the only way one is read.
//! A request with no boundaries sends no marker; a request with five is
//! refused before the transport is asked. Both are the same rule: where the
//! cache ends is the caller's decision, and an adapter that guessed would
//! cache a region that changes every turn - a cache write billed at the write
//! rate, for nothing.
//!
//! This protocol reports explicit cache fields, so
//! [`crate::replen_provider::Capability::cache_control`] answers
//! [`crate::replen_provider::request::CacheControl::Markers`] for it. That is a read of the
//! model's record, not a branch on the provider's name.
//!
//! # Reasoning
//!
//! The effort setting becomes `thinking.budget_tokens`, and the budget is the
//! number recorded separately from output. This protocol bills thinking inside
//! `output_tokens` and reports no separate count, so
//! [`crate::replen_provider::Usage::reasoning`] stays zero rather than a guess; see
//! `crate::replen_provider::wire`'s anthropic module for the whole of that argument.

use crate::replen_provider::adapter::CompatibleProvider;
use crate::replen_provider::capability::{
    CacheReporting, Capability, CapabilityTable, Reasoning, ToolSupport,
};
use crate::replen_provider::error::Error;
use crate::replen_provider::protocol::Protocol;
use crate::replen_provider::provider::Provider;
use crate::replen_provider::request::CompletionRequest;
use crate::replen_provider::stream::EventStream;
use crate::replen_provider::transport::Transport;

/// The API version every request declares.
///
/// The messages API versions itself through a header, and a request without one
/// is refused, so the adapter sends it rather than asking a caller to know it.
pub const API_VERSION: &str = "2023-06-01";

/// A capability record for a messages-protocol model.
///
/// A *shape*, not a measurement, exactly as [`Capability::reference`] is: the
/// cells that are this provider's own are the two the design names in its row -
/// reasoning by budget, and explicit cache markers - and the two it does not
/// have, a strict tool schema and a JSON-object mode. `P1.3`'s catalog replaces
/// this with a measured record per model; until then, a test and a caller both
/// need one place that says what the messages protocol can do.
#[must_use]
pub const fn capability() -> Capability {
    Capability {
        tools: ToolSupport {
            enabled: true,
            parallel: true,
            streaming: true,
        },
        // The messages API has no strict-schema marker, so a request that
        // demands one is refused rather than sent without it.
        strict_schema: false,
        // Nor a JSON-object mode.
        json_mode: false,
        reasoning: Reasoning::Budget,
        cache: CacheReporting::Explicit,
        image_input: true,
        max_output: 16_384,
    }
}

/// The adapter for the messages protocol.
///
/// A thin, named constructor over [`CompatibleProvider`]: it fixes the protocol,
/// the name a refusal reports, and the version header, and delegates everything
/// else. The delegation is deliberate - a copied `stream` would be a second
/// place for the capability check and the refusal mapping to be written, and the
/// two would drift.
#[derive(Clone, Debug)]
pub struct AnthropicProvider<T> {
    inner: CompatibleProvider<T>,
}

impl<T> AnthropicProvider<T> {
    /// An adapter for `base_url`, speaking the messages protocol.
    ///
    /// The base URL is the API root, so `https://api.anthropic.com/v1` becomes
    /// `https://api.anthropic.com/v1/messages`. The credential is not this
    /// constructor's business: [`crate::replen_provider::AdapterKind::auth`] declares the
    /// `x-api-key` header for this kind, and the live transport sends the value
    /// a run resolved, registering it with the client's filter.
    pub fn new(transport: T, base_url: impl Into<String>, capabilities: CapabilityTable) -> Self {
        Self {
            inner: CompatibleProvider::new(transport, base_url, capabilities)
                .with_protocol(Protocol::Messages)
                .with_name("anthropic")
                .with_header("anthropic-version", API_VERSION),
        }
    }

    /// The same adapter, sending one more header.
    #[must_use]
    pub fn with_header(mut self, name: impl Into<String>, value: impl Into<String>) -> Self {
        self.inner = self.inner.with_header(name, value);
        self
    }

    /// The capability records it holds.
    pub const fn table(&self) -> &CapabilityTable {
        self.inner.table()
    }

    /// The transport underneath.
    ///
    /// Exposed so a test can assert that a refusal sent nothing, and so the
    /// daemon can reach a transport it handed over.
    pub const fn transport(&self) -> &T {
        self.inner.transport()
    }

    /// The URL a request goes to.
    pub fn url(&self) -> String {
        self.inner.url()
    }

    /// What a refusal calls this provider.
    pub fn name(&self) -> &str {
        self.inner.name()
    }
}

impl<T: Transport> Provider for AnthropicProvider<T> {
    fn capabilities(&self, model: &str) -> Result<Capability, Error> {
        self.inner.capabilities(model)
    }

    fn stream(&self, request: &CompletionRequest) -> Result<EventStream, Error> {
        self.inner.stream(request)
    }
}

#[cfg(test)]
mod tests {
    use super::{API_VERSION, AnthropicProvider, capability};
    use crate::replen_provider::capability::{CacheReporting, CapabilityTable, Feature, Reasoning};
    use crate::replen_provider::completion::{Completion, ToolCall, TurnEnd};
    use crate::replen_provider::error::Error;
    use crate::replen_provider::message::{Conversation, Message};
    use crate::replen_provider::provider::Provider;
    use crate::replen_provider::request::{
        CacheBreakpoint, CacheControl, CompletionRequest, ReasoningEffort, ToolDefinition,
    };
    use crate::replen_provider::testing::ScriptedTransport;
    use crate::replen_provider::transport::HttpRequest;
    use crate::replen_provider::usage::Usage;

    type Fallible = Result<(), Box<dyn std::error::Error>>;

    const MODEL: &str = "messages-model";

    fn provider(body: &str) -> AnthropicProvider<ScriptedTransport> {
        AnthropicProvider::new(
            ScriptedTransport::once(body),
            "https://api.example/v1",
            CapabilityTable::new().with(MODEL, capability()),
        )
    }

    /// A body that answers with one text block and a full usage report.
    fn text_body() -> String {
        concat!(
            "event: message_start\n",
            "data: {\"type\":\"message_start\",\"message\":{\"id\":\"msg_1\",\"role\":",
            "\"assistant\",\"usage\":{\"input_tokens\":25,\"output_tokens\":1,",
            "\"cache_creation_input_tokens\":50,\"cache_read_input_tokens\":100}}}\n\n",
            "event: content_block_start\n",
            "data: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":",
            "{\"type\":\"text\",\"text\":\"\"}}\n\n",
            "event: content_block_delta\n",
            "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":",
            "{\"type\":\"text_delta\",\"text\":\"hel\"}}\n\n",
            "event: content_block_delta\n",
            "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":",
            "{\"type\":\"text_delta\",\"text\":\"lo\"}}\n\n",
            "event: content_block_stop\n",
            "data: {\"type\":\"content_block_stop\",\"index\":0}\n\n",
            "event: message_delta\n",
            "data: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"},",
            "\"usage\":{\"output_tokens\":15}}\n\n",
            "event: message_stop\n",
            "data: {\"type\":\"message_stop\"}\n\n",
        )
        .to_owned()
    }

    #[test]
    fn anthropic_adapter_speaks_the_messages_path_and_declares_its_version() -> Fallible {
        let provider = provider("");
        assert_eq!(provider.url(), "https://api.example/v1/messages");
        assert_eq!(provider.name(), "anthropic");
        assert_eq!(API_VERSION, "2023-06-01");
        Ok(())
    }

    #[test]
    fn anthropic_adapter_sends_the_version_header_on_every_request() -> Fallible {
        let provider = provider(&text_body());
        provider.stream(&CompletionRequest::new(MODEL))?;
        let sent = provider.transport().sent();
        let request = sent.first().ok_or("nothing was sent")?;
        assert_eq!(request.header("anthropic-version"), Some(API_VERSION));
        Ok(())
    }

    #[test]
    fn anthropic_adapter_answers_with_text_and_normalised_usage() -> Fallible {
        let completion = provider(&text_body()).complete(&CompletionRequest::new(MODEL))?;
        assert_eq!(completion.text, "hello");
        assert_eq!(completion.end, TurnEnd::Answer);
        assert!(!completion.truncated);
        assert_eq!(
            completion.usage,
            Usage {
                input: 175,
                cache_read: 100,
                cache_write: 50,
                output: 15,
                reasoning: 0,
                reported_cost_micros: None,
            }
        );
        Ok(())
    }

    #[test]
    fn anthropic_adapter_streams_a_tool_use_block_as_a_call() -> Fallible {
        let body = concat!(
            "event: message_start\n",
            "data: {\"type\":\"message_start\",\"message\":{\"usage\":{\"input_tokens\":10,",
            "\"output_tokens\":1}}}\n\n",
            "event: content_block_start\n",
            "data: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":",
            "{\"type\":\"text\",\"text\":\"\"}}\n\n",
            "event: content_block_delta\n",
            "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":",
            "{\"type\":\"text_delta\",\"text\":\"running it\"}}\n\n",
            "event: content_block_stop\n",
            "data: {\"type\":\"content_block_stop\",\"index\":0}\n\n",
            "event: content_block_start\n",
            "data: {\"type\":\"content_block_start\",\"index\":1,\"content_block\":",
            "{\"type\":\"tool_use\",\"id\":\"toolu_1\",\"name\":\"repl\",\"input\":{}}}\n\n",
            "event: content_block_delta\n",
            "data: {\"type\":\"content_block_delta\",\"index\":1,\"delta\":",
            "{\"type\":\"input_json_delta\",\"partial_json\":\"{\\\"code\\\":\"}}\n\n",
            "event: content_block_delta\n",
            "data: {\"type\":\"content_block_delta\",\"index\":1,\"delta\":",
            "{\"type\":\"input_json_delta\",\"partial_json\":\"\\\"1 + 1\\\"}\"}}\n\n",
            "event: content_block_stop\n",
            "data: {\"type\":\"content_block_stop\",\"index\":1}\n\n",
            "event: message_delta\n",
            "data: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"tool_use\"},",
            "\"usage\":{\"output_tokens\":20}}\n\n",
            "event: message_stop\n",
            "data: {\"type\":\"message_stop\"}\n\n",
        );
        let completion = provider(body).complete(&CompletionRequest::new(MODEL))?;
        assert_eq!(completion.text, "running it");
        assert_eq!(completion.end, TurnEnd::ToolCalls);
        assert_eq!(
            completion.tool_calls,
            vec![ToolCall::new("toolu_1", "repl", "{\"code\":\"1 + 1\"}")]
        );
        assert!(!completion.truncated);
        Ok(())
    }

    #[test]
    fn anthropic_adapter_keeps_thinking_out_of_the_answer() -> Fallible {
        let body = concat!(
            "event: message_start\n",
            "data: {\"type\":\"message_start\",\"message\":{\"usage\":{\"input_tokens\":10,",
            "\"output_tokens\":1}}}\n\n",
            "event: content_block_start\n",
            "data: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":",
            "{\"type\":\"thinking\",\"thinking\":\"\"}}\n\n",
            "event: content_block_delta\n",
            "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":",
            "{\"type\":\"thinking_delta\",\"thinking\":\"the answer is forty two\"}}\n\n",
            "event: content_block_delta\n",
            "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":",
            "{\"type\":\"signature_delta\",\"signature\":\"sig\"}}\n\n",
            "event: content_block_stop\n",
            "data: {\"type\":\"content_block_stop\",\"index\":0}\n\n",
            "event: content_block_start\n",
            "data: {\"type\":\"content_block_start\",\"index\":1,\"content_block\":",
            "{\"type\":\"text\",\"text\":\"\"}}\n\n",
            "event: content_block_delta\n",
            "data: {\"type\":\"content_block_delta\",\"index\":1,\"delta\":",
            "{\"type\":\"text_delta\",\"text\":\"42\"}}\n\n",
            "event: message_delta\n",
            "data: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"},",
            "\"usage\":{\"output_tokens\":30}}\n\n",
            "event: message_stop\n",
            "data: {\"type\":\"message_stop\"}\n\n",
        );
        let completion = provider(body).complete(&CompletionRequest::new(MODEL))?;
        assert_eq!(completion.text, "42", "reasoning is not the answer");
        assert_eq!(completion.end, TurnEnd::Answer);
        Ok(())
    }

    #[test]
    fn anthropic_adapter_asks_for_a_thinking_budget_from_the_effort() -> Fallible {
        let provider = provider(&text_body());
        let mut request = CompletionRequest::new(MODEL);
        request.reasoning = Some(ReasoningEffort::Medium);
        provider.stream(&request)?;
        let body = provider
            .transport()
            .sent()
            .first()
            .and_then(HttpRequest::json)
            .ok_or("the body was not JSON")?;
        assert_eq!(
            body.get("thinking")
                .and_then(|thinking| thinking.get("type"))
                .and_then(serde_json::Value::as_str),
            Some("enabled")
        );
        assert_eq!(
            body.get("thinking")
                .and_then(|thinking| thinking.get("budget_tokens"))
                .and_then(serde_json::Value::as_u64),
            Some(4_096)
        );
        Ok(())
    }

    #[test]
    fn anthropic_adapter_emits_the_breakpoints_the_request_names() -> Fallible {
        let provider = provider(&text_body());
        let mut conversation = Conversation::new();
        conversation.system("stable rules");
        conversation.user("first");
        conversation.user("second");
        let request = CompletionRequest::new(MODEL)
            .with_conversation(&conversation)
            .with_cache_breakpoints(vec![CacheBreakpoint::after(0), CacheBreakpoint::after(2)]);
        provider.stream(&request)?;
        let body = provider
            .transport()
            .sent()
            .first()
            .and_then(HttpRequest::json)
            .ok_or("the body was not JSON")?;
        assert_eq!(
            body.to_string().matches("cache_control").count(),
            2,
            "one marker per boundary and no more: {body}"
        );
        Ok(())
    }

    #[test]
    fn anthropic_adapter_refuses_five_breakpoints_before_the_transport_is_asked() -> Fallible {
        // The property this item is reviewed on: the fifth boundary costs no
        // request. `sends()` is the evidence, not the error message.
        let provider = provider(&text_body());
        let mut conversation = Conversation::new();
        for text in ["a", "b", "c", "d", "e"] {
            conversation.user(text);
        }
        let request = CompletionRequest::new(MODEL)
            .with_conversation(&conversation)
            .with_cache_breakpoints((0..5).map(CacheBreakpoint::after).collect());
        let error = provider.stream(&request).err();
        assert!(
            matches!(
                error,
                Some(Error::TooManyCacheBreakpoints { count: 5, max: 4 })
            ),
            "unexpected: {error:?}"
        );
        assert_eq!(
            provider.transport().sends(),
            0,
            "a fifth breakpoint must be refused before the transport is asked"
        );
        assert_eq!(
            error.map(|error| error.code()),
            Some(crate::replen_errors::ErrorCode::InternalUnexpected),
            "the refusal is a code a caller branches on, and five breakpoints where \
             four are honoured is the context compiler contradicting the request, \
             which docs/errors.md files as a bug rather than a code of its own"
        );
        Ok(())
    }

    #[test]
    fn anthropic_adapter_refuses_a_boundary_on_empty_user_text_before_the_transport() -> Fallible {
        // An empty user text emits one empty text block, so a check that only
        // asks whether the message emits *a* block accepts the boundary and
        // the marker rides the empty block to a 400. The P1.36 review found
        // this gap; the property here is that the refusal happens before the
        // transport is asked, not at the API.
        let provider = provider(&text_body());
        let mut request = CompletionRequest::new(MODEL);
        request.messages = vec![Message::user("")];
        request.cache_breakpoints = vec![CacheBreakpoint::after(0)];
        let error = provider.stream(&request).err();
        assert_eq!(
            provider.transport().sends(),
            0,
            "an empty text boundary must be refused before the transport is asked"
        );
        assert!(
            matches!(error, Some(Error::CacheBreakpointUnplaceable { index: 0 })),
            "unexpected: {error:?}"
        );
        Ok(())
    }

    #[test]
    fn anthropic_adapter_refuses_a_missing_capability_before_the_transport() -> Fallible {
        let transport = ScriptedTransport::new(Vec::new());
        let mut record = capability();
        record.tools.streaming = false;
        let provider = AnthropicProvider::new(
            transport,
            "https://api.example/v1",
            CapabilityTable::new().with(MODEL, record),
        );
        let request = CompletionRequest::new(MODEL)
            .with_tools(vec![ToolDefinition::new("repl", "run python")]);
        let error = provider.stream(&request).err();
        assert!(
            matches!(
                error,
                Some(Error::Unsupported {
                    feature: Feature::StreamingTools,
                    ..
                })
            ),
            "unexpected: {error:?}"
        );
        assert_eq!(provider.transport().sends(), 0);
        Ok(())
    }

    #[test]
    fn anthropic_adapter_refuses_an_unknown_model_before_the_transport() -> Fallible {
        let provider = provider(&text_body());
        let error = provider
            .stream(&CompletionRequest::new("someone-elses-model"))
            .err();
        assert!(
            matches!(error, Some(Error::UnknownModel { .. })),
            "unexpected: {error:?}"
        );
        assert_eq!(provider.transport().sends(), 0);
        Ok(())
    }

    #[test]
    fn anthropic_adapter_survives_a_body_split_across_reads() -> Fallible {
        // One byte per read is the worst a socket can do, and it is the case a
        // line-based parser gets wrong.
        let body = text_body();
        let pieces = body.bytes().map(|byte| vec![byte]).collect();
        let transport =
            ScriptedTransport::new(vec![crate::replen_provider::testing::Scripted::Body {
                status: 200,
                pieces,
            }]);
        let provider = AnthropicProvider::new(
            transport,
            "https://api.example/v1",
            CapabilityTable::new().with(MODEL, capability()),
        );
        let completion = provider.complete(&CompletionRequest::new(MODEL))?;
        assert_eq!(completion.text, "hello");
        assert_eq!(completion.usage.cache_read, 100);
        Ok(())
    }

    #[test]
    fn anthropic_adapter_reports_a_refusal_with_its_status() -> Fallible {
        let transport =
            ScriptedTransport::new(vec![crate::replen_provider::testing::Scripted::status(
                429,
                r#"{"type":"error","error":{"type":"rate_limit_error","message":"slow down"}}"#,
            )]);
        let provider = AnthropicProvider::new(
            transport,
            "https://api.example/v1",
            CapabilityTable::new().with(MODEL, capability()),
        );
        let error = provider.stream(&CompletionRequest::new(MODEL)).err();
        assert!(
            matches!(error, Some(Error::RateLimited { .. })),
            "unexpected: {error:?}"
        );
        Ok(())
    }

    #[test]
    fn anthropic_adapter_capability_record_names_the_providers_own_cells() -> Fallible {
        let record = capability();
        assert_eq!(record.reasoning, Reasoning::Budget);
        assert_eq!(record.cache, CacheReporting::Explicit);
        assert_eq!(
            record.cache_control(),
            CacheControl::Markers,
            "the messages protocol places a marker per boundary and caches nowhere else"
        );
        assert!(!record.strict_schema);
        assert!(!record.json_mode);
        assert!(record.supports(Feature::StreamingTools));
        assert!(record.supports(Feature::Cache));
        assert_eq!(
            record.bound_max_output(1_000_000).value,
            record.max_output,
            "a limit larger than the model's is bounded, not passed through"
        );
        Ok(())
    }

    #[test]
    fn anthropic_cache_usage_recorded_from_the_wire() -> Fallible {
        // A long session reports cache reads: the two counters this API keeps
        // outside the prompt count land in `Usage` as subsets of it, and the
        // billed prompt is what is left.
        let completion = provider(&text_body()).complete(&CompletionRequest::new(MODEL))?;
        assert_eq!(completion.usage.cache_read, 100);
        assert_eq!(completion.usage.cache_write, 50);
        assert_eq!(
            completion.usage.input, 175,
            "the prompt is the uncached part plus both cache counters"
        );
        assert_eq!(
            completion.usage.billed_input(),
            25,
            "the cost report charges the uncached part at the input rate"
        );
        Ok(())
    }

    #[test]
    fn anthropic_cache_usage_recorded_as_zero_when_unreported() -> Fallible {
        // `cache_usage_recorded`: a response that never mentions the counters
        // produces zeros, and a response that reports zeros produces the same
        // zeros. `Usage` cannot tell them apart - `crate::replen_provider::usage`'s third rule -
        // and what stops a zero being read as a miss is the record saying the
        // provider reports cache at all.
        let body = concat!(
            "event: message_start\n",
            "data: {\"type\":\"message_start\",\"message\":{\"usage\":{\"input_tokens\":25,",
            "\"output_tokens\":1}}}\n\n",
            "event: content_block_start\n",
            "data: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":",
            "{\"type\":\"text\",\"text\":\"\"}}\n\n",
            "event: content_block_delta\n",
            "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":",
            "{\"type\":\"text_delta\",\"text\":\"hi\"}}\n\n",
            "event: message_delta\n",
            "data: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"},",
            "\"usage\":{\"output_tokens\":5}}\n\n",
            "event: message_stop\n",
            "data: {\"type\":\"message_stop\"}\n\n",
        );
        let completion = provider(body).complete(&CompletionRequest::new(MODEL))?;
        assert_eq!(
            completion.usage,
            Usage {
                input: 25,
                cache_read: 0,
                cache_write: 0,
                output: 5,
                reasoning: 0,
                reported_cost_micros: None,
            },
            "an unreported counter is zero, not an invention"
        );
        assert!(
            capability().supports(Feature::Cache),
            "the record is what makes this zero readable as a miss"
        );
        Ok(())
    }

    #[test]
    fn anthropic_cache_usage_recorded_as_zero_when_the_wire_says_zero() -> Fallible {
        let body = concat!(
            "event: message_start\n",
            "data: {\"type\":\"message_start\",\"message\":{\"usage\":{\"input_tokens\":25,",
            "\"output_tokens\":1,\"cache_creation_input_tokens\":0,",
            "\"cache_read_input_tokens\":0}}}\n\n",
            "event: message_delta\n",
            "data: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"},",
            "\"usage\":{\"output_tokens\":5}}\n\n",
            "event: message_stop\n",
            "data: {\"type\":\"message_stop\"}\n\n",
        );
        let completion = provider(body).complete(&CompletionRequest::new(MODEL))?;
        assert_eq!(
            completion.usage,
            Usage {
                input: 25,
                cache_read: 0,
                cache_write: 0,
                output: 5,
                reasoning: 0,
                reported_cost_micros: None,
            },
            "reported zero and unreported are one number in `Usage`"
        );
        Ok(())
    }

    #[test]
    fn anthropic_adapter_a_truncated_stream_keeps_what_was_billed() -> Fallible {
        let body = concat!(
            "event: message_start\n",
            "data: {\"type\":\"message_start\",\"message\":{\"usage\":{\"input_tokens\":25,",
            "\"output_tokens\":1,\"cache_read_input_tokens\":100}}}\n\n",
            "event: content_block_start\n",
            "data: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":",
            "{\"type\":\"text\",\"text\":\"\"}}\n\n",
            "event: content_block_delta\n",
            "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":",
            "{\"type\":\"text_delta\",\"text\":\"half an ans\"}}\n\n",
        );
        let completion = provider(body).complete(&CompletionRequest::new(MODEL))?;
        assert!(completion.truncated, "no message_stop, so the turn is cut");
        assert_eq!(completion.text, "half an ans");
        assert_eq!(
            completion.usage.cache_read, 100,
            "the tokens that arrived are still billed"
        );
        Ok(())
    }

    #[test]
    fn anthropic_adapter_a_completion_is_a_completion_like_any_other() -> Fallible {
        // Nothing provider-specific survives the adapter: the value a caller
        // holds is the same `Completion` the [OI] adapter produces.
        let completion = provider(&text_body()).complete(&CompletionRequest::new(MODEL))?;
        let printed = serde_json::to_string(&completion)?;
        for forbidden in [
            "cache_read_input_tokens",
            "content_block",
            "stop_reason",
            "input_tokens",
            "thinking",
        ] {
            assert!(
                !printed.contains(forbidden),
                "`{forbidden}` leaked into a Completion: {printed}"
            );
        }
        assert_eq!(Completion::empty().tool_calls, []);
        Ok(())
    }

    #[test]
    fn anthropic_adapter_records_the_effort_as_a_budget_not_as_output() -> Fallible {
        // The budget is a request-side number, and the response's thinking is
        // inside output, so the two are never added together.
        let provider = provider(&text_body());
        let mut request = CompletionRequest::new(MODEL);
        request.reasoning = Some(ReasoningEffort::High);
        let completion = provider.complete(&request)?;
        assert_eq!(completion.usage.reasoning, 0);
        assert_eq!(completion.usage.output, 15);
        assert_eq!(completion.usage.billed_input(), 25);
        Ok(())
    }
}
