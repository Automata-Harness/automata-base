//! The ask door, and the roles that decide whether it exists.
//!
//! # Only Plan, Orchestrator and Mentor ask the user
//!
//! An implementer and a reviewer report; the orchestrator decides what becomes
//! a question; the mentor asks when the person's question is one the evidence
//! cannot answer, precisely because the person asked it without knowing. That is
//! not a convention the three roles are asked to keep, it is a property of the
//! types here:
//!
//! - [`Question`] has a private field and no public constructor. The only way to
//!   obtain one outside this crate is [`AskAuthority::open`].
//! - [`AskAuthority<A>`] is generic over a marker type that implements the
//!   sealed [`Askable`] trait. The markers exist for all five roles, and the
//!   trait is implemented for exactly the three that may ask, so
//!   `AskAuthority<ImplementerAsker>` is not a type that has a constructor - it
//!   is a type that does not satisfy its own bound.
//!
//! ```compile_fail,E0277
//! use replen_base::replen_questions::{AskAuthority, ImplementerAsker};
//!
//! // `ImplementerAsker` does not implement `Askable`, and the trait is sealed,
//! // so there is no expression anywhere that builds this authority. A worker
//! // cannot ask, because the door it would knock on is not on its role.
//! fn door(authority: AskAuthority<ImplementerAsker>) -> AskAuthority<ImplementerAsker> {
//!     authority
//! }
//! ```
//!
//! A worker may still *compose* a [`QuestionDraft`] - it is plain data, and a
//! suggestion is exactly that - and the orchestrator's authority is what turns a
//! draft into a question. [`WorkerReport`](crate::replen_questions::WorkerReport) is where a
//! worker's material arrives, and it holds strings, not questions.
//!
//! # Why the markers rather than a `bool`
//!
//! [`Role::asks_user`](crate::replen_roles::Role::asks_user) is a runtime answer to the
//! same question, and this crate uses it too: [`AskAuthority::of`] refuses a role
//! whose table says no. The two are not redundant. The marker is the boundary -
//! there is no ask authority for a worker at all - and the check is the
//! explanation, for a caller that has a [`Role`] in hand and wants to know why
//! the door is missing. Deleting the check leaves the wall; deleting the marker
//! leaves a `bool` between a worker and a person.

use core::fmt;
use core::marker::PhantomData;
use core::str::FromStr;

use crate::replen_core::RunId;
use crate::replen_roles::{Role, RoleId};
use serde::{Deserialize, Serialize};

use crate::replen_questions::error::QuestionError;

mod sealed {
    /// Closes [`Askable`](super::Askable) to this crate: a later item cannot
    /// implement it for a worker role from outside, and inside this crate the
    /// implementation is one line a reviewer reads.
    pub trait Sealed {}
}

/// A role that has a marker type.
///
/// Implemented for all five roles, so a test can name the workers and say what
/// they are. It says nothing about asking: [`Askable`] is the narrower trait,
/// and the two are separate so "every role has a marker" and "three roles may
/// ask" cannot be confused for one another.
pub trait RoleMarker: sealed::Sealed {
    /// The role this marker stands for.
    const ROLE: RoleId;
}

/// A role that may put a question to the user.
///
/// Sealed, and implemented for the plan agent. The worker marker
/// ([`ImplementerAsker`]) implements [`RoleMarker`] and not this, which is why no
/// [`AskAuthority`] exists for it: the bound is not satisfied, so the type has
/// no constructor to call.
pub trait Askable: RoleMarker {}

/// The marker for the plan agent, which may ask.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct PlanAsker;

/// The marker for the implementer, which may not ask.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct ImplementerAsker;

impl sealed::Sealed for PlanAsker {}
impl sealed::Sealed for ImplementerAsker {}

impl RoleMarker for PlanAsker {
    const ROLE: RoleId = RoleId::Plan;
}

impl RoleMarker for ImplementerAsker {
    const ROLE: RoleId = RoleId::Implementer;
}

impl Askable for PlanAsker {}

/// A question's identity, assigned by the log.
///
/// Not a digest of the question's text: two identical questions have to merge
/// into *one* question with *one* id, and a content-derived id would make the
/// second ask indistinguishable from a replay of the first. The id is the
/// position in the workspace's question log, so it is stable across a restart
/// (the log is the same), unique by construction, and readable.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub struct QuestionId(u64);

impl QuestionId {
    /// The first id in an empty log.
    #[must_use]
    pub const fn first() -> Self {
        Self(1)
    }

    /// The id after this one.
    #[must_use]
    pub const fn next(self) -> Self {
        Self(self.0.saturating_add(1))
    }

    /// The raw number, for an order or a test.
    #[must_use]
    pub const fn get(self) -> u64 {
        self.0
    }
}

impl fmt::Display for QuestionId {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "q_{}", self.0)
    }
}

impl FromStr for QuestionId {
    type Err = QuestionError;

    /// Read `q_7` back. The prefix is required, so an id that lost it is a
    /// typo rather than a different question.
    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let bad = || QuestionError::BadId {
            text: text.to_owned(),
        };
        let number = text.strip_prefix("q_").ok_or_else(bad)?;
        let value = number.parse::<u64>().map_err(|_| bad())?;
        if value == 0 {
            return Err(bad());
        }
        Ok(Self(value))
    }
}

impl Serialize for QuestionId {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for QuestionId {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = <std::borrow::Cow<'de, str> as Deserialize>::deserialize(deserializer)?;
        Self::from_str(text.as_ref()).map_err(serde::de::Error::custom)
    }
}

/// What a question is about.
///
/// The six kinds are `SPEC.md` section 4's rung-5 list, the permission ask, and
/// the workflow's human gate: the decisions that are a human's by design, and
/// the only ones a model may raise. A closed set, because a kind decides which
/// surface a question reaches and an open set would make routing a guess.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum QuestionKind {
    /// May this call happen? The `replen-permissions` ask flow.
    Permission,
    /// May this be published?
    Publication,
    /// Is this risk accepted?
    RiskAcceptance,
    /// May the budget's capacity be raised?
    BudgetTopUp,
    /// May this learned skill be activated for the first time?
    SkillActivation,
    /// May this workflow node proceed? The graph's human gate.
    ///
    /// It is not a permission: the answer is the action's own closed set
    /// (`start`, `close`, `cancelled`, ...), and the surface is an elicitation
    /// rather than `session/request_permission`. A permission answer is
    /// allow/deny; a workflow gate's is a choice among the document's options.
    WorkflowGate,
}

impl QuestionKind {
    /// Every kind, in the order the determinism ladder lists them.
    pub const ALL: [Self; 6] = [
        Self::Permission,
        Self::Publication,
        Self::RiskAcceptance,
        Self::BudgetTopUp,
        Self::SkillActivation,
        Self::WorkflowGate,
    ];

    /// The word an event and a surface use.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Permission => "permission",
            Self::Publication => "publication",
            Self::RiskAcceptance => "risk_acceptance",
            Self::BudgetTopUp => "budget_top_up",
            Self::SkillActivation => "skill_activation",
            Self::WorkflowGate => "workflow_gate",
        }
    }
}

impl fmt::Display for QuestionKind {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

/// One option a human may choose.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub struct Choice {
    /// The option, in one line: what choosing it does.
    pub label: String,
    /// What it costs, or what it gives up.
    pub detail: String,
}

impl Choice {
    /// An option with its label and its cost.
    #[must_use]
    pub fn new(label: impl Into<String>, detail: impl Into<String>) -> Self {
        Self {
            label: label.into(),
            detail: detail.into(),
        }
    }
}

/// A question before anyone has opened it.
///
/// Plain data, and anyone may build one - that is the point. A worker composes
/// a draft, and only an [`AskAuthority`] turns it into a [`Question`]. A draft
/// carries no id, no asker and no time, because those are the log's and the
/// role's, not the composer's.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct QuestionDraft {
    kind: QuestionKind,
    text: String,
    blocking: bool,
    choices: Vec<Choice>,
    recommendation: Option<usize>,
    evidence: Vec<String>,
    run: Option<RunId>,
}

/// Whether a question stops the work until it is answered.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum QuestionMode {
    /// Wait for an answer without stopping the work.
    Waiting,
    /// Stop the work until it is answered.
    Blocking,
}

impl QuestionDraft {
    /// A draft that stops the work until it is answered.
    #[must_use]
    pub fn blocking(kind: QuestionKind, text: impl Into<String>) -> Self {
        Self::new(kind, text, QuestionMode::Blocking)
    }

    /// A draft that waits for an answer without stopping the work.
    #[must_use]
    pub fn waiting(kind: QuestionKind, text: impl Into<String>) -> Self {
        Self::new(kind, text, QuestionMode::Waiting)
    }

    /// A draft with the blocking flag set explicitly.
    #[must_use]
    pub fn new(kind: QuestionKind, text: impl Into<String>, mode: QuestionMode) -> Self {
        Self {
            kind,
            text: text.into(),
            blocking: matches!(mode, QuestionMode::Blocking),
            choices: Vec::new(),
            recommendation: None,
            evidence: Vec::new(),
            run: None,
        }
    }

    /// Add an option.
    #[must_use]
    pub fn with_choice(mut self, label: impl Into<String>, detail: impl Into<String>) -> Self {
        self.choices.push(Choice::new(label, detail));
        self
    }

    /// Name the option the asker recommends, by index.
    #[must_use]
    pub const fn recommending(mut self, choice: usize) -> Self {
        self.recommendation = Some(choice);
        self
    }

    /// Add one line of evidence: what made this a question.
    #[must_use]
    pub fn with_evidence(mut self, line: impl Into<String>) -> Self {
        self.evidence.push(line.into());
        self
    }

    /// Name the run this question blocks, when it blocks one.
    ///
    /// A question with no run is workspace-level. The run is what turns "an
    /// unanswered question" into "a run that is blocked", which is the
    /// difference between a run that is stuck and a run that looks slow.
    #[must_use]
    pub const fn for_run(mut self, run: RunId) -> Self {
        self.run = Some(run);
        self
    }

    /// What it is about.
    #[must_use]
    pub const fn kind(&self) -> QuestionKind {
        self.kind
    }

    /// The question itself.
    #[must_use]
    pub fn text(&self) -> &str {
        &self.text
    }

    /// Whether it stops the work.
    #[must_use]
    pub const fn is_blocking(&self) -> bool {
        self.blocking
    }

    /// The options.
    #[must_use]
    pub fn choices(&self) -> &[Choice] {
        &self.choices
    }

    /// The recommended option, when the asker named one.
    #[must_use]
    pub const fn recommendation(&self) -> Option<usize> {
        self.recommendation
    }

    /// What made it a question.
    #[must_use]
    pub fn evidence(&self) -> &[String] {
        &self.evidence
    }

    /// The run it blocks, when it blocks one.
    #[must_use]
    pub const fn run(&self) -> Option<RunId> {
        self.run
    }

    /// Whether two drafts ask the same thing.
    ///
    /// The key is the kind and the text. Not the asker: a plan agent and an
    /// orchestrator asking the same question are one question, and the second
    /// asker is recorded on the merge. Not the options: a duplicate with better
    /// options is still a duplicate, and merging keeps the first question's
    /// options rather than silently swapping them under a reader who is already
    /// answering.
    #[must_use]
    pub fn asks_same_as(&self, other: &Self) -> bool {
        self.kind == other.kind && self.text == other.text
    }
}

/// A question an authority opened: the durable record.
///
/// This is the wire and log form. It is plain data with public fields, and
/// building one does nothing: the question exists when an `Asked` event is
/// appended, and the door to that is [`AskAuthority::open`].
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub struct QuestionRecord {
    /// The log-assigned id.
    pub id: QuestionId,
    /// The role that asked.
    pub asker: RoleId,
    /// What it is about.
    pub kind: QuestionKind,
    /// The question itself.
    pub text: String,
    /// Whether the work stops until it is answered.
    pub blocking: bool,
    /// The options.
    pub choices: Vec<Choice>,
    /// The index of the option the asker recommends.
    pub recommendation: usize,
    /// What made it a question.
    pub evidence: Vec<String>,
    /// The run it blocks, when it blocks one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run: Option<RunId>,
    /// When it was asked, as the caller recorded it. The crate reads no clock.
    pub asked_at_ms: u64,
}

/// A question, checked.
///
/// Wraps a [`QuestionRecord`] whose options and recommendation agree. The field
/// is private and the constructor is crate-private, so outside this crate the
/// only expression of this type is [`AskAuthority::open`].
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Question(QuestionRecord);

impl Question {
    /// Wrap a record, refusing one no human could answer.
    pub(crate) fn checked(record: QuestionRecord) -> Result<Self, QuestionError> {
        if record.text.trim().is_empty() {
            return Err(QuestionError::EmptyText);
        }
        if record.choices.is_empty() {
            return Err(QuestionError::NoChoices);
        }
        if record.recommendation >= record.choices.len() {
            return Err(QuestionError::RecommendationOutOfRange {
                recommendation: record.recommendation,
                choices: record.choices.len(),
            });
        }
        Ok(Self(record))
    }

    /// The durable form, for an event body or a report.
    #[must_use]
    pub const fn record(&self) -> &QuestionRecord {
        &self.0
    }

    /// The log-assigned id.
    #[must_use]
    pub const fn id(&self) -> QuestionId {
        self.0.id
    }

    /// The role that asked.
    #[must_use]
    pub const fn asker(&self) -> RoleId {
        self.0.asker
    }

    /// What it is about.
    #[must_use]
    pub const fn kind(&self) -> QuestionKind {
        self.0.kind
    }

    /// The question itself.
    #[must_use]
    pub fn text(&self) -> &str {
        &self.0.text
    }

    /// Whether the work stops until it is answered.
    #[must_use]
    pub const fn blocking(&self) -> bool {
        self.0.blocking
    }

    /// The options.
    #[must_use]
    pub fn choices(&self) -> &[Choice] {
        &self.0.choices
    }

    /// The index of the recommended option.
    #[must_use]
    pub const fn recommendation(&self) -> usize {
        self.0.recommendation
    }

    /// The option the asker recommends.
    #[must_use]
    pub fn recommended(&self) -> Option<&Choice> {
        self.0.choices.get(self.0.recommendation)
    }

    /// What made it a question.
    #[must_use]
    pub fn evidence(&self) -> &[String] {
        &self.0.evidence
    }

    /// The run it blocks, when it blocks one.
    #[must_use]
    pub const fn run(&self) -> Option<RunId> {
        self.0.run
    }

    /// When it was asked.
    #[must_use]
    pub const fn asked_at_ms(&self) -> u64 {
        self.0.asked_at_ms
    }
}

impl fmt::Display for Question {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "{} asked by {}: {} ({} option(s), recommending {})",
            self.id(),
            self.asker(),
            self.text(),
            self.choices().len(),
            self.recommendation()
        )
    }
}

/// A role's ability to put a question to the user.
///
/// The only expression of this type is [`AskAuthority::of`] on a role that may
/// ask, and the only way to open a question outside this crate is
/// [`AskAuthority::open`]. The marker parameter is not decoration: the type does
/// not exist for a role that may not ask.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct AskAuthority<A: Askable> {
    role: RoleId,
    marker: PhantomData<A>,
}

impl<A: Askable> AskAuthority<A> {
    /// Take the ask authority of `role`, when it has one.
    ///
    /// # Errors
    ///
    /// [`QuestionError::WrongRole`] when the role is not the one this authority
    /// is for, and [`QuestionError::CannotAsk`] when the role's table in
    /// `replen-roles` says it may not ask. The second cannot happen for the three
    /// markers this crate implements - a test holds them to that - and it is
    /// refused rather than trusted so a drifted table fails closed.
    pub fn of(role: &Role) -> Result<Self, QuestionError> {
        if role.id() != A::ROLE {
            return Err(QuestionError::WrongRole {
                authority: A::ROLE,
                run: role.id(),
            });
        }
        if !role.asks_user() {
            return Err(QuestionError::CannotAsk { role: role.id() });
        }
        Ok(Self {
            role: role.id(),
            marker: PhantomData,
        })
    }

    /// The role this authority asks as.
    #[must_use]
    pub const fn role(&self) -> RoleId {
        self.role
    }

    /// Open a draft as a question.
    ///
    /// The id and the time come from the caller because the log assigns the
    /// first and this crate reads no clock for the second. A duplicate id is
    /// refused by [`crate::replen_questions::Inbox::apply`], not here: uniqueness is the log's
    /// property, and a check that lives in the log is a check that survives a
    /// second writer.
    ///
    /// # Errors
    ///
    /// [`QuestionError::EmptyText`], [`QuestionError::NoChoices`],
    /// [`QuestionError::NoRecommendation`] and
    /// [`QuestionError::RecommendationOutOfRange`] for a draft no human could
    /// answer.
    pub fn open(
        &self,
        id: QuestionId,
        draft: QuestionDraft,
        at_ms: u64,
    ) -> Result<Question, QuestionError> {
        let recommendation = draft
            .recommendation
            .ok_or(QuestionError::NoRecommendation)?;
        Question::checked(QuestionRecord {
            id,
            asker: self.role,
            kind: draft.kind,
            text: draft.text,
            blocking: draft.blocking,
            choices: draft.choices,
            recommendation,
            evidence: draft.evidence,
            run: draft.run,
            asked_at_ms: at_ms,
        })
    }
}

#[cfg(test)]
mod tests {
    use crate::replen_roles::{Role, RoleId};

    use super::{
        AskAuthority, ImplementerAsker, PlanAsker, QuestionDraft, QuestionId, QuestionKind,
        RoleMarker,
    };
    use crate::replen_questions::error::QuestionError;

    type Fallible = Result<(), Box<dyn std::error::Error>>;

    fn role(id: RoleId) -> Result<Role, Box<dyn std::error::Error>> {
        Ok(Role::of(id)?)
    }

    fn draft() -> QuestionDraft {
        QuestionDraft::blocking(QuestionKind::RiskAcceptance, "accept the risk?")
            .with_choice("accept", "the risk is recorded")
            .with_choice("decline", "the run stops")
            .recommending(0)
            .with_evidence("the reason this is a question")
    }

    #[test]
    fn plan_asks_and_build_does_not() -> Fallible {
        assert_eq!(PlanAsker::ROLE, RoleId::Plan);
        assert_eq!(ImplementerAsker::ROLE, RoleId::Implementer);
        let plan = role(RoleId::Plan)?;
        let authority = AskAuthority::<PlanAsker>::of(&plan)?;
        let question = authority.open(QuestionId::first(), draft(), 1_000)?;
        assert_eq!(question.asker(), RoleId::Plan);
        let build = role(RoleId::Implementer)?;
        let refused = AskAuthority::<PlanAsker>::of(&build).err();
        assert!(matches!(refused, Some(QuestionError::WrongRole { .. })));
        Ok(())
    }
}
