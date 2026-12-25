//! The broker: every scope consulted in order, one answer, and an explanation.
//!
//! # The algorithm, in full
//!
//! 1. Parse the request. A resource that cannot be normalized - a `..`, a NUL,
//!    a symlink that leaves the root, a dangling link that points out of it - is
//!    **denied**, not errored, because a tool that asked the wrong question must
//!    not run and a caller should not have to turn an error into a refusal
//!    itself.
//! 2. Refuse what no rule may grant. An action that only a human may perform is
//!    denied to every non-human principal here, before a rule is read
//!    ([`Action::human_only`]).
//! 3. Ask each policy, widest scope first. Inside a scope a rule wins only when
//!    it governs a strict subset of another applicable rule's set; a tie - equal
//!    sets, or incomparable ones - is settled by `deny` beating `ask` beating
//!    `allow`.
//! 4. Meet the scope answers. A scope with no applicable rule contributes
//!    nothing; if no scope had an opinion, the action class's default answers.
//! 5. Consult grants. A grant releases an `ask`, and it replaces the class
//!    default of an action that is denied until a human answers
//!    ([`Action::needs_human_grant`]). It never touches a decision a rule made,
//!    and a spent or expired grant is not consulted at all.
//! 6. Explain: the winning rule, every alternative and why it lost, the default,
//!    the authority when one refused, and the grant when one applied.
//!
//! Steps 3 and 4 are deliberately separate. Containment orders rules *inside* a
//! scope; restrictiveness combines scopes. Reading containment as a cross-scope
//! precedence would let a narrow `allow` in a wide scope defeat a broad `deny`
//! in a narrow one, which is the widening `ADR-0003` forbids.
//!
//! # Purity
//!
//! [`Broker::decide`] reads no clock: the caller supplies `at_ms`, so the same
//! broker, request, instant and used-grant set yield the same answer twice.
//! Normalization is the only filesystem touch, and it is documented in
//! [`crate::resource`].
//!
//! The used-grant set is an argument for the same reason. A `once` answer must
//! be spent exactly once, and a pure function cannot hold the count itself, so
//! [`Consumed`] is required rather than remembered. See its documentation for
//! what that does and does not buy.

use core::fmt;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::action::Action;
use crate::decision::Decision;
use crate::error::PermissionError;
use crate::policy::{Candidate, CandidateOutcome, Combined, Policy};
use crate::principal::Principal;
use crate::question::{Consumed, Grant};
use crate::request::Request;
use crate::resource::{Resource, canonical_root};

/// A live source of policies evaluated at every decision.
///
/// The daemon uses this for generationed reloads: the workspace and capability
/// handlers hold one broker, and the closure reads the current generation's
/// policies, so a tightening between two calls applies to the next call even
/// inside an already-running run.
pub type PolicySource = dyn Fn() -> Vec<Policy> + Send + Sync;

/// Every scope's rules, plus the grants a human has answered with.
#[derive(Clone)]
pub struct Broker {
    root: PathBuf,
    combined: Combined,
    dynamic: Option<Arc<PolicySource>>,
    grants: Vec<Grant>,
    principal: Principal,
}

impl fmt::Debug for Broker {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("Broker")
            .field("root", &self.root)
            .field("combined", &self.combined)
            .field("dynamic", &self.dynamic.is_some())
            .field("grants", &self.grants)
            .field("principal", &self.principal)
            .finish()
    }
}

impl Broker {
    /// A broker for `root`, with no rules.
    ///
    /// The root is resolved once, here, and stored. A relative root is refused
    /// ([`PermissionError::RelativeRoot`]), and so is one that does not exist or
    /// is not a directory ([`PermissionError::MissingRoot`]). Both refusals exist
    /// for the same reason: a root that is re-derived at use time can be rebound
    /// by a symlink planted after construction, and then the check and the
    /// report disagree about what the workspace is.
    ///
    /// Every later call compares against the value stored here, never against
    /// `root` again. [`Broker::root`] returns exactly that value, so an operator
    /// reading a refusal sees the root the decision was made against.
    ///
    /// # Errors
    ///
    /// Returns [`PermissionError::RelativeRoot`] when `root` is not absolute,
    /// and [`PermissionError::MissingRoot`] when it does not exist or is not a
    /// directory.
    pub fn new(root: impl Into<PathBuf>) -> Result<Broker, PermissionError> {
        Ok(Broker {
            root: canonical_root(&root.into())?,
            combined: Combined::new(),
            dynamic: None,
            grants: Vec::new(),
            principal: Principal::Agent,
        })
    }

    /// Add one scope's policy. Policies are kept in scope order, widest first,
    /// so the resolution order is the document's order and not the order the
    /// caller happened to add them in.
    #[must_use]
    pub fn with_policy(mut self, policy: Policy) -> Broker {
        self.combined = self.combined.with(policy);
        self
    }

    /// Evaluate policies from source on every decision.
    ///
    /// The source's policies are met with the static policies already added to
    /// this broker. It is called per decision, so a caller can swap the
    /// generation behind it without rebuilding every handler that holds a
    /// clone of this broker.
    #[must_use]
    pub fn with_dynamic_policies(mut self, source: Arc<PolicySource>) -> Broker {
        self.dynamic = Some(source);
        self
    }

    /// Add a grant a human answered with.
    #[must_use]
    pub fn with_grant(mut self, grant: Grant) -> Broker {
        self.grants.push(grant);
        self
    }

    /// Say who is asking. The default is [`Principal::Agent`], so a caller that
    /// does not say does not get to be a human.
    ///
    /// # Trust boundary
    ///
    /// This sets the principal; it does not authenticate one. The broker is an
    /// in-process value, and whoever holds it can say it is a human, so the
    /// refusal that [`Action::human_only`] produces is only as strong as the
    /// code that builds the broker. Nothing in the daemon sets `Human` today;
    /// when the ask flow does, that one site is the boundary, and a tool must
    /// never build a broker of its own. Making the setter unforgeable - a token
    /// minted by the human-answer path - is the change that turns this from a
    /// convention into a boundary, and it belongs to the item that wires the
    /// answer.
    #[must_use]
    pub fn with_principal(mut self, principal: Principal) -> Broker {
        self.principal = principal;
        self
    }

    /// Who is asking.
    #[must_use]
    pub fn principal(&self) -> Principal {
        self.principal
    }

    /// The root every path resource is normalized against.
    #[must_use]
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// The policies, in scope order.
    #[must_use]
    pub fn policies(&self) -> &[Policy] {
        self.combined.layers()
    }

    /// The static layers plus the current dynamic layers, in scope order.
    fn effective_combined(&self) -> Combined {
        let mut combined = self.combined.clone();
        if let Some(source) = &self.dynamic {
            for policy in source() {
                combined = combined.with(policy);
            }
        }
        combined
    }

    /// Parse a request against this broker's root.
    ///
    /// # Errors
    ///
    /// Returns the refusals of [`Request::parse`]: an unknown action name, an
    /// empty resource, and the malformed or out-of-root resource.
    pub fn request(&self, action: &str, spec: &str) -> Result<Request, PermissionError> {
        Request::parse(action, spec, &self.root)
    }

    /// Decide a request that already parsed.
    #[must_use]
    pub fn decide(&self, request: &Request, at_ms: u64, consumed: &Consumed) -> Explanation {
        let action = request.action();
        let default = action.default_decision();

        // Authority a rule cannot hand over, and the first thing decided: a
        // model may propose a plan edit or an item transition and may never
        // perform one, so no rule and no grant is read for it. This is a
        // statement about the principal, and it is checked before the policy so
        // that "refused before a rule was read" is literally true.
        if action.human_only() && !self.principal.is_human() {
            return Explanation {
                action_name: action.as_str().to_owned(),
                spec: request.match_text(),
                request: Some(request.clone()),
                decision: Decision::Deny,
                default: Some(default),
                winner: None,
                alternatives: Vec::new(),
                grant: None,
                refusal: None,
                authority: Some(Authority::HumanOnly),
            };
        }

        let combined = self.effective_combined();
        let resolution = combined.resolve(request);
        let considered = resolution.considered().to_vec();
        // What the rules reached, before any grant. `opinion` is `None` when no
        // rule applied at all, which is what tells a grant that it may replace
        // the class default; `met` is what `explain` attributes a rule to.
        let opinion = resolution.decision();
        let met = opinion.unwrap_or(default);
        let mut decision = met;

        // A grant releases an `ask`, and it replaces the class default of an
        // action that is denied until a human answers. It never touches a
        // decision a rule made.
        let grant_may_apply = decision == Decision::Ask
            || (decision == Decision::Deny && action.needs_human_grant() && opinion.is_none());
        let grant = if grant_may_apply {
            self.grants
                .iter()
                .find(|candidate| candidate.applies(request, at_ms, consumed))
                .cloned()
        } else {
            None
        };
        if grant.is_some() {
            decision = Decision::Allow;
        }

        // The winner is the rule that produced the decision the rules reached,
        // which is `met` and not the final answer. A grant that lifted an `ask`
        // produced the answer itself, so no rule did, and naming one would say
        // the opposite of what happened.
        let winner_index = if grant.is_some() {
            None
        } else {
            considered
                .iter()
                .position(|candidate| candidate.rule().decision() == met)
        };
        let winner = winner_index.map(|index| {
            considered[index]
                .clone()
                .with_outcome(CandidateOutcome::Won)
        });

        let mut alternatives: Vec<Candidate> = Vec::with_capacity(considered.len());
        for (index, candidate) in considered.into_iter().enumerate() {
            if Some(index) == winner_index {
                continue;
            }
            let outcome = if grant.is_some() && candidate.rule().decision() >= met {
                CandidateOutcome::Overruled
            } else if candidate.is_dominated() {
                CandidateOutcome::Dominated
            } else if candidate.rule().decision() < met {
                CandidateOutcome::LessRestrictive
            } else {
                CandidateOutcome::Shadowed
            };
            alternatives.push(candidate.with_outcome(outcome));
        }

        Explanation {
            action_name: request.action().as_str().to_owned(),
            spec: request.match_text(),
            request: Some(request.clone()),
            decision,
            default: Some(default),
            winner,
            alternatives,
            grant,
            refusal: None,
            authority: None,
        }
    }

    /// Parse and decide in one call, turning a malformed resource into a
    /// denial.
    ///
    /// This is the call a tool should make: it always gets a decision, and the
    /// refusal explains itself. [`Broker::request`] is the strict form for a
    /// caller that wants to validate a request before showing it to anybody.
    ///
    /// `consumed` is the set of grant ids already used, and it is required for
    /// the reason [`Consumed`] documents: a `once` answer must be spent by an
    /// argument the caller cannot omit.
    #[must_use]
    pub fn check(&self, action: &str, spec: &str, at_ms: u64, consumed: &Consumed) -> Explanation {
        match Request::parse(action, spec, &self.root) {
            Ok(request) => self.decide(&request, at_ms, consumed),
            Err(error) => Explanation {
                action_name: action.to_owned(),
                spec: spec.to_owned(),
                request: None,
                decision: Decision::Deny,
                default: Action::parse(action).ok().map(Action::default_decision),
                winner: None,
                alternatives: Vec::new(),
                grant: None,
                refusal: Some(format!("{} ({})", error, error.code())),
                authority: None,
            },
        }
    }
}

/// The answer, the rule that produced it, and what it beat.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Explanation {
    action_name: String,
    spec: String,
    request: Option<Request>,
    decision: Decision,
    default: Option<Decision>,
    winner: Option<Candidate>,
    alternatives: Vec<Candidate>,
    grant: Option<Grant>,
    refusal: Option<String>,
    authority: Option<Authority>,
}

impl Explanation {
    /// The effective decision.
    #[must_use]
    pub fn decision(&self) -> Decision {
        self.decision
    }

    /// Whether the action may proceed without a human.
    #[must_use]
    pub fn is_allowed(&self) -> bool {
        self.decision.is_allowed()
    }

    /// The action, when it was a name in the closed set.
    #[must_use]
    pub fn action(&self) -> Option<Action> {
        self.request.as_ref().map(Request::action)
    }

    /// The resource, when the request parsed.
    #[must_use]
    pub fn resource(&self) -> Option<&Resource> {
        self.request.as_ref().map(Request::resource)
    }

    /// The request, when it parsed. `None` means the question itself was
    /// malformed and [`Explanation::refusal`] says why.
    #[must_use]
    pub fn request(&self) -> Option<&Request> {
        self.request.as_ref()
    }

    /// The action as it was asked for, which survives a malformed request.
    #[must_use]
    pub fn action_name(&self) -> &str {
        &self.action_name
    }

    /// The resource as it was asked for, which survives a malformed request.
    #[must_use]
    pub fn spec(&self) -> &str {
        &self.spec
    }

    /// The action class's default, when the action is known.
    #[must_use]
    pub fn default_decision(&self) -> Option<Decision> {
        self.default
    }

    /// The rule that produced the decision.
    ///
    /// `None` when no rule applied and the class default answered, when a grant
    /// released the answer (a grant is not a rule, and crediting a rule with it
    /// would say the opposite of what happened), and when the action is refused
    /// to this principal before any rule was read.
    #[must_use]
    pub fn winner(&self) -> Option<&Candidate> {
        self.winner.as_ref()
    }

    /// Every rule that applied and did not win, in the order it lost.
    #[must_use]
    pub fn alternatives(&self) -> &[Candidate] {
        &self.alternatives
    }

    /// The grant that released an `ask`, when one did.
    #[must_use]
    pub fn grant(&self) -> Option<&Grant> {
        self.grant.as_ref()
    }

    /// Why no rule was consulted, when one was not.
    #[must_use]
    pub fn authority(&self) -> Option<Authority> {
        self.authority
    }

    /// Why the request was refused before any rule was read, when it was.
    #[must_use]
    pub fn refusal(&self) -> Option<&str> {
        self.refusal.as_deref()
    }

    /// The stable code from `docs/errors.md`, when the decision is a refusal.
    #[must_use]
    pub fn code(&self) -> Option<&'static str> {
        self.decision.code()
    }

    /// The decision once the question of who can answer it is settled.
    ///
    /// An `ask` with no connected client is a denial. The caller owns the
    /// timeout; this function owns the rule that a timeout is never a yes.
    #[must_use]
    pub fn settled(&self, has_client: bool) -> Decision {
        self.decision.resolve_ask(has_client)
    }

    /// The question to ask a human, when the decision is `ask`.
    #[must_use]
    pub fn question(&self) -> Option<crate::question::Question> {
        crate::question::Question::from_explanation(self)
    }

    /// A one-line rendering, for a log line.
    #[must_use]
    pub fn summary(&self) -> String {
        format!("{} {} -> {}", self.action_name, self.spec, self.decision)
    }
}

impl fmt::Display for Explanation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        writeln!(f, "{}", self.summary())?;
        if let Some(refusal) = &self.refusal {
            writeln!(f, "  refused    {refusal}")?;
        }
        if let Some(authority) = self.authority {
            writeln!(f, "  authority  {authority}")?;
        }
        if self.refusal.is_none()
            && self.authority.is_none()
            && let Some(default) = self.default
        {
            writeln!(
                f,
                "  default    {default} ({})",
                self.action()
                    .map_or("unknown", |action| action.class().as_str())
            )?;
        }
        // A grant that released an `ask` overruled the rule that asked, so
        // naming that rule as the winner would say the opposite of what
        // happened. Say which it was.
        match (&self.winner, &self.grant) {
            (Some(winner), _) => writeln!(f, "  winner     {winner}")?,
            (None, Some(grant)) => writeln!(
                f,
                "  winner     no rule allowed this; a `{}` grant released it",
                grant.answer()
            )?,
            (None, None) if self.authority.is_some() => writeln!(
                f,
                "  winner     none; the action is refused to this principal"
            )?,
            (None, None) => writeln!(f, "  winner     none; the class default answered")?,
        }
        for alternative in &self.alternatives {
            writeln!(f, "  considered {alternative}")?;
        }
        if let Some(grant) = &self.grant {
            writeln!(f, "  grant      {grant}")?;
        }
        Ok(())
    }
}

/// A refusal that comes from the action rather than from a rule.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Authority {
    /// Only a human may perform this action, and the principal is not one.
    HumanOnly,
}

impl Authority {
    /// The sentence an operator acts on.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Authority::HumanOnly => "only a human may perform this action",
        }
    }
}

impl fmt::Display for Authority {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pattern::Pattern;
    use crate::rule::Rule;
    use crate::scope::Scope;

    use automata_testkit::TempDir;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    /// An existing workspace root, created and removed by the test.
    ///
    /// `Broker::new` refuses a root it cannot canonicalize, so every test needs a
    /// real directory: a broker that could be built over a path that does not
    /// exist is exactly the hole this guards. The directory is
    /// [`automata_testkit::TempDir`], so it lives under the shared fixture root and
    /// its removal raises rather than leaking.
    struct TempRoot {
        dir: TempDir,
    }

    impl TempRoot {
        fn new() -> Result<TempRoot, Box<dyn std::error::Error>> {
            Ok(TempRoot {
                dir: TempDir::new("permissions-broker")?,
            })
        }

        fn path(&self) -> &Path {
            self.dir.path()
        }
    }

    /// No grant has been used in these tests.
    fn none() -> Consumed {
        Consumed::none()
    }

    fn workspace() -> Result<Policy, PermissionError> {
        Policy::build(
            Scope::Workspace,
            vec![
                Rule::new(
                    Action::FsWrite,
                    Pattern::any(),
                    Decision::Ask,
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
    fn a_broker_with_no_policy_answers_with_the_class_default() -> TestResult {
        let root = TempRoot::new()?;
        let broker = Broker::new(root.path())?;
        assert_eq!(
            broker.check("fs.read", "a.md", 0, &none()).decision(),
            Decision::Allow
        );
        assert_eq!(
            broker.check("fs.write", "a.md", 0, &none()).decision(),
            Decision::Ask
        );
        assert_eq!(
            broker
                .check("net.http", "example.com", 0, &none())
                .decision(),
            Decision::Deny
        );
        Ok(())
    }

    #[test]
    fn an_unknown_action_is_denied_rather_than_errored() -> TestResult {
        let root = TempRoot::new()?;
        let broker = Broker::new(root.path())?;
        let explanation = broker.check("fs.chmod", "a", 0, &none());
        assert_eq!(explanation.decision(), Decision::Deny);
        assert!(explanation.refusal().is_some());
        assert_eq!(explanation.action(), None);
        Ok(())
    }

    #[test]
    fn a_path_escape_is_denied_with_a_reason() -> TestResult {
        let root = TempRoot::new()?;
        let broker = Broker::new(root.path())?;
        let explanation = broker.check("fs.read", "../../etc/passwd", 0, &none());
        assert_eq!(explanation.decision(), Decision::Deny);
        let refusal = explanation.refusal().unwrap_or("");
        assert!(refusal.contains("path.invalid"), "{refusal}");
        Ok(())
    }

    #[test]
    fn a_relative_root_is_refused() {
        // The root is configuration, and a relative one would resolve against
        // the process working directory. The empty string is the dangerous
        // case: it resolves to `/`, which makes the whole machine "contained".
        for root in [".", "", "relative/workspace", "../above"] {
            let error = Broker::new(root);
            assert!(
                matches!(error, Err(PermissionError::RelativeRoot { .. })),
                "`{root}` must be refused, not resolved"
            );
        }
        assert!(Broker::new("/").is_ok(), "an absolute root is accepted");
    }

    #[test]
    fn a_root_that_does_not_exist_is_refused() -> TestResult {
        // Storing a root that does not exist is how a symlink gets to define the
        // workspace later, so construction refuses it instead.
        let root = TempRoot::new()?;
        let missing = root.path().join("not-created");
        assert!(matches!(
            Broker::new(&missing),
            Err(PermissionError::MissingRoot { .. })
        ));

        // A file is not a directory and cannot contain anything.
        let file = root.path().join("a-file");
        std::fs::write(&file, b"x")?;
        assert!(matches!(
            Broker::new(&file),
            Err(PermissionError::MissingRoot { .. })
        ));
        Ok(())
    }

    #[test]
    fn a_root_replaced_after_construction_does_not_rebind_containment() -> TestResult {
        // The root is resolved once. If a check re-derived it, replacing the
        // directory with a symlink to / would silently move the workspace and
        // make every absolute path "contained".
        let outer = TempRoot::new()?;
        let root = outer.path().join("workspace");
        std::fs::create_dir_all(&root)?;
        let broker = Broker::new(&root)?;
        assert_eq!(broker.root(), root.as_path());
        assert_eq!(
            broker.check("fs.read", "notes.md", 0, &none()).decision(),
            Decision::Allow
        );

        std::fs::remove_dir_all(&root)?;
        std::os::unix::fs::symlink("/", &root)?;

        let after = broker.check("fs.read", "etc/passwd", 0, &none());
        assert_eq!(
            after.decision(),
            Decision::Deny,
            "the root was rebound to / after construction: {after}"
        );
        assert!(
            after
                .refusal()
                .is_some_and(|why| why.contains("path.outside_workspace")),
            "the refusal names the escape: {after}"
        );
        assert_eq!(broker.root(), root.as_path(), "the report still names it");
        Ok(())
    }

    #[test]
    fn the_explanation_names_the_winner_and_the_alternatives() -> TestResult {
        let root = TempRoot::new()?;
        let broker = Broker::new(root.path())?.with_policy(workspace()?);
        let explanation = broker.check("fs.write", ".git/config", 0, &none());
        assert_eq!(explanation.decision(), Decision::Deny);
        assert_eq!(
            explanation.winner().map(|c| c.rule().pattern().as_str()),
            Some(".git/config")
        );
        assert_eq!(explanation.alternatives().len(), 1);
        assert_eq!(
            explanation.alternatives()[0].outcome(),
            CandidateOutcome::Dominated
        );
        let rendered = explanation.to_string();
        assert!(
            rendered.contains("fs.write .git/config -> deny"),
            "{rendered}"
        );
        assert!(rendered.contains("winner"), "{rendered}");
        assert!(rendered.contains("considered"), "{rendered}");
        Ok(())
    }

    #[test]
    fn a_dominated_rule_is_named_as_dominated() -> TestResult {
        let policy = Policy::build(
            Scope::Workspace,
            vec![
                Rule::glob(Action::FsWrite, ".git/**", Decision::Deny, Scope::Workspace)?,
                Rule::exact(
                    Action::FsWrite,
                    ".git/config",
                    Decision::Deny,
                    Scope::Workspace,
                ),
            ],
        )?;
        let root = TempRoot::new()?;
        let broker = Broker::new(root.path())?.with_policy(policy);
        let explanation = broker.check("fs.write", ".git/config", 0, &none());
        assert_eq!(explanation.decision(), Decision::Deny);
        let winner = explanation.winner();
        assert_eq!(
            winner.map(|candidate| candidate.rule().pattern().as_str()),
            Some(".git/config")
        );
        assert_eq!(explanation.alternatives().len(), 1);
        assert_eq!(
            explanation.alternatives()[0].outcome(),
            CandidateOutcome::Dominated
        );
        assert!(
            explanation
                .to_string()
                .contains("dominated by a narrower rule")
        );
        Ok(())
    }

    #[test]
    fn the_default_is_named_when_no_rule_applied() -> TestResult {
        let root = TempRoot::new()?;
        let broker = Broker::new(root.path())?.with_policy(workspace()?);
        let explanation = broker.check("fs.write", "src/main.rs", 0, &none());
        assert_eq!(explanation.decision(), Decision::Ask);
        assert_eq!(explanation.default_decision(), Some(Decision::Ask));
        assert!(explanation.winner().is_some());
        Ok(())
    }

    #[test]
    fn dynamic_policies_are_evaluated_on_every_decision() -> TestResult {
        let root = TempRoot::new()?;
        let policies = Arc::new(std::sync::Mutex::new(vec![Policy::build(
            Scope::Workspace,
            vec![Rule::exact(
                Action::FsWrite,
                "notes.md",
                Decision::Allow,
                Scope::Workspace,
            )],
        )?]));
        let source = {
            let policies = Arc::clone(&policies);
            Arc::new(move || {
                policies
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .clone()
            })
        };
        let broker = Broker::new(root.path())?.with_dynamic_policies(source);
        assert_eq!(
            broker.check("fs.write", "notes.md", 0, &none()).decision(),
            Decision::Allow
        );
        *policies
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = vec![Policy::build(
            Scope::Workspace,
            vec![Rule::exact(
                Action::FsWrite,
                "notes.md",
                Decision::Deny,
                Scope::Workspace,
            )],
        )?];
        assert_eq!(
            broker.check("fs.write", "notes.md", 0, &none()).decision(),
            Decision::Deny
        );
        Ok(())
    }

    #[test]
    fn a_headless_ask_settles_to_deny() -> TestResult {
        let root = TempRoot::new()?;
        let broker = Broker::new(root.path())?;
        let explanation = broker.check("fs.write", "a.md", 0, &none());
        assert_eq!(explanation.decision(), Decision::Ask);
        assert_eq!(explanation.settled(false), Decision::Deny);
        assert_eq!(explanation.settled(true), Decision::Ask);
        Ok(())
    }
}
