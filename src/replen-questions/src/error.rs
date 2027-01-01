//! Why a question could not be opened, routed or folded in.
//!
//! Every variant is a thing the caller did and can fix, and every one carries a
//! stable [`QuestionError::code`] so a report, a log line and a test agree on
//! what happened without matching on prose. There is no `Other` and no
//! catch-all: an error a caller cannot branch on is a string with extra steps.

use core::fmt;

use crate::replen_roles::RoleId;

use crate::replen_questions::ask::QuestionId;
use crate::replen_questions::inbox::State;

/// A question operation that refused.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum QuestionError {
    /// The role this run was built for may not put a question to the user.
    CannotAsk {
        /// The role that tried.
        role: RoleId,
    },
    /// The authority belongs to another role than the one the run is under.
    WrongRole {
        /// The role the authority was built for.
        authority: RoleId,
        /// The role the run is actually under.
        run: RoleId,
    },
    /// A question with no text is not a question.
    EmptyText,
    /// A question with no options is a decision the asker should have made.
    NoChoices,
    /// A question with no recommendation makes the human do the asker's work.
    NoRecommendation,
    /// The recommended option is not one of the options.
    RecommendationOutOfRange {
        /// The index the asker recommended.
        recommendation: usize,
        /// How many options there were.
        choices: usize,
    },
    /// The log already holds a question with this id.
    DuplicateId {
        /// The id that was reused.
        id: QuestionId,
    },
    /// An event names a question the log has never seen.
    UnknownQuestion {
        /// The id that was not found.
        id: QuestionId,
    },
    /// A question id that is not `q_<positive integer>`.
    BadId {
        /// The text that did not parse.
        text: String,
    },
    /// The question is no longer open, so a second answer is not an answer.
    AlreadyClosed {
        /// The question.
        id: QuestionId,
        /// The state it is already in.
        state: State,
    },
    /// An ACP reply named an option the request did not offer.
    UnknownOption {
        /// The option id that came back.
        option: String,
    },
    /// A policy rule answers with an option the question does not have.
    RuleChoiceOutOfRange {
        /// The rule.
        rule: String,
        /// The option it named.
        choice: usize,
        /// How many options the question has.
        choices: usize,
    },
    /// A budget top-up that does not raise capacity is not a top-up.
    NotAnIncrease {
        /// The capacity the pool has now.
        current: u64,
        /// The capacity that was proposed.
        proposed: u64,
    },
    /// A pool with no deficit has nothing to top up.
    NoDeficit {
        /// The capacity the pool has.
        capacity: u64,
    },
    /// No surface is attached, so a question nobody can see would block forever.
    NoSurface,
    /// The report is not one a worker files.
    WrongReport {
        /// The role whose report it is.
        role: RoleId,
    },
}

impl QuestionError {
    /// The dotted name a caller branches on.
    #[must_use]
    pub const fn code(&self) -> &'static str {
        match self {
            Self::CannotAsk { .. } => "question.cannot_ask",
            Self::WrongRole { .. } => "question.wrong_role",
            Self::EmptyText => "question.empty_text",
            Self::NoChoices => "question.no_choices",
            Self::NoRecommendation => "question.no_recommendation",
            Self::RecommendationOutOfRange { .. } => "question.recommendation_out_of_range",
            Self::DuplicateId { .. } => "question.duplicate_id",
            Self::UnknownQuestion { .. } => "question.unknown_question",
            Self::BadId { .. } => "question.bad_id",
            Self::AlreadyClosed { .. } => "question.already_closed",
            Self::UnknownOption { .. } => "question.unknown_option",
            Self::RuleChoiceOutOfRange { .. } => "question.rule_choice_out_of_range",
            Self::NotAnIncrease { .. } => "question.not_an_increase",
            Self::NoDeficit { .. } => "question.no_deficit",
            Self::NoSurface => "question.no_surface",
            Self::WrongReport { .. } => "question.wrong_report",
        }
    }
}

impl fmt::Display for QuestionError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::CannotAsk { role } => write!(
                formatter,
                "the {role} role may not put a question to the user: it reports a suggestion \
                 and the orchestrator decides what becomes a question"
            ),
            Self::WrongRole { authority, run } => write!(
                formatter,
                "this is the {authority} role's ask authority and the run is under {run}: \
                 a run asks as the role it was built for, never as another"
            ),
            Self::EmptyText => formatter.write_str("a question needs text"),
            Self::NoChoices => formatter.write_str(
                "a question needs at least one option: with nothing to choose between, the \
                 asker should have decided",
            ),
            Self::NoRecommendation => formatter.write_str(
                "a question needs a recommended option: an asker that will not recommend \
                 makes the human do its work",
            ),
            Self::RecommendationOutOfRange {
                recommendation,
                choices,
            } => write!(
                formatter,
                "the recommended option is {recommendation} and the question has {choices} \
                 option(s)"
            ),
            Self::DuplicateId { id } => write!(
                formatter,
                "the log already holds question `{id}`: ids come from the log, not from a \
                 caller's counter"
            ),
            Self::UnknownQuestion { id } => write!(
                formatter,
                "no question `{id}` has been asked in this log, so nothing can answer it"
            ),
            Self::BadId { text } => write!(
                formatter,
                "`{text}` is not a question id: an id is `q_` and a positive integer, as the \
                 log assigned it"
            ),
            Self::AlreadyClosed { id, state } => write!(
                formatter,
                "question `{id}` is already `{}`: a question is answered once, and the \
                 first answer is the record",
                state.as_str()
            ),
            Self::UnknownOption { option } => write!(
                formatter,
                "`{option}` is not an option of this question: an ACP reply names an \
                 option id the request offered"
            ),
            Self::RuleChoiceOutOfRange {
                rule,
                choice,
                choices,
            } => write!(
                formatter,
                "policy rule `{rule}` answers with option {choice} and the question has \
                 {choices} option(s)"
            ),
            Self::NotAnIncrease { current, proposed } => write!(
                formatter,
                "capacity is {current} and the top-up proposes {proposed}: a top-up may \
                 only ever increase capacity, and lowering it is a different decision"
            ),
            Self::NoDeficit { capacity } => write!(
                formatter,
                "capacity is {capacity} with no deficit, so there is nothing to top up"
            ),
            Self::NoSurface => formatter.write_str(
                "no surface is attached: a blocking question with nowhere to appear is a \
                 run that looks slow instead of blocked",
            ),
            Self::WrongReport { role } => write!(
                formatter,
                "a {role} report carries no worker suggestions: only an implementer or a \
                 reviewer reports, and both report to the orchestrator"
            ),
        }
    }
}

impl std::error::Error for QuestionError {}
