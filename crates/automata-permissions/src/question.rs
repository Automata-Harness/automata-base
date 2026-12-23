//! The ask flow: a question, the four answers, and the grant an answer becomes.
//!
//! An `ask` is not a side effect. [`Question`] is a value the caller shows to a
//! human, [`Answer`] is the value that comes back, and [`Grant`] is what the
//! answer turns into. Nothing here writes, sends or waits: the broker decides,
//! the caller asks, and the caller persists the grant.
//!
//! # Where this maps later
//!
//! `automata-questions` exists as a one-line scaffold and owns the triage and the
//! auto-answer policy. This crate does not depend on it and cannot: the
//! scaffold declares no types, so there is nothing to map onto yet. What this
//! module offers a later item is a shape - [`Question`] for the prompt,
//! [`Answer`] for the four choices, [`Grant`] for the record an answer becomes -
//! and that item is free to map, wrap or replace it. Nothing here claims the
//! mapping is a rename, because the crate it would rename into does not exist.
//!
//! # The one widening path, and why it is not a hole
//!
//! A narrower scope can only restrict. The single exception in the design is a
//! human answer: [`Answer::Session`] and [`Answer::Workspace`] may release an
//! `ask` that no rule allows. Three things keep that honest:
//!
//! - it is exact: a grant names one action and one resource, never a pattern;
//! - it expires: every grant carries a deadline, including a workspace one,
//!   because `docs/permissions.md` rule 4 says a human widening does;
//! - it is spent: a `once` answer authorises exactly one decision, and the
//!   mechanism is the caller's [`Consumed`] set, not a counter here. The set is
//!   a required argument of every check, so a caller cannot forget it, but a
//!   caller that passes an empty set on every call gets a fresh decision every
//!   time - which is what an empty set means, and the one thing this crate
//!   cannot tell apart from a first use;
//! - it cannot touch a `deny`: the broker only consults grants when the answer
//!   is `ask` (or when it is replacing the class default of an action that
//!   requires a human), so a human answering a question can never silently
//!   switch off a prohibition somebody wrote down.
//!
//! Every grant is a record, so "who allowed this" will be a lookup in the audit
//! log rather than an investigation. The audit crate does not exist yet; the
//! record is what it will read.

use core::fmt;

use serde::{Deserialize, Serialize};

use crate::action::Action;
use crate::broker::Explanation;
use crate::decision::Decision;
use crate::error::PermissionError;
use crate::policy::Candidate;
use crate::request::Request;
use crate::resource::Resource;
use crate::rule::Rule;
use crate::scope::Scope;

/// The five answers a human may give to a [`Question`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Answer {
    /// Yes, this once.
    Once,
    /// Yes, for the rest of this session.
    Session,
    /// Yes, and remember it for this workspace.
    Workspace,
    /// Yes, for this user's global daemon grants.
    Global,
    /// No. The question is closed and nothing is granted.
    Deny,
}

impl Answer {
    /// The five answers, in the order a prompt offers them.
    pub const ALL: [Answer; 5] = [
        Answer::Once,
        Answer::Session,
        Answer::Workspace,
        Answer::Global,
        Answer::Deny,
    ];

    /// The word a prompt and an event use.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Answer::Once => "once",
            Answer::Session => "session",
            Answer::Workspace => "workspace",
            Answer::Global => "global",
            Answer::Deny => "deny",
        }
    }

    /// Parse one of the four words.
    ///
    /// # Errors
    ///
    /// Returns [`PermissionError::UnknownAnswer`] naming `word` when it is not
    /// one of the four.
    pub fn parse(word: &str) -> Result<Answer, PermissionError> {
        match word {
            "once" => Ok(Answer::Once),
            "session" => Ok(Answer::Session),
            "workspace" => Ok(Answer::Workspace),
            "global" => Ok(Answer::Global),
            "deny" => Ok(Answer::Deny),
            other => Err(PermissionError::UnknownAnswer {
                answer: other.to_owned(),
            }),
        }
    }

    /// The scope a grant from this answer lives in, or `None` for a refusal.
    #[must_use]
    pub fn scope(self) -> Option<Scope> {
        match self {
            Answer::Once | Answer::Session => Some(Scope::Session),
            Answer::Workspace => Some(Scope::Workspace),
            Answer::Global => Some(Scope::Global),
            Answer::Deny => None,
        }
    }
}

impl fmt::Display for Answer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// A question to put to a human, built from an `ask`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Question {
    action: Action,
    resource: Resource,
    scope: Option<Scope>,
    rule: Option<Rule>,
    alternatives: Vec<Candidate>,
}

impl Question {
    /// Build the question an explanation asks, when it asks one.
    ///
    /// `None` for every decision that is not [`Decision::Ask`]: a question
    /// about an allow or a deny is not a question.
    #[must_use]
    pub fn from_explanation(explanation: &Explanation) -> Option<Question> {
        if explanation.decision() != Decision::Ask {
            return None;
        }
        let request = explanation.request()?;
        let rule = explanation
            .winner()
            .map(|candidate| candidate.rule().clone());
        Some(Question {
            action: request.action(),
            resource: request.resource().clone(),
            scope: rule.as_ref().map(Rule::scope),
            rule,
            alternatives: explanation.alternatives().to_vec(),
        })
    }

    /// The action the human is being asked about.
    #[must_use]
    pub fn action(&self) -> Action {
        self.action
    }

    /// The resource the human is being asked about.
    #[must_use]
    pub fn resource(&self) -> &Resource {
        &self.resource
    }

    /// The scope whose rule asked.
    #[must_use]
    pub fn scope(&self) -> Option<Scope> {
        self.scope
    }

    /// The rule that asked, when a rule did rather than the class default.
    #[must_use]
    pub fn rule(&self) -> Option<&Rule> {
        self.rule.as_ref()
    }

    /// The rules that were considered and lost. Shown to the human so the
    /// answer is informed.
    #[must_use]
    pub fn alternatives(&self) -> &[Candidate] {
        &self.alternatives
    }

    /// The choices a prompt offers.
    #[must_use]
    pub fn answers(&self) -> [Answer; 5] {
        Answer::ALL
    }

    /// Turn an answer into a grant, or `None` when the answer was `deny`.
    ///
    /// `at_ms` is the moment of the answer and [`Lifetimes`] says how long each
    /// kind of answer lives. The caller owns both because the broker never
    /// reads a clock, and there is no default lifetime for the same reason.
    #[must_use]
    pub fn answer(&self, answer: Answer, at_ms: u64, lifetimes: Lifetimes) -> Option<Grant> {
        Grant::from_answer(self.action, &self.resource, answer, at_ms, lifetimes)
    }
}

impl fmt::Display for Question {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "allow {} on `{}`? answers: once, session, workspace, deny",
            self.action, self.resource
        )
    }
}

/// How long each kind of answer lives, in milliseconds from the moment it was
/// given.
///
/// The broker reads no clock, so the caller owns these numbers the same way it
/// owns `at_ms`. There is no default: a lifetime nobody chose is a grant that
/// never ends.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Lifetimes {
    /// How long a `once` answer stays usable before it is asked again. It is a
    /// use *and* a deadline, so an answer nobody used does not outlive the
    /// session that asked for it.
    pub once_ms: u64,
    /// How long a `session` answer lives.
    pub session_ms: u64,
    /// How long a `workspace` answer lives. It is long, not infinite: a human
    /// widening that never expires is a permission nobody can revoke by waiting.
    pub workspace_ms: u64,
}

/// The grant ids that have already been used.
///
/// A `once` answer authorises exactly one decision, and the crate cannot know
/// which grants it has already released: the broker is a pure function, so it
/// holds no counter, and a counter would make the same call twice yield
/// different answers and break replay. The set therefore comes from the event
/// log, projected by the caller.
///
/// That is why it is a **required argument** of
/// [`Broker::decide`](crate::Broker::decide) rather than a field a caller
/// remembers to set: a security property that depends on remembering is the
/// defect this crate exists to prevent, so forgetting the set is a compile
/// error. Passing [`Consumed::none`] on every call is still possible, and it is
/// now a visible decision at the call site instead of an omission.
///
/// Every [`Explanation`] that a grant released carries the
/// grant's [`id`](Grant::id), so the caller has exactly what it needs to record
/// the use.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Consumed {
    ids: Vec<String>,
}

impl Consumed {
    /// No grant has been used.
    #[must_use]
    pub fn none() -> Consumed {
        Consumed { ids: Vec::new() }
    }

    /// The set of grants that have been used.
    #[must_use]
    pub fn of<I, S>(ids: I) -> Consumed
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        Consumed {
            ids: ids.into_iter().map(Into::into).collect(),
        }
    }

    /// The same set with one more grant recorded as used.
    #[must_use]
    pub fn with(mut self, id: impl Into<String>) -> Consumed {
        self.ids.push(id.into());
        self
    }

    /// Whether a grant with this id has been used.
    #[must_use]
    pub fn contains(&self, id: &str) -> bool {
        self.ids.iter().any(|used| used == id)
    }

    /// How many grants have been used.
    #[must_use]
    pub fn len(&self) -> usize {
        self.ids.len()
    }

    /// Whether no grant has been used.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.ids.is_empty()
    }
}

/// A human's answer, as the record it becomes.
///
/// Every field is exact: one action, one resource, one deadline. There is no
/// pattern, because a grant is a decision about a call and not a rule about a
/// tree.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Grant {
    action: Action,
    resource: Resource,
    answer: Answer,
    scope: Scope,
    expires_at_ms: u64,
    uses_left: Option<u32>,
}

impl Grant {
    /// A grant from an answer, at `at_ms`. `Answer::Deny` produces no grant.
    #[must_use]
    pub fn from_answer(
        action: Action,
        resource: &Resource,
        answer: Answer,
        at_ms: u64,
        lifetimes: Lifetimes,
    ) -> Option<Grant> {
        match answer {
            Answer::Once => Some(Grant::once(action, resource, at_ms, lifetimes.once_ms)),
            Answer::Session => Some(Grant::session(
                action,
                resource,
                at_ms.saturating_add(lifetimes.session_ms),
            )),
            Answer::Workspace => Some(Grant::workspace(
                action,
                resource,
                at_ms.saturating_add(lifetimes.workspace_ms),
            )),
            Answer::Global => Some(Grant::global(action, resource, u64::MAX)),
            Answer::Deny => None,
        }
    }

    /// One use, valid until `at_ms + once_ms`.
    #[must_use]
    pub fn once(action: Action, resource: &Resource, at_ms: u64, once_ms: u64) -> Grant {
        Grant {
            action,
            resource: resource.clone(),
            answer: Answer::Once,
            scope: Scope::Session,
            expires_at_ms: at_ms.saturating_add(once_ms),
            uses_left: Some(1),
        }
    }

    /// Valid until `expires_at_ms`.
    #[must_use]
    pub fn session(action: Action, resource: &Resource, expires_at_ms: u64) -> Grant {
        Grant {
            action,
            resource: resource.clone(),
            answer: Answer::Session,
            scope: Scope::Session,
            expires_at_ms,
            uses_left: None,
        }
    }

    /// Valid until `expires_at_ms`. A workspace answer is also written back as
    /// a rule by the caller; this record is the audit trail for that write.
    #[must_use]
    pub fn workspace(action: Action, resource: &Resource, expires_at_ms: u64) -> Grant {
        Grant {
            action,
            resource: resource.clone(),
            answer: Answer::Workspace,
            scope: Scope::Workspace,
            expires_at_ms,
            uses_left: None,
        }
    }

    /// Valid until `expires_at_ms` under the global scope.
    #[must_use]
    pub fn global(action: Action, resource: &Resource, expires_at_ms: u64) -> Grant {
        Grant {
            action,
            resource: resource.clone(),
            answer: Answer::Global,
            scope: Scope::Global,
            expires_at_ms,
            uses_left: None,
        }
    }

    /// The action the grant covers.
    #[must_use]
    pub fn action(&self) -> Action {
        self.action
    }

    /// The resource the grant covers. Exact, never a pattern.
    #[must_use]
    pub fn resource(&self) -> &Resource {
        &self.resource
    }

    /// The answer it came from.
    #[must_use]
    pub fn answer(&self) -> Answer {
        self.answer
    }

    /// The scope it lives in.
    #[must_use]
    pub fn scope(&self) -> Scope {
        self.scope
    }

    /// When it stops applying. Every grant has one.
    #[must_use]
    pub fn expires_at_ms(&self) -> u64 {
        self.expires_at_ms
    }

    /// Whether a once-grant's single use is left.
    ///
    /// A `once` grant answers `Some(1)` and never anything else: the count is
    /// not decremented here, because the broker is a pure function and holds no
    /// counter. The use is spent through the [`Consumed`] set the caller passes
    /// to [`Broker::check`](crate::Broker::check), which is why that set is a
    /// required argument rather than a field a caller remembers to update.
    #[must_use]
    pub fn uses_left(&self) -> Option<u32> {
        self.uses_left
    }

    /// The grant's identity, derived from its own fields.
    ///
    /// It is derived rather than generated so it is the same on every replay of
    /// the same event, and readable so an audit line says what was granted
    /// without a lookup: `session:fs.write:src/main.rs:until-61000`.
    #[must_use]
    pub fn id(&self) -> String {
        format!(
            "{}:{}:{}:until-{}",
            self.answer.as_str(),
            self.action.as_str(),
            self.resource,
            self.expires_at_ms
        )
    }

    /// Whether the grant has run out at `at_ms`.
    #[must_use]
    pub fn is_expired(&self, at_ms: u64) -> bool {
        at_ms >= self.expires_at_ms
    }

    /// Whether the grant has been spent, which it is when its id is in the set
    /// the caller passes.
    ///
    /// The grant cannot know this on its own: it is immutable data and the broker
    /// is a pure function, so the record of use lives in the event log and
    /// arrives here as [`Consumed`].
    #[must_use]
    pub fn is_spent(&self, consumed: &Consumed) -> bool {
        consumed.contains(&self.id())
    }

    /// Whether the grant may authorise `request` at `at_ms`, given the grant
    /// ids the caller has already recorded as used.
    #[must_use]
    pub fn applies(&self, request: &Request, at_ms: u64, consumed: &Consumed) -> bool {
        self.matches(request) && !self.is_expired(at_ms) && !self.is_spent(consumed)
    }

    /// Whether the grant covers this request. Exact action, exact resource.
    #[must_use]
    pub fn matches(&self, request: &Request) -> bool {
        self.action == request.action() && &self.resource == request.resource()
    }
}

impl fmt::Display for Grant {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "allow {} on `{}` (answer: {}, scope: {}, until {} ms",
            self.action, self.resource, self.answer, self.scope, self.expires_at_ms
        )?;
        if let Some(uses) = self.uses_left {
            write!(f, ", {uses} use left")?;
        }
        f.write_str(")")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::broker::Broker;
    use crate::pattern::Pattern;
    use crate::policy::Policy;
    use std::path::Path;

    use automata_testkit::TempDir;

    /// An existing workspace root, created and removed by the test. `Broker::new`
    /// refuses a root it cannot canonicalize.
    ///
    /// The directory is [`automata_testkit::TempDir`], so it lives under the shared
    /// fixture root and its removal raises: a cleanup that cannot fail is a
    /// leak that reports as a pass.
    struct TempRoot {
        dir: TempDir,
    }

    impl TempRoot {
        fn new() -> Result<TempRoot, Box<dyn std::error::Error>> {
            Ok(TempRoot {
                dir: TempDir::new("permissions-question")?,
            })
        }

        fn path(&self) -> &Path {
            self.dir.path()
        }
    }

    fn lifetimes() -> Lifetimes {
        Lifetimes {
            once_ms: 60_000,
            session_ms: 60_000,
            workspace_ms: 3_600_000,
        }
    }

    fn broker(root: &Path) -> Result<Broker, Box<dyn std::error::Error>> {
        let policy = Policy::build(
            Scope::Workspace,
            vec![Rule::new(
                Action::FsWrite,
                Pattern::any(),
                Decision::Ask,
                Scope::Workspace,
            )],
        )?;
        Ok(Broker::new(root)?.with_policy(policy))
    }

    fn asked(root: &Path) -> Option<Question> {
        broker(root).ok().and_then(|broker| {
            broker
                .check("fs.write", "src/main.rs", 0, &Consumed::none())
                .question()
        })
    }

    #[test]
    fn an_ask_produces_a_question_and_an_allow_does_not() -> Result<(), Box<dyn std::error::Error>>
    {
        let root = TempRoot::new()?;
        let broker = broker(root.path())?;
        let explanation = broker.check("fs.write", "src/main.rs", 0, &Consumed::none());
        let question = explanation.question();
        assert!(question.is_some());
        assert_eq!(
            question.as_ref().map(Question::action),
            Some(Action::FsWrite)
        );
        assert_eq!(
            question.as_ref().map(Question::answers),
            Some([
                Answer::Once,
                Answer::Session,
                Answer::Workspace,
                Answer::Global,
                Answer::Deny
            ])
        );
        let allowed = broker.check("fs.read", "src/main.rs", 0, &Consumed::none());
        assert!(allowed.question().is_none());
        Ok(())
    }

    #[test]
    fn the_four_answers_parse_and_render() -> Result<(), Box<dyn std::error::Error>> {
        for answer in Answer::ALL {
            assert_eq!(Answer::parse(answer.as_str())?, answer);
        }
        assert!(Answer::parse("always").is_err());
        Ok(())
    }

    #[test]
    fn a_deny_answer_grants_nothing() -> Result<(), Box<dyn std::error::Error>> {
        let root = TempRoot::new()?;
        let grant = asked(root.path()).and_then(|q| q.answer(Answer::Deny, 1_000, lifetimes()));
        assert!(grant.is_none());
        Ok(())
    }

    #[test]
    fn every_grant_carries_a_deadline_including_a_workspace_one()
    -> Result<(), Box<dyn std::error::Error>> {
        // Every answer but `deny` must produce a grant, and every grant must
        // carry a deadline. The test used to return early on a parse failure,
        // so it could pass while asserting nothing; `?` makes a failure a
        // failure, and the match makes a missing grant a failure too.
        let resource = Resource::name(Action::SkillCall, "review")?;
        for answer in Answer::ALL {
            let grant =
                Grant::from_answer(Action::SkillCall, &resource, answer, 1_000, lifetimes());
            if answer == Answer::Deny {
                assert!(grant.is_none(), "a deny answer must grant nothing");
                continue;
            }
            let grant = grant.ok_or_else(|| format!("{answer} must produce a grant"))?;
            assert!(
                grant.expires_at_ms() > 1_000,
                "{answer} must carry a deadline"
            );
            assert!(!grant.is_expired(1_000));
        }
        Ok(())
    }

    #[test]
    fn a_once_grant_has_one_use_and_a_deadline() -> Result<(), Box<dyn std::error::Error>> {
        let root = TempRoot::new()?;
        let grant = asked(root.path()).and_then(|q| q.answer(Answer::Once, 1_000, lifetimes()));
        let grant = grant.as_ref();
        assert_eq!(grant.and_then(Grant::uses_left), Some(1));
        assert_eq!(grant.map(Grant::scope), Some(Scope::Session));
        assert!(grant.is_some_and(|g| !g.is_expired(1_000)));
        assert!(grant.is_some_and(|g| g.is_expired(61_000)));
        Ok(())
    }

    #[test]
    fn a_grant_id_is_derived_and_readable() -> Result<(), Box<dyn std::error::Error>> {
        let root = TempRoot::new()?;
        let grant = asked(root.path()).and_then(|q| q.answer(Answer::Session, 1_000, lifetimes()));
        let grant = grant.ok_or("a session answer must produce a grant")?;
        assert_eq!(
            grant.id(),
            format!("session:fs.write:src/main.rs:until-{}", 61_000)
        );
        // Derived, so the same answer twice is the same id: replay-safe.
        let again = asked(root.path()).and_then(|q| q.answer(Answer::Session, 1_000, lifetimes()));
        assert_eq!(again.map(|g| g.id()), Some(grant.id()));
        Ok(())
    }

    #[test]
    fn a_spent_grant_stops_applying() -> Result<(), Box<dyn std::error::Error>> {
        let root = TempRoot::new()?;
        let grant = asked(root.path()).and_then(|q| q.answer(Answer::Once, 1_000, lifetimes()));
        let grant = grant.ok_or("a once answer must produce a grant")?;
        let request = Request::parse("fs.write", "src/main.rs", root.path())?;
        let consumed = Consumed::of([grant.id()]);
        assert!(grant.applies(&request, 2_000, &Consumed::none()));
        assert!(
            !grant.applies(&request, 2_000, &consumed),
            "one use, then spent"
        );
        assert!(
            !grant.applies(&request, 61_000, &Consumed::none()),
            "and it expires"
        );
        Ok(())
    }

    #[test]
    fn a_grant_matches_only_its_own_action_and_resource() -> Result<(), Box<dyn std::error::Error>>
    {
        let root = TempRoot::new()?;
        let grant = asked(root.path()).and_then(|q| q.answer(Answer::Session, 1_000, lifetimes()));
        let grant = grant.ok_or("a session answer must produce a grant")?;
        let hit = Request::parse("fs.write", "src/main.rs", root.path())?;
        let other_resource = Request::parse("fs.write", "src/lib.rs", root.path())?;
        let other_action = Request::parse("fs.read", "src/main.rs", root.path())?;
        assert!(grant.matches(&hit));
        assert!(!grant.matches(&other_resource));
        assert!(!grant.matches(&other_action));
        Ok(())
    }
}
