//! Workflows: the typed graph, the actions a node runs, and its validation.
//!
//! This is the seventh customization layer. `SPEC.md` section 5 declares six
//! layers whose failure modes are the artifact's; a workflow is the artifact
//! that says *what work happens in what order*, and it fails the same way a
//! setting does: an unknown key, an unknown node kind or an unknown edge name is
//! a typed error, never a warning and never a fallback.
//!
//! # The type is the contract
//!
//! A [`Workflow`] is a document with a closed set of four node kinds, a closed
//! set of nine edge names, and a typed action list on every node and every
//! edge. A node is one of:
//!
//! | Kind | Carries | Means |
//! |---|---|---|
//! | [`NodeKind::Script`] | a command | hermetic; it makes no model call |
//! | [`NodeKind::Agent`] | a role, a brief, an output schema, an evidence policy | one model call with a brief |
//! | [`NodeKind::Gate`] | a gate command | a command with a `pass`/`fail` contract |
//! | [`NodeKind::Human`] | a prompt | a question only a person answers |
//! | none | a label | a record: no work, and not a human gate |
//!
//! A record is not a fifth kind. A fifth variant would make every `match` on the
//! four grow a branch for a thing with no work; `kind: None` says "this is not a
//! card of work", and [`Node::kind_name`] answers `record`.
//!
//! The kind is the graph's label and the card a client draws. The work is
//! [`Node::actions`] - the item's `on_enter` - an ordered list of [`Action`]s
//! that may be commands, agents, gates or human answers, in any combination,
//! including none. A transition carries its own list ([`Edge::actions`], the
//! item's `on_transition`), because a brief belongs to the node and a merge
//! belongs to the edge: a pass that is not merged is a real, recorded state.
//!
//! Every action names the artifact it produces ([`Action::output`]) and may
//! take an earlier action's artifact ([`Action::from`], a 1-based [`ActionIndex`]
//! validated against the same list). That is the wiring the executor needs; a
//! string such as `from:1` would be a second format with its own bugs. A
//! cross-node flow is written as one node's action list - the command that
//! produces the brief, then the agent with `from = 1`.
//!
//! A human action's answer is its artifact, with a closed set of values. An edge
//! reads it with `{ <output> = "<answer>" }`, and a later action in the same
//! list reads it with `from` and substitutes it into a command.
//!
//! # Conditions, not expressions
//!
//! A node's exit is a [`Predicate`]: a closed tree of [`Condition`]s over the
//! action outputs and the board's fields. An output condition names the action's
//! artifact (`{ gate = "green" }`, `{ verdict = "pass" }`,
//! `{ answer = "start" }`); a field condition names a field
//! (`{ field = "merge_attempt", present = true }`). An edge's `when` is one
//! [`Condition`]. Every output condition must name an output an action of the
//! node produces: the kind is the card, and a gate card with no gate action
//! produces no result. There is no string to evaluate later, because a string
//! evaluated later is a second language nobody validates.
//!
//! # The cycle rule, and the loops
//!
//! `retry` and `loop` are the declared loops; each must carry
//! `max_retries >= 1`. The other edges are a state machine's transitions, and a
//! state machine legitimately returns: a failed review goes back to work, a
//! merge conflict goes to the resolver, a closed item may be reopened. So the
//! DAG check is scoped to what a graph nobody described would contain: a cycle
//! made only of unconditional edges (`on_success`, `on_error`, `on_timeout`,
//! `always` with no `when`) is refused with its path. A cycle that passes
//! through a verdict, a refusal, a condition or a declared loop is a return
//! somebody wrote down.
//!
//! Reachability is computed over every edge but `retry` and `loop`, because a
//! retry repeats work already reached and cannot be the only way to a node. That
//! is what makes "every human approval reachable" a real check.
//!
//! # What validation refuses, and in what order
//!
//! [`Workflow::validate`] returns a [`Report`] of every violation it found, in
//! a deterministic order: structural edges first, then bounds, verdict sources
//! and conditions, then the unconditional-forward cycle, then reachability, then
//! the catalog names and action wiring in node order. It reads no clock, no
//! file, no socket and no environment: the catalog of commands, gates, skills
//! and roles is an argument ([`WorkflowVocabulary`]).
//!
//! # The vocabulary this does not invent
//!
//! The four node states are [`ItemState`]'s, and a fifth is a parse error. The
//! gate verdicts are the board's words, `pass` and `fail`
//! ([`EdgeName::verdict_word`]). An agent role is an `automata-roles` `RoleId`: the
//! board's resolver is a *brief* variant run by an implementer, not a role of
//! its own. A landing conflict is not a node kind or an edge name: A6.14 records
//! it on the item as `merge_attempt`, the merge's `on_error` edge is taken when
//! that field is present, and the resolver's output is the resolution commit.
//!
//! # What this module is not
//!
//! It is not the executor and not the trust layer. Validation takes a document
//! and returns its violations; no node runs, no file is read and no trust is
//! decided. The shipped board and audit are A6.20b's, where the executor's
//! golden test judges them; this item ships a fixture that exercises every
//! construct. `sealed` is carried as data because the loaded graph's seal is
//! what the executor records on an item, but comparing a graph against a shipped
//! one is the trust layer's question and is answered where that layer lives.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::item::SkillRef;
use crate::state::ItemState;

/// The document version this build reads.
pub const WORKFLOW_SCHEMA: u32 = 1;

/// Every node kind, in the order the design lists them.
///
/// A node with no kind at all is a record, not a fifth kind; see [`Node::kind`].
pub const NODE_KINDS: [&str; 4] = ["script", "agent", "gate", "human"];

/// A workflow's name: a slug, so it cannot become a path.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub struct WorkflowName(String);

impl WorkflowName {
    /// Validate and keep the name.
    ///
    /// # Errors
    ///
    /// Returns [`WorkflowError::BadName`] when `text` is not a slug.
    pub fn parse(text: impl Into<String>) -> Result<Self, WorkflowError> {
        let text = text.into();
        check_slug(&text).map_err(|reason| WorkflowError::BadName {
            text: text.clone(),
            reason,
        })?;
        Ok(Self(text))
    }

    /// The name as written.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for WorkflowName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// A slug: lower-case letters and digits, single hyphens between them.
fn check_slug(text: &str) -> Result<(), &'static str> {
    if text.is_empty() {
        return Err("it is empty");
    }
    let mut previous_hyphen = true;
    for byte in text.bytes() {
        match byte {
            b'a'..=b'z' | b'0'..=b'9' => previous_hyphen = false,
            b'-' if previous_hyphen => return Err("it starts with or repeats a hyphen"),
            b'-' => previous_hyphen = true,
            _ => return Err("it uses a character outside [a-z0-9-]"),
        }
    }
    if previous_hyphen {
        return Err("it ends with a hyphen");
    }
    Ok(())
}

/// A node identifier: the key under `[nodes.<id>]`.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub struct NodeId(String);

impl NodeId {
    /// Validate and keep the identifier.
    ///
    /// # Errors
    ///
    /// Returns [`WorkflowError::BadNodeId`] when `text` is not a lower-case
    /// label.
    pub fn parse(text: impl Into<String>) -> Result<Self, WorkflowError> {
        let text = text.into();
        check_label(&text).map_err(|reason| WorkflowError::BadNodeId {
            text: text.clone(),
            reason,
        })?;
        Ok(Self(text))
    }

    /// The identifier as written.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for NodeId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// A lower-case label: a letter, then letters, digits, `_` or `-`.
fn check_label(text: &str) -> Result<(), &'static str> {
    let mut bytes = text.bytes();
    match bytes.next() {
        None => return Err("it is empty"),
        Some(b'a'..=b'z') => {}
        Some(_) => return Err("it does not start with a lower-case letter"),
    }
    for byte in bytes {
        match byte {
            b'a'..=b'z' | b'0'..=b'9' | b'_' | b'-' => {}
            _ => return Err("it uses a character outside [a-z0-9_-]"),
        }
    }
    Ok(())
}

/// The name of an artifact an action produces.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub struct ArtifactName(String);

impl ArtifactName {
    /// Validate and keep the name.
    ///
    /// # Errors
    ///
    /// Returns [`WorkflowError::BadArtifact`] when `text` is not a lower-case
    /// label.
    pub fn parse(text: impl Into<String>) -> Result<Self, WorkflowError> {
        let text = text.into();
        check_label(&text).map_err(|reason| WorkflowError::BadArtifact {
            text: text.clone(),
            reason,
        })?;
        Ok(Self(text))
    }

    /// The name as written.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for ArtifactName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// The name of a board field a condition reads.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub struct FieldName(String);

impl FieldName {
    /// Validate and keep the name.
    ///
    /// # Errors
    ///
    /// Returns [`WorkflowError::BadCondition`] when `text` is not a lower-case
    /// label.
    pub fn parse(text: impl Into<String>) -> Result<Self, WorkflowError> {
        let text = text.into();
        check_label(&text).map_err(|reason| WorkflowError::BadCondition {
            message: format!("`{text}` is not a field name: {reason}"),
        })?;
        Ok(Self(text))
    }

    /// The name as written.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for FieldName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// A 1-based index into the action list the action sits in.
///
/// The index is validated while the document is read: it must name an *earlier*
/// action in the same list. A reference that could point forward or at itself
/// would be a cycle in the wiring that no later check could distinguish from a
/// legitimate one.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub struct ActionIndex(u32);

impl ActionIndex {
    /// The 1-based index.
    #[must_use]
    pub const fn get(self) -> u32 {
        self.0
    }
}

impl fmt::Display for ActionIndex {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

/// The name of an edge, from a closed set.
///
/// The two `verdict` names are the board's words. They are *edge* names and
/// conditions, never a stored field: ADR-0005 keeps the stored verdict
/// one-valued, because a failing review becomes a finding.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub enum EdgeName {
    /// The node succeeded.
    OnSuccess,
    /// The node failed.
    OnError,
    /// The node refused, which is not the same as failing.
    OnRefusal,
    /// A gate or a reviewer passed.
    VerdictPass,
    /// A gate or a reviewer failed.
    VerdictFail,
    /// Try the target again, at most `max_retries` times.
    Retry,
    /// Return to the target, at most `max_retries` times.
    Loop,
    /// The node timed out.
    OnTimeout,
    /// Taken whatever the outcome.
    Always,
}

impl EdgeName {
    /// Every name, in the order the design lists them.
    pub const ALL: [EdgeName; 9] = [
        EdgeName::OnSuccess,
        EdgeName::OnError,
        EdgeName::OnRefusal,
        EdgeName::VerdictPass,
        EdgeName::VerdictFail,
        EdgeName::Retry,
        EdgeName::Loop,
        EdgeName::OnTimeout,
        EdgeName::Always,
    ];

    /// The spelling in the document and on the graph.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            EdgeName::OnSuccess => "on_success",
            EdgeName::OnError => "on_error",
            EdgeName::OnRefusal => "on_refusal",
            EdgeName::VerdictPass => "verdict pass",
            EdgeName::VerdictFail => "verdict fail",
            EdgeName::Retry => "retry",
            EdgeName::Loop => "loop",
            EdgeName::OnTimeout => "on_timeout",
            EdgeName::Always => "always",
        }
    }

    /// Parse a spelling, refusing anything outside the set.
    ///
    /// # Errors
    ///
    /// Returns [`WorkflowError::UnknownEdgeName`] when `text` is none of the
    /// nine names.
    pub fn parse(text: &str) -> Result<Self, WorkflowError> {
        Self::ALL
            .iter()
            .copied()
            .find(|name| name.as_str() == text)
            .ok_or_else(|| WorkflowError::UnknownEdgeName {
                text: text.to_owned(),
            })
    }

    /// Whether this name declares a loop and therefore needs a bound.
    #[must_use]
    pub const fn is_loop(self) -> bool {
        matches!(self, EdgeName::Retry | EdgeName::Loop)
    }

    /// The board word a verdict speaks, when this is a verdict edge.
    ///
    /// `pass` and `fail` are `scripts/coord/dispatch.py`'s `VERDICTS`; the
    /// stored [`crate::Verdict`] only has `pass`, because a failing review is a
    /// finding. The edge is where both words belong.
    #[must_use]
    pub const fn verdict_word(self) -> Option<&'static str> {
        match self {
            EdgeName::VerdictPass => Some("pass"),
            EdgeName::VerdictFail => Some("fail"),
            _ => None,
        }
    }
}

impl fmt::Display for EdgeName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// The two words a verdict condition may take.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub enum EdgeVerdict {
    /// The work passed.
    Pass,
    /// The work failed.
    Fail,
}

impl EdgeVerdict {
    /// The board's word.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            EdgeVerdict::Pass => "pass",
            EdgeVerdict::Fail => "fail",
        }
    }

    /// Parse the board's word.
    ///
    /// # Errors
    ///
    /// Returns [`WorkflowError::BadCondition`] when `text` is neither `pass`
    /// nor `fail`.
    pub fn parse(text: &str) -> Result<Self, WorkflowError> {
        match text {
            "pass" => Ok(EdgeVerdict::Pass),
            "fail" => Ok(EdgeVerdict::Fail),
            other => Err(WorkflowError::BadCondition {
                message: format!("`{other}` is not a verdict; expected pass or fail"),
            }),
        }
    }
}

impl fmt::Display for EdgeVerdict {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// The two results a gate may take.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub enum GateResult {
    /// The gate passed.
    Green,
    /// The gate failed.
    Red,
}

impl GateResult {
    /// The word the item and the graph use.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            GateResult::Green => "green",
            GateResult::Red => "red",
        }
    }

    /// Parse the word.
    ///
    /// # Errors
    ///
    /// Returns [`WorkflowError::BadCondition`] when `text` is neither `green`
    /// nor `red`.
    pub fn parse(text: &str) -> Result<Self, WorkflowError> {
        match text {
            "green" => Ok(GateResult::Green),
            "red" => Ok(GateResult::Red),
            other => Err(WorkflowError::BadCondition {
                message: format!("`{other}` is not a gate result; expected green or red"),
            }),
        }
    }
}

impl fmt::Display for GateResult {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// One closed condition over a named action output or a board field.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Condition {
    /// An action output equals a value.
    ///
    /// The output is named, because the kind is the card and the work is the
    /// action list: `{ gate = "green" }` reads the output named `gate`, and a
    /// node whose actions produce no `gate` is refused at load. The keys
    /// `field`, `all` and `any` are reserved for the field form and the
    /// predicate groups, so an output with one of those names cannot carry an
    /// output condition.
    OutputEquals {
        /// The artifact the action produced.
        output: ArtifactName,
        /// The value it must carry, as text.
        value: String,
    },
    /// A named field equals a value.
    FieldEquals {
        /// The field.
        field: FieldName,
        /// The value, as text.
        value: String,
    },
    /// A named field is present.
    FieldPresent {
        /// The field.
        field: FieldName,
    },
}

impl fmt::Display for Condition {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Condition::OutputEquals { output, value } => {
                write!(f, "output `{output}` == `{value}`")
            }
            Condition::FieldEquals { field, value } => {
                write!(f, "field `{field}` == `{value}`")
            }
            Condition::FieldPresent { field } => write!(f, "field `{field}` present"),
        }
    }
}

/// A typed predicate: a condition, or a conjunction/disjunction of predicates.
///
/// The item writes `verdict in {pass, fail} and gate == green`; this is
/// `All([Any([output verdict == pass, output verdict == fail]),
/// output gate == green])`, with nothing left for a later parser to interpret.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Predicate {
    /// One condition.
    Condition(Condition),
    /// Every child must hold. An empty list is refused at parse time.
    All(Vec<Predicate>),
    /// At least one child must hold. An empty list is refused at parse time.
    Any(Vec<Predicate>),
}

impl fmt::Display for Predicate {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Predicate::Condition(condition) => condition.fmt(f),
            Predicate::All(children) => {
                f.write_str("all(")?;
                for (index, child) in children.iter().enumerate() {
                    if index > 0 {
                        f.write_str(", ")?;
                    }
                    child.fmt(f)?;
                }
                f.write_str(")")
            }
            Predicate::Any(children) => {
                f.write_str("any(")?;
                for (index, child) in children.iter().enumerate() {
                    if index > 0 {
                        f.write_str(", ")?;
                    }
                    child.fmt(f)?;
                }
                f.write_str(")")
            }
        }
    }
}

/// What an action promises to produce.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum AgentEvidence {
    /// The run must record evidence before it can be gated.
    Required,
    /// The run may record none.
    Optional,
}

impl AgentEvidence {
    /// The spelling in the document.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            AgentEvidence::Required => "required",
            AgentEvidence::Optional => "optional",
        }
    }
}

/// One action in a node's `on_enter` or an edge's `on_transition` list.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Action {
    /// What the action does.
    pub kind: ActionKind,
    /// The artifact it produces.
    pub output: ArtifactName,
    /// The earlier action in the same list whose artifact feeds this one.
    pub from: Option<ActionIndex>,
}

/// One value a human approval may return.
///
/// The set is closed per action: a human answer is an artifact with a named
/// value, and an edge can branch on it. A free-text answer cannot be branched
/// on by a function, so a human approval that must drive a transition names its
/// answers here.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub struct Answer(String);

impl Answer {
    /// Validate and keep the answer.
    ///
    /// # Errors
    ///
    /// Returns [`WorkflowError::BadCondition`] when `text` is not a lower-case
    /// label.
    pub fn parse(text: impl Into<String>) -> Result<Self, WorkflowError> {
        let text = text.into();
        check_label(&text).map_err(|reason| WorkflowError::BadCondition {
            message: format!("`{text}` is not an answer value: {reason}"),
        })?;
        Ok(Self(text))
    }

    /// The value as written.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for Answer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// What an action does. The set is closed: a command, an agent, a gate or a
/// human answer.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum ActionKind {
    /// A hermetic command, and no model call.
    Command {
        /// The command, with `{name}` placeholders the executor substitutes.
        command: String,
    },
    /// One model call with a role, a brief and an output.
    Agent {
        /// The role the run acts as, from `automata-roles`.
        role: String,
        /// The brief the run is given.
        brief: String,
        /// Whether the run must record evidence.
        evidence: AgentEvidence,
        /// The skills the run may compose.
        skills: Vec<SkillRef>,
        /// Whether this action's output yields a verdict.
        yields_verdict: bool,
    },
    /// A command with a pass/fail contract.
    Gate {
        /// The gate command.
        gate: String,
    },
    /// A question a person answers, with a closed set of answers.
    ///
    /// The answer is the action's artifact: an edge reads it with
    /// `{ <output> = "<answer>" }`, and a later action in the same list reads it
    /// with `from`.
    Human {
        /// The question the person is asked.
        prompt: String,
        /// The answers the person may choose from.
        answers: Vec<Answer>,
    },
}

/// A command action on a node kind: hermetic, no model call.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct ScriptAction {
    /// The command, with `{name}` placeholders the executor substitutes.
    pub command: String,
}

/// An agent action on a node kind: a role, a brief and an output schema.
///
/// An agent with no output schema is an action that cannot be gated, so
/// `output` is not optional. `yields_verdict` says whether that schema carries
/// a verdict; it is the fact a `verdict` edge reads.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct AgentAction {
    /// The role the run acts as.
    pub role: String,
    /// The brief the run is given.
    pub brief: String,
    /// The output schema the run produces, such as `review_report`.
    pub output: String,
    /// Whether the run must record evidence.
    pub evidence: AgentEvidence,
    /// The skills the run may compose, by installed name.
    pub skills: Vec<SkillRef>,
    /// Whether the output schema yields a verdict.
    pub yields_verdict: bool,
}

/// A gate action on a node kind: a command with a `pass`/`fail` contract.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct GateAction {
    /// The gate command.
    pub gate: String,
}

/// A human action on a node kind: a question only a person answers.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct HumanAction {
    /// The question the person is asked.
    pub prompt: String,
}

/// What a node is. The set is closed; it labels the graph and the card.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum NodeKind {
    /// A command, and no model call.
    Script(ScriptAction),
    /// One model call with a role, a brief and an output schema.
    Agent(AgentAction),
    /// A command with a pass/fail contract.
    Gate(GateAction),
    /// A question a person answers.
    Human(HumanAction),
}

impl NodeKind {
    /// The document spelling, one of [`NODE_KINDS`].
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            NodeKind::Script(_) => "script",
            NodeKind::Agent(_) => "agent",
            NodeKind::Gate(_) => "gate",
            NodeKind::Human(_) => "human",
        }
    }
}

/// One node of the graph.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Node {
    /// The identifier the edges use.
    pub id: NodeId,
    /// A human-readable label, when the id is too terse to draw.
    pub label: Option<String>,
    /// The item state the node's work happens in.
    ///
    /// One of the four states, or absent when the node runs from more than one
    /// live state (a close does). The type is why a fifth state cannot be
    /// written.
    pub state: Option<ItemState>,
    /// What the node is, for the graph and the card.
    ///
    /// `None` is a **record**: a node that runs nothing and is not a human
    /// gate. It is not a fifth kind - a fifth variant would make every `match`
    /// on the four kinds grow a branch for a thing with no work - and the
    /// `label` carries its note. A client tells a record from a human approval
    /// by this field, not by the absence of actions.
    pub kind: Option<NodeKind>,
    /// The ordered on-entry work. May be empty: a node that only records.
    pub actions: Vec<Action>,
    /// The typed exit predicate. `None` always exits.
    pub exit: Option<Predicate>,
}

impl Node {
    /// The kind's word, or `record` when the node has no kind.
    #[must_use]
    pub fn kind_name(&self) -> &'static str {
        self.kind.as_ref().map_or("record", NodeKind::name)
    }

    /// Whether this node is a record: no kind and no work.
    #[must_use]
    pub fn is_record(&self) -> bool {
        self.kind.is_none()
    }
}

/// One named edge of the graph.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Edge {
    /// Where it leaves.
    pub from: NodeId,
    /// Where it goes.
    pub to: NodeId,
    /// Which transition it is.
    pub name: EdgeName,
    /// The bound, on a `retry` or `loop` edge. `None` on every other name.
    pub max_retries: Option<u32>,
    /// The typed condition under which the edge is taken.
    pub when: Option<Condition>,
    /// The ordered work the transition itself runs (the item's `on_transition`).
    pub actions: Vec<Action>,
}

/// A workflow document, typed.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Workflow {
    /// The document version it was written against.
    pub version: u32,
    /// Its name, which is how a layer resolves it.
    pub name: WorkflowName,
    /// Whether the loaded graph keeps the shipped procedure.
    ///
    /// The executor records this on every item the graph produces; comparing a
    /// graph against the shipped one is the trust layer's question.
    pub sealed: bool,
    /// Where execution starts.
    pub entry: NodeId,
    /// The nodes, in identifier order.
    pub nodes: BTreeMap<NodeId, Node>,
    /// The edges, in canonical `(from, name, to)` order.
    ///
    /// Parsing sorts them, so two documents that describe one graph compare
    /// equal and render to the same bytes whatever order their author used.
    pub edges: Vec<Edge>,
}

impl Workflow {
    /// Parse a document. This does not validate the graph.
    ///
    /// Shape errors - an unknown key, a missing field, a node kind outside the
    /// four, an action index that points forward - are refused here. Graph
    /// errors - a cycle, an unreachable node, a missing command - are
    /// [`Workflow::validate`]'s, because they need the whole graph and a
    /// catalog.
    ///
    /// # Errors
    ///
    /// Returns [`WorkflowError::Malformed`] or
    /// [`WorkflowError::UnknownKey`] when the text is not this schema's TOML,
    /// [`WorkflowError::UnsupportedVersion`] when it declares another schema,
    /// and [`WorkflowError::IncludeNotRead`] when a regular document names an
    /// `include`. Reading the shape can also return [`WorkflowError::BadName`],
    /// [`WorkflowError::BadNodeId`], [`WorkflowError::EmptyNodes`],
    /// [`WorkflowError::UnknownState`], [`WorkflowError::MissingField`],
    /// [`WorkflowError::EmptyField`], [`WorkflowError::FieldNotAllowed`],
    /// [`WorkflowError::BadActionIndex`],
    /// [`WorkflowError::MissingActionOutput`],
    /// [`WorkflowError::UnknownNodeKind`],
    /// [`WorkflowError::RecordWithoutLabel`], [`WorkflowError::BadArtifact`],
    /// [`WorkflowError::BadCondition`] and
    /// [`WorkflowError::UnknownEdgeName`]. No other variant is reachable here:
    /// a graph check needs the catalog that this call does not take.
    pub fn from_toml_str(text: &str) -> Result<Self, WorkflowError> {
        let wire: WorkflowWire = toml::from_str(text).map_err(|error| {
            let message = error.to_string();
            if message.contains("unknown field") {
                WorkflowError::UnknownKey { message }
            } else {
                WorkflowError::Malformed { message }
            }
        })?;

        if wire.version != WORKFLOW_SCHEMA {
            return Err(WorkflowError::UnsupportedVersion {
                found: wire.version,
            });
        }
        if let Some(include) = &wire.include {
            return Err(WorkflowError::IncludeNotRead {
                name: include.clone(),
            });
        }
        let name = WorkflowName::parse(wire.name)?;
        let entry = NodeId::parse(wire.entry)?;
        if wire.nodes.is_empty() {
            return Err(WorkflowError::EmptyNodes);
        }

        let mut nodes = BTreeMap::new();
        for (text, raw) in wire.nodes {
            let id = NodeId::parse(text)?;
            let node = node_from_wire(id.clone(), raw)?;
            nodes.insert(id, node);
        }

        let mut edges = Vec::new();
        for raw in wire.edges.unwrap_or_default() {
            edges.push(edge_from_wire(raw)?);
        }
        edges.sort_by(|left, right| {
            (left.from.as_str(), left.name.as_str(), left.to.as_str()).cmp(&(
                right.from.as_str(),
                right.name.as_str(),
                right.to.as_str(),
            ))
        });

        Ok(Self {
            version: wire.version,
            name,
            sealed: wire.sealed,
            entry,
            nodes,
            edges,
        })
    }

    /// Parse and validate: the one call a loader makes.
    ///
    /// Returns the first violation in the report's deterministic order. A caller
    /// that wants every violation calls [`Workflow::validate`] instead.
    ///
    /// # Errors
    ///
    /// Returns any refusal [`Workflow::from_toml_str`] can return when the
    /// document's shape is wrong, or the first [`Workflow::validate`] violation
    /// of the parsed graph.
    pub fn load(text: &str, vocabulary: &WorkflowVocabulary) -> Result<Self, WorkflowError> {
        let workflow = Self::from_toml_str(text)?;
        workflow
            .validate(vocabulary)
            .into_first()
            .map_or_else(|| Ok(workflow), Err)
    }

    /// Render the document stably.
    ///
    /// Nodes are written in identifier order and edges by `(from, name, to)`,
    /// so the same graph always produces the same bytes. `parse(render(wf))`
    /// equals `wf`, and rendering the parsed shipped document is idempotent:
    /// the authored document is the readable form, the rendering is the stable
    /// one, and they cannot describe different graphs.
    ///
    /// # Errors
    ///
    /// Returns [`WorkflowError::Write`] when the document cannot be
    /// serialized.
    pub fn to_toml_string(&self) -> Result<String, WorkflowError> {
        let mut edges: Vec<&Edge> = self.edges.iter().collect();
        edges.sort_by(|left, right| {
            (left.from.as_str(), left.name.as_str(), left.to.as_str()).cmp(&(
                right.from.as_str(),
                right.name.as_str(),
                right.to.as_str(),
            ))
        });

        let wire = WorkflowWire {
            version: self.version,
            name: self.name.to_string(),
            sealed: self.sealed,
            entry: self.entry.to_string(),
            include: None,
            nodes: self
                .nodes
                .values()
                .map(|node| (node.id.to_string(), node_to_wire(node)))
                .collect(),
            edges: Some(edges.into_iter().map(edge_to_wire).collect()),
        };
        toml::to_string_pretty(&wire).map_err(|error| WorkflowError::Write {
            message: error.to_string(),
        })
    }

    /// The node with this id, when the graph has it.
    #[must_use]
    pub fn node(&self, id: &NodeId) -> Option<&Node> {
        self.nodes.get(id)
    }

    /// The edges leaving a node, in name order.
    #[must_use]
    pub fn edges_from(&self, id: &NodeId) -> Vec<&Edge> {
        let mut edges: Vec<&Edge> = self.edges.iter().filter(|edge| &edge.from == id).collect();
        edges.sort_by_key(|left| left.name);
        edges
    }

    /// The edge with this name leaving this node.
    #[must_use]
    pub fn edge(&self, from: &NodeId, name: EdgeName) -> Option<&Edge> {
        self.edges
            .iter()
            .find(|edge| &edge.from == from && edge.name == name)
    }

    /// Parse a patch document: a graph that names the document it extends.
    ///
    /// The patch is parsed, not merged at the text level: its node tables are
    /// whole nodes, its edge list replaces the base's when it is present, and
    /// its own name, entry and seal are the effective graph's. One file is one
    /// document and one hash; a patch never becomes a fragment per node per
    /// layer.
    ///
    /// # Errors
    ///
    /// Returns the same shape refusals as [`Workflow::from_toml_str`], except
    /// that neither [`WorkflowError::IncludeNotRead`] nor
    /// [`WorkflowError::EmptyNodes`] applies: a patch must name its `include`,
    /// and a patch with no node of its own inherits the base's. A missing
    /// `include` is [`WorkflowError::Malformed`].
    pub fn from_patch_str(text: &str) -> Result<WorkflowPatch, WorkflowError> {
        let wire: WorkflowWire = toml::from_str(text).map_err(|error| {
            let message = error.to_string();
            if message.contains("unknown field") {
                WorkflowError::UnknownKey { message }
            } else {
                WorkflowError::Malformed { message }
            }
        })?;
        if wire.version != WORKFLOW_SCHEMA {
            return Err(WorkflowError::UnsupportedVersion {
                found: wire.version,
            });
        }
        let include = match wire.include {
            Some(text) => WorkflowName::parse(text)?,
            None => {
                return Err(WorkflowError::Malformed {
                    message: "a patch document needs an `include = \"<base>\"` naming the \
                              document it extends"
                        .to_owned(),
                });
            }
        };
        let name = WorkflowName::parse(wire.name)?;
        let entry = NodeId::parse(wire.entry)?;
        let mut nodes = BTreeMap::new();
        for (text, raw) in wire.nodes {
            let id = NodeId::parse(text)?;
            let node = node_from_wire(id.clone(), raw)?;
            nodes.insert(id, node);
        }
        let edges = match wire.edges {
            Some(raw) => {
                let mut edges = Vec::with_capacity(raw.len());
                for edge in raw {
                    edges.push(edge_from_wire(edge)?);
                }
                edges.sort_by(|left, right| {
                    (left.from.as_str(), left.name.as_str(), left.to.as_str()).cmp(&(
                        right.from.as_str(),
                        right.name.as_str(),
                        right.to.as_str(),
                    ))
                });
                Some(edges)
            }
            None => None,
        };
        Ok(WorkflowPatch {
            include,
            version: wire.version,
            name,
            sealed: wire.sealed,
            entry,
            nodes,
            edges,
        })
    }

    /// Parse, apply a patch and validate, in that order.
    ///
    /// # Errors
    ///
    /// Returns any refusal [`Workflow::from_toml_str`] or
    /// [`Workflow::from_patch_str`] can return, the
    /// [`WorkflowError::PatchBase`] refusal when the patch names another base,
    /// or the first [`Workflow::validate`] violation of the patched graph.
    pub fn load_patch(
        base: &str,
        patch: &str,
        vocabulary: &WorkflowVocabulary,
    ) -> Result<Self, WorkflowError> {
        let base = Self::from_toml_str(base)?;
        let patch = Self::from_patch_str(patch)?;
        let workflow = patch.apply(&base)?;
        workflow
            .validate(vocabulary)
            .into_first()
            .map_or_else(|| Ok(workflow), Err)
    }

    /// Validate the graph against a catalog of the names it may use.
    #[must_use]
    pub fn validate(&self, vocabulary: &WorkflowVocabulary) -> Report {
        let mut problems = Vec::new();

        let mut ordered: Vec<&Edge> = self.edges.iter().collect();
        ordered.sort_by(|left, right| {
            (left.from.as_str(), left.name.as_str(), left.to.as_str()).cmp(&(
                right.from.as_str(),
                right.name.as_str(),
                right.to.as_str(),
            ))
        });
        if !self.structural(&ordered, &mut problems) {
            // A cycle or a reachability answer over missing nodes would be
            // noise on top of the structural refusal, so stop here.
            return Report { problems };
        }

        self.validate_edges(&ordered, vocabulary, &mut problems);
        self.validate_graph(&mut problems);
        self.validate_nodes(vocabulary, &mut problems);
        Report { problems }
    }

    /// Check the entry, the edge endpoints and the one-name-per-source rule.
    ///
    /// Returns whether the graph is structurally sound: the cycle, reachability
    /// and catalog checks are meaningless over a graph with missing nodes.
    fn structural(&self, ordered: &[&Edge], problems: &mut Vec<WorkflowError>) -> bool {
        if !self.nodes.contains_key(&self.entry) {
            problems.push(WorkflowError::UnknownEntry {
                node: self.entry.clone(),
            });
        }

        let mut seen: BTreeSet<(NodeId, EdgeName)> = BTreeSet::new();
        for edge in ordered {
            for (side, node) in [("from", &edge.from), ("to", &edge.to)] {
                if !self.nodes.contains_key(node) {
                    problems.push(WorkflowError::UnknownNode {
                        side,
                        node: node.clone(),
                    });
                }
            }
            if !seen.insert((edge.from.clone(), edge.name)) {
                problems.push(WorkflowError::DuplicateEdge {
                    from: edge.from.clone(),
                    name: edge.name,
                });
            }
        }
        problems.is_empty()
    }

    /// Check every edge: its bound, its verdict condition, its condition and its
    /// actions.
    fn validate_edges(
        &self,
        ordered: &[&Edge],
        vocabulary: &WorkflowVocabulary,
        problems: &mut Vec<WorkflowError>,
    ) {
        for edge in ordered {
            match edge.name {
                EdgeName::Retry | EdgeName::Loop => match edge.max_retries {
                    None => problems.push(WorkflowError::UnboundedLoop {
                        from: edge.from.clone(),
                        name: edge.name,
                    }),
                    Some(0) => problems.push(WorkflowError::ZeroBound {
                        from: edge.from.clone(),
                        name: edge.name,
                    }),
                    Some(_) => {}
                },
                _ => {
                    if edge.max_retries.is_some() {
                        problems.push(WorkflowError::BoundOnNonLoop {
                            from: edge.from.clone(),
                            name: edge.name,
                        });
                    }
                }
            }

            // A verdict edge is the board's verdict: its condition reads a
            // named output, and the source must produce a verdict. The kind is
            // the card; only an action yields one.
            let source = self.nodes.get(&edge.from);
            let expected = match edge.name {
                EdgeName::VerdictPass => Some(EdgeVerdict::Pass),
                EdgeName::VerdictFail => Some(EdgeVerdict::Fail),
                _ => None,
            };
            if let Some(expected) = expected {
                match &edge.when {
                    Some(Condition::OutputEquals { value, .. }) if value == expected.as_str() => {}
                    Some(other) => problems.push(WorkflowError::WrongCondition {
                        from: edge.from.clone(),
                        name: edge.name,
                        condition: other.to_string(),
                        expected: expected.to_string(),
                    }),
                    None => problems.push(WorkflowError::MissingWhen {
                        from: edge.from.clone(),
                        name: edge.name,
                    }),
                }
                if !source.is_some_and(can_yield_verdict) {
                    problems.push(WorkflowError::VerdictEdgeWithoutSource {
                        from: edge.from.clone(),
                        name: edge.name,
                    });
                }
            }
            if let Some(condition) = &edge.when {
                Self::check_condition(&edge.from, source, condition, "when", problems);
            }
            Self::validate_actions(&edge.from, &edge.actions, vocabulary, problems);
        }
    }

    /// The unconditional-forward cycle, then reachability from the entry.
    fn validate_graph(&self, problems: &mut Vec<WorkflowError>) {
        // The unconditional-forward graph is what a graph nobody described
        // would loop on. A transition through a verdict, a refusal, a condition
        // or a declared loop is a return somebody wrote down.
        let forward = self.forward_edges();
        if let Some(path) = first_cycle(&self.nodes, &forward) {
            problems.push(WorkflowError::Cycle { path });
        }

        let reachable_graph = self.reachability_edges();
        let reachable = self.reachable(&reachable_graph);
        for id in self.nodes.keys() {
            if !reachable.contains(id) {
                problems.push(WorkflowError::Unreachable { node: id.clone() });
            }
        }
    }

    /// Check every node's exit, its actions and the catalog names its kind uses.
    fn validate_nodes(&self, vocabulary: &WorkflowVocabulary, problems: &mut Vec<WorkflowError>) {
        for node in self.nodes.values() {
            Self::check_condition_set(&node.id, node, problems);
            Self::validate_actions(&node.id, &node.actions, vocabulary, problems);
            match node.kind.as_ref() {
                Some(NodeKind::Script(script)) => {
                    Self::check_command(&node.id, &script.command, vocabulary, problems);
                }
                Some(NodeKind::Gate(gate)) => {
                    Self::check_gate(&node.id, &gate.gate, vocabulary, problems);
                }
                Some(NodeKind::Agent(agent)) => {
                    Self::check_agent(&node.id, agent, vocabulary, problems);
                }
                Some(NodeKind::Human(_)) => {}
                None => {
                    // A record: no kind, no work, and a label that says what it
                    // records. It is not a human gate, and it is not a fifth
                    // kind with an empty payload.
                    if !node.actions.is_empty() {
                        problems.push(WorkflowError::RecordWithActions {
                            node: node.id.clone(),
                        });
                    }
                    match &node.label {
                        Some(label) if !label.is_empty() => {}
                        _ => problems.push(WorkflowError::RecordWithoutLabel {
                            node: node.id.clone(),
                        }),
                    }
                }
            }
        }
    }

    /// Check one node's action list against the catalog.
    fn validate_actions(
        node: &NodeId,
        actions: &[Action],
        vocabulary: &WorkflowVocabulary,
        problems: &mut Vec<WorkflowError>,
    ) {
        for action in actions {
            match &action.kind {
                ActionKind::Command { command } => {
                    Self::check_command(node, command, vocabulary, problems);
                }
                ActionKind::Agent {
                    role,
                    evidence: _,
                    skills,
                    ..
                } => {
                    if !vocabulary.roles.contains(role) {
                        problems.push(WorkflowError::UnknownRole {
                            node: node.clone(),
                            role: role.clone(),
                        });
                    }
                    for skill in skills {
                        if !vocabulary.skills.contains(skill) {
                            problems.push(WorkflowError::UnknownSkill {
                                node: node.clone(),
                                skill: skill.clone(),
                            });
                        }
                    }
                }
                ActionKind::Gate { gate } => {
                    Self::check_gate(node, gate, vocabulary, problems);
                }
                ActionKind::Human { prompt, answers } => {
                    if prompt.is_empty() {
                        problems.push(WorkflowError::EmptyField {
                            node: node.clone(),
                            field: "prompt",
                        });
                    }
                    if answers.is_empty() {
                        problems.push(WorkflowError::BadCondition {
                            message: format!(
                                "node `{node}` has a human action with no answers; the answer is the artifact"
                            ),
                        });
                    }
                    let mut seen = BTreeSet::new();
                    for answer in answers {
                        if !seen.insert(answer) {
                            problems.push(WorkflowError::BadCondition {
                                message: format!(
                                    "node `{node}` lists the answer `{answer}` twice; the set is closed and has no duplicates"
                                ),
                            });
                        }
                    }
                }
            }
        }
    }

    /// Check a command program against the catalog.
    fn check_command(
        node: &NodeId,
        command: &str,
        vocabulary: &WorkflowVocabulary,
        problems: &mut Vec<WorkflowError>,
    ) {
        match command.split_whitespace().next() {
            Some(program) => {
                if !vocabulary.commands.contains(program) {
                    problems.push(WorkflowError::UnknownCommand {
                        node: node.clone(),
                        command: program.to_owned(),
                    });
                }
            }
            None => problems.push(WorkflowError::EmptyField {
                node: node.clone(),
                field: "command",
            }),
        }
    }

    /// Check a gate path against the catalog.
    fn check_gate(
        node: &NodeId,
        gate: &str,
        vocabulary: &WorkflowVocabulary,
        problems: &mut Vec<WorkflowError>,
    ) {
        if !vocabulary.gates.contains(gate) {
            problems.push(WorkflowError::UnknownGate {
                node: node.clone(),
                gate: gate.to_owned(),
            });
        }
    }

    /// Check an agent on a node kind against the catalog.
    fn check_agent(
        node: &NodeId,
        agent: &AgentAction,
        vocabulary: &WorkflowVocabulary,
        problems: &mut Vec<WorkflowError>,
    ) {
        if !vocabulary.roles.contains(&agent.role) {
            problems.push(WorkflowError::UnknownRole {
                node: node.clone(),
                role: agent.role.clone(),
            });
        }
        for skill in &agent.skills {
            if !vocabulary.skills.contains(skill) {
                problems.push(WorkflowError::UnknownSkill {
                    node: node.clone(),
                    skill: skill.clone(),
                });
            }
        }
    }

    /// Every condition in a node's exit must be produced by one of its actions.
    fn check_condition_set(node: &NodeId, node_value: &Node, problems: &mut Vec<WorkflowError>) {
        let Some(exit) = &node_value.exit else {
            return;
        };
        for condition in exit.conditions() {
            Self::check_condition(node, Some(node_value), condition, "exit", problems);
        }
    }

    /// Check one condition against the node whose actions must produce it.
    ///
    /// A condition that reads a named output is grounded in an action, never in
    /// the node's kind: the kind is the card, and a gate card with no gate
    /// action produces no result.
    fn check_condition(
        node: &NodeId,
        source: Option<&Node>,
        condition: &Condition,
        where_: &'static str,
        problems: &mut Vec<WorkflowError>,
    ) {
        match condition {
            Condition::OutputEquals { output, value } => {
                if matches!(output.as_str(), "field" | "all" | "any") {
                    problems.push(WorkflowError::BadCondition {
                        message: format!(
                            "node `{node}` names the reserved output `{output}` in its `{where_}`"
                        ),
                    });
                    return;
                }
                let Some(source) = source else {
                    return;
                };
                let Some(action) = source
                    .actions
                    .iter()
                    .find(|action| &action.output == output)
                else {
                    problems.push(WorkflowError::OutputNotProduced {
                        node: node.clone(),
                        output: output.clone(),
                        where_,
                    });
                    return;
                };
                match &action.kind {
                    ActionKind::Gate { .. } => {
                        if GateResult::parse(value).is_err() && EdgeVerdict::parse(value).is_err() {
                            problems.push(WorkflowError::WrongOutputValue {
                                node: node.clone(),
                                output: output.clone(),
                                value: value.clone(),
                                expected: "green, red, pass or fail".to_owned(),
                                where_,
                            });
                        }
                    }
                    ActionKind::Human { answers, .. } => {
                        if !answers.iter().any(|answer| answer.as_str() == value) {
                            let expected = answers
                                .iter()
                                .map(ToString::to_string)
                                .collect::<Vec<_>>()
                                .join(", ");
                            problems.push(WorkflowError::WrongOutputValue {
                                node: node.clone(),
                                output: output.clone(),
                                value: value.clone(),
                                expected,
                                where_,
                            });
                        }
                    }
                    ActionKind::Agent { .. } | ActionKind::Command { .. } => {
                        if value.is_empty() {
                            problems.push(WorkflowError::WrongOutputValue {
                                node: node.clone(),
                                output: output.clone(),
                                value: value.clone(),
                                expected: "a non-empty value".to_owned(),
                                where_,
                            });
                        }
                    }
                }
            }
            Condition::FieldEquals { value, .. } => {
                if value.is_empty() {
                    problems.push(WorkflowError::BadCondition {
                        message: format!(
                            "node `{node}`'s `{where_}` compares a field to an empty value"
                        ),
                    });
                }
            }
            Condition::FieldPresent { .. } => {}
        }
    }

    /// The edges that form the unconditional-forward graph.
    ///
    /// A bare `on_success`, `on_error`, `on_timeout` or `always` is a transition
    /// the node's outcome takes without a condition. A verdict, a refusal, a
    /// condition or a declared loop is a return somebody described; it is not a
    /// hidden loop.
    fn forward_edges(&self) -> BTreeMap<&NodeId, Vec<&NodeId>> {
        let mut graph: BTreeMap<&NodeId, Vec<&NodeId>> =
            self.nodes.keys().map(|id| (id, Vec::new())).collect();
        for edge in &self.edges {
            let is_return = edge.name.is_loop()
                || matches!(
                    edge.name,
                    EdgeName::VerdictPass | EdgeName::VerdictFail | EdgeName::OnRefusal
                )
                || edge.when.is_some();
            if !is_return && let Some(targets) = graph.get_mut(&edge.from) {
                targets.push(&edge.to);
            }
        }
        for targets in graph.values_mut() {
            targets.sort_by(|left, right| left.as_str().cmp(right.as_str()));
            targets.dedup();
        }
        graph
    }

    /// The edges reachability follows: every transition but a declared loop.
    ///
    /// A retry repeats work already reached; it cannot be the only way to a
    /// node, or the node would be reachable only by retrying something.
    fn reachability_edges(&self) -> BTreeMap<&NodeId, Vec<&NodeId>> {
        let mut graph: BTreeMap<&NodeId, Vec<&NodeId>> =
            self.nodes.keys().map(|id| (id, Vec::new())).collect();
        for edge in &self.edges {
            if !edge.name.is_loop()
                && let Some(targets) = graph.get_mut(&edge.from)
            {
                targets.push(&edge.to);
            }
        }
        for targets in graph.values_mut() {
            targets.sort_by(|left, right| left.as_str().cmp(right.as_str()));
            targets.dedup();
        }
        graph
    }

    /// Parse, validate and seal a graph against the shipped procedure.
    ///
    /// A document that declares `sealed = true` but drops a landing transition
    /// or weakens an exit loads as `sealed = false`: the flag is a property of
    /// the loaded graph, not a claim the document makes about itself.
    ///
    /// # Errors
    ///
    /// Returns any refusal [`Workflow::from_toml_str`] can return for `shipped`,
    /// or any refusal [`Workflow::load`] can return for `text`.
    pub fn load_sealed(
        text: &str,
        shipped: &str,
        vocabulary: &WorkflowVocabulary,
    ) -> Result<Self, WorkflowError> {
        let shipped = Self::from_toml_str(shipped)?;
        let mut workflow = Self::load(text, vocabulary)?;
        if !workflow.seal_against(&shipped).is_sealed() {
            workflow.sealed = false;
        }
        Ok(workflow)
    }

    /// Whether this graph keeps the shipped procedure, and what it dropped.
    ///
    /// Sealing is a property of the loaded graph, not of a log line. The sealed
    /// set is the shipped graph's work-carrying transitions and its exit
    /// predicates: a layer may add nodes, edges and actions, but a graph that
    /// removes a landing transition (the gate edge) or weakens an exit loads
    /// unsealed. A landing transition is recognised structurally - an edge that
    /// carries actions - because the board's merged-tree gate is the action the
    /// pass edge runs, not a node beside it.
    #[must_use]
    pub fn seal_against(&self, shipped: &Workflow) -> SealReport {
        let mut missing = Vec::new();
        let mut weakened = Vec::new();
        for edge in &shipped.edges {
            if edge.actions.is_empty() {
                continue;
            }
            let found = self.edge(&edge.from, edge.name);
            match found {
                Some(found) if found.to == edge.to && !found.actions.is_empty() => {}
                _ => missing.push(format!(
                    "{} --{}--> {}",
                    edge.from,
                    edge.name.as_str(),
                    edge.to
                )),
            }
        }
        for (id, node) in &shipped.nodes {
            let Some(exit) = &node.exit else {
                continue;
            };
            let Some(loaded) = self.node(id) else {
                weakened.push(format!("node `{id}` is absent"));
                continue;
            };
            let loaded_conditions: BTreeSet<String> =
                loaded.exit.as_ref().map_or_else(BTreeSet::new, |exit| {
                    exit.conditions()
                        .into_iter()
                        .map(ToString::to_string)
                        .collect()
                });
            let missing_conditions: Vec<String> = exit
                .conditions()
                .into_iter()
                .map(ToString::to_string)
                .filter(|condition| !loaded_conditions.contains(condition))
                .collect();
            if !missing_conditions.is_empty() {
                weakened.push(format!(
                    "node `{id}` no longer tests {}",
                    missing_conditions.join(", ")
                ));
            }
        }
        SealReport { missing, weakened }
    }

    /// The nodes reachable from the entry.
    fn reachable(&self, graph: &BTreeMap<&NodeId, Vec<&NodeId>>) -> BTreeSet<NodeId> {
        let mut seen = BTreeSet::new();
        let mut stack = vec![&self.entry];
        while let Some(node) = stack.pop() {
            if !seen.insert(node.clone()) {
                continue;
            }
            if let Some(targets) = graph.get(node) {
                stack.extend(targets.iter().copied());
            }
        }
        seen
    }
}

/// A patch document: one graph that names the document it extends.
///
/// The base is named by `include`. A patched node replaces the base's node
/// whole; an edge list given by the patch replaces the base's list; every other
/// node and edge is inherited. Applying a patch is one document with one hash,
/// not an accretion of fragments.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct WorkflowPatch {
    /// The base document's name.
    pub include: WorkflowName,
    /// The effective document version.
    pub version: u32,
    /// The effective workflow's name.
    pub name: WorkflowName,
    /// The effective seal.
    pub sealed: bool,
    /// The effective entry node.
    pub entry: NodeId,
    /// The nodes the patch replaces.
    pub nodes: BTreeMap<NodeId, Node>,
    /// The edge list the patch replaces the base's with, when it has one.
    pub edges: Option<Vec<Edge>>,
}

impl WorkflowPatch {
    /// Apply the patch to its base.
    ///
    /// The patch must name the base it was parsed against: a patch applied to
    /// the wrong document is a layer answer that names the wrong file, which is
    /// worse than a refusal.
    ///
    /// # Errors
    ///
    /// Returns [`WorkflowError::PatchBase`] when `include` names a document
    /// other than `base`; applying a correctly named patch cannot fail.
    pub fn apply(self, base: &Workflow) -> Result<Workflow, WorkflowError> {
        if self.include != base.name {
            return Err(WorkflowError::PatchBase {
                include: self.include.to_string(),
                base: base.name.to_string(),
            });
        }
        let mut nodes = base.nodes.clone();
        for (id, node) in self.nodes {
            nodes.insert(id, node);
        }
        let mut edges = self.edges.unwrap_or_else(|| base.edges.clone());
        edges.sort_by(|left, right| {
            (left.from.as_str(), left.name.as_str(), left.to.as_str()).cmp(&(
                right.from.as_str(),
                right.name.as_str(),
                right.to.as_str(),
            ))
        });
        Ok(Workflow {
            version: self.version,
            name: self.name,
            sealed: self.sealed && base.sealed,
            entry: self.entry,
            nodes,
            edges,
        })
    }
}

impl Predicate {
    /// Every condition in the tree, in write order.
    #[must_use]
    pub fn conditions(&self) -> Vec<&Condition> {
        let mut conditions = Vec::new();
        self.walk(&mut conditions);
        conditions
    }

    fn walk<'a>(&'a self, conditions: &mut Vec<&'a Condition>) {
        match self {
            Predicate::Condition(condition) => conditions.push(condition),
            Predicate::All(children) | Predicate::Any(children) => {
                for child in children {
                    child.walk(conditions);
                }
            }
        }
    }
}

/// Whether a node can produce a verdict.
///
/// The kind is the card and does not count: an agent action whose output schema
/// yields a verdict, or a gate action (a gate yields pass/fail), does. A node
/// whose kind says agent but whose actions produce no verdict is not a verdict
/// source.
#[must_use]
pub fn can_yield_verdict(node: &Node) -> bool {
    node.actions.iter().any(|action| {
        matches!(
            &action.kind,
            ActionKind::Agent {
                yields_verdict: true,
                ..
            } | ActionKind::Gate { .. }
        )
    })
}

/// Whether a node can produce a gate result.
///
/// The kind does not count; a gate action does.
#[must_use]
pub fn can_run_gate(node: &Node) -> bool {
    node.actions
        .iter()
        .any(|action| matches!(&action.kind, ActionKind::Gate { .. }))
}

/// The names a workflow may use, supplied by the layers that own them.
///
/// This crate does not read the filesystem, so it cannot know which commands,
/// gates, skills or roles exist. The caller that has the catalogs builds this
/// value and hands it in; a name that is absent is a refusal that names it.
#[derive(Clone, Default, PartialEq, Eq, Debug)]
pub struct WorkflowVocabulary {
    commands: BTreeSet<String>,
    gates: BTreeSet<String>,
    skills: BTreeSet<SkillRef>,
    roles: BTreeSet<String>,
}

impl WorkflowVocabulary {
    /// A vocabulary that resolves nothing.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Build the production vocabulary from the repository's real sources.
    ///
    /// Commands are the `*.py` programs under `scripts/coord` (both the bare
    /// name and the `scripts/coord/...` path); gates are every file under
    /// `scripts/gates`, spelled as the full repository-relative path. Skills and
    /// roles come from their catalogs: `automata_skills::Catalog` and `automata-roles`
    /// own them, and this crate cannot depend on either, so the caller passes
    /// the names. A workflow naming a command, gate, skill or role that the
    /// real tree does not have is refused by name before it runs.
    ///
    /// # Errors
    ///
    /// Returns [`VocabularyError::Missing`] when a directory the vocabulary is
    /// built from does not exist, and [`VocabularyError::Read`] when a
    /// directory or a file cannot be read or a file name is not UTF-8.
    pub fn from_repository(
        root: &Path,
        skills: impl IntoIterator<Item = SkillRef>,
        roles: impl IntoIterator<Item = String>,
    ) -> Result<Self, VocabularyError> {
        let mut vocabulary = Self::new();
        for (directory, gate) in [("scripts/coord", false), ("scripts/gates", true)] {
            let path = root.join(directory);
            let entries = std::fs::read_dir(&path).map_err(|error| {
                if error.kind() == std::io::ErrorKind::NotFound {
                    VocabularyError::Missing { path: path.clone() }
                } else {
                    VocabularyError::Read {
                        path: path.clone(),
                        message: error.to_string(),
                    }
                }
            })?;
            let mut names = Vec::new();
            for entry in entries {
                let entry = entry.map_err(|error| VocabularyError::Read {
                    path: path.clone(),
                    message: error.to_string(),
                })?;
                let file = entry.path();
                if !file.is_file() {
                    continue;
                }
                let Some(name) = file.file_name().and_then(|name| name.to_str()) else {
                    return Err(VocabularyError::Read {
                        path: file,
                        message: "the file name is not UTF-8".to_owned(),
                    });
                };
                if gate {
                    names.push(format!("{directory}/{name}"));
                } else if file.extension().is_some_and(|extension| extension == "py") {
                    names.push(name.to_owned());
                    names.push(format!("{directory}/{name}"));
                }
            }
            names.sort();
            for name in names {
                if gate {
                    vocabulary.insert_gate(name);
                } else {
                    vocabulary.insert_command(name);
                }
            }
        }
        for skill in skills {
            vocabulary.insert_skill(skill);
        }
        for role in roles {
            vocabulary.insert_role(role);
        }
        Ok(vocabulary)
    }

    /// Add a command program, such as `brief.py`.
    pub fn insert_command(&mut self, command: impl Into<String>) {
        self.commands.insert(command.into());
    }

    /// Add a gate path, such as `scripts/gates/offline.sh`.
    pub fn insert_gate(&mut self, gate: impl Into<String>) {
        self.gates.insert(gate.into());
    }

    /// Add an installed skill name.
    pub fn insert_skill(&mut self, skill: SkillRef) {
        self.skills.insert(skill);
    }

    /// Add an `automata-roles` role name, such as `reviewer`.
    pub fn insert_role(&mut self, role: impl Into<String>) {
        self.roles.insert(role.into());
    }

    /// Whether the vocabulary knows this command.
    #[must_use]
    pub fn knows_command(&self, command: &str) -> bool {
        self.commands.contains(command)
    }

    /// Whether the vocabulary knows this gate.
    #[must_use]
    pub fn knows_gate(&self, gate: &str) -> bool {
        self.gates.contains(gate)
    }

    /// Whether the vocabulary knows this skill.
    #[must_use]
    pub fn knows_skill(&self, skill: &SkillRef) -> bool {
        self.skills.contains(skill)
    }

    /// Whether the vocabulary knows this role.
    #[must_use]
    pub fn knows_role(&self, role: &str) -> bool {
        self.roles.contains(role)
    }
}

/// Why the production vocabulary could not be read.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum VocabularyError {
    /// A directory the vocabulary is built from is absent.
    Missing {
        /// The directory that is missing.
        path: PathBuf,
    },
    /// A directory or a file could not be read.
    Read {
        /// The path that could not be read.
        path: PathBuf,
        /// The operating system's reason.
        message: String,
    },
}

impl VocabularyError {
    /// The stable code a report and a test agree on.
    #[must_use]
    pub const fn code(&self) -> &'static str {
        match self {
            VocabularyError::Missing { .. } => "workflow-vocabulary-missing",
            VocabularyError::Read { .. } => "workflow-vocabulary-read",
        }
    }
}

impl fmt::Display for VocabularyError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            VocabularyError::Missing { path } => {
                write!(
                    f,
                    "the vocabulary directory {} does not exist",
                    path.display()
                )
            }
            VocabularyError::Read { path, message } => {
                write!(
                    f,
                    "the vocabulary cannot read {}: {message}",
                    path.display()
                )
            }
        }
    }
}

impl std::error::Error for VocabularyError {}

/// Every violation one validation found, in a deterministic order.
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct Report {
    problems: Vec<WorkflowError>,
}

impl Report {
    /// Whether the graph is valid.
    #[must_use]
    pub fn is_clean(&self) -> bool {
        self.problems.is_empty()
    }

    /// Every violation.
    #[must_use]
    pub fn problems(&self) -> &[WorkflowError] {
        &self.problems
    }

    /// The stable codes, for a report that does not print prose.
    #[must_use]
    pub fn codes(&self) -> Vec<&'static str> {
        self.problems.iter().map(WorkflowError::code).collect()
    }

    /// Take the first violation, if any.
    #[must_use]
    pub fn into_first(self) -> Option<WorkflowError> {
        self.problems.into_iter().next()
    }
}

/// What a graph dropped from the shipped procedure.
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct SealReport {
    /// Landing transitions the graph no longer carries, in shipped order.
    pub missing: Vec<String>,
    /// Exit conditions the graph no longer tests, in node order.
    pub weakened: Vec<String>,
}

impl SealReport {
    /// Whether the shipped procedure is intact.
    #[must_use]
    pub fn is_sealed(&self) -> bool {
        self.missing.is_empty() && self.weakened.is_empty()
    }
}

impl fmt::Display for SealReport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.is_sealed() {
            return f.write_str("sealed");
        }
        f.write_str("unsealed")?;
        for problem in self.missing.iter().chain(self.weakened.iter()) {
            write!(f, "\n  {problem}")?;
        }
        Ok(())
    }
}

/// Why a workflow document or graph was refused.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum WorkflowError {
    /// The document is not TOML for this schema, and the parser's message says
    /// which line.
    Malformed {
        /// The parser's message.
        message: String,
    },
    /// The document holds a key the schema does not know.
    UnknownKey {
        /// The parser's message, which names the key.
        message: String,
    },
    /// The document was written against a version this build cannot read.
    UnsupportedVersion {
        /// The version it declared.
        found: u32,
    },
    /// The name is not a slug.
    BadName {
        /// The text that was offered.
        text: String,
        /// Why it was refused.
        reason: &'static str,
    },
    /// A regular document named a base; only a patch may.
    IncludeNotRead {
        /// The base it named.
        name: String,
    },
    /// A patch names a different base than the one it was applied to.
    PatchBase {
        /// The base the patch names.
        include: String,
        /// The base it was applied to.
        base: String,
    },
    /// The document has no nodes.
    EmptyNodes,
    /// A node identifier is not the shape this type accepts.
    BadNodeId {
        /// The text that was offered.
        text: String,
        /// Why it was refused.
        reason: &'static str,
    },
    /// An artifact name is not the shape this type accepts.
    BadArtifact {
        /// The text that was offered.
        text: String,
        /// Why it was refused.
        reason: &'static str,
    },
    /// A condition is not the closed shape this type accepts.
    BadCondition {
        /// What was wrong.
        message: String,
    },
    /// A node's `kind` is outside the closed set.
    UnknownNodeKind {
        /// The text that was offered.
        text: String,
    },
    /// A node's `state` is outside the four item states.
    UnknownState {
        /// The text that was offered.
        text: String,
    },
    /// A node of this kind is missing a field its kind requires.
    MissingField {
        /// The node.
        node: NodeId,
        /// The kind, so the sentence says what shape was expected.
        kind: &'static str,
        /// The field.
        field: &'static str,
    },
    /// A node or action carries a field its kind does not define.
    FieldNotAllowed {
        /// The node.
        node: NodeId,
        /// The kind that does not define the field.
        kind: &'static str,
        /// The field.
        field: &'static str,
    },
    /// A required field is present but empty.
    EmptyField {
        /// The node.
        node: NodeId,
        /// The field.
        field: &'static str,
    },
    /// An action's `from` index is not an earlier action in its list.
    BadActionIndex {
        /// The node whose list it is.
        node: NodeId,
        /// The 1-based position of the action.
        index: u32,
        /// The index it named.
        from: u32,
    },
    /// An action has no output artifact.
    MissingActionOutput {
        /// The node whose list it is.
        node: NodeId,
        /// The 1-based position of the action.
        index: u32,
    },
    /// An edge's `name` is outside the closed set.
    UnknownEdgeName {
        /// The text that was offered.
        text: String,
    },
    /// An edge names a node the workflow does not define.
    UnknownNode {
        /// Which endpoint of the edge: `from` or `to`.
        side: &'static str,
        /// The identifier.
        node: NodeId,
    },
    /// The entry node is not in the graph.
    UnknownEntry {
        /// The identifier.
        node: NodeId,
    },
    /// One source node has two edges with the same name.
    DuplicateEdge {
        /// The source node.
        from: NodeId,
        /// The name written twice.
        name: EdgeName,
    },
    /// A `retry` or `loop` edge has no bound.
    UnboundedLoop {
        /// The source node.
        from: NodeId,
        /// The loop name.
        name: EdgeName,
    },
    /// A loop is bounded at zero, so it can never be taken.
    ZeroBound {
        /// The source node.
        from: NodeId,
        /// The loop name.
        name: EdgeName,
    },
    /// A bound sits on an edge that is not a loop.
    BoundOnNonLoop {
        /// The source node.
        from: NodeId,
        /// The edge name.
        name: EdgeName,
    },
    /// A verdict edge carries no `when`, so nobody said which verdict takes it.
    MissingWhen {
        /// The source node.
        from: NodeId,
        /// The verdict name.
        name: EdgeName,
    },
    /// A verdict edge's `when` names a different verdict.
    WrongCondition {
        /// The source node.
        from: NodeId,
        /// The verdict name.
        name: EdgeName,
        /// The condition that was written.
        condition: String,
        /// The condition the edge name requires.
        expected: String,
    },
    /// A condition names an output no action of the node produces.
    OutputNotProduced {
        /// The node the condition is attached to.
        node: NodeId,
        /// The output it names.
        output: ArtifactName,
        /// `exit` or `when`.
        where_: &'static str,
    },
    /// A condition names an output whose value is outside its closed set.
    WrongOutputValue {
        /// The node the condition is attached to.
        node: NodeId,
        /// The output it names.
        output: ArtifactName,
        /// The value that was written.
        value: String,
        /// The values the output can take.
        expected: String,
        /// `exit` or `when`.
        where_: &'static str,
    },
    /// A record node carries work; a record runs nothing.
    RecordWithActions {
        /// The node.
        node: NodeId,
    },
    /// A record node has no label, so nothing says what it records.
    RecordWithoutLabel {
        /// The node.
        node: NodeId,
    },
    /// A verdict edge leaves a node that cannot yield a verdict.
    VerdictEdgeWithoutSource {
        /// The source node.
        from: NodeId,
        /// The edge name.
        name: EdgeName,
    },
    /// The unconditional-forward graph has a cycle that no declared return
    /// explains.
    Cycle {
        /// The cycle, ending at the node it started from.
        path: Vec<NodeId>,
    },
    /// A node cannot be reached from the entry over transition edges.
    Unreachable {
        /// The node.
        node: NodeId,
    },
    /// A command names a program the vocabulary does not know.
    UnknownCommand {
        /// The node.
        node: NodeId,
        /// The command program.
        command: String,
    },
    /// A gate names a gate the vocabulary does not know.
    UnknownGate {
        /// The node.
        node: NodeId,
        /// The gate path.
        gate: String,
    },
    /// An agent names a skill the vocabulary does not know.
    UnknownSkill {
        /// The node.
        node: NodeId,
        /// The skill name.
        skill: SkillRef,
    },
    /// An agent names a role `automata-roles` does not define.
    UnknownRole {
        /// The node.
        node: NodeId,
        /// The role name.
        role: String,
    },
    /// The document could not be serialized.
    Write {
        /// The serializer's message.
        message: String,
    },
}

impl WorkflowError {
    /// The stable code a report, a log line and a test agree on.
    #[must_use]
    pub const fn code(&self) -> &'static str {
        match self {
            WorkflowError::Malformed { .. } => "workflow-malformed",
            WorkflowError::UnknownKey { .. } => "workflow-unknown-key",
            WorkflowError::UnsupportedVersion { .. } => "workflow-version",
            WorkflowError::BadName { .. } => "workflow-name",
            WorkflowError::IncludeNotRead { .. } => "workflow-include",
            WorkflowError::PatchBase { .. } => "workflow-patch-base",
            WorkflowError::EmptyNodes => "workflow-empty",
            WorkflowError::BadNodeId { .. } => "workflow-node-id",
            WorkflowError::BadArtifact { .. } => "workflow-artifact",
            WorkflowError::BadCondition { .. } => "workflow-condition",
            WorkflowError::UnknownNodeKind { .. } => "workflow-unknown-node-kind",
            WorkflowError::UnknownState { .. } => "workflow-unknown-state",
            WorkflowError::MissingField { .. } => "workflow-missing-field",
            WorkflowError::FieldNotAllowed { .. } => "workflow-field-not-allowed",
            WorkflowError::EmptyField { .. } => "workflow-empty-field",
            WorkflowError::BadActionIndex { .. } => "workflow-action-index",
            WorkflowError::MissingActionOutput { .. } => "workflow-action-output",
            WorkflowError::UnknownEdgeName { .. } => "workflow-unknown-edge-name",
            WorkflowError::UnknownNode { .. } => "workflow-unknown-node",
            WorkflowError::UnknownEntry { .. } => "workflow-unknown-entry",
            WorkflowError::DuplicateEdge { .. } => "workflow-duplicate-edge",
            WorkflowError::UnboundedLoop { .. } => "workflow-unbounded-loop",
            WorkflowError::ZeroBound { .. } => "workflow-zero-bound",
            WorkflowError::BoundOnNonLoop { .. } => "workflow-bound-on-non-loop",
            WorkflowError::MissingWhen { .. } => "workflow-missing-when",
            WorkflowError::WrongCondition { .. } => "workflow-wrong-condition",
            WorkflowError::OutputNotProduced { .. } => "workflow-output-source",
            WorkflowError::WrongOutputValue { .. } => "workflow-output-value",
            WorkflowError::RecordWithActions { .. } => "workflow-record-actions",
            WorkflowError::RecordWithoutLabel { .. } => "workflow-record-label",
            WorkflowError::VerdictEdgeWithoutSource { .. } => "workflow-verdict-source",
            WorkflowError::Cycle { .. } => "workflow-cycle",
            WorkflowError::Unreachable { .. } => "workflow-unreachable",
            WorkflowError::UnknownCommand { .. } => "workflow-unknown-command",
            WorkflowError::UnknownGate { .. } => "workflow-unknown-gate",
            WorkflowError::UnknownSkill { .. } => "workflow-unknown-skill",
            WorkflowError::UnknownRole { .. } => "workflow-unknown-role",
            WorkflowError::Write { .. } => "workflow-write",
        }
    }
}

impl fmt::Display for WorkflowError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            WorkflowError::Malformed { .. }
            | WorkflowError::UnknownKey { .. }
            | WorkflowError::UnsupportedVersion { .. }
            | WorkflowError::BadName { .. }
            | WorkflowError::IncludeNotRead { .. }
            | WorkflowError::PatchBase { .. }
            | WorkflowError::EmptyNodes
            | WorkflowError::BadNodeId { .. }
            | WorkflowError::BadArtifact { .. }
            | WorkflowError::BadCondition { .. }
            | WorkflowError::UnknownNodeKind { .. }
            | WorkflowError::UnknownState { .. }
            | WorkflowError::MissingField { .. }
            | WorkflowError::FieldNotAllowed { .. }
            | WorkflowError::EmptyField { .. }
            | WorkflowError::BadActionIndex { .. }
            | WorkflowError::MissingActionOutput { .. }
            | WorkflowError::UnknownEdgeName { .. }
            | WorkflowError::Write { .. } => self.fmt_parse(f),
            WorkflowError::UnknownNode { .. }
            | WorkflowError::UnknownEntry { .. }
            | WorkflowError::DuplicateEdge { .. }
            | WorkflowError::UnboundedLoop { .. }
            | WorkflowError::ZeroBound { .. }
            | WorkflowError::BoundOnNonLoop { .. }
            | WorkflowError::MissingWhen { .. }
            | WorkflowError::WrongCondition { .. }
            | WorkflowError::OutputNotProduced { .. }
            | WorkflowError::WrongOutputValue { .. }
            | WorkflowError::RecordWithActions { .. }
            | WorkflowError::RecordWithoutLabel { .. }
            | WorkflowError::VerdictEdgeWithoutSource { .. }
            | WorkflowError::Cycle { .. }
            | WorkflowError::Unreachable { .. } => self.fmt_graph(f),
            WorkflowError::UnknownCommand { .. }
            | WorkflowError::UnknownGate { .. }
            | WorkflowError::UnknownSkill { .. }
            | WorkflowError::UnknownRole { .. } => self.fmt_catalog(f),
        }
    }
}

impl WorkflowError {
    /// The document, name and action-shape refusals.
    fn fmt_parse(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            WorkflowError::Malformed { message } => {
                write!(f, "the workflow document is not valid: {message}")
            }
            WorkflowError::UnknownKey { message } => {
                write!(f, "the workflow document has an unknown key: {message}")
            }
            WorkflowError::UnsupportedVersion { found } => write!(
                f,
                "workflow version {found} is not supported; this build reads version {WORKFLOW_SCHEMA}"
            ),
            WorkflowError::BadName { text, reason } => {
                write!(f, "`{text}` is not a workflow name: {reason}")
            }
            WorkflowError::IncludeNotRead { name } => write!(
                f,
                "this document names `include = \"{name}\"`, which only a patch may; read it with `load_patch`"
            ),
            WorkflowError::PatchBase { include, base } => write!(
                f,
                "the patch includes `{include}` and was applied to `{base}`"
            ),
            WorkflowError::EmptyNodes => f.write_str("a workflow needs at least one node"),
            WorkflowError::BadNodeId { text, reason } => {
                write!(f, "`{text}` is not a node id: {reason}")
            }
            WorkflowError::BadArtifact { text, reason } => {
                write!(f, "`{text}` is not an artifact name: {reason}")
            }
            WorkflowError::BadCondition { message } => {
                write!(f, "the condition is not valid: {message}")
            }
            WorkflowError::UnknownNodeKind { text } => write!(
                f,
                "`{text}` is not a node kind; expected {}",
                NODE_KINDS.join(", ")
            ),
            WorkflowError::UnknownState { text } => write!(
                f,
                "`{text}` is not one of the four item states; expected {}",
                expected_states()
            ),
            WorkflowError::MissingField { node, kind, field } => {
                write!(f, "node `{node}` ({kind}) is missing `{field}`")
            }
            WorkflowError::FieldNotAllowed { node, kind, field } => {
                write!(f, "node `{node}` is a {kind}, so it cannot carry `{field}`")
            }
            WorkflowError::EmptyField { node, field } => {
                write!(f, "node `{node}` has an empty `{field}`")
            }
            WorkflowError::BadActionIndex { node, index, from } => write!(
                f,
                "node `{node}`'s action {index} names `from = {from}`, which is not an earlier action"
            ),
            WorkflowError::MissingActionOutput { node, index } => write!(
                f,
                "node `{node}`'s action {index} has no `output`; an action names the artifact it produces"
            ),
            WorkflowError::UnknownEdgeName { text } => write!(
                f,
                "`{text}` is not an edge name; expected {}",
                expected_edges()
            ),
            WorkflowError::Write { message } => {
                write!(f, "the workflow could not be written: {message}")
            }
            _ => unreachable!("the display dispatcher sends only parse refusals here"),
        }
    }

    /// The edge, condition, cycle and reachability refusals.
    fn fmt_graph(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            WorkflowError::UnknownNode { side, node } => {
                write!(f, "an edge's `{side}` names `{node}`, which is not a node")
            }
            WorkflowError::UnknownEntry { node } => {
                write!(f, "the entry node `{node}` is not a node")
            }
            WorkflowError::DuplicateEdge { from, name } => write!(
                f,
                "node `{from}` has two `{name}` edges; one name selects one edge"
            ),
            WorkflowError::UnboundedLoop { from, name } => write!(
                f,
                "node `{from}` has a `{name}` edge with no bound; every retry or loop sets max_retries"
            ),
            WorkflowError::ZeroBound { from, name } => write!(
                f,
                "node `{from}` has a `{name}` edge bounded at 0, so it can never be taken"
            ),
            WorkflowError::BoundOnNonLoop { from, name } => write!(
                f,
                "node `{from}` bounds `{name}`; max_retries belongs only on retry and loop"
            ),
            WorkflowError::MissingWhen { from, name } => write!(
                f,
                "`{name}` leaves `{from}` with no `when`; a verdict edge names its verdict"
            ),
            WorkflowError::WrongCondition {
                from,
                name,
                condition,
                expected,
            } => Self::fmt_wrong_condition(f, from, *name, condition, expected),
            WorkflowError::OutputNotProduced {
                node,
                output,
                where_,
            } => write!(
                f,
                "node `{node}` has `{output}` in its `{where_}`, and no action produces it"
            ),
            WorkflowError::WrongOutputValue {
                node,
                output,
                value,
                expected,
                where_,
            } => write!(
                f,
                "node `{node}` compares `{output}` to `{value}` in its `{where_}`; expected {expected}"
            ),
            WorkflowError::RecordWithActions { node } => {
                write!(f, "node `{node}` is a record and cannot carry actions")
            }
            WorkflowError::RecordWithoutLabel { node } => {
                write!(
                    f,
                    "node `{node}` is a record and needs a label saying what it records"
                )
            }
            WorkflowError::VerdictEdgeWithoutSource { from, name } => write!(
                f,
                "`{name}` leaves `{from}`, which cannot yield a verdict; a verdict edge leaves a gate or an agent"
            ),
            WorkflowError::Cycle { path } => {
                f.write_str("the workflow has an undeclared cycle: ")?;
                for (index, node) in path.iter().enumerate() {
                    if index > 0 {
                        f.write_str(" -> ")?;
                    }
                    write!(f, "{node}")?;
                }
                Ok(())
            }
            WorkflowError::Unreachable { node } => {
                write!(f, "node `{node}` is unreachable from the entry node")
            }
            _ => unreachable!("the display dispatcher sends only graph refusals here"),
        }
    }

    /// The catalog refusals.
    fn fmt_catalog(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            WorkflowError::UnknownCommand { node, command } => {
                write!(
                    f,
                    "node `{node}` runs `{command}`, which the catalog does not know"
                )
            }
            WorkflowError::UnknownGate { node, gate } => {
                write!(f, "node `{node}` names gate `{gate}`, which does not exist")
            }
            WorkflowError::UnknownSkill { node, skill } => {
                write!(
                    f,
                    "node `{node}` names skill `{skill}`, which is not installed"
                )
            }
            WorkflowError::UnknownRole { node, role } => {
                write!(
                    f,
                    "node `{node}` names role `{role}`, which automata-roles does not define"
                )
            }
            _ => unreachable!("the display dispatcher sends only catalog refusals here"),
        }
    }

    /// Format a verdict edge's wrong-condition refusal.
    fn fmt_wrong_condition(
        f: &mut fmt::Formatter<'_>,
        from: &NodeId,
        name: EdgeName,
        condition: &str,
        expected: &str,
    ) -> fmt::Result {
        write!(
            f,
            "`{name}` leaves `{from}` with `{condition}`; a `{name}` edge requires `{expected}`"
        )
    }
}

impl std::error::Error for WorkflowError {}

/// The four states, as a refusal sentence spells them.
fn expected_states() -> String {
    ItemState::ALL
        .iter()
        .map(|state| state.as_str())
        .collect::<Vec<_>>()
        .join(", ")
}

/// The nine edge names, as a refusal sentence spells them.
fn expected_edges() -> String {
    EdgeName::ALL
        .iter()
        .map(|name| name.as_str())
        .collect::<Vec<_>>()
        .join(", ")
}

/// Find the first cycle in a graph, deterministically.
///
/// A depth-first walk in node order, over neighbours in name order: the first
/// back edge found is the cycle, and the path is returned from the node the
/// edge returns to. The walk is iterative so a long chain cannot exhaust the
/// stack.
fn first_cycle(
    nodes: &BTreeMap<NodeId, Node>,
    graph: &BTreeMap<&NodeId, Vec<&NodeId>>,
) -> Option<Vec<NodeId>> {
    #[derive(Clone, Copy, PartialEq, Eq)]
    enum Colour {
        White,
        Grey,
        Black,
    }

    let mut colours: BTreeMap<&NodeId, Colour> =
        nodes.keys().map(|id| (id, Colour::White)).collect();
    let mut path: Vec<&NodeId> = Vec::new();

    for root in nodes.keys() {
        if colours.get(root).copied() != Some(Colour::White) {
            continue;
        }
        let mut stack: Vec<(&NodeId, usize)> = vec![(root, 0)];
        colours.insert(root, Colour::Grey);
        path.push(root);
        while let Some((node, index)) = stack.pop() {
            let neighbours = graph.get(node).map_or(&[][..], Vec::as_slice);
            if index < neighbours.len() {
                stack.push((node, index + 1));
                let next = neighbours[index];
                match colours.get(next).copied().unwrap_or(Colour::White) {
                    Colour::Grey => {
                        let start = path.iter().position(|id| *id == next).unwrap_or(0);
                        let mut cycle: Vec<NodeId> =
                            path[start..].iter().map(|id| (*id).clone()).collect();
                        cycle.push(next.clone());
                        return Some(cycle);
                    }
                    Colour::White => {
                        colours.insert(next, Colour::Grey);
                        path.push(next);
                        stack.push((next, 0));
                    }
                    Colour::Black => {}
                }
            } else {
                colours.insert(node, Colour::Black);
                path.pop();
            }
        }
    }
    None
}

// ------------------------------------------------------------------- the wire

/// The document as it is written.
///
/// A separate type from [`Workflow`]: the file's shape is a contract with a
/// human and with git, and the typed graph is a contract with the executor.
/// The wire type is also where `deny_unknown_fields` lives, so a mistyped key
/// is refused rather than dropped.
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct WorkflowWire {
    version: u32,
    name: String,
    sealed: bool,
    entry: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    include: Option<String>,
    #[serde(default)]
    nodes: BTreeMap<String, NodeWire>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    edges: Option<Vec<EdgeWire>>,
}

/// One node table on the wire.
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct NodeWire {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    kind: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    state: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    command: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    gate: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    role: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    brief: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    prompt: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    output: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    evidence: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    yields_verdict: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    skills: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    on_enter: Vec<ActionWire>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    exit: Option<toml::Value>,
}

/// One edge table on the wire.
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct EdgeWire {
    from: String,
    to: String,
    name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    max_retries: Option<u32>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    on_transition: Vec<ActionWire>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    when: Option<toml::Value>,
}

/// One action on the wire.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct ActionWire {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    command: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    agent: Option<AgentWire>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    gate: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    human: Option<HumanWire>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    output: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    from: Option<u32>,
}

/// The human table inside an action.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct HumanWire {
    prompt: String,
    answers: Vec<String>,
}

/// The agent table inside an action.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct AgentWire {
    role: String,
    brief: String,
    evidence: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    skills: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    yields_verdict: Option<bool>,
}

/// A required field, or a refusal that names the node and the kind.
fn required(
    node: &NodeId,
    kind: &'static str,
    field: &'static str,
    value: Option<String>,
) -> Result<String, WorkflowError> {
    match value {
        None => Err(WorkflowError::MissingField {
            node: node.clone(),
            kind,
            field,
        }),
        Some(text) if text.is_empty() => Err(WorkflowError::EmptyField {
            node: node.clone(),
            field,
        }),
        Some(text) => Ok(text),
    }
}

/// Refuse a field that this kind does not define.
fn forbid(
    node: &NodeId,
    kind: &'static str,
    field: &'static str,
    present: bool,
) -> Result<(), WorkflowError> {
    if present {
        Err(WorkflowError::FieldNotAllowed {
            node: node.clone(),
            kind,
            field,
        })
    } else {
        Ok(())
    }
}

/// Parse an evidence policy.
fn evidence(text: &str) -> Result<AgentEvidence, WorkflowError> {
    match text {
        "required" => Ok(AgentEvidence::Required),
        "optional" => Ok(AgentEvidence::Optional),
        other => Err(WorkflowError::BadCondition {
            message: format!("`{other}` is not an evidence policy; expected required or optional"),
        }),
    }
}

/// Parse the skill names on an action or a node.
fn parse_skills(node: &NodeId, names: &[String]) -> Result<Vec<SkillRef>, WorkflowError> {
    names
        .iter()
        .map(|name| {
            SkillRef::parse(name).map_err(|error| WorkflowError::Malformed {
                message: format!("nodes.{node}: {error}"),
            })
        })
        .collect()
}

/// Build one node from its wire form.
fn node_from_wire(id: NodeId, wire: NodeWire) -> Result<Node, WorkflowError> {
    let state = match &wire.state {
        Some(text) => Some(
            ItemState::parse(text)
                .map_err(|_| WorkflowError::UnknownState { text: text.clone() })?,
        ),
        None => None,
    };
    if let Some(label) = &wire.label
        && label.is_empty()
    {
        return Err(WorkflowError::EmptyField {
            node: id,
            field: "label",
        });
    }

    let skills = parse_skills(&id, wire.skills.as_deref().unwrap_or(&[]))?;
    let yields_verdict = wire.yields_verdict.unwrap_or(false);
    let (kind, actions) = kind_from_wire(&id, &wire, skills, yields_verdict)?;
    let exit = match wire.exit {
        Some(value) => Some(predicate_from_value(&value)?),
        None => None,
    };

    Ok(Node {
        id,
        label: wire.label,
        state,
        kind,
        actions,
        exit,
    })
}

/// Build a node's kind and action list from its wire form.
///
/// `skills` and `yields_verdict` are parsed before this call, for every kind,
/// so a malformed skill name is refused even on a kind that cannot carry one.
fn kind_from_wire(
    id: &NodeId,
    wire: &NodeWire,
    skills: Vec<SkillRef>,
    yields_verdict: bool,
) -> Result<(Option<NodeKind>, Vec<Action>), WorkflowError> {
    let pair = match wire.kind.as_deref() {
        Some("script") => {
            let actions = actions_from_wire(id, wire.on_enter.clone())?;
            forbid_fields(
                id,
                "script",
                &[
                    ("gate", wire.gate.is_some()),
                    ("role", wire.role.is_some()),
                    ("brief", wire.brief.is_some()),
                    ("prompt", wire.prompt.is_some()),
                    ("output", wire.output.is_some()),
                    ("evidence", wire.evidence.is_some()),
                    ("yields_verdict", wire.yields_verdict.is_some()),
                    ("skills", wire.skills.is_some()),
                ],
            )?;
            let kind = NodeKind::Script(ScriptAction {
                command: required(id, "script", "command", wire.command.clone())?,
            });
            Some((kind, actions))
        }
        Some("agent") => {
            let actions = actions_from_wire(id, wire.on_enter.clone())?;
            forbid_fields(
                id,
                "agent",
                &[
                    ("command", wire.command.is_some()),
                    ("gate", wire.gate.is_some()),
                    ("prompt", wire.prompt.is_some()),
                ],
            )?;
            let evidence = evidence(&required(id, "agent", "evidence", wire.evidence.clone())?)?;
            let kind = NodeKind::Agent(AgentAction {
                role: required(id, "agent", "role", wire.role.clone())?,
                brief: required(id, "agent", "brief", wire.brief.clone())?,
                output: required(id, "agent", "output", wire.output.clone())?,
                evidence,
                skills,
                yields_verdict,
            });
            Some((kind, actions))
        }
        Some("gate") => {
            let actions = actions_from_wire(id, wire.on_enter.clone())?;
            forbid_fields(
                id,
                "gate",
                &[
                    ("command", wire.command.is_some()),
                    ("role", wire.role.is_some()),
                    ("brief", wire.brief.is_some()),
                    ("prompt", wire.prompt.is_some()),
                    ("output", wire.output.is_some()),
                    ("evidence", wire.evidence.is_some()),
                    ("yields_verdict", wire.yields_verdict.is_some()),
                    ("skills", wire.skills.is_some()),
                ],
            )?;
            let kind = NodeKind::Gate(GateAction {
                gate: required(id, "gate", "gate", wire.gate.clone())?,
            });
            Some((kind, actions))
        }
        Some("human") => {
            let actions = actions_from_wire(id, wire.on_enter.clone())?;
            forbid_fields(
                id,
                "human",
                &[
                    ("command", wire.command.is_some()),
                    ("gate", wire.gate.is_some()),
                    ("role", wire.role.is_some()),
                    ("brief", wire.brief.is_some()),
                    ("output", wire.output.is_some()),
                    ("evidence", wire.evidence.is_some()),
                    ("yields_verdict", wire.yields_verdict.is_some()),
                    ("skills", wire.skills.is_some()),
                ],
            )?;
            let kind = NodeKind::Human(HumanAction {
                prompt: required(id, "human", "prompt", wire.prompt.clone())?,
            });
            Some((kind, actions))
        }
        Some(other) => {
            return Err(WorkflowError::UnknownNodeKind {
                text: other.to_owned(),
            });
        }
        None => record_from_wire(id, wire)?,
    };
    Ok(match pair {
        Some((kind, actions)) => (Some(kind), actions),
        None => (None, Vec::new()),
    })
}

/// Check a record: no kind, no work, and a label that says what it records.
fn record_from_wire(
    id: &NodeId,
    wire: &NodeWire,
) -> Result<Option<(NodeKind, Vec<Action>)>, WorkflowError> {
    // The kind fields are refused rather than ignored, so a record cannot
    // quietly become a gate.
    for (field, present) in [
        ("command", wire.command.is_some()),
        ("gate", wire.gate.is_some()),
        ("role", wire.role.is_some()),
        ("brief", wire.brief.is_some()),
        ("prompt", wire.prompt.is_some()),
        ("output", wire.output.is_some()),
        ("evidence", wire.evidence.is_some()),
        ("yields_verdict", wire.yields_verdict.is_some()),
        ("skills", wire.skills.is_some()),
        ("on_enter", !wire.on_enter.is_empty()),
    ] {
        forbid(id, "record", field, present)?;
    }
    match &wire.label {
        Some(label) if !label.is_empty() => {}
        _ => {
            return Err(WorkflowError::RecordWithoutLabel { node: id.clone() });
        }
    }
    Ok(None)
}

/// Refuse every field that a kind does not define.
fn forbid_fields(
    node: &NodeId,
    kind: &'static str,
    fields: &[(&'static str, bool)],
) -> Result<(), WorkflowError> {
    for (field, present) in fields {
        forbid(node, kind, field, *present)?;
    }
    Ok(())
}

/// Build an action list from its wire form.
fn actions_from_wire(node: &NodeId, wires: Vec<ActionWire>) -> Result<Vec<Action>, WorkflowError> {
    let mut actions = Vec::with_capacity(wires.len());
    for (index, wire) in wires.into_iter().enumerate() {
        let position = u32::try_from(index + 1).map_err(|_| WorkflowError::Malformed {
            message: format!("nodes.{node}: more actions than an index can name"),
        })?;
        let from = match wire.from {
            None => None,
            Some(from) if from >= 1 && from < position => Some(ActionIndex(from)),
            Some(from) => {
                return Err(WorkflowError::BadActionIndex {
                    node: node.clone(),
                    index: position,
                    from,
                });
            }
        };
        let output = match wire.output.clone() {
            Some(text) if !text.is_empty() => ArtifactName::parse(text)?,
            _ => {
                return Err(WorkflowError::MissingActionOutput {
                    node: node.clone(),
                    index: position,
                });
            }
        };
        let kind = action_kind(node, wire)?;
        actions.push(Action { kind, output, from });
    }
    Ok(actions)
}

/// Build one action's kind from its wire form.
fn action_kind(node: &NodeId, wire: ActionWire) -> Result<ActionKind, WorkflowError> {
    let present = u8::from(wire.command.is_some())
        + u8::from(wire.agent.is_some())
        + u8::from(wire.gate.is_some())
        + u8::from(wire.human.is_some());
    if present != 1 {
        return Err(WorkflowError::Malformed {
            message: format!(
                "nodes.{node}: an action is exactly one of `command`, `agent`, `gate` or `human`"
            ),
        });
    }
    if let Some(command) = wire.command {
        if command.is_empty() {
            return Err(WorkflowError::EmptyField {
                node: node.clone(),
                field: "command",
            });
        }
        return Ok(ActionKind::Command { command });
    }
    if let Some(agent) = wire.agent {
        if agent.role.is_empty() {
            return Err(WorkflowError::EmptyField {
                node: node.clone(),
                field: "role",
            });
        }
        if agent.brief.is_empty() {
            return Err(WorkflowError::EmptyField {
                node: node.clone(),
                field: "brief",
            });
        }
        let evidence = evidence(&agent.evidence)?;
        let skills = parse_skills(node, agent.skills.as_deref().unwrap_or(&[]))?;
        return Ok(ActionKind::Agent {
            role: agent.role,
            brief: agent.brief,
            evidence,
            skills,
            yields_verdict: agent.yields_verdict.unwrap_or(false),
        });
    }
    if let Some(gate) = wire.gate {
        if gate.is_empty() {
            return Err(WorkflowError::EmptyField {
                node: node.clone(),
                field: "gate",
            });
        }
        return Ok(ActionKind::Gate { gate });
    }
    if let Some(human) = wire.human {
        if human.prompt.is_empty() {
            return Err(WorkflowError::EmptyField {
                node: node.clone(),
                field: "prompt",
            });
        }
        if human.answers.is_empty() {
            return Err(WorkflowError::BadCondition {
                message: format!(
                    "nodes.{node}: a human action needs at least one answer; the answer is the artifact"
                ),
            });
        }
        let mut answers = Vec::with_capacity(human.answers.len());
        let mut seen = BTreeSet::new();
        for text in human.answers {
            let answer = Answer::parse(text)?;
            if !seen.insert(answer.clone()) {
                return Err(WorkflowError::BadCondition {
                    message: format!(
                        "nodes.{node}: the answer `{answer}` is listed twice; the set is closed and has no duplicates"
                    ),
                });
            }
            answers.push(answer);
        }
        return Ok(ActionKind::Human {
            prompt: human.prompt,
            answers,
        });
    }
    Err(WorkflowError::Malformed {
        message: format!("nodes.{node}: an action has no kind"),
    })
}

/// Build one edge from its wire form.
fn edge_from_wire(wire: EdgeWire) -> Result<Edge, WorkflowError> {
    let from = NodeId::parse(wire.from)?;
    let when = match wire.when {
        Some(value) => Some(condition_from_value(&value)?),
        None => None,
    };
    let actions = actions_from_wire(&from, wire.on_transition)?;
    Ok(Edge {
        from,
        to: NodeId::parse(wire.to)?,
        name: EdgeName::parse(&wire.name)?,
        max_retries: wire.max_retries,
        when,
        actions,
    })
}

/// Parse one condition from a table.
///
/// An output condition is one table with one key: the artifact's name and the
/// value it must carry, such as `{ gate = "green" }`, `{ verdict = "pass" }` or
/// `{ answer = "start" }`. A field condition uses the reserved key `field`.
fn condition_from_value(value: &toml::Value) -> Result<Condition, WorkflowError> {
    let toml::Value::Table(table) = value else {
        return Err(WorkflowError::BadCondition {
            message: "a condition is a table, such as `{ gate = \"green\" }`".to_owned(),
        });
    };
    if table.contains_key("all") || table.contains_key("any") {
        return Err(WorkflowError::BadCondition {
            message: "`all` and `any` build a predicate; they are not a single condition"
                .to_owned(),
        });
    }
    if let Some(field) = table.get("field") {
        let field = field.as_str().ok_or_else(|| WorkflowError::BadCondition {
            message: "`field` is not a string".to_owned(),
        })?;
        let field = FieldName::parse(field)?;
        return match (table.get("equals"), table.get("present")) {
            (Some(value), None) if table.len() == 2 => {
                let value = value.as_str().ok_or_else(|| WorkflowError::BadCondition {
                    message: "`equals` is not a string".to_owned(),
                })?;
                Ok(Condition::FieldEquals {
                    field,
                    value: value.to_owned(),
                })
            }
            (None, Some(present)) if table.len() == 2 => {
                let present = present
                    .as_bool()
                    .ok_or_else(|| WorkflowError::BadCondition {
                        message: "`present` is not a boolean".to_owned(),
                    })?;
                if !present {
                    return Err(WorkflowError::BadCondition {
                        message: "`present = false` is not a condition; write the positive test"
                            .to_owned(),
                    });
                }
                Ok(Condition::FieldPresent { field })
            }
            _ => Err(WorkflowError::BadCondition {
                message: "a field condition carries exactly one of `equals` or `present = true`"
                    .to_owned(),
            }),
        };
    }
    let Some((name, value)) = table.iter().next() else {
        return Err(WorkflowError::BadCondition {
            message: "a condition names an output and the value it must carry".to_owned(),
        });
    };
    if table.len() != 1 {
        return Err(WorkflowError::BadCondition {
            message: "an output condition carries exactly one output name".to_owned(),
        });
    }
    if matches!(name.as_str(), "field" | "all" | "any") {
        return Err(WorkflowError::BadCondition {
            message: format!("`{name}` is reserved; name the output something else"),
        });
    }
    let output = ArtifactName::parse(name.clone())?;
    let value = value.as_str().ok_or_else(|| WorkflowError::BadCondition {
        message: format!("`{name}` is not a string value"),
    })?;
    Ok(Condition::OutputEquals {
        output,
        value: value.to_owned(),
    })
}

/// Parse one predicate from a table.
fn predicate_from_value(value: &toml::Value) -> Result<Predicate, WorkflowError> {
    let toml::Value::Table(table) = value else {
        return Err(WorkflowError::BadCondition {
            message: "a predicate is a table".to_owned(),
        });
    };
    if let Some(children) = table.get("all") {
        if table.len() != 1 {
            return Err(WorkflowError::BadCondition {
                message: "an `all` predicate carries only `all`".to_owned(),
            });
        }
        let children = predicates_from_value("all", children)?;
        if children.is_empty() {
            return Err(WorkflowError::BadCondition {
                message: "an `all` predicate needs at least one condition".to_owned(),
            });
        }
        return Ok(Predicate::All(children));
    }
    if let Some(children) = table.get("any") {
        if table.len() != 1 {
            return Err(WorkflowError::BadCondition {
                message: "an `any` predicate carries only `any`".to_owned(),
            });
        }
        let children = predicates_from_value("any", children)?;
        if children.is_empty() {
            return Err(WorkflowError::BadCondition {
                message: "an `any` predicate needs at least one condition".to_owned(),
            });
        }
        return Ok(Predicate::Any(children));
    }
    Ok(Predicate::Condition(condition_from_value(value)?))
}

/// Parse the children of an `all` or `any`.
fn predicates_from_value(
    group: &str,
    value: &toml::Value,
) -> Result<Vec<Predicate>, WorkflowError> {
    let toml::Value::Array(values) = value else {
        return Err(WorkflowError::BadCondition {
            message: format!("`{group}` is an array of conditions"),
        });
    };
    values.iter().map(predicate_from_value).collect()
}

/// Render one condition to a table.
fn condition_to_value(condition: &Condition) -> toml::Value {
    let mut table = toml::Table::new();
    match condition {
        Condition::OutputEquals { output, value } => {
            table.insert(output.to_string(), toml::Value::String(value.clone()));
        }
        Condition::FieldEquals { field, value } => {
            table.insert("field".to_owned(), toml::Value::String(field.to_string()));
            table.insert("equals".to_owned(), toml::Value::String(value.clone()));
        }
        Condition::FieldPresent { field } => {
            table.insert("field".to_owned(), toml::Value::String(field.to_string()));
            table.insert("present".to_owned(), toml::Value::Boolean(true));
        }
    }
    toml::Value::Table(table)
}

/// Render one predicate to a table.
fn predicate_to_value(predicate: &Predicate) -> toml::Value {
    match predicate {
        Predicate::Condition(condition) => condition_to_value(condition),
        Predicate::All(children) => {
            let mut table = toml::Table::new();
            table.insert(
                "all".to_owned(),
                toml::Value::Array(children.iter().map(predicate_to_value).collect()),
            );
            toml::Value::Table(table)
        }
        Predicate::Any(children) => {
            let mut table = toml::Table::new();
            table.insert(
                "any".to_owned(),
                toml::Value::Array(children.iter().map(predicate_to_value).collect()),
            );
            toml::Value::Table(table)
        }
    }
}

/// Render one action to its wire form.
fn action_to_wire(action: &Action) -> ActionWire {
    let mut wire = ActionWire {
        command: None,
        agent: None,
        gate: None,
        human: None,
        output: Some(action.output.to_string()),
        from: action.from.map(ActionIndex::get),
    };
    match &action.kind {
        ActionKind::Command { command } => wire.command = Some(command.clone()),
        ActionKind::Agent {
            role,
            brief,
            evidence,
            skills,
            yields_verdict,
        } => {
            wire.agent = Some(AgentWire {
                role: role.clone(),
                brief: brief.clone(),
                evidence: evidence.as_str().to_owned(),
                skills: if skills.is_empty() {
                    None
                } else {
                    Some(skills.iter().map(ToString::to_string).collect())
                },
                yields_verdict: if *yields_verdict { Some(true) } else { None },
            });
        }
        ActionKind::Gate { gate } => wire.gate = Some(gate.clone()),
        ActionKind::Human { prompt, answers } => {
            wire.human = Some(HumanWire {
                prompt: prompt.clone(),
                answers: answers.iter().map(ToString::to_string).collect(),
            });
        }
    }
    wire
}

/// Render one node to its wire form.
fn node_to_wire(node: &Node) -> NodeWire {
    let mut wire = NodeWire {
        kind: node.kind.as_ref().map(|kind| kind.name().to_owned()),
        label: node.label.clone(),
        state: node.state.map(|state| state.as_str().to_owned()),
        command: None,
        gate: None,
        role: None,
        brief: None,
        prompt: None,
        output: None,
        evidence: None,
        yields_verdict: None,
        skills: None,
        on_enter: node.actions.iter().map(action_to_wire).collect(),
        exit: node.exit.as_ref().map(predicate_to_value),
    };
    match &node.kind {
        Some(NodeKind::Script(script)) => wire.command = Some(script.command.clone()),
        Some(NodeKind::Agent(agent)) => {
            wire.role = Some(agent.role.clone());
            wire.brief = Some(agent.brief.clone());
            wire.output = Some(agent.output.clone());
            wire.evidence = Some(agent.evidence.as_str().to_owned());
            if agent.yields_verdict {
                wire.yields_verdict = Some(true);
            }
            if !agent.skills.is_empty() {
                wire.skills = Some(agent.skills.iter().map(ToString::to_string).collect());
            }
        }
        Some(NodeKind::Gate(gate)) => wire.gate = Some(gate.gate.clone()),
        Some(NodeKind::Human(human)) => wire.prompt = Some(human.prompt.clone()),
        None => {}
    }
    wire
}

/// Render one edge to its wire form.
fn edge_to_wire(edge: &Edge) -> EdgeWire {
    EdgeWire {
        from: edge.from.to_string(),
        to: edge.to.to_string(),
        name: edge.name.as_str().to_owned(),
        max_retries: edge.max_retries,
        on_transition: edge.actions.iter().map(action_to_wire).collect(),
        when: edge.when.as_ref().map(condition_to_value),
    }
}
