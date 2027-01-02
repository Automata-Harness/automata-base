//! The question every server call asks before it leaves.
//!
//! `docs/permissions.md` gives an external MCP tool the action `mcp.call` and the
//! resource `server/tool`, and its class is `remote`, whose default is `deny`.
//! `crate::replen_permissions::Broker` is the thing that answers; this module is the
//! question ([`Call`]), the answer in wire form ([`Verdict`]), and the one
//! adapter that joins them ([`BrokerGate`]).
//!
//! ```text
//! replen_base::replen_permissions::Explanation   ->   replen_base::replen_mcp::Verdict
//!   decision()                     decision
//!   winner().is_some()             basis = Rule
//!   winner().is_some()             basis = Rule
//!   neither                        basis = Default
//! ```
//!
//! # Why the answer is still a separate type
//!
//! [`Verdict`] is not `crate::replen_permissions::Explanation` for the same reason
//! `replen-net` carries `NetworkMode` as the string `off`/`on`/`proxy:HOST:PORT`
//! rather than the type: this crate's tests are written against `allow`, `ask`
//! and `deny` and a `Basis`, and a surface that renders a refusal reads those and
//! not the broker's explanation. [`BrokerGate`] is where the mapping lives, and
//! it is one `match`.
//!
//! # Why a `Gate` is a required argument
//!
//! [`crate::replen_mcp::Client::new`] takes a [`Gate`] and there is no constructor that does
//! not. That is the type-level half of "a broker that is not called confines
//! nothing": a client without one cannot be built, so no code path reaches a
//! server without asking. The runtime half is that [`crate::replen_mcp::Client::call`] asks
//! before it sends, and `tests/permissions.rs` counts the questions.
//!
//! # Why `allow` from silence is not `allow`
//!
//! A destructive tool is never released by a gate that has no opinion.
//! `mcp.call` defaults to `deny`, so an `allow` with [`Basis::Default`] means
//! the gate has no rule for this call at all; [`Verdict::for_call`] raises it
//! to `deny` when the tool is destructive, and leaves it alone when a rule said
//! `allow` explicitly.

use core::fmt;

/// The action name this crate asks about, spelled as `docs/permissions.md` does.
pub const ACTION: &str = "mcp.call";

/// Whether a tool call declares a destructive effect, or says nothing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Destructive {
    /// The tool is read-only.
    No,
    /// The tool declares itself destructive, or says nothing.
    Yes,
}

impl Destructive {
    /// Whether the call is destructive.
    #[must_use]
    pub const fn is_destructive(self) -> bool {
        matches!(self, Self::Yes)
    }
}

impl From<bool> for Destructive {
    fn from(value: bool) -> Self {
        if value { Self::Yes } else { Self::No }
    }
}

/// One question: a server, a tool, and whether the tool is destructive.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Call {
    server: String,
    tool: String,
    destructive: bool,
}

impl Call {
    /// A question about one tool on one server.
    #[must_use]
    pub fn new(
        server: impl Into<String>,
        tool: impl Into<String>,
        destructive: Destructive,
    ) -> Self {
        Self {
            server: server.into(),
            tool: tool.into(),
            destructive: destructive.is_destructive(),
        }
    }

    /// The server.
    #[must_use]
    pub fn server(&self) -> &str {
        &self.server
    }

    /// The tool.
    #[must_use]
    pub fn tool(&self) -> &str {
        &self.tool
    }

    /// Whether the tool declares itself destructive, or says nothing.
    #[must_use]
    pub const fn destructive(&self) -> bool {
        self.destructive
    }

    /// The resource, `server/tool`, as `docs/permissions.md` spells it.
    #[must_use]
    pub fn resource(&self) -> String {
        format!("{}/{}", self.server, self.tool)
    }
}

impl fmt::Display for Call {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}/{}", self.server, self.tool)
    }
}

/// What the answer rests on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Basis {
    /// A rule in some scope matched and won.
    Rule,
    /// No rule matched anywhere, so the action class's default answered.
    Default,
}

impl Basis {
    /// One clause naming the origin, for a refusal's `reason`.
    #[must_use]
    pub const fn describe(self) -> &'static str {
        match self {
            Self::Rule => "a rule",
            Self::Default => "the action class's default, because no rule matched",
        }
    }
}

/// The three answers, in the order they are met.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Decision {
    /// The call may proceed.
    Allow,
    /// The call may not proceed.
    Deny,
}

impl fmt::Display for Decision {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Allow => "allow",
            Self::Deny => "deny",
        })
    }
}

/// One answer, with what it rests on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Verdict {
    decision: Decision,
    basis: Basis,
}

impl Verdict {
    /// An answer with its origin.
    #[must_use]
    pub const fn new(decision: Decision, basis: Basis) -> Self {
        Self { decision, basis }
    }

    /// `allow`, from `basis`.
    #[must_use]
    pub const fn allow(basis: Basis) -> Self {
        Self::new(Decision::Allow, basis)
    }

    /// `deny`, from `basis`.
    #[must_use]
    pub const fn deny(basis: Basis) -> Self {
        Self::new(Decision::Deny, basis)
    }

    /// The decision.
    #[must_use]
    pub const fn decision(self) -> Decision {
        self.decision
    }

    /// What it rests on.
    #[must_use]
    pub const fn basis(self) -> Basis {
        self.basis
    }

    /// Refuse `allow`-from-silence for a destructive tool.
    ///
    /// A rule that allows the tool explicitly is still honoured; only a gate
    /// with no rule at all is refused, because silence is not consent.
    #[must_use]
    pub fn for_call(self, call: &Call) -> Self {
        if call.destructive() && self.decision == Decision::Allow && self.basis == Basis::Default {
            return Self::deny(Basis::Default);
        }
        self
    }
}

impl fmt::Display for Verdict {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} (from {})", self.decision, self.basis.describe())
    }
}

/// The permission question, as this crate asks it.
///
/// An implementation holds the broker and maps its answer as the module
/// documentation shows. It is `Send + Sync` because a client is used from a
/// daemon's threads, and it takes `&self` because a question never changes the
/// policy: a grant is data the broker already holds.
pub trait Gate: Send + Sync {
    /// Decide one call.
    fn decide(&self, call: &Call) -> Verdict;
}

/// The gate a caller gets when nothing is configured: it denies every call.
///
/// It exists so that "no policy" has a value that is not "no gate". It is what
/// `mcp.call`'s `remote` class default already says, spelled as a type.
#[derive(Debug, Clone, Copy, Default)]
pub struct DenyAll;

impl Gate for DenyAll {
    fn decide(&self, _call: &Call) -> Verdict {
        Verdict::deny(Basis::Default)
    }
}

/// The real gate: `crate::replen_permissions::Broker`, answering this crate's question.
///
/// It holds the broker and nothing else: [`Gate::decide`] is one call to
/// `crate::replen_permissions::Broker::check` and one `match` over its answer, as the
/// module documentation's table shows.
#[derive(Debug, Clone)]
pub struct BrokerGate {
    broker: crate::replen_permissions::Broker,
}

impl BrokerGate {
    /// A gate over `broker`.
    #[must_use]
    pub const fn new(broker: crate::replen_permissions::Broker) -> Self {
        Self { broker }
    }
}

impl Gate for BrokerGate {
    fn decide(&self, call: &Call) -> Verdict {
        let explanation = self.broker.check(ACTION, &call.resource());
        let basis = if explanation.winner().is_some() {
            Basis::Rule
        } else {
            Basis::Default
        };
        let decision = match explanation.decision() {
            crate::replen_permissions::Decision::Allow => Decision::Allow,
            crate::replen_permissions::Decision::Deny => Decision::Deny,
        };
        Verdict::new(decision, basis)
    }
}

#[cfg(test)]
mod tests {
    use super::{ACTION, Basis, BrokerGate, Call, Decision, Destructive, Gate};

    /// A broker with no policy denies `mcp.call`, and says so as the class
    /// default: `remote` defaults to `deny`, so silence is a refusal here.
    #[test]
    fn the_broker_gate_maps_the_brokers_answer_and_what_it_rests_on()
    -> Result<(), Box<dyn std::error::Error>> {
        let root = crate::replen_testkit::TempDir::new("mcp-broker-gate")?;
        let gate = BrokerGate::new(crate::replen_permissions::Broker::new(root.path())?);
        let verdict = gate.decide(&Call::new("notes", "echo", Destructive::No));
        assert_eq!(verdict.decision(), Decision::Deny);
        assert_eq!(
            verdict.basis(),
            Basis::Default,
            "no rule matched, so the action class's default answered"
        );
        assert_eq!(ACTION, "mcp.call");
        Ok(())
    }

    /// A rule that allows exactly `notes/echo` allows that resource and nothing
    /// else, and the basis is the rule rather than the default.
    #[test]
    fn the_broker_gate_honours_a_rule_and_names_it_as_the_basis()
    -> Result<(), Box<dyn std::error::Error>> {
        use crate::replen_permissions::{Pattern, Rule, Scope};

        let root = crate::replen_testkit::TempDir::new("mcp-broker-rule")?;
        let policy = crate::replen_permissions::Policy::build(
            Scope::Workspace,
            vec![Rule::new(
                crate::replen_permissions::Action::McpCall,
                Pattern::exact("notes/echo"),
                crate::replen_permissions::Decision::Allow,
                Scope::Workspace,
            )],
        )?;
        let gate = BrokerGate::new(
            crate::replen_permissions::Broker::new(root.path())?.with_policy(policy),
        );

        let allowed = gate.decide(&Call::new("notes", "echo", Destructive::No));
        assert_eq!(allowed.decision(), Decision::Allow);
        assert_eq!(allowed.basis(), Basis::Rule);

        // The same rule does not reach another tool, or another server: the
        // resource is the whole question.
        let other = gate.decide(&Call::new("notes", "write_note", Destructive::Yes));
        assert_eq!(other.decision(), Decision::Deny, "{other}");
        assert_eq!(other.basis(), Basis::Default, "{other}");
        Ok(())
    }
}
