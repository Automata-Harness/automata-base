//! The facts: what was asked, what was answered, and who answered.
//!
//! A question's whole life is five facts, and the inbox is a fold over them. The
//! vocabulary is here and the fold is in [`crate::Inbox`], for the reason
//! `automata-events` states once: a fact is what happened and a projection is what
//! that means, and a projection that writes its own facts cannot be replayed.
//!
//! # Every answer carries its source
//!
//! [`AnswerSource`] is not decoration. An answer from a policy rule and an
//! answer from the owner are the same [`Answer`] and a different *state*:
//! [`State::AutoAnswered`](crate::State::AutoAnswered) against
//! [`State::Answered`](crate::State::Answered). Deriving the state from the
//! source means there is no way to record an automatic answer as though a human
//! gave it - the two fields cannot disagree, because there is one field.
//!
//! # Nothing here expires on its own
//!
//! [`QuestionEvent::Expired`] is a fact somebody recorded, with a reason and a
//! time. No clock is read anywhere in this crate, so a question cannot expire
//! while nobody is looking: it stays open until a caller decides otherwise, and
//! a caller that decides records why. A question that vanished silently would be
//! a blocked run that looks like a slow one, which is the worst outcome this
//! module exists to prevent.

use automata_roles::RoleId;
use serde::{Deserialize, Serialize};

use crate::ask::{QuestionId, QuestionKind, QuestionRecord};

/// What a human chose.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub enum Answer {
    /// One of the options, by index.
    Choose(usize),
    /// None of them: the answer is no, and the question is closed.
    ///
    /// Distinct from choosing an option labelled "no": a decline is a human
    /// saying the question itself is wrong, and the record keeps that apart so
    /// an audit can count refusals that were not options.
    Decline,
}

impl Answer {
    /// The option chosen, when one was.
    #[must_use]
    pub const fn choice(self) -> Option<usize> {
        match self {
            Self::Choose(index) => Some(index),
            Self::Decline => None,
        }
    }

    /// Whether the human declined rather than chose.
    #[must_use]
    pub const fn is_decline(self) -> bool {
        matches!(self, Self::Decline)
    }
}

/// Who answered.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(tag = "source", rename_all = "snake_case")]
pub enum AnswerSource {
    /// The owner, at the inbox in the TUI or the CLI.
    Owner,
    /// An editor client, over ACP. The client is named so the audit says which
    /// surface answered, not merely that one did.
    AcpClient {
        /// The client's name, as its `hello` handshake gave it.
        client: String,
    },
    /// A triage policy rule, which answered without a person.
    Policy {
        /// The rule that matched.
        rule: String,
    },
    /// A deadline the caller recorded. The crate reads no clock, so the caller
    /// that decides a question waited too long is the caller that says so.
    Timeout,
}

impl AnswerSource {
    /// Whether a rule answered rather than a person or a deadline.
    ///
    /// This is the whole of the state derivation: an answer a person did not
    /// give is an automatic answer, and there is no third case.
    #[must_use]
    pub const fn is_policy(&self) -> bool {
        matches!(self, Self::Policy { .. })
    }

    /// The word an event and a log line use.
    #[must_use]
    pub const fn as_str(&self) -> &'static str {
        match self {
            Self::Owner => "owner",
            Self::AcpClient { .. } => "acp_client",
            Self::Policy { .. } => "policy",
            Self::Timeout => "timeout",
        }
    }
}

/// The second ask of a question that already existed.
///
/// Recorded so a merge is auditable: the inbox shows one question, and the log
/// shows that somebody else asked it too, in their own words at their own time.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub struct DuplicateAsk {
    /// The role that asked the second time.
    pub asker: RoleId,
    /// The kind it asked under. Equal to the question's, by construction; kept
    /// so the merge reads on its own without a lookup.
    pub kind: QuestionKind,
    /// The text, which is equal to the question's for the same reason.
    pub text: String,
    /// When the second ask arrived.
    pub at_ms: u64,
}

/// One fact about one question.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum QuestionEvent {
    /// A question was opened, with the triage decision that opened it.
    Asked {
        /// The question, in its durable form.
        question: QuestionRecord,
        /// Why it became a question rather than a decision or a suggestion.
        rationale: String,
    },
    /// A question was answered. The source decides which state it lands in.
    Answered {
        /// The question.
        id: QuestionId,
        /// What was chosen.
        answer: Answer,
        /// Who or what chose it.
        source: AnswerSource,
        /// When.
        at_ms: u64,
        /// Why this answer, in the answerer's words or the rule's.
        rationale: String,
    },
    /// A question was closed unanswered because it ran out of time.
    Expired {
        /// The question.
        id: QuestionId,
        /// Why it was allowed to expire. Never empty: a silent expiry is the
        /// failure mode this fact exists to make impossible.
        reason: String,
        /// When.
        at_ms: u64,
    },
    /// A question was withdrawn by whoever asked it.
    Cancelled {
        /// The question.
        id: QuestionId,
        /// Why it was withdrawn.
        reason: String,
        /// When.
        at_ms: u64,
    },
    /// A second, identical ask was folded into an open question.
    Merged {
        /// The question it merged into.
        into: QuestionId,
        /// The ask that was folded in.
        duplicate: DuplicateAsk,
        /// Why the second ask was folded in rather than opened.
        rationale: String,
    },
}

impl QuestionEvent {
    /// The question this fact is about.
    #[must_use]
    pub const fn question_id(&self) -> QuestionId {
        match self {
            Self::Asked { question, .. } => question.id,
            Self::Answered { id, .. } | Self::Expired { id, .. } | Self::Cancelled { id, .. } => {
                *id
            }
            Self::Merged { into, .. } => *into,
        }
    }

    /// The kind of fact, as the log's `kind` column spells it.
    ///
    /// The same string the serde tag uses, so a log line and a decoded event
    /// cannot disagree about what happened.
    #[must_use]
    pub const fn kind(&self) -> &'static str {
        match self {
            Self::Asked { .. } => "asked",
            Self::Answered { .. } => "answered",
            Self::Expired { .. } => "expired",
            Self::Cancelled { .. } => "cancelled",
            Self::Merged { .. } => "merged",
        }
    }

    /// The fact as one line of canonical text.
    ///
    /// The durable form is the serialized event and nothing else: an inbox
    /// rebuilt from these lines is the inbox that was there before the restart,
    /// which is what "durable" means here. `serde_json`'s object order follows
    /// the field order of the type, so two runs of the same log produce the same
    /// bytes.
    ///
    /// # Errors
    ///
    /// [`serde_json::Error`] when a payload cannot be encoded, which is a bug in
    /// a `Serialize` implementation rather than a runtime condition.
    pub fn to_line(&self) -> Result<String, serde_json::Error> {
        serde_json::to_string(self)
    }

    /// Read a line back.
    ///
    /// # Errors
    ///
    /// [`serde_json::Error`] when the text is not an event of this build.
    pub fn from_line(text: &str) -> Result<Self, serde_json::Error> {
        serde_json::from_str(text)
    }
}

#[cfg(test)]
mod tests {
    use automata_roles::RoleId;

    use super::{Answer, AnswerSource, DuplicateAsk, QuestionEvent};
    use crate::ask::{Choice, QuestionId, QuestionKind, QuestionRecord};

    type Fallible = Result<(), Box<dyn std::error::Error>>;

    fn record() -> QuestionRecord {
        QuestionRecord {
            id: QuestionId::first(),
            asker: RoleId::Plan,
            kind: QuestionKind::RiskAcceptance,
            text: String::from("accept the risk?"),
            blocking: true,
            choices: vec![
                Choice::new("accept", "recorded"),
                Choice::new("no", "stops"),
            ],
            recommendation: 0,
            evidence: vec![String::from("SPEC.md section 4")],
            run: None,
            asked_at_ms: 1_000,
        }
    }

    #[test]
    fn every_event_round_trips_through_its_line() -> Fallible {
        let events = vec![
            QuestionEvent::Asked {
                question: record(),
                rationale: String::from("blocking and unmatched"),
            },
            QuestionEvent::Answered {
                id: QuestionId::first(),
                answer: Answer::Choose(1),
                source: AnswerSource::AcpClient {
                    client: String::from("zed"),
                },
                at_ms: 2_000,
                rationale: String::from("the risk is worth it"),
            },
            QuestionEvent::Expired {
                id: QuestionId::first(),
                reason: String::from("the session ended"),
                at_ms: 3_000,
            },
            QuestionEvent::Cancelled {
                id: QuestionId::first(),
                reason: String::from("the plan changed"),
                at_ms: 4_000,
            },
            QuestionEvent::Merged {
                into: QuestionId::first(),
                duplicate: DuplicateAsk {
                    asker: RoleId::Plan,
                    kind: QuestionKind::RiskAcceptance,
                    text: String::from("accept the risk?"),
                    at_ms: 5_000,
                },
                rationale: String::from("an identical question is already open"),
            },
        ];
        for event in events {
            let line = event.to_line()?;
            assert!(!line.contains('\n'), "an event is one line: {line}");
            assert_eq!(QuestionEvent::from_line(&line)?, event);
            assert!(line.contains(event.kind()), "{line} does not name its kind");
            assert_eq!(event.question_id(), QuestionId::first());
        }
        Ok(())
    }

    #[test]
    fn a_source_names_who_answered_and_only_a_policy_is_automatic() {
        let sources = [
            (AnswerSource::Owner, false),
            (
                AnswerSource::AcpClient {
                    client: String::from("zed"),
                },
                false,
            ),
            (
                AnswerSource::Policy {
                    rule: String::from("cheap-top-up"),
                },
                true,
            ),
            (AnswerSource::Timeout, false),
        ];
        for (source, automatic) in sources {
            assert_eq!(source.is_policy(), automatic, "{source:?}");
            assert_ne!(source.as_str(), "");
        }
    }

    #[test]
    fn a_decline_is_not_an_option() {
        assert_eq!(Answer::Choose(2).choice(), Some(2));
        assert!(Answer::Decline.choice().is_none());
        assert!(Answer::Decline.is_decline());
        assert!(!Answer::Choose(0).is_decline());
    }
}
