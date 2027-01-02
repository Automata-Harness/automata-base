//! Which wire format an adapter speaks.
//!
//! `SPEC.md` section 7.1 gives the reference implementation two paths - chat
//! completions and responses - and every provider in the table speaks one of
//! them, or something compatible with one of them. The protocol is a property
//! of the *adapter*, not of the model: one endpoint serves both paths from the
//! same base URL, and the model's capability record does not change when the
//! path does.
//!
//! [`Protocol::Messages`] is the third path, and it is a path rather than an
//! `OI` dialect: named events, `tool_use` blocks, and explicit `cache_control`
//! markers have no `OI` spelling at all. It is a variant here because the trait
//! already carries a protocol, and a second adapter type would be a second place
//! for the capability check, the refusal mapping and the stream to be written.
//!
//! The decoder and the body builder for each protocol live in `crate::replen_provider::wire`,
//! one module each, so adding a path is adding a module rather than adding a
//! branch to the turn loop.

use core::fmt;

/// A wire format this crate can speak.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Protocol {
    /// `POST /chat/completions`: one `choices` array, deltas inside it, and a
    /// `[DONE]` sentinel.
    ChatCompletions,
    /// `POST /responses`: named events, input items rather than messages, and a
    /// terminal `response.completed` that carries the usage.
    Responses,
    /// `POST /messages`: named events, `content_block` deltas, `tool_use` and
    /// `thinking` blocks, and explicit `cache_control` markers.
    Messages,
    /// `POST /models/{model}:streamGenerateContent?alt=sse`: Gemini native
    /// `contents`/`parts`/`functionCall` streaming events.
    Gemini,
}

impl Protocol {
    /// The path, appended to the provider's base URL.
    #[must_use]
    pub const fn path(self) -> &'static str {
        match self {
            Self::ChatCompletions => "/chat/completions",
            Self::Responses => "/responses",
            Self::Messages => "/messages",
            Self::Gemini => "/models",
        }
    }

    /// The name a log line or an error uses.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::ChatCompletions => "chat-completions",
            Self::Responses => "responses",
            Self::Messages => "messages",
            Self::Gemini => "gemini",
        }
    }
}

impl fmt::Display for Protocol {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.label())
    }
}

#[cfg(test)]
mod tests {
    use super::Protocol;

    #[test]
    fn a_protocol_names_its_path() {
        assert_eq!(Protocol::ChatCompletions.path(), "/chat/completions");
        assert_eq!(Protocol::Responses.path(), "/responses");
        assert_eq!(Protocol::Messages.path(), "/messages");
        assert_eq!(Protocol::Gemini.path(), "/models");
        assert_eq!(Protocol::ChatCompletions.to_string(), "chat-completions");
        assert_eq!(Protocol::Responses.to_string(), "responses");
        assert_eq!(Protocol::Messages.to_string(), "messages");
        assert_eq!(Protocol::Gemini.to_string(), "gemini");
    }

    #[test]
    fn every_protocol_has_a_distinct_path_and_label() {
        let protocols = [
            Protocol::ChatCompletions,
            Protocol::Responses,
            Protocol::Messages,
            Protocol::Gemini,
        ];
        let mut paths: Vec<&str> = protocols.iter().map(|p| p.path()).collect();
        let mut labels: Vec<&str> = protocols.iter().map(|p| p.label()).collect();
        paths.sort_unstable();
        paths.dedup();
        labels.sort_unstable();
        labels.dedup();
        assert_eq!(paths.len(), protocols.len(), "two protocols share a path");
        assert_eq!(labels.len(), protocols.len(), "two protocols share a label");
    }
}
