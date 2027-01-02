//! Triage: what a question becomes, decided by a function.
//!
//! # The four outcomes, in one order
//!
//! [`Triage::route`] asks four questions of a draft, in this order, and stops at
//! the first answer:
//!
//! 1. Is an identical question already open? Then [`Route::Merged`] - two
//!    identical questions are one question, and the second ask is recorded on
//!    the first.
//! 2. Does a policy rule match? Then [`Route::AutoAnswered`] - the rule answers,
//!    the source says so, and no person is interrupted.
//! 3. Is it blocking? Then [`Route::AskUser`] - it goes to every attached
//!    surface, and the run it names is blocked until somebody answers.
//! 4. Otherwise [`Route::Queued`] - it waits in the inbox without stopping
//!    anything.
//!
//! # Determinism, stated as the four things it forbids
//!
//! - **No clock.** The time is a parameter. Two runs of the same log at two
//!   times route the same way.
//! - **No hash iteration.** A [`Policy`] is an ordered list and the first match
//!   wins; the inbox is an ordered list and the lowest id wins. There is no map
//!   in this module, so there is nothing whose order could differ between two
//!   processes.
//! - **No model.** The ladder's rung 1 is a rule or a lookup, and a rule that a
//!   model could overrule is not a rule.
//! - **No memory.** Routing reads the inbox and the policy and nothing else, so
//!   routing the same draft twice against the same inbox gives the same answer.
//!
//! # The rationale is part of the record
//!
//! Every route carries why it happened, and [`Route::events`] puts that why into
//! the facts it returns. "Why is this a question" is the first thing a reader of
//! a log asks, and a decision recorded without its reason is a decision somebody
//! has to reconstruct.

use crate::replen_questions::ask::{
    AskAuthority, Askable, QuestionDraft, QuestionId, QuestionKind, QuestionRecord,
};
use crate::replen_questions::error::QuestionError;
use crate::replen_questions::event::{Answer, AnswerSource, DuplicateAsk, QuestionEvent};
use crate::replen_questions::inbox::Inbox;

/// When a rule matches a draft.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum When {
    /// Every question of this kind.
    Kind(QuestionKind),
    /// Any question whose text contains this, case-insensitively. ASCII only:
    /// a case fold that depends on a locale is not deterministic.
    TextContains(String),
    /// Every question. Useful as a last rule, and a way to say "the policy
    /// answers everything, and here is the answer".
    Always,
}

impl When {
    /// Whether the rule applies to this draft.
    #[must_use]
    pub fn matches(&self, draft: &QuestionDraft) -> bool {
        match self {
            Self::Kind(kind) => draft.kind() == *kind,
            Self::TextContains(needle) => draft
                .text()
                .to_ascii_lowercase()
                .contains(&needle.to_ascii_lowercase()),
            Self::Always => true,
        }
    }
}

/// One policy rule: when it applies, and what it answers.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Rule {
    name: String,
    when: When,
    choice: Option<usize>,
}

impl Rule {
    /// A rule that answers with the option at `choice`.
    #[must_use]
    pub fn answering(name: impl Into<String>, when: When, choice: usize) -> Self {
        Self {
            name: name.into(),
            when,
            choice: Some(choice),
        }
    }

    /// A rule that declines: the answer is no, without a person.
    #[must_use]
    pub fn declining(name: impl Into<String>, when: When) -> Self {
        Self {
            name: name.into(),
            when,
            choice: None,
        }
    }

    /// The rule's name, which the answer records.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    /// When it applies.
    #[must_use]
    pub const fn when(&self) -> &When {
        &self.when
    }

    /// What it answers.
    #[must_use]
    pub const fn answer(&self) -> Answer {
        match self.choice {
            Some(index) => Answer::Choose(index),
            None => Answer::Decline,
        }
    }

    /// Whether it applies to this draft.
    #[must_use]
    pub fn matches(&self, draft: &QuestionDraft) -> bool {
        self.when.matches(draft)
    }
}

/// The rules a workspace answers questions with, in order.
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct Policy {
    rules: Vec<Rule>,
}

impl Policy {
    /// A policy of these rules, tried in this order.
    #[must_use]
    pub fn new(rules: impl IntoIterator<Item = Rule>) -> Self {
        Self {
            rules: rules.into_iter().collect(),
        }
    }

    /// A policy that answers nothing, so every question reaches a person.
    #[must_use]
    pub const fn empty() -> Self {
        Self { rules: Vec::new() }
    }

    /// The first rule that applies, which is the one that answers.
    ///
    /// First match wins rather than best match: "best" would need a scoring
    /// function, and a scoring function is a second policy nobody wrote down.
    #[must_use]
    pub fn first_match(&self, draft: &QuestionDraft) -> Option<&Rule> {
        self.rules.iter().find(|rule| rule.matches(draft))
    }

    /// The rules, in order.
    #[must_use]
    pub fn rules(&self) -> &[Rule] {
        &self.rules
    }
}

/// What a draft became.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Route {
    /// An identical question was already open, and this ask folded into it.
    Merged {
        /// The open question it merged into.
        into: QuestionId,
        /// The ask that was folded in, for the audit.
        duplicate: DuplicateAsk,
        /// Why.
        rationale: String,
    },
    /// A policy rule answered, without a person.
    AutoAnswered {
        /// The question that was opened.
        question: QuestionRecord,
        /// What the rule answered.
        answer: Answer,
        /// The rule's name.
        rule: String,
        /// Why.
        rationale: String,
        /// When.
        at_ms: u64,
    },
    /// It is blocking and nothing answered it, so it goes to the user.
    AskUser {
        /// The question that was opened.
        question: QuestionRecord,
        /// Why.
        rationale: String,
    },
    /// It is not blocking and nothing answered it, so it waits in the inbox.
    Queued {
        /// The question that was opened.
        question: QuestionRecord,
        /// Why.
        rationale: String,
    },
}

impl Route {
    /// The word a log line and a report use.
    #[must_use]
    pub const fn decision(&self) -> &'static str {
        match self {
            Self::Merged { .. } => "merged",
            Self::AutoAnswered { .. } => "auto_answered",
            Self::AskUser { .. } => "ask_user",
            Self::Queued { .. } => "queued",
        }
    }

    /// Why this draft became this route.
    #[must_use]
    pub fn rationale(&self) -> &str {
        match self {
            Self::Merged { rationale, .. }
            | Self::AutoAnswered { rationale, .. }
            | Self::AskUser { rationale, .. }
            | Self::Queued { rationale, .. } => rationale,
        }
    }

    /// The question, when the route opened one.
    #[must_use]
    pub const fn question(&self) -> Option<&QuestionRecord> {
        match self {
            Self::Merged { .. } => None,
            Self::AutoAnswered { question, .. }
            | Self::AskUser { question, .. }
            | Self::Queued { question, .. } => Some(question),
        }
    }

    /// The facts this route is, ready to append.
    ///
    /// A merged ask is one fact. An auto-answered question is two, in this
    /// order: it was asked, and then a rule answered it. The order is the log's
    /// order and replay depends on it - an answer before its question is a
    /// [`QuestionError::UnknownQuestion`], not a lenient fold.
    #[must_use]
    pub fn events(&self) -> Vec<QuestionEvent> {
        match self {
            Self::Merged {
                into,
                duplicate,
                rationale,
            } => vec![QuestionEvent::Merged {
                into: *into,
                duplicate: duplicate.clone(),
                rationale: rationale.clone(),
            }],
            Self::AutoAnswered {
                question,
                answer,
                rule,
                rationale,
                at_ms,
            } => vec![
                QuestionEvent::Asked {
                    question: question.clone(),
                    rationale: format!("a policy rule answered it: `{rule}`"),
                },
                QuestionEvent::Answered {
                    id: question.id,
                    answer: *answer,
                    source: AnswerSource::Policy { rule: rule.clone() },
                    at_ms: *at_ms,
                    rationale: rationale.clone(),
                },
            ],
            Self::AskUser {
                question,
                rationale,
            }
            | Self::Queued {
                question,
                rationale,
            } => vec![QuestionEvent::Asked {
                question: question.clone(),
                rationale: rationale.clone(),
            }],
        }
    }
}

/// The router: a policy, and the four rules that order it.
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct Triage {
    policy: Policy,
}

impl Triage {
    /// A router that applies this policy.
    #[must_use]
    pub const fn new(policy: Policy) -> Self {
        Self { policy }
    }

    /// A router that answers nothing by rule.
    #[must_use]
    pub const fn without_policy() -> Self {
        Self::new(Policy::empty())
    }

    /// The policy it applies.
    #[must_use]
    pub const fn policy(&self) -> &Policy {
        &self.policy
    }

    /// Route a draft, opening a question when that is the answer.
    ///
    /// The authority is the orchestrator's, and it is a parameter rather than a
    /// field because that is what makes a worker's suggestion unable to become a
    /// question: a caller without an [`AskAuthority`] has nothing to pass here,
    /// and the only way to hold one is to run as a role that may ask.
    ///
    /// # Errors
    ///
    /// The draft's own refusals when the route opens a question
    /// ([`QuestionError::EmptyText`], [`QuestionError::NoChoices`],
    /// [`QuestionError::NoRecommendation`],
    /// [`QuestionError::RecommendationOutOfRange`]), and
    /// [`QuestionError::RuleChoiceOutOfRange`] when a matching rule answers with
    /// an option the question does not have.
    pub fn route<A: Askable>(
        &self,
        inbox: &Inbox,
        authority: &AskAuthority<A>,
        draft: QuestionDraft,
        at_ms: u64,
    ) -> Result<Route, QuestionError> {
        if let Some(into) = inbox.duplicate_of(&draft) {
            let duplicate = DuplicateAsk {
                asker: authority.role(),
                kind: draft.kind(),
                text: draft.text().to_owned(),
                at_ms,
            };
            return Ok(Route::Merged {
                into,
                duplicate,
                rationale: format!(
                    "an identical {} question is already open as `{into}`; this ask is folded \
                     into it rather than put to the user twice",
                    draft.kind()
                ),
            });
        }

        let id = inbox.next_id();
        let rule = self.policy.first_match(&draft).cloned();
        let question = authority.open(id, draft, at_ms)?;
        let record = question.record().clone();

        if let Some(rule) = rule {
            let choice = rule.answer();
            if let Some(index) = choice.choice()
                && index >= record.choices.len()
            {
                return Err(QuestionError::RuleChoiceOutOfRange {
                    rule: rule.name().to_owned(),
                    choice: index,
                    choices: record.choices.len(),
                });
            }
            return Ok(Route::AutoAnswered {
                rationale: format!(
                    "policy rule `{}` matched and answered `{}`; no person was interrupted",
                    rule.name(),
                    question.text()
                ),
                answer: choice,
                rule: rule.name().to_owned(),
                question: record,
                at_ms,
            });
        }

        if record.blocking {
            Ok(Route::AskUser {
                rationale: format!(
                    "`{}` is blocking and no rule answers it, so it goes to the user and the \
                     run it names is blocked until somebody answers",
                    record.id
                ),
                question: record,
            })
        } else {
            Ok(Route::Queued {
                rationale: format!(
                    "`{}` is not blocking and no rule answers it, so it waits in the inbox \
                     without stopping the work",
                    record.id
                ),
                question: record,
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::replen_roles::{Role, RoleId};

    use super::{Policy, Route, Rule, Triage, When};
    use crate::replen_questions::ask::{
        AskAuthority, PlanAsker, QuestionDraft, QuestionId, QuestionKind,
    };
    use crate::replen_questions::error::QuestionError;
    use crate::replen_questions::event::Answer;
    use crate::replen_questions::inbox::Inbox;

    type Fallible = Result<(), Box<dyn std::error::Error>>;

    fn role(id: RoleId) -> Result<Role, Box<dyn std::error::Error>> {
        Ok(Role::of(id)?)
    }

    fn authority() -> Result<AskAuthority<PlanAsker>, Box<dyn std::error::Error>> {
        Ok(AskAuthority::<PlanAsker>::of(&role(RoleId::Plan)?)?)
    }

    #[derive(Clone, Copy)]
    enum Mode {
        Blocking,
        Waiting,
    }

    fn draft(kind: QuestionKind, text: &str, blocking: Mode) -> QuestionDraft {
        let draft = if matches!(blocking, Mode::Blocking) {
            QuestionDraft::blocking(kind, text)
        } else {
            QuestionDraft::waiting(kind, text)
        };
        draft
            .with_choice("do it", "the decision is recorded")
            .with_choice("leave it", "nothing changes")
            .recommending(0)
            .with_evidence("the reason this is a question")
    }

    fn folded(route: &Route) -> Result<Inbox, Box<dyn std::error::Error>> {
        let mut inbox = Inbox::empty();
        for event in route.events() {
            inbox.apply(event)?;
        }
        Ok(inbox)
    }

    #[test]
    fn two_identical_questions_dedupe_into_one() -> Fallible {
        let authority = authority()?;
        let triage = Triage::without_policy();
        let first = triage.route(
            &Inbox::empty(),
            &authority,
            draft(
                QuestionKind::RiskAcceptance,
                "accept the risk?",
                Mode::Blocking,
            ),
            1_000,
        )?;
        assert_eq!(first.decision(), "ask_user");
        let mut inbox = Inbox::replay(first.events())?;
        assert_eq!(inbox.len(), 1);

        let second = triage.route(
            &inbox,
            &authority,
            draft(
                QuestionKind::RiskAcceptance,
                "accept the risk?",
                Mode::Blocking,
            ),
            2_000,
        )?;
        assert_eq!(second.decision(), "merged");
        let Route::Merged { into, .. } = &second else {
            return Err("the second identical ask did not merge".into());
        };
        assert_eq!(*into, QuestionId::first());

        // Folding the merge in leaves one question, and the log says who asked
        // it twice.
        for event in second.events() {
            inbox.apply(event)?;
        }
        assert_eq!(inbox.len(), 1, "two identical questions are one question");
        assert_eq!(
            inbox
                .duplicates(QuestionId::first())
                .map(<[crate::replen_questions::inbox::Merge]>::len),
            Some(1),
            "the second ask is recorded on the first"
        );

        // And it is deterministic: the same draft against the same inbox routes
        // the same way, naming the same question.
        let again = triage.route(
            &inbox,
            &authority,
            draft(
                QuestionKind::RiskAcceptance,
                "accept the risk?",
                Mode::Blocking,
            ),
            3_000,
        )?;
        assert_eq!(again.decision(), "merged");
        assert_eq!(
            again.question(),
            None,
            "a merged ask opens no second question"
        );
        assert!(matches!(again, Route::Merged { into, .. } if into == QuestionId::first()));

        // A question that was answered is history: asking it again is a new
        // question, because the answer to the first one is already given.
        let mut answered = inbox.clone();
        answered.apply(crate::replen_questions::event::QuestionEvent::Answered {
            id: QuestionId::first(),
            answer: Answer::Choose(0),
            source: crate::replen_questions::event::AnswerSource::Owner,
            at_ms: 4_000,
            rationale: String::from("the risk is accepted"),
        })?;
        let third = triage.route(
            &answered,
            &authority,
            draft(
                QuestionKind::RiskAcceptance,
                "accept the risk?",
                Mode::Blocking,
            ),
            5_000,
        )?;
        assert_eq!(third.decision(), "ask_user");
        assert_eq!(
            third.question().map(|record| record.id),
            Some(QuestionId::first().next())
        );
        Ok(())
    }

    #[test]
    fn a_policy_rule_answers_without_the_user() -> Fallible {
        let authority = authority()?;
        let policy = Policy::new([
            Rule::declining("no-publication", When::Kind(QuestionKind::Publication)),
            Rule::answering("cheap-top-up", When::Kind(QuestionKind::BudgetTopUp), 1),
            Rule::answering("always-do-it", When::Always, 0),
        ]);
        let triage = Triage::new(policy);

        let route = triage.route(
            &Inbox::empty(),
            &authority,
            draft(
                QuestionKind::BudgetTopUp,
                "raise the budget?",
                Mode::Blocking,
            ),
            1_000,
        )?;
        assert_eq!(route.decision(), "auto_answered");
        let Route::AutoAnswered { answer, rule, .. } = &route else {
            return Err("the matching rule did not answer".into());
        };
        assert_eq!(*answer, Answer::Choose(1));
        assert_eq!(rule, "cheap-top-up");

        // The state the answer lands in says a rule answered, not a person.
        let inbox = folded(&route)?;
        assert_eq!(
            inbox.state(QuestionId::first()),
            Some(crate::replen_questions::State::AutoAnswered)
        );
        let recorded = inbox.answer(QuestionId::first());
        assert!(
            recorded.is_some_and(|recorded| recorded.source.is_policy()),
            "the answer did not record its source"
        );

        // A declining rule is an answer too.
        let declined = triage.route(
            &Inbox::empty(),
            &authority,
            draft(QuestionKind::Publication, "publish this?", Mode::Blocking),
            1_000,
        )?;
        assert!(matches!(
            declined,
            Route::AutoAnswered {
                answer: Answer::Decline,
                ..
            }
        ));
        Ok(())
    }

    #[test]
    fn a_non_blocking_question_queues_instead_of_asking() -> Fallible {
        let authority = authority()?;
        let triage = Triage::without_policy();
        let route = triage.route(
            &Inbox::empty(),
            &authority,
            draft(
                QuestionKind::SkillActivation,
                "activate the skill?",
                Mode::Waiting,
            ),
            1_000,
        )?;
        assert_eq!(route.decision(), "queued");
        let inbox = folded(&route)?;
        assert_eq!(inbox.blocking().len(), 0);
        assert_eq!(inbox.open().len(), 1);
        Ok(())
    }

    #[test]
    fn the_plan_asker_routes_a_draft() -> Fallible {
        let authority = authority()?;
        let triage = Triage::without_policy();
        let route = triage.route(
            &Inbox::empty(),
            &authority,
            draft(QuestionKind::RiskAcceptance, "accept?", Mode::Blocking),
            1_000,
        )?;
        assert_eq!(
            route.question().map(|record| record.asker),
            Some(RoleId::Plan)
        );
        Ok(())
    }

    #[test]
    fn a_rule_that_answers_with_an_option_the_question_lacks_is_refused() -> Fallible {
        let authority = authority()?;
        let triage = Triage::new(Policy::new([Rule::answering(
            "third-option",
            When::Always,
            7,
        )]));
        let refused = triage
            .route(
                &Inbox::empty(),
                &authority,
                draft(QuestionKind::Permission, "allow?", Mode::Blocking),
                1_000,
            )
            .err();
        assert!(
            matches!(
                refused,
                Some(QuestionError::RuleChoiceOutOfRange {
                    choice: 7,
                    choices: 2,
                    ..
                })
            ),
            "unexpected: {refused:?}"
        );
        Ok(())
    }

    #[test]
    fn a_rule_matches_on_a_kind_or_on_the_text_and_the_first_match_wins() -> Fallible {
        let policy = Policy::new([
            Rule::answering("by-text", When::TextContains(String::from("PUBLISH")), 0),
            Rule::answering("by-kind", When::Kind(QuestionKind::Publication), 1),
        ]);
        let publication = draft(QuestionKind::Publication, "publish this?", Mode::Blocking);
        let matched = policy.first_match(&publication);
        assert_eq!(
            matched.map(Rule::name),
            Some("by-text"),
            "case folds to ASCII"
        );
        // A kind that no rule names matches nothing.
        assert!(
            policy
                .first_match(&draft(QuestionKind::Permission, "allow?", Mode::Blocking))
                .is_none()
        );
        Ok(())
    }
}
