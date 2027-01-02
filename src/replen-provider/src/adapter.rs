//! The reference adapter: one implementation of [`Provider`] for the whole
//! "`OI`-compatible" spectrum.
//!
//! # The spectrum, and what absorbs it
//!
//! `SPEC.md` section 7.1 says "`OI`-compatible" is a spectrum rather than a
//! boolean, and `docs/providers.md` gives it rows: a reference implementation, a
//! vendor with its own cache field names, a local server whose tool arguments
//! can be null, a server that identifies tools by name, one that cannot call two
//! tools at once. This adapter is the thing that makes them one shape:
//!
//! - the field names are in `crate::replen_provider::wire::chat`, one module;
//! - the quirks are in `crate::replen_provider::turn`, one table;
//! - the capabilities are in the model's [`Capability`] record, which decides
//!   what a request may ask for before a byte is built.
//!
//! A provider that needs different bytes gets a different adapter, not a branch
//! here.
//!
//! # Where the URL comes from
//!
//! [`CompatibleProvider::new`] takes a base URL and the adapter appends the
//! protocol's path, so `https://api.example/v1` becomes
//! `https://api.example/v1/chat/completions`. The credential is not the
//! adapter's business: a caller that needs one passes a header, and
//! [`crate::replen_provider::HttpRequest`]'s `Debug` prints header names and never values.

use std::io::Read;
use std::time::Duration;

use crate::replen_provider::admission::AdapterKind;
use crate::replen_provider::capability::{Capability, CapabilityTable};
use crate::replen_provider::error::{EXCERPT_LEN, Error};
use crate::replen_provider::protocol::Protocol;
use crate::replen_provider::provider::Provider;
use crate::replen_provider::request::CompletionRequest;
use crate::replen_provider::stream::EventStream;
use crate::replen_provider::transport::{Auth, HttpRequest, Response, Transport};
use crate::replen_provider::wire;

/// The header each adapter puts its credential in.
///
/// The auth scheme is wire knowledge, so it is declared here with the adapters
/// rather than chosen by a caller: the `OI` shape and a local server speak
/// `Authorization: Bearer`, the messages API speaks `x-api-key`, and the
/// scripted mock authenticates nothing. A new adapter answers this when it is
/// written, and `replen run` asks it instead of branching on a provider name.
impl AdapterKind {
    /// The header this kind sends a credential in, when it sends one.
    #[must_use]
    pub fn auth(self) -> Option<Auth> {
        match self {
            Self::Openai | Self::Local => Some(Auth::bearer()),
            Self::Anthropic => Some(Auth::header("x-api-key")),
            Self::Gemini => Some(Auth::header("x-goog-api-key")),
            Self::Mock => None,
        }
    }
}

/// The adapter for everything that speaks the `OI` wire.
#[derive(Clone, Debug)]
pub struct CompatibleProvider<T> {
    transport: T,
    name: String,
    base_url: String,
    capabilities: CapabilityTable,
    headers: Vec<(String, String)>,
    protocol: Protocol,
}

impl<T> CompatibleProvider<T> {
    /// An adapter for `base_url`, speaking chat completions.
    pub fn new(transport: T, base_url: impl Into<String>, capabilities: CapabilityTable) -> Self {
        Self {
            transport,
            name: String::from("compatible"),
            base_url: base_url.into(),
            capabilities,
            headers: Vec::new(),
            protocol: Protocol::ChatCompletions,
        }
    }

    /// The same adapter, reporting itself as `name` in a refusal.
    #[must_use]
    pub fn with_name(mut self, name: impl Into<String>) -> Self {
        self.name = name.into();
        self
    }

    /// The same adapter, speaking `protocol`.
    #[must_use]
    pub const fn with_protocol(mut self, protocol: Protocol) -> Self {
        self.protocol = protocol;
        self
    }

    /// The same adapter, sending one more header.
    ///
    /// This is where a credential goes, and the adapter never reads it back: it
    /// is a header, not a field, so nothing can print it by accident.
    #[must_use]
    pub fn with_header(mut self, name: impl Into<String>, value: impl Into<String>) -> Self {
        self.headers.push((name.into(), value.into()));
        self
    }

    /// The capability records it holds.
    pub const fn table(&self) -> &CapabilityTable {
        &self.capabilities
    }

    /// The transport underneath.
    ///
    /// Exposed so a test can assert what was sent, and so the daemon can reach
    /// a transport it handed over without keeping a second handle.
    pub const fn transport(&self) -> &T {
        &self.transport
    }

    /// The URL a request goes to.
    pub fn url(&self) -> String {
        format!(
            "{}{}",
            self.base_url.trim_end_matches('/'),
            self.protocol.path()
        )
    }

    /// The URL a request for `model` goes to.
    ///
    /// Gemini names the model and streaming method in the path; other protocols
    /// carry the model in the body and use the static `url()`.
    pub fn url_for(&self, model: &str) -> String {
        if self.protocol == Protocol::Gemini {
            format!(
                "{}/models/{}:streamGenerateContent?alt=sse",
                self.base_url.trim_end_matches('/'),
                model
            )
        } else {
            self.url()
        }
    }

    /// What a refusal calls this provider.
    pub fn name(&self) -> &str {
        &self.name
    }
}

impl<T: Transport> Provider for CompatibleProvider<T> {
    fn capabilities(&self, model: &str) -> Result<Capability, Error> {
        self.capabilities
            .get(model)
            .ok_or_else(|| Error::UnknownModel {
                provider: self.name.clone(),
                model: model.to_owned(),
            })
    }

    fn stream(&self, request: &CompletionRequest) -> Result<EventStream, Error> {
        // Both refusals happen before the transport is asked, which is the
        // property the item asks for: a capability the model lacks costs
        // nothing to find out.
        let capability = self.capabilities(&request.model)?;
        if let Some(feature) = request.missing(&capability) {
            return Err(Error::Unsupported {
                provider: self.name.clone(),
                model: request.model.clone(),
                feature,
            });
        }
        // The protocol's own limits, before a body exists: a cache plan or a
        // thinking budget the API would refuse is refused here, where it costs
        // no request and no tokens.
        wire::check(self.protocol, request, &capability)?;
        let built = wire::body(self.protocol, request, &capability);
        let bytes = serde_json::to_vec(&built.body).map_err(|error| {
            Error::bad_response(format!("the request body is not JSON: {error}"))
        })?;
        // The bytes are JSON, so the request says so. The scripted transport
        // ignored headers, which kept this missing from every fixture; a live
        // provider refuses a JSON body it was not told to expect, and the
        // listener tests read the declaration off the wire.
        let mut headers = self.headers.clone();
        headers.push((
            String::from("Content-Type"),
            String::from("application/json"),
        ));
        let response = self.transport.send(HttpRequest::post(
            self.url_for(&request.model),
            headers,
            bytes,
        ))?;
        if !response.is_success() {
            return Err(refusal(response));
        }
        Ok(EventStream::new(
            self.protocol,
            response.into_body(),
            built.clamped,
        ))
    }
}

/// Turn a failed response into the error a caller can act on.
fn refusal(response: Response) -> Error {
    let status = response.status();
    let retry_after = response
        .header("retry-after")
        .and_then(|value| value.trim().parse::<u64>().ok())
        .map(Duration::from_secs);
    let message = body_message(response);
    match status {
        429 => Error::RateLimited { retry_after },
        500..=599 => Error::Server { status, message },
        _ => Error::Refused { status, message },
    }
}

/// Read at most [`EXCERPT_LEN`] bytes of a failed response's body.
///
/// A provider that echoes the request back in its error body must not put a
/// conversation into a log line, and a body that never ends must not be read to
/// the end. The daemon still runs the result through the redaction filter.
fn body_message(response: Response) -> String {
    let mut body = response.into_body();
    let mut buffer = Vec::new();
    let limit = u64::try_from(EXCERPT_LEN).unwrap_or(u64::MAX);
    if body.by_ref().take(limit).read_to_end(&mut buffer).is_err() {
        return String::from("the response body could not be read");
    }
    let text = String::from_utf8_lossy(&buffer);
    wire::error_message(&text)
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use super::{AdapterKind, CompatibleProvider, refusal};
    use crate::replen_provider::capability::{Bounded, Capability, CapabilityTable, Feature};
    use crate::replen_provider::error::Error;
    use crate::replen_provider::message::Message;
    use crate::replen_provider::provider::Provider;
    use crate::replen_provider::request::{CompletionRequest, ToolDefinition};
    use crate::replen_provider::testing::ScriptedTransport;
    use crate::replen_provider::transport::{HttpRequest, Response};

    type Fallible = Result<(), Box<dyn std::error::Error>>;

    #[test]
    fn every_adapter_declares_its_auth_header() -> Fallible {
        // The two protocols spell it differently, and the scripted mock sends
        // no credential at all. A run reads this answer rather than naming a
        // header per provider.
        let bearer = AdapterKind::Openai
            .auth()
            .ok_or("the [OI] adapter must declare a credential header")?;
        assert_eq!(bearer.name(), "authorization");
        assert_eq!(bearer.format("key"), "Bearer key");
        let key = AdapterKind::Anthropic
            .auth()
            .ok_or("the messages adapter must declare a credential header")?;
        assert_eq!(key.name(), "x-api-key");
        assert_eq!(
            key.format("key"),
            "key",
            "the messages API carries the key in its own header"
        );
        assert_eq!(
            AdapterKind::Local.auth().map(|auth| auth.name().to_owned()),
            Some(String::from("authorization")),
            "a local server speaks the [OI] shape"
        );
        assert_eq!(
            AdapterKind::Mock.auth(),
            None,
            "the scripted transport authenticates nothing"
        );
        Ok(())
    }

    fn adapter(transport: ScriptedTransport) -> CompatibleProvider<ScriptedTransport> {
        CompatibleProvider::new(
            transport,
            "https://example/v1/",
            CapabilityTable::new().with("model", Capability::reference()),
        )
    }

    fn response(status: u16, headers: Vec<(String, String)>, body: &str) -> Response {
        Response::new(
            status,
            headers,
            Box::new(Cursor::new(body.as_bytes().to_vec())),
        )
    }

    #[test]
    fn the_url_is_the_base_and_the_protocol_path() -> Fallible {
        let provider = adapter(ScriptedTransport::new(Vec::new()));
        assert_eq!(provider.url(), "https://example/v1/chat/completions");
        assert_eq!(provider.name(), "compatible");
        Ok(())
    }

    #[test]
    fn a_clamped_output_limit_is_reported_on_the_stream() -> Fallible {
        // ADR-0011 decision 3: the adapter puts the bounded value on the wire
        // *and* reports that it did. The body says 16_384; the stream says why.
        let provider = adapter(ScriptedTransport::once(""));
        let request = CompletionRequest::new("model").with_max_output(200_000);
        let stream = provider.stream(&request)?;
        assert_eq!(
            stream.clamped(),
            Some(Bounded {
                value: 16_384,
                clamped: true
            }),
            "the clamp must not be dropped on the way out"
        );
        let sent = provider.transport().sent();
        let body = sent
            .first()
            .and_then(HttpRequest::json)
            .ok_or("the body was not JSON")?;
        assert_eq!(
            body.get("max_tokens").and_then(serde_json::Value::as_u64),
            Some(16_384),
            "the wire carries the same bounded number the stream reports"
        );
        Ok(())
    }

    #[test]
    fn a_limit_the_model_honours_is_not_reported_as_a_clamp() -> Fallible {
        let provider = adapter(ScriptedTransport::once(""));
        let request = CompletionRequest::new("model").with_max_output(1_000);
        let stream = provider.stream(&request)?;
        assert_eq!(stream.clamped(), None, "1_000 is inside the model's 16_384");
        Ok(())
    }

    #[test]
    fn an_unknown_model_is_refused_before_the_transport_is_asked() -> Fallible {
        let provider = adapter(ScriptedTransport::new(Vec::new()));
        let error = provider.stream(&CompletionRequest::new("other")).err();
        assert!(
            matches!(error, Some(Error::UnknownModel { .. })),
            "unexpected: {error:?}"
        );
        assert_eq!(provider.transport.sends(), 0, "nothing may be sent");
        Ok(())
    }

    #[test]
    fn a_missing_capability_is_refused_before_the_transport_is_asked() -> Fallible {
        let transport = ScriptedTransport::new(Vec::new());
        let mut record = Capability::reference();
        record.tools.streaming = false;
        let provider = CompatibleProvider::new(
            transport,
            "https://example/v1",
            CapabilityTable::new().with("model", record),
        );
        let request = CompletionRequest::new("model")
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
        assert_eq!(
            provider.transport.sends(),
            0,
            "a capability the model lacks must cost no request"
        );
        Ok(())
    }

    #[test]
    fn a_rate_limit_carries_its_retry_after() -> Fallible {
        let error = refusal(response(
            429,
            vec![(String::from("Retry-After"), String::from("2"))],
            "{\"error\":{\"message\":\"slow\"}}",
        ));
        assert_eq!(
            error,
            Error::RateLimited {
                retry_after: Some(std::time::Duration::from_secs(2))
            }
        );
        assert!(error.retryable());
        Ok(())
    }

    #[test]
    fn a_rate_limit_without_the_header_still_refuses() -> Fallible {
        let error = refusal(response(429, Vec::new(), "slow down"));
        assert_eq!(error, Error::RateLimited { retry_after: None });
        Ok(())
    }

    #[test]
    fn a_server_failure_names_the_status_and_the_message() -> Fallible {
        let error = refusal(response(
            503,
            Vec::new(),
            "{\"error\":{\"message\":\"overloaded\"}}",
        ));
        assert_eq!(
            error,
            Error::Server {
                status: 503,
                message: String::from("overloaded")
            }
        );
        Ok(())
    }

    #[test]
    fn a_client_error_is_not_retryable() -> Fallible {
        let error = refusal(response(400, Vec::new(), "bad schema"));
        assert_eq!(
            error,
            Error::Refused {
                status: 400,
                message: String::from("bad schema")
            }
        );
        assert!(!error.retryable());
        Ok(())
    }

    #[test]
    fn every_request_declares_its_json_body() -> Fallible {
        // The scripted transport ignores headers, so only a test that reads
        // them keeps this from disappearing until a live provider refuses the
        // body it was not told to expect.
        let provider = adapter(ScriptedTransport::once(""));
        provider.stream(&CompletionRequest::new("model"))?;
        let sent = provider.transport().sent();
        assert_eq!(
            sent.first()
                .and_then(|request| request.header("content-type")),
            Some("application/json")
        );
        Ok(())
    }

    #[test]
    fn a_header_is_sent_and_never_printed() -> Fallible {
        let transport = ScriptedTransport::once("");
        let provider = adapter(transport).with_header("Authorization", "Bearer secret-value");
        provider.stream(&CompletionRequest::new("model"))?;
        let sent = provider.transport.sent();
        assert_eq!(
            sent.first()
                .and_then(|request| request.header("authorization")),
            Some("Bearer secret-value")
        );
        let printed = format!("{:?}", sent.first());
        assert!(
            !printed.contains("secret-value"),
            "the key leaked into a Debug: {printed}"
        );
        Ok(())
    }

    #[test]
    fn the_body_that_was_sent_is_the_request() -> Fallible {
        let transport = ScriptedTransport::once("");
        let provider = adapter(transport);
        let mut request = CompletionRequest::new("model");
        request.messages = vec![Message::user("hi")];
        provider.stream(&request)?;
        let sent = provider.transport.sent();
        let body = sent
            .first()
            .and_then(HttpRequest::json)
            .ok_or("the body was not JSON")?;
        assert_eq!(body.get("model").and_then(|v| v.as_str()), Some("model"));
        assert_eq!(
            body.get("messages")
                .and_then(|messages| messages.get(0))
                .and_then(|message| message.get("content"))
                .and_then(|content| content.as_str()),
            Some("hi")
        );
        Ok(())
    }
}
