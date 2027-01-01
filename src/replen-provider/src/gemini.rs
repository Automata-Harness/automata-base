// SPDX-License-Identifier: MIT OR Apache-2.0
//! The Gemini native adapter: `gemini.rs` is a thin named constructor over
//! [`CompatibleProvider`], fixing the protocol, name and capability shape.
//!
//! The wire owns every Gemini field name (`contents`, `parts`, `functionCall`,
//! `usageMetadata`); this module only declares the adapter product facts.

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

/// A capability record for a Gemini generateContent model.
#[must_use]
pub const fn capability() -> Capability {
    Capability {
        tools: ToolSupport {
            enabled: true,
            parallel: true,
            streaming: true,
        },
        strict_schema: false,
        json_mode: true,
        reasoning: Reasoning::Budget,
        cache: CacheReporting::Implicit,
        image_input: true,
        max_output: 16_384,
    }
}

/// The adapter for Gemini's native generateContent streaming protocol.
#[derive(Clone, Debug)]
pub struct GeminiProvider<T> {
    inner: CompatibleProvider<T>,
}

impl<T> GeminiProvider<T> {
    /// An adapter for `base_url`, e.g. `https://generativelanguage.googleapis.com/v1beta`.
    pub fn new(transport: T, base_url: impl Into<String>, capabilities: CapabilityTable) -> Self {
        Self {
            inner: CompatibleProvider::new(transport, base_url, capabilities)
                .with_protocol(Protocol::Gemini)
                .with_name("gemini"),
        }
    }

    /// Send one more header on every request.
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
    pub const fn transport(&self) -> &T {
        self.inner.transport()
    }

    /// The endpoint for one model.
    pub fn url_for(&self, model: &str) -> String {
        self.inner.url_for(model)
    }

    /// The static model root URL.
    pub fn url(&self) -> String {
        self.inner.url()
    }

    /// What a refusal calls this provider.
    pub fn name(&self) -> &str {
        self.inner.name()
    }
}

impl<T: Transport> Provider for GeminiProvider<T> {
    fn capabilities(&self, model: &str) -> Result<Capability, Error> {
        self.inner.capabilities(model)
    }

    fn stream(&self, request: &CompletionRequest) -> Result<EventStream, Error> {
        self.inner.stream(request)
    }
}

#[cfg(test)]
mod tests {
    use super::{GeminiProvider, capability};
    use crate::replen_provider::capability::{CapabilityTable, Feature};
    use crate::replen_provider::completion::{ToolCall, TurnEnd};
    use crate::replen_provider::error::Error;
    use crate::replen_provider::message::{Conversation, Message};
    use crate::replen_provider::provider::Provider;
    use crate::replen_provider::request::{
        CompletionRequest, ReasoningEffort, ToolChoice, ToolDefinition,
    };
    use crate::replen_provider::testing::{Scripted, ScriptedTransport};
    use crate::replen_provider::transport::{HttpMethod, HttpRequest};
    use crate::replen_provider::usage::Usage;

    type Fallible = Result<(), Box<dyn std::error::Error>>;

    const MODEL: &str = "gemini-test";

    fn provider(body: &str) -> GeminiProvider<ScriptedTransport> {
        GeminiProvider::new(
            ScriptedTransport::once(body),
            "https://generativelanguage.googleapis.com/v1beta",
            CapabilityTable::new().with(MODEL, capability()),
        )
    }

    const TEXT_BODY: &str = concat!(
        "data: {\"candidates\":[{\"content\":{\"role\":\"model\",\"parts\":[",
        "{\"text\":\"let me think\",\"thought\":true},{\"text\":\"hel\"}]}}]}\n\n",
        "data: {\"candidates\":[{\"content\":{\"role\":\"model\",\"parts\":[",
        "{\"text\":\"lo\"}]},\"finishReason\":\"STOP\"}],",
        "\"usageMetadata\":{\"promptTokenCount\":100,\"candidatesTokenCount\":20,",
        "\"thoughtsTokenCount\":5,\"cachedContentTokenCount\":40}}\n\n",
    );

    #[test]
    fn gemini_adapter_uses_model_path_native_body_and_auth_header() -> Fallible {
        let provider = provider(TEXT_BODY);
        assert_eq!(provider.name(), "gemini");
        assert_eq!(
            provider.url_for(MODEL),
            "https://generativelanguage.googleapis.com/v1beta/models/gemini-test:streamGenerateContent?alt=sse"
        );
        assert_eq!(
            provider.url(),
            "https://generativelanguage.googleapis.com/v1beta/models"
        );
        assert_eq!(
            crate::replen_provider::AdapterKind::Gemini
                .auth()
                .map(|auth| auth.name().to_owned()),
            Some(String::from("x-goog-api-key"))
        );
        let mut request = CompletionRequest::new(MODEL);
        request.messages = vec![
            Message::system("be concise"),
            Message::user("hi"),
            Message::user_with_image("what is this", "data:image/png;base64,AAAA"),
        ];
        request.tools = vec![
            ToolDefinition::new("repl", "run python")
                .with_parameters(serde_json::json!({"type": "object", "properties": {}})),
        ];
        request.tool_choice = ToolChoice::Named(String::from("repl"));
        request.max_output = Some(256);
        request.reasoning = Some(ReasoningEffort::Medium);
        request.json_mode = true;
        provider.stream(&request)?;
        let sent = provider.transport().sent();
        let sent = sent.first().ok_or("nothing sent")?;
        assert_eq!(sent.method(), HttpMethod::Post);
        assert!(
            sent.url()
                .ends_with("/models/gemini-test:streamGenerateContent?alt=sse")
        );
        let body = sent.json().ok_or("body json")?;
        assert_eq!(
            body["systemInstruction"]["parts"][0]["text"],
            serde_json::json!("be concise")
        );
        assert_eq!(body["contents"].as_array().map(Vec::len), Some(2));
        assert_eq!(body["contents"][0]["role"], serde_json::json!("user"));
        assert_eq!(
            body["contents"][1]["parts"][1]["inlineData"]["mimeType"],
            serde_json::json!("image/png")
        );
        assert_eq!(
            body["tools"][0]["functionDeclarations"][0]["name"],
            serde_json::json!("repl")
        );
        assert_eq!(
            body["toolConfig"]["functionCallingConfig"]["mode"],
            serde_json::json!("ANY")
        );
        assert_eq!(
            body["toolConfig"]["functionCallingConfig"]["allowedFunctionNames"][0],
            serde_json::json!("repl")
        );
        assert_eq!(
            body["generationConfig"]["maxOutputTokens"],
            serde_json::json!(256)
        );
        assert_eq!(
            body["generationConfig"]["responseMimeType"],
            serde_json::json!("application/json")
        );
        assert_eq!(
            body["generationConfig"]["thinkingConfig"]["thinkingBudget"],
            serde_json::json!(4096)
        );
        Ok(())
    }

    #[test]
    fn gemini_streaming_text_reasoning_usage_and_cache_normalise() -> Fallible {
        let completion = provider(TEXT_BODY).complete(&CompletionRequest::new(MODEL))?;
        assert_eq!(completion.text, "hello");
        assert_eq!(completion.end, TurnEnd::Answer);
        assert!(!completion.truncated);
        assert_eq!(
            completion.usage,
            Usage {
                input: 100,
                cache_read: 40,
                cache_write: 0,
                output: 20,
                reasoning: 5,
                reported_cost_micros: None,
            }
        );
        assert!(
            completion
                .reasoning
                .iter()
                .any(|block| block.text.contains("let me think")),
            "thinking is retained as reasoning, not answer text"
        );
        assert!(!completion.text.contains("let me think"));
        Ok(())
    }

    #[test]
    fn gemini_tool_calls_are_parallel_and_missing_args_normalise() -> Fallible {
        let body = concat!(
            "data: {\"candidates\":[{\"content\":{\"role\":\"model\",\"parts\":[",
            "{\"functionCall\":{\"name\":\"repl\",\"args\":{\"code\":\"1+1\"}}},",
            "{\"functionCall\":{\"name\":\"list_files\"}}]},\"finishReason\":\"STOP\"}]}\n\n",
        );
        let completion = provider(body).complete(&CompletionRequest::new(MODEL))?;
        assert_eq!(completion.end, TurnEnd::ToolCalls);
        assert_eq!(
            completion.tool_calls,
            vec![
                ToolCall::new("repl", "repl", "{\"code\":\"1+1\"}"),
                ToolCall::new("list_files", "list_files", "{}"),
            ]
        );
        Ok(())
    }

    #[test]
    fn gemini_serial_chunks_and_tool_results_round_trip() -> Fallible {
        let body = concat!(
            "data: {\"candidates\":[{\"content\":{\"role\":\"model\",\"parts\":[",
            "{\"functionCall\":{\"name\":\"repl\",\"args\":{\"code\":\"1\"}}}]}}]}\n\n",
            "data: {\"candidates\":[{\"content\":{\"role\":\"model\",\"parts\":[",
            "{\"functionCall\":{\"name\":\"repl\",\"args\":{\"code\":\"2\"}}}]},",
            "\"finishReason\":\"STOP\"}]}\n\n",
        );
        let completion = provider(body).complete(&CompletionRequest::new(MODEL))?;
        assert_eq!(completion.tool_calls.len(), 2);
        let mut conversation = Conversation::new();
        conversation.user("run");
        conversation.assistant(&completion);
        conversation
            .tool_result(crate::replen_provider::message::ToolResult::for_call(
                "repl", "2",
            ))
            .map_err(|error| error.to_string())?;
        let request = CompletionRequest::new(MODEL).with_conversation(&conversation);
        let provider = provider(TEXT_BODY);
        provider.stream(&request)?;
        let sent = provider.transport().sent();
        let body = sent.first().and_then(HttpRequest::json).ok_or("body")?;
        let last = body["contents"]
            .as_array()
            .and_then(|items| items.last())
            .ok_or("last")?;
        assert_eq!(last["role"], serde_json::json!("user"));
        assert_eq!(
            last["parts"][0]["functionResponse"]["name"],
            serde_json::json!("repl")
        );
        assert_eq!(
            last["parts"][0]["functionResponse"]["response"]["result"],
            serde_json::json!("2")
        );
        Ok(())
    }

    #[test]
    fn gemini_midstream_errors_rate_limits_and_cancellation() -> Fallible {
        let body = concat!(
            "data: {\"candidates\":[{\"content\":{\"parts\":[{\"text\":\"partial\"}]}}]}\n\n",
            "data: {\"error\":{\"code\":503,\"message\":\"overloaded\"}}\n\n",
        );
        let mut stream = provider(body).stream(&CompletionRequest::new(MODEL))?;
        let first = stream.next().transpose()?;
        assert!(first.is_some());
        let error = stream.next().transpose().err().ok_or("midstream error")?;
        match error {
            Error::Server { status, message } => {
                assert_eq!(status, 503);
                assert!(message.contains("overloaded"));
            }
            other => return Err(format!("expected server error, got {other:?}").into()),
        }
        assert_eq!(stream.completion().text, "partial");

        let limited = GeminiProvider::new(
            ScriptedTransport::new(vec![Scripted::refuse(Error::RateLimited {
                retry_after: Some(std::time::Duration::from_secs(3)),
            })]),
            "https://generativelanguage.googleapis.com/v1beta",
            CapabilityTable::new().with(MODEL, capability()),
        );
        let error = limited
            .stream(&CompletionRequest::new(MODEL))
            .err()
            .ok_or("rate limit")?;
        assert!(matches!(error, Error::RateLimited { .. }));

        let mut request = CompletionRequest::new(MODEL);
        request.strict_schema = true;
        let refused = provider(TEXT_BODY);
        let error = refused.stream(&request).err().ok_or("strict refusal")?;
        match error {
            Error::Unsupported { feature, .. } => assert_eq!(feature, Feature::StrictSchema),
            other => return Err(format!("expected unsupported, got {other:?}").into()),
        }
        assert_eq!(refused.transport().sends(), 0, "refused before transport");

        let mut cancel = provider(TEXT_BODY).stream(&CompletionRequest::new(MODEL))?;
        assert!(cancel.next().is_some());
        drop(cancel);
        Ok(())
    }

    #[test]
    fn recorded_gemini_fixture_replays_offline() -> Fallible {
        let body = include_str!("../tests/fixtures/gemini/streaming-text.sse");
        let completion = provider(body).complete(&CompletionRequest::new(MODEL))?;
        assert_eq!(completion.text, "fixture-ok");
        assert_eq!(completion.end, TurnEnd::Answer);
        assert_eq!(
            completion.usage,
            Usage {
                input: 12,
                cache_read: 4,
                cache_write: 0,
                output: 3,
                reasoning: 0,
                reported_cost_micros: None,
            }
        );
        Ok(())
    }

    #[test]
    fn gemini_completion_does_not_leak_wire_field_names() -> Fallible {
        let completion = provider(TEXT_BODY).complete(&CompletionRequest::new(MODEL))?;
        let json = serde_json::to_string(&completion)?;
        for wire in [
            "candidates",
            "usageMetadata",
            "promptTokenCount",
            "finishReason",
            "functionCall",
        ] {
            assert!(!json.contains(wire), "wire field leaked: {wire}");
        }
        Ok(())
    }
}
