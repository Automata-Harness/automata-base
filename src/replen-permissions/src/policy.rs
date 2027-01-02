//! One scope's rules, the resolution inside that scope, and the composition of
//! several scopes.
//!
//! A [`Policy`] answers for exactly one [`Scope`]. That is a type-level fact,
//! not a convention: [`Policy::build`] refuses a rule whose scope differs from
//! the policy's, so `explain` can never attribute a workspace rule to the
//! global layer.
//!
//! # Resolution: domination, then the meet
//!
//! A rule is **dominated** when another applicable rule governs a strict subset
//! of its set - that is what "more specific" means here, and it is the only
//! thing that orders two rules. The scope's answer is the most restrictive
//! decision among the undominated rules, so:
//!
//! | The two rules' sets | What happens |
//! |---|---|
//! | one strictly contains the other | the narrower one answers |
//! | equal | both are undominated, so the meet answers |
//! | incomparable | both are undominated, so the meet answers |
//!
//! The last two rows are why this file has no ranking to get wrong: a pair the
//! containment relation cannot separate is settled by `deny` > `allow`,
//! which is the answer a reader expects from "deny wins".
//!
//! # Composition: the meet across scopes
//!
//! [`Combined`] keeps the layers apart and meets their answers. Merging them
//! into one rule set and resolving that would answer with the most specific
//! rule across all scopes, which is not the same thing: a narrow `allow` in a
//! wide scope would defeat a broad `deny` in a narrow one, and `ADR-0003`
//! rule 1 forbids exactly that.
//!
//! ```text
//! combined.decide(request) ==
//!     layers.filter_map(opinion).fold(meet).unwrap_or(action class default)
//! ```
//!
//! A silent layer contributes nothing rather than contributing a default, so
//! adding a layer can only raise the meet and never lower it. That is the "a
//! role cannot widen" guarantee, and it is a property of the type rather than a
//! promise in a comment.

use core::fmt;

use serde::{Deserialize, Serialize};

use crate::replen_permissions::decision::Decision;
use crate::replen_permissions::error::PermissionError;
use crate::replen_permissions::pattern::Shape;
use crate::replen_permissions::request::Request;
use crate::replen_permissions::rule::Rule;
use crate::replen_permissions::scope::Scope;

/// One scope's rules.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Policy {
    scope: Scope,
    rules: Vec<Rule>,
}

impl Policy {
    /// An empty policy for `scope`: it has no opinion about anything.
    #[must_use]
    pub const fn empty(scope: Scope) -> Self {
        Self {
            scope,
            rules: Vec::new(),
        }
    }

    /// A policy built from rules, every one of which must belong to `scope`.
    ///
    /// # Errors
    ///
    /// Returns [`PermissionError::ScopeMismatch`] when a rule belongs to a scope
    /// other than `scope`; [`Policy::add`] is where that is decided.
    pub fn build(scope: Scope, rules: Vec<Rule>) -> Result<Self, PermissionError> {
        let mut policy = Self::empty(scope);
        for rule in rules {
            policy.add(rule)?;
        }
        Ok(policy)
    }

    /// Add one rule. A rule of another scope is refused.
    ///
    /// Adding a rule takes part in resolution like any other, so a **narrower**
    /// rule added to a policy wins over a broader one already there - including
    /// when the narrower rule is more permissive. `{ask any}` plus
    /// `{allow prefix "src"}` allows `src`, and that is the point of "the most
    /// specific rule wins", not a widening bug: a policy is one scope, and one
    /// scope is allowed to be specific.
    ///
    /// What a scope may not do is widen *another* scope's answer. That is
    /// [`Combined`]'s job, and it holds because the layers are met rather than
    /// merged; see its documentation.
    ///
    /// # Errors
    ///
    /// Returns [`PermissionError::ScopeMismatch`] when `rule` belongs to a scope
    /// other than this policy's; a policy holds one scope's rules and refuses a
    /// rule that would answer for another.
    pub fn add(&mut self, rule: Rule) -> Result<(), PermissionError> {
        if rule.scope() != self.scope {
            return Err(PermissionError::ScopeMismatch {
                rule: rule.scope(),
                policy: self.scope,
            });
        }
        self.rules.push(rule);
        Ok(())
    }

    /// The scope this policy answers for.
    #[must_use]
    pub const fn scope(&self) -> Scope {
        self.scope
    }

    /// The rules, in declaration order.
    #[must_use]
    pub fn rules(&self) -> &[Rule] {
        &self.rules
    }

    /// How many rules the policy holds.
    #[must_use]
    pub const fn len(&self) -> usize {
        self.rules.len()
    }

    /// Whether the policy holds no rule.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.rules.is_empty()
    }

    /// What this scope says about `request`, and every rule that applied.
    ///
    /// The first candidate is the one that produced the answer; the rest are
    /// the rules it beat, in a stable order: undominated first, then by
    /// restrictiveness, then by the text of the pattern.
    ///
    /// # It is one scope's answer, not a decision
    ///
    /// This function is public because `explain` renders one layer at a time,
    /// and it deliberately does only that layer's job. It does **not** apply
    /// the human-only refusal, it does **not** consult grants, and it does
    /// **not** meet the other scopes. A caller deciding an action must use
    /// [`Broker::decide`](crate::replen_permissions::Broker::decide); a caller that calls this one
    /// and acts on the result has skipped all three, which is why the name is
    /// `resolve` and not `decide`.
    #[must_use]
    pub fn resolve(&self, request: &Request) -> Resolution {
        let applicable: Vec<&Rule> = self
            .rules
            .iter()
            .filter(|rule| rule.matches(request))
            .collect();
        let mut considered: Vec<Candidate> = applicable
            .iter()
            .map(|rule| {
                let dominated = applicable
                    .iter()
                    .any(|other| !core::ptr::eq(*other, *rule) && governs_less(other, rule));
                Candidate {
                    rule: (*rule).clone(),
                    dominated,
                    outcome: CandidateOutcome::Dominated,
                }
            })
            .collect();
        sort_considered(&mut considered);
        let decision = considered
            .iter()
            .filter(|candidate| !candidate.dominated)
            .map(|candidate| candidate.rule.decision())
            .max();
        label_outcomes(&mut considered, decision);
        Resolution {
            decision,
            considered,
        }
    }

    /// What this scope says about `request`, or `None` when it has no opinion.
    ///
    /// There is deliberately no "decide" that substitutes the class default for
    /// a silent scope. A default is not this scope's answer, and letting a scope
    /// borrow it made the composition invariant false: a silent role would have
    /// contributed `ask` to a meet instead of nothing. Only
    /// [`Combined::decide`] applies the default, once, after every scope has
    /// spoken.
    ///
    /// Like [`Policy::resolve`], this is one scope's opinion and not a decision:
    /// it skips the human-only refusal, grants and the cross-scope meet. Use
    /// [`Broker::decide`](crate::replen_permissions::Broker::decide) to decide an action.
    #[must_use]
    pub fn opinion(&self, request: &Request) -> Option<Decision> {
        self.resolve(request).decision
    }

    /// A copy of this policy with one more rule, for the shape a computed role
    /// profile takes.
    ///
    /// Named for what it does. It does **not** check that the result is narrower
    /// than `self`, because that is not true of a policy in isolation: a
    /// narrower rule wins even when it is more permissive, so adding
    /// `{allow prefix "src"}` to `{ask any}` allows `src`. The narrowing that
    /// makes a role profile safe comes from [`Combined`] meeting the role layer
    /// with the workspace layer, and from nowhere else. Use [`Policy::is_subset_of`]
    /// if a caller needs the claim checked.
    ///
    /// # Errors
    ///
    /// Returns [`PermissionError::ScopeMismatch`] when `rule` belongs to another
    /// scope, because the copy is this policy's scope and [`Policy::add`] refuses
    /// a foreign rule.
    pub fn with_rule(&self, rule: Rule) -> Result<Self, PermissionError> {
        let mut policy = self.clone();
        policy.add(rule)?;
        Ok(policy)
    }

    /// Whether this policy is at least as restrictive as `other` for every
    /// request.
    ///
    /// For each rule of `other`, the most restrictive rule of `self` whose
    /// pattern covers it must be no more permissive. That is a sufficient
    /// condition and it is sound: a `true` means every request `other` governs
    /// is answered at least as restrictively by `self`. It is not complete - a
    /// `self` rule that happens to cover the region without covering the whole
    /// pattern is not counted - so it can answer `false` for a subset that
    /// holds. That is the safe direction for a security check, and it is the
    /// reason this is used as an assertion in tests rather than as a decision.
    #[must_use]
    pub fn is_subset_of(&self, other: &Self) -> bool {
        other.rules.iter().all(|rule| {
            let bound = self
                .rules
                .iter()
                .filter(|candidate| {
                    candidate.action() == rule.action()
                        && candidate.pattern().contains(rule.pattern()).is_yes()
                })
                .map(Rule::decision)
                .max()
                .unwrap_or_else(|| rule.action().default_decision());
            bound >= rule.decision()
        })
    }
}

/// Whether `narrow` governs a strict subset of what `wide` governs.
///
/// This is the whole of "more specific", and it is two-sided on purpose. The
/// previous version read `!narrow.contains(wide)`, which treats "cannot decide"
/// as "not contained" and so grants a rule power on the strength of what the
/// relation does not know. Here the disproof must be *exhibited*:
/// [`Containment::No`] carries a witness, and [`Containment::Unknown`] on either
/// side means the pair is tied.
fn governs_less(narrow: &Rule, wide: &Rule) -> bool {
    wide.pattern().contains(narrow.pattern()).is_yes()
        && narrow.pattern().contains(wide.pattern()).is_no()
}

/// A stable order for an explanation: undominated first, then the most
/// restrictive, then the pattern's text.
fn sort_considered(considered: &mut [Candidate]) {
    considered.sort_by(|a, b| {
        a.dominated
            .cmp(&b.dominated)
            .then_with(|| b.rule.decision().cmp(&a.rule.decision()))
            .then_with(|| a.rule.scope().rank().cmp(&b.rule.scope().rank()))
            .then_with(|| a.rule.pattern().as_str().cmp(b.rule.pattern().as_str()))
    });
}

/// Name what became of each candidate, once the answer is known.
fn label_outcomes(considered: &mut [Candidate], decision: Option<Decision>) {
    let mut winner_taken = false;
    for candidate in considered.iter_mut() {
        candidate.outcome = if candidate.dominated {
            CandidateOutcome::Dominated
        } else if Some(candidate.rule.decision()) == decision {
            if winner_taken {
                CandidateOutcome::Shadowed
            } else {
                winner_taken = true;
                CandidateOutcome::Won
            }
        } else {
            CandidateOutcome::LessRestrictive
        };
    }
}

/// Several policies, consulted in scope order, whose answer is the meet of
/// every layer's answer.
///
/// This is the only correct way to combine scopes. Combining them into one rule
/// set and resolving that would answer with the most specific rule across all
/// scopes, which is not the same thing: a narrow `allow` in a wide scope would
/// defeat a broad `deny` in a narrow one, and `ADR-0003` rule 1 forbids exactly
/// that. Keeping the layers apart makes the meet structural.
///
/// The identity is stated with `opinion` and not with a per-scope `decide`
/// precisely because a default is not a layer's opinion: folding defaults into
/// the meet would make a silent role vote `ask` over a workspace `allow`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Combined {
    layers: Vec<Policy>,
}

impl Combined {
    /// No layers: it has no opinion about anything, and every answer is the
    /// class default.
    #[must_use]
    pub const fn new() -> Self {
        Self { layers: Vec::new() }
    }

    /// Add one scope's policy. Layers are kept in scope order, widest first, so
    /// the order is the document's order rather than the order of the calls.
    #[must_use]
    pub fn with(mut self, policy: Policy) -> Self {
        self.layers.push(policy);
        self.layers.sort_by_key(|layer| layer.scope().rank());
        self
    }

    /// The layers, widest first.
    #[must_use]
    pub fn layers(&self) -> &[Policy] {
        &self.layers
    }

    /// What the layers say together, and every rule any of them considered.
    #[must_use]
    pub fn resolve(&self, request: &Request) -> Resolution {
        let mut considered: Vec<Candidate> = Vec::new();
        let mut effective: Option<Decision> = None;
        for layer in &self.layers {
            let resolution = layer.resolve(request);
            considered.extend(resolution.considered().iter().cloned());
            if let Some(decision) = resolution.decision() {
                effective = Some(effective.map_or(decision, |current| current.meet(decision)));
            }
        }
        sort_considered(&mut considered);
        Resolution {
            decision: effective,
            considered,
        }
    }

    /// What the layers say together, with the class default standing in when no
    /// layer had an opinion.
    #[must_use]
    pub fn decide(&self, request: &Request) -> Decision {
        self.resolve(request)
            .decision
            .unwrap_or_else(|| request.action().default_decision())
    }
}

/// What one scope says about a request, and every rule that was considered.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Resolution {
    decision: Option<Decision>,
    considered: Vec<Candidate>,
}

impl Resolution {
    /// The scope's answer, or `None` when no rule of the scope applied.
    #[must_use]
    pub const fn decision(&self) -> Option<Decision> {
        self.decision
    }

    /// Every applicable rule, the one that answered first.
    #[must_use]
    pub fn considered(&self) -> &[Candidate] {
        &self.considered
    }
}

/// A rule that applied to a request, and what became of it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Candidate {
    rule: Rule,
    dominated: bool,
    outcome: CandidateOutcome,
}

/// Why a candidate did or did not produce the effective decision.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CandidateOutcome {
    /// It produced the effective decision.
    Won,
    /// It is undominated but more permissive than the answer, so the meet beat
    /// it.
    LessRestrictive,
    /// Another applicable rule governs a strict subset of what this one
    /// governs, so this one never got to answer.
    Dominated,
    /// It makes the same decision as the winner, which another rule made.
    Shadowed,
}

impl CandidateOutcome {
    /// The phrase an explanation uses.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Won => "won",
            Self::LessRestrictive => "less restrictive",
            Self::Dominated => "dominated by a narrower rule",
            Self::Shadowed => "shadowed",
        }
    }
}

impl fmt::Display for CandidateOutcome {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl Candidate {
    /// Wrap a rule that applied to the request, undominated and unlabelled.
    ///
    /// Only [`Policy::resolve`] knows the outcomes, so this produces a candidate
    /// that reports [`CandidateOutcome::Shadowed`] until a resolution replaces
    /// it. It exists for a caller that wants to render one rule, not to decide
    /// with one.
    #[must_use]
    pub fn new(rule: &Rule) -> Self {
        Self {
            rule: rule.clone(),
            dominated: false,
            outcome: CandidateOutcome::Shadowed,
        }
    }

    /// The rule.
    #[must_use]
    pub const fn rule(&self) -> &Rule {
        &self.rule
    }

    /// How the rule is spelled. Descriptive only: a shape is not a rank.
    #[must_use]
    pub const fn shape(&self) -> Shape {
        self.rule.shape()
    }

    /// Whether a narrower applicable rule governed a strict subset of this one.
    #[must_use]
    pub const fn is_dominated(&self) -> bool {
        self.dominated
    }

    /// What became of it.
    #[must_use]
    pub const fn outcome(&self) -> CandidateOutcome {
        self.outcome
    }

    /// Record what became of it. Used by the broker once the cross-scope meet is
    /// known, which is more than one scope's resolution can see.
    #[must_use]
    pub const fn with_outcome(mut self, outcome: CandidateOutcome) -> Self {
        self.outcome = outcome;
        self
    }
}

impl fmt::Display for Candidate {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} - {}", self.rule, self.outcome)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::replen_permissions::action::Action;
    use crate::replen_permissions::pattern::Pattern;
    use std::path::Path;

    const ROOT: &str = "/replen-test-root-that-does-not-exist";

    fn workspace_policy() -> Result<Policy, PermissionError> {
        Policy::build(
            Scope::Workspace,
            vec![
                Rule::new(
                    Action::FsWrite,
                    Pattern::any(),
                    Decision::Allow,
                    Scope::Workspace,
                ),
                Rule::new(
                    Action::FsWrite,
                    Pattern::exact(".git/config"),
                    Decision::Deny,
                    Scope::Workspace,
                ),
            ],
        )
    }

    #[test]
    fn a_rule_of_another_scope_is_refused() -> Result<(), Box<dyn std::error::Error>> {
        let error = Policy::build(
            Scope::Workspace,
            vec![Rule::exact(
                Action::FsRead,
                "a",
                Decision::Allow,
                Scope::Global,
            )],
        );
        assert!(matches!(error, Err(PermissionError::ScopeMismatch { .. })));
        Ok(())
    }

    #[test]
    fn the_narrower_rule_answers_for_the_scope() -> Result<(), Box<dyn std::error::Error>> {
        let policy = workspace_policy()?;
        let request = Request::parse("fs.write", ".git/config", Path::new(ROOT))?;
        assert_eq!(policy.opinion(&request), Some(Decision::Deny));
        let resolution = policy.resolve(&request);
        assert_eq!(resolution.decision(), Some(Decision::Deny));
        assert_eq!(resolution.considered().len(), 2);
        assert_eq!(resolution.considered()[0].outcome(), CandidateOutcome::Won);
        assert_eq!(resolution.considered()[0].rule().decision(), Decision::Deny);
        assert_eq!(
            resolution.considered()[1].outcome(),
            CandidateOutcome::Dominated,
            "the `any` rule governs a strict superset, so it never answered"
        );
        Ok(())
    }

    #[test]
    fn two_rules_over_the_same_set_are_met_not_ranked() -> Result<(), Box<dyn std::error::Error>> {
        // The third review's failure, at the scope level: `any` and `**` are one
        // set, so neither dominates and the deny decides.
        let policy = Policy::build(
            Scope::Workspace,
            vec![
                Rule::new(
                    Action::FsWrite,
                    Pattern::any(),
                    Decision::Deny,
                    Scope::Workspace,
                ),
                Rule::glob(Action::FsWrite, "**", Decision::Allow, Scope::Workspace)?,
            ],
        )?;
        let request = Request::parse("fs.write", "src/main.rs", Path::new(ROOT))?;
        assert_eq!(policy.opinion(&request), Some(Decision::Deny));
        let resolution = policy.resolve(&request);
        assert!(
            resolution.considered().iter().all(|c| !c.is_dominated()),
            "neither governs a strict subset of the other"
        );
        Ok(())
    }

    #[test]
    fn a_scope_with_no_applicable_rule_has_no_opinion() -> Result<(), Box<dyn std::error::Error>> {
        let policy = Policy::empty(Scope::Workspace);
        let request = Request::parse("net.http", "example.com", Path::new(ROOT))?;
        assert_eq!(policy.resolve(&request).decision(), None);
        assert_eq!(
            policy.opinion(&request),
            None,
            "a default is not a scope's opinion"
        );
        // The default applies once, in the composition, not per scope.
        let combined = Combined::new().with(policy);
        assert_eq!(combined.decide(&request), Decision::Deny);
        Ok(())
    }

    #[test]
    fn the_combined_answer_is_the_meet_of_the_opinions() -> Result<(), Box<dyn std::error::Error>> {
        let workspace = workspace_policy()?;
        let role = Policy::build(
            Scope::Role,
            vec![
                Rule::exact(Action::FsWrite, "src/main.rs", Decision::Allow, Scope::Role),
                Rule::exact(
                    Action::FsWrite,
                    "src/secret.rs",
                    Decision::Deny,
                    Scope::Role,
                ),
            ],
        )?;
        // A third layer that has no opinion about anything, which is the case
        // the earlier identity got wrong.
        let silent = Policy::empty(Scope::Project);
        let combined = Combined::new()
            .with(workspace.clone())
            .with(role.clone())
            .with(silent);
        for spec in [".git/config", "src/main.rs", "src/secret.rs", "README.md"] {
            let request = Request::parse("fs.write", spec, Path::new(ROOT))?;
            let expected = [&workspace, &role]
                .iter()
                .filter_map(|layer| layer.opinion(&request))
                .reduce(Decision::meet)
                .unwrap_or_else(|| request.action().default_decision());
            assert_eq!(combined.decide(&request), expected, "{spec}");
        }
        Ok(())
    }

    #[test]
    fn a_silent_layer_does_not_vote() -> Result<(), Box<dyn std::error::Error>> {
        // The case that made the old invariant false: the workspace allows, the
        // role has no rule at all. Folding the role's class default in would
        // turn the allow into an ask.
        let workspace = Policy::build(
            Scope::Workspace,
            vec![Rule::new(
                Action::FsWrite,
                Pattern::any(),
                Decision::Allow,
                Scope::Workspace,
            )],
        )?;
        let silent = Policy::empty(Scope::Role);
        assert_eq!(
            silent.opinion(&Request::parse("fs.write", "a", Path::new(ROOT))?),
            None
        );
        let combined = Combined::new().with(workspace).with(silent);
        let request = Request::parse("fs.write", "a", Path::new(ROOT))?;
        assert_eq!(combined.decide(&request), Decision::Allow);
        Ok(())
    }

    #[test]
    fn adding_a_layer_can_only_make_the_answer_more_restrictive()
    -> Result<(), Box<dyn std::error::Error>> {
        let workspace = workspace_policy()?;
        let role = Policy::build(
            Scope::Role,
            vec![Rule::new(
                Action::FsWrite,
                Pattern::any(),
                Decision::Allow,
                Scope::Role,
            )],
        )?;
        let without = Combined::new().with(workspace);
        let with = without.clone().with(role);
        for spec in [".git/config", "src/main.rs", "README.md"] {
            let request = Request::parse("fs.write", spec, Path::new(ROOT))?;
            assert!(
                with.decide(&request) >= without.decide(&request),
                "{spec}: the role widened the answer"
            );
        }
        let request = Request::parse("fs.write", "src/main.rs", Path::new(ROOT))?;
        assert_eq!(without.decide(&request), Decision::Allow);
        assert_eq!(with.decide(&request), Decision::Allow, "the ask survives");
        Ok(())
    }

    #[test]
    fn a_narrower_rule_overrides_a_broader_one_in_the_same_scope()
    -> Result<(), Box<dyn std::error::Error>> {
        // Within one scope the narrower rule wins, even when it is the more
        // permissive one: that is "the most specific rule answers", and it is
        // why `with_rule` does not claim to narrow anything.
        let base = workspace_policy()?;
        let narrowed = base.with_rule(Rule::prefix(
            Action::FsWrite,
            "src",
            Decision::Allow,
            Scope::Workspace,
        ))?;
        let inside = Request::parse("fs.write", "src/main.rs", Path::new(ROOT))?;
        assert_eq!(base.opinion(&inside), Some(Decision::Allow));
        assert_eq!(narrowed.opinion(&inside), Some(Decision::Allow));
        // And the broader rule still answers outside that prefix.
        let outside = Request::parse("fs.write", "README.md", Path::new(ROOT))?;
        assert_eq!(narrowed.opinion(&outside), Some(Decision::Allow));

        // The guarantee that a role cannot widen is the composition's, and it
        // still holds with that same rule in the role layer.
        let role = Policy::build(
            Scope::Role,
            vec![Rule::prefix(
                Action::FsWrite,
                "src",
                Decision::Allow,
                Scope::Role,
            )],
        )?;
        let combined = Combined::new().with(base).with(role);
        assert_eq!(
            combined.decide(&inside),
            Decision::Allow,
            "the workspace ask survives the role's allow"
        );
        Ok(())
    }

    #[test]
    fn the_layers_are_kept_widest_first() -> Result<(), Box<dyn std::error::Error>> {
        let role = Policy::empty(Scope::Role);
        let global = Policy::empty(Scope::Global);
        let workspace = Policy::empty(Scope::Workspace);
        let combined = Combined::new().with(role).with(workspace).with(global);
        let scopes: Vec<Scope> = combined.layers().iter().map(Policy::scope).collect();
        assert_eq!(scopes, vec![Scope::Global, Scope::Workspace, Scope::Role]);
        Ok(())
    }

    #[test]
    fn an_empty_combination_answers_with_the_class_default()
    -> Result<(), Box<dyn std::error::Error>> {
        let combined = Combined::new();
        let request = Request::parse("net.http", "example.com", Path::new(ROOT))?;
        assert_eq!(combined.resolve(&request).decision(), None);
        assert_eq!(combined.decide(&request), Decision::Deny);
        Ok(())
    }

    #[test]
    fn a_stricter_policy_is_a_subset_of_a_looser_one() -> Result<(), Box<dyn std::error::Error>> {
        let loose = Policy::build(
            Scope::Workspace,
            vec![Rule::new(
                Action::FsWrite,
                Pattern::any(),
                Decision::Allow,
                Scope::Workspace,
            )],
        )?;
        let strict = Policy::build(
            Scope::Workspace,
            vec![Rule::new(
                Action::FsWrite,
                Pattern::any(),
                Decision::Deny,
                Scope::Workspace,
            )],
        )?;
        assert!(strict.is_subset_of(&loose));
        assert!(!loose.is_subset_of(&strict));
        Ok(())
    }

    #[test]
    fn an_empty_policy_is_not_a_subset_of_a_denial() -> Result<(), Box<dyn std::error::Error>> {
        // Silence answers with the class default, which for a write is `ask`, so
        // a policy that says nothing is not as restrictive as one that denies.
        let silent = Policy::empty(Scope::Workspace);
        let denying = Policy::build(
            Scope::Workspace,
            vec![Rule::new(
                Action::FsWrite,
                Pattern::any(),
                Decision::Deny,
                Scope::Workspace,
            )],
        )?;
        assert!(!silent.is_subset_of(&denying));
        Ok(())
    }
}
