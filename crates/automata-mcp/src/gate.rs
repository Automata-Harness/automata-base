//! The question every server call asks before it leaves.
//!
//! `docs/permissions.md` gives an external MCP tool the action `mcp.call` and the
//! resource `server/tool`, and its class is `remote`, whose default is `deny`.
//! `automata_permissions::Broker` is the thing that answers; this module is the
//! question ([`Call`]), the answer in wire form ([`Verdict`]), and the one
//! adapter that joins them ([`BrokerGate`]).
//!
//! ```text
//! automata_permissions::Explanation   ->   automata_mcp::Verdict
//!   decision()                     decision
//!   winner().is_some()             basis = Rule
//!   grant().is_some()              basis = Grant
//!   neither                        basis = Default
//! ```
//!
//! # Why the answer is still a separate type
//!
//! [`Verdict`] is not `automata_permissions::Explanation` for the same reason
//! `automata-net` carries `NetworkMode` as the string `off`/`on`/`proxy:HOST:PORT`
//! rather than the type: this crate's tests are written against `allow`, `ask`
//! and `deny` and a `Basis`, and a surface that renders a refusal reads those and
//! not the broker's explanation. [`BrokerGate`] is where the mapping lives, and
//! it is one `match`.
//!
//! # Why a `Gate` is a required argument
//!
//! [`crate::Client::new`] takes a [`Gate`] and there is no constructor that does
//! not. That is the type-level half of "a broker that is not called confines
//! nothing": a client without one cannot be built, so no code path reaches a
//! server without asking. The runtime half is that [`crate::Client::call`] asks
//! before it sends, and `tests/permissions.rs` counts the questions.
//!
//! # Why `ask` needs a client, and `allow` from silence is not `allow`
//!
//! Two rules from the permission model are applied here rather than left to the
//! caller, because both are about *this* crate's call and both are cheap to get
//! wrong:
//!
//! - An `ask` with nobody to answer it is a denial
//!   (`Explanation::settled(false)` in `automata-permissions`, and
//!   `docs/permissions.md` says the same). [`Verdict::settle`] is that rule.
//! - A destructive tool is never released by a gate that has no opinion. `mcp.call`
//!   defaults to `deny`, so an `allow` with [`Basis::Default`] means the gate has
//!   no rule for this call at all; [`Verdict::for_call`] raises it to `ask` when
//!   the tool is destructive, and leaves it alone when a rule or a grant said
//!   `allow` explicitly.

use core::fmt;

/// The action name this crate asks about, spelled as `docs/permissions.md` does.
pub const ACTION: &str = "mcp.call";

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
    pub fn new(server: impl Into<String>, tool: impl Into<String>, destructive: bool) -> Call {
        Call {
            server: server.into(),
            tool: tool.into(),
            destructive,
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
    pub fn destructive(&self) -> bool {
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
    /// A human answered for exactly this resource.
    Grant,
    /// No rule matched anywhere, so the action class's default answered.
    Default,
}

impl Basis {
    /// One clause naming the origin, for a refusal's `reason`.
    #[must_use]
    pub fn describe(self) -> &'static str {
        match self {
            Self::Rule => "a rule",
            Self::Grant => "a grant",
            Self::Default => "the action class's default, because no rule matched",
        }
    }
}

/// The three answers, in the order they are met.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Decision {
    /// The call may proceed.
    Allow,
    /// A human must answer first.
    Ask,
    /// The call may not proceed.
    Deny,
}

impl fmt::Display for Decision {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Allow => "allow",
            Self::Ask => "ask",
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
    pub fn new(decision: Decision, basis: Basis) -> Verdict {
        Verdict { decision, basis }
    }

    /// `allow`, from `basis`.
    #[must_use]
    pub fn allow(basis: Basis) -> Verdict {
        Verdict::new(Decision::Allow, basis)
    }

    /// `ask`, from `basis`.
    #[must_use]
    pub fn ask(basis: Basis) -> Verdict {
        Verdict::new(Decision::Ask, basis)
    }

    /// `deny`, from `basis`.
    #[must_use]
    pub fn deny(basis: Basis) -> Verdict {
        Verdict::new(Decision::Deny, basis)
    }

    /// The decision.
    #[must_use]
    pub fn decision(self) -> Decision {
        self.decision
    }

    /// What it rests on.
    #[must_use]
    pub fn basis(self) -> Basis {
        self.basis
    }

    /// Raise `allow`-from-silence to `ask` for a destructive tool.
    #[must_use]
    pub fn for_call(self, call: &Call) -> Verdict {
        if call.destructive() && self.decision == Decision::Allow && self.basis == Basis::Default {
            return Verdict::ask(Basis::Default);
        }
        self
    }

    /// An `ask` with nobody to answer it is a denial.
    #[must_use]
    pub fn settle(self, has_client: bool) -> Verdict {
        if self.decision == Decision::Ask && !has_client {
            return Verdict::deny(self.basis);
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

/// The real gate: `automata_permissions::Broker`, answering this crate's question.
///
/// It holds the broker, the instant decisions are made at, and the grants
/// already spent, and it does nothing else: [`Gate::decide`] is one call to
/// `automata_permissions::Broker::check` and one `match` over its answer, as the module
/// documentation's table shows.
///
/// # Why this type and not a bare `impl Gate for Broker`
///
/// `Gate` is declared in this crate, so the orphan rule permits
/// `impl Gate for automata_permissions::Broker` here - and a bare impl would have to
/// answer *at some instant with some consumed set*, which the trait does not
/// carry. Inventing them inside the `impl` is the defect H8.133 was filed for: a
/// decision taken at the epoch ignores a grant's lifetime, so an expired grant
/// reads as live. This type does not fix that on the shipped path:
/// [`BrokerGate::new`] still starts at instant zero, and the one production
/// caller (`automata_tools::mcp::Mcp::for_workspace`) takes that default, so H8.133
/// is unchanged there. What the type does is make the instant a **caller's
/// decision rather than a constant**: it is a field somebody passes, with
/// [`BrokerGate::with_instant`], so a caller that has a clock can say so without
/// a second gate type.
///
/// # Why it does not settle
///
/// An `ask` with nobody to answer it is a denial, and that rule is
/// [`crate::Client`]'s: it holds the `has_human` flag. A gate that settled it
/// too would be a second place the rule lives, and the two would disagree the
/// first time a caller attached a human to the client and not to the gate.
#[derive(Debug, Clone)]
pub struct BrokerGate {
    broker: automata_permissions::Broker,
    at_ms: u64,
    consumed: automata_permissions::Consumed,
}

impl BrokerGate {
    /// A gate over `broker`, deciding at instant zero with no grant spent.
    ///
    /// Instant zero is the value a caller who does not care about grant
    /// lifetimes wants, and [`BrokerGate::with_instant`] is how a caller who
    /// does care says so. The one production caller,
    /// `automata_tools::mcp::Mcp::for_workspace`, takes this default, so a grant with
    /// a lifetime is judged at the epoch there and H8.133 is still open on the
    /// shipped path: what this type changes is that the instant is now a value a
    /// caller passes, not one the `impl` invented.
    #[must_use]
    pub fn new(broker: automata_permissions::Broker) -> BrokerGate {
        BrokerGate {
            broker,
            at_ms: 0,
            consumed: automata_permissions::Consumed::none(),
        }
    }

    /// Say at which instant decisions are made.
    #[must_use]
    pub fn with_instant(mut self, at_ms: u64) -> BrokerGate {
        self.at_ms = at_ms;
        self
    }

    /// Say which grants have already been spent.
    #[must_use]
    pub fn with_consumed(mut self, consumed: automata_permissions::Consumed) -> BrokerGate {
        self.consumed = consumed;
        self
    }
}

impl Gate for BrokerGate {
    fn decide(&self, call: &Call) -> Verdict {
        let explanation = self
            .broker
            .check(ACTION, &call.resource(), self.at_ms, &self.consumed);
        let basis = if explanation.grant().is_some() {
            Basis::Grant
        } else if explanation.winner().is_some() {
            Basis::Rule
        } else {
            Basis::Default
        };
        let decision = match explanation.decision() {
            automata_permissions::Decision::Allow => Decision::Allow,
            automata_permissions::Decision::Ask => Decision::Ask,
            automata_permissions::Decision::Deny => Decision::Deny,
        };
        Verdict::new(decision, basis)
    }
}

#[cfg(test)]
mod tests {
    use super::{ACTION, Basis, BrokerGate, Call, Decision, Gate};

    /// A broker with no policy denies `mcp.call`, and says so as the class
    /// default: `remote` defaults to `deny`, so silence is a refusal here.
    #[test]
    fn the_broker_gate_maps_the_brokers_answer_and_what_it_rests_on()
    -> Result<(), Box<dyn std::error::Error>> {
        let root = automata_testkit::TempDir::new("mcp-broker-gate")?;
        let gate = BrokerGate::new(automata_permissions::Broker::new(root.path())?);
        let verdict = gate.decide(&Call::new("notes", "echo", false));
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
        use automata_permissions::{Pattern, Rule, Scope};

        let root = automata_testkit::TempDir::new("mcp-broker-rule")?;
        let policy = automata_permissions::Policy::build(
            Scope::Workspace,
            vec![Rule::new(
                automata_permissions::Action::McpCall,
                Pattern::exact("notes/echo"),
                automata_permissions::Decision::Allow,
                Scope::Workspace,
            )],
        )?;
        let gate =
            BrokerGate::new(automata_permissions::Broker::new(root.path())?.with_policy(policy));

        let allowed = gate.decide(&Call::new("notes", "echo", false));
        assert_eq!(allowed.decision(), Decision::Allow);
        assert_eq!(allowed.basis(), Basis::Rule);

        // The same rule does not reach another tool, or another server: the
        // resource is the whole question.
        let other = gate.decide(&Call::new("notes", "write_note", true));
        assert_eq!(other.decision(), Decision::Deny, "{other}");
        assert_eq!(other.basis(), Basis::Default, "{other}");
        Ok(())
    }
}
