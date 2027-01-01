//! The conversation a request carries, and the one quirk that lives on the
//! request side.
//!
//! # Tool results keyed by name
//!
//! `SPEC.md` section 7.1 lists "tool results identified by name instead of call
//! id" as a provider quirk, and `docs/providers.md` says what to do with it: a
//! result keyed by name is matched to the single pending call of that name, and
//! if two calls share a name the mapping is refused rather than guessed.
//!
//! That rule cannot live in the adapter's stream parser, because it is not
//! about a stream: it is about the *request* the harness builds after the model
//! asked for two calls to the same tool. So it lives here, in
//! [`Conversation::tool_result`], and the caller never handles a call id at all
//! unless it wants to. A caller that does know the id passes it, and no
//! matching happens.
//!
//! # Why the name is kept
//!
//! A provider with no call ids (the Ollama shape) identifies a call by its
//! name, so the answer to that call has to quote the name as well as the id the
//! adapter synthesised. [`Message::tool_call_id`] and [`Message::name`] are
//! both filled in when the pending call was identified by name, and only the id
//! otherwise.

use crate::replen_provider::completion::{Completion, ToolCall};
use crate::replen_provider::error::Error;

/// Who is speaking.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    /// The operator's instructions.
    System,
    /// The human, or the harness speaking for the human.
    User,
    /// The model.
    Assistant,
    /// The result of a tool the model asked for.
    Tool,
}

impl Role {
    /// The name a `OI`-compatible request uses.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::System => "system",
            Self::User => "user",
            Self::Assistant => "assistant",
            Self::Tool => "tool",
        }
    }
}

/// One piece of a message that is not plain text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Part {
    /// Text.
    Text(String),
    /// An image, by URL or by `data:` URI.
    Image {
        /// Where the image is.
        url: String,
    },
}

/// What a message says.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Content {
    /// One run of text.
    Text(String),
    /// Several pieces, in order, which is what an image request needs.
    Parts(Vec<Part>),
}

impl Content {
    /// The text of the message, with parts concatenated and images omitted.
    #[must_use]
    pub fn text(&self) -> String {
        match self {
            Self::Text(text) => text.clone(),
            Self::Parts(parts) => parts
                .iter()
                .filter_map(|part| match part {
                    Part::Text(text) => Some(text.as_str()),
                    Part::Image { .. } => None,
                })
                .collect::<Vec<_>>()
                .join("\n"),
        }
    }

    /// Whether the message carries an image.
    #[must_use]
    pub fn has_image(&self) -> bool {
        match self {
            Self::Text(_) => false,
            Self::Parts(parts) => parts.iter().any(|part| matches!(part, Part::Image { .. })),
        }
    }
}

/// One provider-native reasoning block carried back unchanged on the next
/// request.
///
/// `kind` is the wire block type (for example `thinking` or
/// `redacted_thinking`), `text` its display text when any, and `signature` the
/// opaque provider signature or encrypted payload. It is never rendered as
/// answer text and never rewritten: providers reject modified blocks.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ReasoningBlock {
    /// Wire block type, such as `thinking` or `redacted_thinking`.
    pub kind: String,
    /// Display text supplied by the provider, if any.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub text: String,
    /// Opaque signature or encrypted payload, kept byte-exact.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub signature: String,
}

/// One message in a conversation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Message {
    /// Who is speaking.
    pub role: Role,
    /// What they said.
    pub content: Content,
    /// The calls an assistant message asked for.
    pub tool_calls: Vec<ToolCall>,
    /// The call a tool message answers.
    pub tool_call_id: Option<String>,
    /// The tool's name, when the provider identifies calls by name.
    pub name: Option<String>,
    /// Provider-native reasoning blocks to echo back unchanged.
    pub reasoning: Vec<ReasoningBlock>,
}

impl Message {
    /// A system message.
    pub fn system(text: impl Into<String>) -> Self {
        Self::text(Role::System, text)
    }

    /// A user message.
    pub fn user(text: impl Into<String>) -> Self {
        Self::text(Role::User, text)
    }

    /// A user message that carries an image and a caption.
    pub fn user_with_image(caption: impl Into<String>, url: impl Into<String>) -> Self {
        Self {
            role: Role::User,
            content: Content::Parts(vec![
                Part::Text(caption.into()),
                Part::Image { url: url.into() },
            ]),
            tool_calls: Vec::new(),
            tool_call_id: None,
            name: None,
            reasoning: Vec::new(),
        }
    }

    /// A user message that carries one or more images and a caption.
    pub fn user_with_images<I, S>(caption: impl Into<String>, urls: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        let mut parts = vec![Part::Text(caption.into())];
        parts.extend(urls.into_iter().map(|url| Part::Image { url: url.into() }));
        Self {
            role: Role::User,
            content: Content::Parts(parts),
            tool_calls: Vec::new(),
            tool_call_id: None,
            name: None,
            reasoning: Vec::new(),
        }
    }

    /// An assistant message that asks for tools.
    #[must_use]
    pub fn assistant(completion: &Completion) -> Self {
        Self {
            role: Role::Assistant,
            content: Content::Text(completion.text.clone()),
            tool_calls: completion.tool_calls.clone(),
            tool_call_id: None,
            name: None,
            reasoning: completion.reasoning.clone(),
        }
    }

    /// A tool result, already resolved to a call.
    pub fn tool_result(
        call_id: impl Into<String>,
        name: Option<String>,
        text: impl Into<String>,
    ) -> Self {
        Self {
            role: Role::Tool,
            content: Content::Text(text.into()),
            tool_calls: Vec::new(),
            tool_call_id: Some(call_id.into()),
            name,
            reasoning: Vec::new(),
        }
    }

    fn text(role: Role, text: impl Into<String>) -> Self {
        Self {
            role,
            content: Content::Text(text.into()),
            tool_calls: Vec::new(),
            tool_call_id: None,
            name: None,
            reasoning: Vec::new(),
        }
    }

    /// Whether the message carries an image.
    #[must_use]
    pub fn has_image(&self) -> bool {
        self.content.has_image()
    }
}

/// One answer to a tool call, as the caller knows it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ToolResult {
    /// The call it answers, when the caller knows.
    pub call_id: Option<String>,
    /// The tool it answers. Always known: a result that names nothing cannot be
    /// matched at all.
    pub name: String,
    /// What the tool returned.
    pub content: String,
}

impl ToolResult {
    /// A result that answers a specific call.
    pub fn for_call(call_id: impl Into<String>, content: impl Into<String>) -> Self {
        Self {
            call_id: Some(call_id.into()),
            name: String::new(),
            content: content.into(),
        }
    }

    /// A result that names the tool and lets the conversation find the call.
    pub fn for_name(name: impl Into<String>, content: impl Into<String>) -> Self {
        Self {
            call_id: None,
            name: name.into(),
            content: content.into(),
        }
    }
}

/// A conversation being built for a request.
///
/// The only reason this type exists rather than a bare `Vec<Message>` is that
/// it remembers which calls are still unanswered, which is what makes a result
/// keyed by name resolvable and what makes two calls of the same name a
/// refusal instead of a guess.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Conversation {
    messages: Vec<Message>,
    pending: Vec<ToolCall>,
}

impl Conversation {
    /// An empty conversation.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Add a system message.
    pub fn system(&mut self, text: impl Into<String>) -> &mut Self {
        self.messages.push(Message::system(text));
        self
    }

    /// Add a user message.
    pub fn user(&mut self, text: impl Into<String>) -> &mut Self {
        self.messages.push(Message::user(text));
        self
    }

    /// Add a user message with an image.
    pub fn user_with_image(
        &mut self,
        caption: impl Into<String>,
        url: impl Into<String>,
    ) -> &mut Self {
        self.messages.push(Message::user_with_image(caption, url));
        self
    }

    /// Add a user message carrying one or more images.
    pub fn user_with_images<I, S>(&mut self, caption: impl Into<String>, urls: I) -> &mut Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.messages.push(Message::user_with_images(caption, urls));
        self
    }

    /// Add the model's turn, and remember the calls it made.
    pub fn assistant(&mut self, completion: &Completion) -> &mut Self {
        self.pending.extend(completion.tool_calls.iter().cloned());
        self.messages.push(Message::assistant(completion));
        self
    }

    /// Add a tool result, resolving a name to the call it answers.
    ///
    /// # Errors
    ///
    /// [`Error::AmbiguousToolResult`] when two pending calls share the name,
    /// and [`Error::UnresolvedToolResult`] when none does. Both are refusals
    /// rather than guesses because the wrong call id puts the answer in the
    /// wrong place in the transcript, and the model then reasons over a
    /// transcript that lies.
    pub fn tool_result(&mut self, result: ToolResult) -> Result<&mut Self, Error> {
        let (call_id, name) = if let Some(call_id) = result.call_id {
            // A call the provider identified by name needs the name on the
            // wire as well, because the id is a synthesis. An id the caller
            // supplied that matches no pending call is still sent: replaying
            // a restored transcript has no pending calls to match against.
            let name = self
                .pending
                .iter()
                .find(|call| call.id == call_id)
                .filter(|call| call.identified_by_name())
                .map(|call| call.name.clone());
            self.pending.retain(|call| call.id != call_id);
            (call_id, name)
        } else {
            let matches: Vec<usize> = self
                .pending
                .iter()
                .enumerate()
                .filter(|(_, call)| call.name == result.name)
                .map(|(position, _)| position)
                .collect();
            match matches.as_slice() {
                [] => {
                    return Err(Error::UnresolvedToolResult { name: result.name });
                }
                [only] => {
                    let call = self.pending.remove(*only);
                    // A call the provider identified by name needs the name
                    // on the wire as well, because the id is a synthesis.
                    let name = if call.identified_by_name() {
                        Some(call.name.clone())
                    } else {
                        None
                    };
                    (call.id, name)
                }
                [_, _, ..] => {
                    return Err(Error::AmbiguousToolResult {
                        name: result.name,
                        calls: matches.len(),
                    });
                }
            }
        };
        self.messages
            .push(Message::tool_result(call_id, name, result.content));
        Ok(self)
    }

    /// Rebuild a conversation from an ordered message list.
    ///
    /// The pending calls are derived from the messages: every tool call an
    /// assistant message made stays pending until a tool message answers it by
    /// call id. This is the seam a daemon uses when it restores a conversation
    /// from its event log.
    #[must_use]
    pub fn from_messages(messages: Vec<Message>) -> Self {
        let mut pending: Vec<ToolCall> = Vec::new();
        for message in &messages {
            if message.role == Role::Assistant {
                pending.extend(message.tool_calls.iter().cloned());
            }
            if message.role == Role::Tool
                && let Some(call_id) = &message.tool_call_id
            {
                pending.retain(|call| call.id != *call_id);
            }
        }
        Self { messages, pending }
    }

    /// Keep at most keep messages, backing the cut up so it never splits a
    /// tool cycle and never leaves a trailing tool result or unresolved call.
    #[must_use]
    pub fn rewind_boundary(&self, keep: usize) -> Self {
        let mut end = keep.min(self.messages.len());
        loop {
            if end == 0 {
                return Self::new();
            }
            let prefix = &self.messages[..end];
            let ends_in_tool = prefix
                .last()
                .is_some_and(|message| message.role == Role::Tool);
            if ends_in_tool {
                end -= 1;
                continue;
            }
            let unresolved = Self::from_messages(prefix.to_vec()).pending().len();
            if unresolved > 0 {
                end -= 1;
                continue;
            }
            return Self::from_messages(prefix.to_vec());
        }
    }

    /// The messages, in order.
    #[must_use]
    pub fn messages(&self) -> &[Message] {
        &self.messages
    }

    /// The calls that are still unanswered.
    #[must_use]
    pub fn pending(&self) -> &[ToolCall] {
        &self.pending
    }

    /// Whether any message carries an image.
    pub fn has_image(&self) -> bool {
        self.messages.iter().any(Message::has_image)
    }
}

#[cfg(test)]
mod tests {
    use super::{Content, Conversation, Message, Part, Role, ToolResult};
    use crate::replen_provider::completion::{Completion, ToolCall, TurnEnd};

    type Fallible = Result<(), Box<dyn std::error::Error>>;

    fn asking_for(calls: &[(&str, &str)]) -> Completion {
        Completion {
            tool_calls: calls
                .iter()
                .map(|(id, name)| ToolCall::new(*id, *name, "{}"))
                .collect(),
            end: TurnEnd::ToolCalls,
            ..Completion::empty()
        }
    }

    #[test]
    fn a_result_keyed_by_name_finds_its_one_pending_call() -> Fallible {
        let mut conversation = Conversation::new();
        conversation.user("list the files");
        conversation.assistant(&asking_for(&[("call_1", "list_files")]));
        conversation.tool_result(ToolResult::for_name("list_files", "a.rs"))?;
        let message = conversation
            .messages()
            .last()
            .ok_or("the result was not appended")?;
        assert_eq!(message.role, Role::Tool);
        assert_eq!(message.tool_call_id.as_deref(), Some("call_1"));
        assert_eq!(message.name, None, "an id-carrying call needs no name");
        assert_eq!(conversation.pending(), []);
        Ok(())
    }

    #[test]
    fn a_result_keyed_by_name_against_two_same_named_calls_is_refused() -> Fallible {
        let mut conversation = Conversation::new();
        conversation.assistant(&asking_for(&[("call_1", "repl"), ("call_2", "repl")]));
        let error = conversation
            .tool_result(ToolResult::for_name("repl", "1"))
            .err();
        assert!(
            matches!(
                error,
                Some(crate::replen_provider::error::Error::AmbiguousToolResult { calls: 2, .. })
            ),
            "unexpected: {error:?}"
        );
        assert_eq!(conversation.pending().len(), 2, "nothing was consumed");
        Ok(())
    }

    #[test]
    fn a_result_keyed_by_name_that_matches_nothing_is_refused() -> Fallible {
        let mut conversation = Conversation::new();
        conversation.assistant(&asking_for(&[("call_1", "repl")]));
        let error = conversation
            .tool_result(ToolResult::for_name("write_file", "x"))
            .err();
        assert!(
            matches!(
                error,
                Some(crate::replen_provider::error::Error::UnresolvedToolResult { .. })
            ),
            "unexpected: {error:?}"
        );
        Ok(())
    }

    #[test]
    fn two_calls_of_the_same_name_are_answered_by_id() -> Fallible {
        let mut conversation = Conversation::new();
        conversation.assistant(&asking_for(&[("call_1", "repl"), ("call_2", "repl")]));
        conversation.tool_result(ToolResult::for_call("call_2", "second"))?;
        conversation.tool_result(ToolResult::for_call("call_1", "first"))?;
        assert_eq!(conversation.pending(), []);
        let ids: Vec<Option<&str>> = conversation
            .messages()
            .iter()
            .filter(|message| message.role == Role::Tool)
            .map(|message| message.tool_call_id.as_deref())
            .collect();
        assert_eq!(ids, vec![Some("call_2"), Some("call_1")]);
        Ok(())
    }

    #[test]
    fn a_call_identified_by_name_quotes_the_name_on_the_answer() -> Fallible {
        // The provider gave no id, so the adapter made the name the id; the
        // answer must carry the name too or the provider cannot match it.
        let mut conversation = Conversation::new();
        conversation.assistant(&asking_for(&[("repl", "repl")]));
        conversation.tool_result(ToolResult::for_name("repl", "4"))?;
        let message = conversation
            .messages()
            .last()
            .ok_or("the result was not appended")?;
        assert_eq!(message.tool_call_id.as_deref(), Some("repl"));
        assert_eq!(message.name.as_deref(), Some("repl"));
        Ok(())
    }

    #[test]
    fn an_image_message_says_it_carries_one() -> Fallible {
        let message = Message::user_with_image("what is this", "https://example/x.png");
        assert!(message.has_image());
        assert_eq!(message.content.text(), "what is this");
        assert!(!Message::user("plain").has_image());
        assert_eq!(Message::user("plain").role, Role::User);
        assert_eq!(Message::system("rules").role, Role::System);
        assert!(matches!(
            Message::user_with_image("c", "u").content,
            Content::Parts(parts) if matches!(parts.last(), Some(Part::Image { .. }))
        ));
        Ok(())
    }

    #[test]
    fn an_image_in_the_conversation_is_visible_to_the_request_check() -> Fallible {
        let mut conversation = Conversation::new();
        assert!(!conversation.has_image());
        conversation.user_with_image("look", "https://example/x.png");
        assert!(conversation.has_image());
        Ok(())
    }

    #[test]
    fn rewind_boundary_never_splits_a_tool_cycle() {
        let call = ToolCall::new("call_1", "repl", "{}");
        let mut conversation = Conversation::new();
        conversation.user("question");
        let mut completion = Completion::empty();
        completion.end = crate::replen_provider::completion::TurnEnd::ToolCalls;
        completion.tool_calls = vec![call];
        conversation.assistant(&completion);
        conversation
            .tool_result(ToolResult::for_call("call_1", "result"))
            .unwrap_or_else(|error| panic!("{}: {error:?}", "result"));
        conversation.user("next question");
        assert_eq!(conversation.messages().len(), 4);
        let split_call = conversation.rewind_boundary(2);
        assert_eq!(
            split_call.messages().len(),
            1,
            "assistant call must be dropped with its result"
        );
        assert_eq!(split_call.messages()[0].content.text(), "question");
        let split_result = conversation.rewind_boundary(3);
        assert_eq!(
            split_result.messages().len(),
            1,
            "a dangling tool result is not a boundary"
        );
        assert_eq!(conversation.rewind_boundary(4).messages().len(), 4);
        assert_eq!(conversation.rewind_boundary(0).messages().len(), 0);
    }

    #[test]
    fn rewind_drops_compaction_summary_in_hidden_suffix_and_keeps_earlier_summary() {
        let marker = "--- compaction ---\nsummary of earlier work";
        let mut conversation = Conversation::new();
        conversation.user("kept question");
        conversation.user(marker);
        conversation.user("hidden question");
        let cut_before_hidden_summary = conversation.rewind_boundary(2);
        assert_eq!(cut_before_hidden_summary.messages().len(), 2);
        assert!(
            cut_before_hidden_summary.messages()[1]
                .content
                .text()
                .starts_with("--- compaction ---")
        );
        assert!(
            cut_before_hidden_summary
                .messages()
                .iter()
                .all(|message| !message.content.text().contains("hidden question"))
        );

        let mut later = Conversation::new();
        later.user("kept");
        later.user("hidden");
        later.user("--- compaction ---\nsummary of hidden work");
        let cut_before_summary = later.rewind_boundary(2);
        assert_eq!(cut_before_summary.messages().len(), 2);
        assert!(
            cut_before_summary
                .messages()
                .iter()
                .all(|message| !message.content.text().contains("compaction"))
        );
    }
}
