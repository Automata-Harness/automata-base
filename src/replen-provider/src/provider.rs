//! The one trait a caller writes against.
//!
//! # What it promises
//!
//! - **Stream a completion.** [`Provider::stream`] opens a turn and answers with
//!   an iterator of [`crate::replen_provider::Event`]s. Nothing about a provider's wire format,
//!   field names or stop vocabulary crosses this boundary.
//! - **Deliver tool calls.** Tool calls arrive as events, in the order the model
//!   asked for them, with their arguments already validated.
//! - **Report usage.** Usage arrives normalised, and the finished turn carries
//!   the total.
//! - **Report capabilities.** [`Provider::capabilities`] answers with the model's
//!   record, which is what routing reads instead of guessing.
//!
//! # What it refuses
//!
//! [`Provider::stream`] refuses, before it sends anything, when the request asks
//! for a capability the model's record does not carry. That is a typed
//! [`Error::Unsupported`] naming the feature, not a 400 discovered after a round
//! trip, and `tests/quirks.rs` proves the transport was never asked: the check
//! is only worth what a test can see it do.
//!
//! # Why it is object-safe
//!
//! No method takes a generic parameter, returns `Self`, or borrows `Self` in a
//! way a trait object cannot express, so a caller can hold a `Box<dyn Provider>`
//! and a test can swap one for a scripted one. `replen-testkit`'s fake is written
//! against exactly this constraint.

use crate::replen_provider::capability::Capability;
use crate::replen_provider::completion::Completion;
use crate::replen_provider::error::Error;
use crate::replen_provider::request::CompletionRequest;
use crate::replen_provider::stream::EventStream;

/// A model provider.
pub trait Provider {
    /// The capability record for `model`.
    ///
    /// # Errors
    ///
    /// [`Error::UnknownModel`] when the provider does not hold a record for it.
    /// Refusing is deliberate: a conservative default would make every tool
    /// call fail as "unsupported" without ever naming the model nobody
    /// registered.
    fn capabilities(&self, model: &str) -> Result<Capability, Error>;

    /// Open a turn.
    ///
    /// # Errors
    ///
    /// [`Error::UnknownModel`] or [`Error::Unsupported`] before the request is
    /// sent, then whatever the transport reports.
    fn stream(&self, request: &CompletionRequest) -> Result<EventStream, Error>;

    /// Run a whole turn and answer with it.
    ///
    /// # Errors
    ///
    /// Whatever [`Provider::stream`] or the stream itself reports.
    fn complete(&self, request: &CompletionRequest) -> Result<Completion, Error> {
        self.stream(request)?.complete()
    }

    /// Whether a live spend gate must authorize every call before it is sent.
    ///
    /// Scripted and test providers return `false` by default; live production
    /// adapters are wrapped with `true` so permission, network and budget
    /// enforcement sits before the first outbound request.
    fn requires_spend_gate(&self) -> bool {
        false
    }

    /// The provider name and endpoint base URL for the spend gate, when live.
    fn spend_endpoint(&self) -> Option<(&str, &str)> {
        None
    }
}
