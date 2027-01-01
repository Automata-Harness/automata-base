//! Where a question appears, and the two ACP requests that carry it.
//!
//! # Routing a surface is a function, not a decision
//!
//! A question reaches a surface for one of two reasons: the owner is attached,
//! or an editor client is. [`Surfaces::route`] is that function - no clock, no
//! model, no map - and it is total: a configuration with no surface at all is
//! refused at construction, because a blocking question with nowhere to appear
//! is a run that looks slow instead of blocked.
//!
//! # One question, several surfaces, one event
//!
//! An editor client answering over ACP and the owner answering at the inbox
//! produce the *same* fact: [`QuestionEvent::Answered`], differing only in
//! [`AnswerSource`]. That is the point of mapping ACP onto these events rather
//! than onto a parallel notification: the inbox, the audit log and the TUI do
//! not need to know which surface answered, and a second answer path would be a
//! second state machine to keep honest.
//!
//! The two ACP methods this crate speaks are `session/request_permission` - for
//! a [`QuestionKind::Permission`], which is what that method is for - and
//! `elicitation/create` for the decisions the ladder leaves to a human, including
//! a workflow's human gate. The
//! choice is made from the question's kind and nothing else, so an editor and
//! the TUI cannot disagree about which surface a question belongs on.
//!
//! # What the payloads do not carry
//!
//! The ACP envelope the daemon owns - `sessionId`, and the `toolCall` a
//! permission request names - is not invented here. This crate supplies the
//! question half of the request and the mapping back, and the daemon adds what
//! it is the authority on. A fabricated `sessionId` would be a lie in a
//! protocol another program parses.

use serde_json::{Value, json};

use crate::replen_questions::ask::{Question, QuestionId, QuestionKind};
use crate::replen_questions::error::QuestionError;
use crate::replen_questions::event::{Answer, AnswerSource, QuestionEvent};

/// The ACP method a permission question is asked with.
pub const REQUEST_PERMISSION: &str = "session/request_permission";

/// The ACP method every other kind is asked with.
pub const ELICITATION_CREATE: &str = "elicitation/create";

/// One place a question can be seen and answered.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub enum Surface {
    /// The owner's inbox, in the TUI or the CLI.
    Inbox,
    /// An editor client, through ACP's `session/request_permission`.
    AcpPermission,
    /// An editor client, through ACP's `elicitation/create`.
    AcpElicitation,
}

impl Surface {
    /// The word a log line uses.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Inbox => "inbox",
            Self::AcpPermission => "acp.permission",
            Self::AcpElicitation => "acp.elicitation",
        }
    }
}

impl core::fmt::Display for Surface {
    fn fmt(&self, formatter: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        formatter.write_str(self.as_str())
    }
}

/// Which surfaces are attached to this workspace.
///
/// A value, not a query: the daemon knows whether an editor is connected and the
/// question machinery does not, so the configuration is passed in and the
/// routing stays a pure function of the question and it.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Surfaces {
    owner: bool,
    acp: bool,
}

/// Whether one question surface is attached.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Presence {
    /// The surface is attached.
    Attached,
    /// The surface is not attached.
    Absent,
}

impl Presence {
    const fn is_attached(self) -> bool {
        matches!(self, Self::Attached)
    }
}

impl Surfaces {
    /// The surfaces that are attached.
    ///
    /// # Errors
    ///
    /// [`QuestionError::NoSurface`] when neither is attached. The refusal is at
    /// construction rather than at routing because it is a configuration defect:
    /// a daemon that runs with no surface and asks a blocking question has a run
    /// that will never resume, and the failure should be loud when the
    /// configuration is built rather than silent when the first question is
    /// asked.
    pub const fn new(owner: Presence, acp: Presence) -> Result<Self, QuestionError> {
        let owner = owner.is_attached();
        let acp = acp.is_attached();
        if !owner && !acp {
            return Err(QuestionError::NoSurface);
        }
        Ok(Self { owner, acp })
    }

    /// Only the owner's inbox: no editor client is attached.
    #[must_use]
    pub const fn owner_only() -> Self {
        Self {
            owner: true,
            acp: false,
        }
    }

    /// The owner's inbox and an editor client.
    #[must_use]
    pub const fn with_acp() -> Self {
        Self {
            owner: true,
            acp: true,
        }
    }

    /// Only an editor client: a headless session driven from an IDE.
    #[must_use]
    pub const fn headless() -> Self {
        Self {
            owner: false,
            acp: true,
        }
    }

    /// Whether the owner's inbox is attached.
    #[must_use]
    pub const fn owner(&self) -> bool {
        self.owner
    }

    /// Whether an editor client is attached.
    #[must_use]
    pub const fn acp(&self) -> bool {
        self.acp
    }

    /// Where this question appears, in a fixed order.
    ///
    /// The editor comes first because it is the surface that answers, and the
    /// inbox second because it is the surface that remembers. Both, for a
    /// blocking question, and both for a waiting one: a question that only one
    /// client could see would be a question the other client reports as a slow
    /// run.
    #[must_use]
    pub fn route(&self, question: &Question) -> Vec<Surface> {
        let mut surfaces = Vec::new();
        if self.acp {
            surfaces.push(match question.kind() {
                QuestionKind::Permission => Surface::AcpPermission,
                QuestionKind::Publication
                | QuestionKind::RiskAcceptance
                | QuestionKind::BudgetTopUp
                | QuestionKind::SkillActivation
                | QuestionKind::WorkflowGate => Surface::AcpElicitation,
            });
        }
        if self.owner {
            surfaces.push(Surface::Inbox);
        }
        surfaces
    }
}

/// One ACP request, ready for the daemon to wrap.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct AcpRequest {
    /// The ACP method: [`REQUEST_PERMISSION`] or [`ELICITATION_CREATE`].
    pub method: &'static str,
    /// The question it carries.
    pub question: QuestionId,
    /// How many options it offered, so a reply can be checked against them.
    pub choices: usize,
    /// The parameters, without the daemon's envelope.
    pub params: Value,
}

impl AcpRequest {
    /// The option id a choice is offered under.
    #[must_use]
    pub fn option_id(index: usize) -> String {
        format!("choice_{index}")
    }
}

/// Render a question as the ACP request that carries it.
///
/// The method is decided by the kind alone, so two clients cannot disagree.
#[must_use]
pub fn request(question: &Question) -> AcpRequest {
    let method = match question.kind() {
        QuestionKind::Permission => REQUEST_PERMISSION,
        QuestionKind::Publication
        | QuestionKind::RiskAcceptance
        | QuestionKind::BudgetTopUp
        | QuestionKind::SkillActivation
        | QuestionKind::WorkflowGate => ELICITATION_CREATE,
    };
    let options: Vec<Value> = question
        .choices()
        .iter()
        .enumerate()
        .map(|(index, choice)| {
            json!({
                "optionId": AcpRequest::option_id(index),
                "name": choice.label,
                "detail": choice.detail,
            })
        })
        .collect();
    AcpRequest {
        method,
        question: question.id(),
        choices: question.choices().len(),
        params: json!({
            "question": question.id(),
            "message": question.text(),
            "options": options,
            "recommended": AcpRequest::option_id(question.recommendation()),
            "evidence": question.evidence(),
            "blocking": question.blocking(),
        }),
    }
}

/// Turn an ACP reply into the fact an answer is.
///
/// The reply names an option id the request offered, or `decline`. Anything else
/// is refused rather than guessed at: an editor that answers with an id this
/// crate never issued has a bug, and a silently mapped answer would record a
/// decision the human did not make.
///
/// # Errors
///
/// [`QuestionError::UnknownOption`] for an id the request did not offer.
pub fn answer(
    request: &AcpRequest,
    option_id: &str,
    client: impl Into<String>,
    at_ms: u64,
    rationale: impl Into<String>,
) -> Result<QuestionEvent, QuestionError> {
    let answer = if option_id == "decline" {
        Answer::Decline
    } else {
        let index = option_id
            .strip_prefix("choice_")
            .and_then(|number| number.parse::<usize>().ok())
            .filter(|index| *index < request.choices)
            .ok_or_else(|| QuestionError::UnknownOption {
                option: option_id.to_owned(),
            })?;
        Answer::Choose(index)
    };
    Ok(QuestionEvent::Answered {
        id: request.question,
        answer,
        source: AnswerSource::AcpClient {
            client: client.into(),
        },
        at_ms,
        rationale: rationale.into(),
    })
}

#[cfg(test)]
mod tests {
    use crate::replen_core::RunId;
    use crate::replen_roles::{Role, RoleId};

    use super::{AcpRequest, Presence, Surface, Surfaces, answer, request};
    use crate::replen_questions::ask::{
        AskAuthority, PlanAsker, Question, QuestionDraft, QuestionId, QuestionKind, QuestionMode,
    };
    use crate::replen_questions::error::QuestionError;
    use crate::replen_questions::event::{AnswerSource, QuestionEvent};
    use crate::replen_questions::inbox::{Inbox, State};

    type Fallible = Result<(), Box<dyn std::error::Error>>;

    fn question(
        kind: QuestionKind,
        mode: QuestionMode,
    ) -> Result<Question, Box<dyn std::error::Error>> {
        let role = Role::of(RoleId::Plan)?;
        let authority = AskAuthority::<PlanAsker>::of(&role)?;
        let draft = QuestionDraft::new(kind, "the question", mode)
            .with_choice("do it", "the decision is recorded")
            .with_choice("leave it", "nothing changes")
            .recommending(0)
            .with_evidence("SPEC.md section 4")
            .for_run(RunId::generate());
        Ok(authority.open(QuestionId::first(), draft, 1_000)?)
    }

    #[test]
    fn a_blocking_question_is_visible_on_every_attached_surface() -> Fallible {
        let risk = question(QuestionKind::RiskAcceptance, QuestionMode::Blocking)?;
        let attached = Surfaces::with_acp();
        assert_eq!(
            attached.route(&risk),
            vec![Surface::AcpElicitation, Surface::Inbox]
        );
        // The same question, with only the owner attached: the inbox is the
        // surface, and the editor's absence does not hide the question.
        assert_eq!(Surfaces::owner_only().route(&risk), vec![Surface::Inbox]);
        assert_eq!(
            Surfaces::headless().route(&risk),
            vec![Surface::AcpElicitation]
        );
        // A permission question goes to the method that is for permissions.
        let permission = question(QuestionKind::Permission, QuestionMode::Blocking)?;
        assert_eq!(
            attached.route(&permission),
            vec![Surface::AcpPermission, Surface::Inbox]
        );
        assert_eq!(request(&permission).method, super::REQUEST_PERMISSION);
        assert_eq!(request(&risk).method, super::ELICITATION_CREATE);

        // A workflow gate is a choice among the document's options, not a
        // permission: it is an elicitation, never `request_permission`.
        let gate = question(QuestionKind::WorkflowGate, QuestionMode::Blocking)?;
        assert_eq!(
            attached.route(&gate),
            vec![Surface::AcpElicitation, Surface::Inbox]
        );
        assert_eq!(request(&gate).method, super::ELICITATION_CREATE);
        assert_eq!(QuestionKind::WorkflowGate.as_str(), "workflow_gate");
        Ok(())
    }

    #[test]
    fn no_surface_at_all_is_refused_at_construction() {
        assert_eq!(
            Surfaces::new(Presence::Absent, Presence::Absent),
            Err(QuestionError::NoSurface)
        );
        assert!(Surfaces::new(Presence::Attached, Presence::Absent).is_ok());
        assert!(Surfaces::new(Presence::Absent, Presence::Attached).is_ok());
        assert!(Surfaces::owner_only().owner());
        assert!(!Surfaces::headless().owner());
    }

    #[test]
    fn an_acp_answer_and_an_owner_answer_are_the_same_fact() -> Fallible {
        let question = question(QuestionKind::RiskAcceptance, QuestionMode::Blocking)?;
        let request = request(&question);
        let from_acp = answer(&request, &AcpRequest::option_id(1), "zed", 2_000, "later")?;
        let from_owner = QuestionEvent::Answered {
            id: question.id(),
            answer: crate::replen_questions::event::Answer::Choose(1),
            source: AnswerSource::Owner,
            at_ms: 2_000,
            rationale: String::from("later"),
        };
        // Same variant, same answer, same question: only the source differs.
        let (QuestionEvent::Answered { answer: a, .. }, QuestionEvent::Answered { answer: b, .. }) =
            (&from_acp, &from_owner)
        else {
            return Err("an answer is an `answered` fact".into());
        };
        assert_eq!(a, b);
        assert_eq!(from_acp.question_id(), from_owner.question_id());

        // Both land in the inbox as an answered question, and each records the
        // surface that answered.
        let mut inbox = Inbox::empty();
        inbox.apply(QuestionEvent::Asked {
            question: question.record().clone(),
            rationale: String::from("blocking and unmatched"),
        })?;
        inbox.apply(from_acp.clone())?;
        assert_eq!(inbox.state(question.id()), Some(State::Answered));
        let recorded = inbox.answer(question.id());
        assert!(
            matches!(
                recorded.map(|recorded| &recorded.source),
                Some(AnswerSource::AcpClient { client }) if client == "zed"
            ),
            "the answer did not record the client: {recorded:?}"
        );
        Ok(())
    }

    #[test]
    fn an_acp_reply_naming_an_option_the_request_did_not_offer_is_refused() -> Fallible {
        let question = question(QuestionKind::Permission, QuestionMode::Blocking)?;
        let request = request(&question);
        for option in ["choice_9", "allow_once", "CHOICE_0", ""] {
            let refused = answer(&request, option, "zed", 2_000, "why").err();
            assert!(
                matches!(refused, Some(QuestionError::UnknownOption { .. })),
                "`{option}` was accepted: {refused:?}"
            );
        }
        // A decline is not an option and needs no index.
        let declined = answer(&request, "decline", "zed", 2_000, "no")?;
        assert!(matches!(
            declined,
            QuestionEvent::Answered {
                answer: crate::replen_questions::event::Answer::Decline,
                ..
            }
        ));
        Ok(())
    }

    #[test]
    fn the_request_carries_the_options_and_the_recommendation() -> Fallible {
        let question = question(QuestionKind::Publication, QuestionMode::Waiting)?;
        let request = request(&question);
        assert_eq!(request.question, QuestionId::first());
        assert_eq!(request.choices, 2);
        let options = request
            .params
            .get("options")
            .and_then(|value| value.as_array());
        assert_eq!(options.map(Vec::len), Some(2));
        assert_eq!(
            request
                .params
                .get("recommended")
                .and_then(|value| value.as_str()),
            Some("choice_0")
        );
        assert_eq!(
            request
                .params
                .get("message")
                .and_then(|value| value.as_str()),
            Some("the question")
        );
        // The daemon's envelope is not invented here.
        assert!(request.params.get("sessionId").is_none());
        assert!(request.params.get("toolCall").is_none());
        Ok(())
    }
}
