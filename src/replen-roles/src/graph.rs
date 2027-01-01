//! The harness's own agents, prompts and capabilities as graph nodes.
//!
//! # Why the harness indexes itself
//!
//! "Which agent uses this prompt, and who may invoke it" is a question about
//! the harness, and a file path does not answer it. This module turns
//! [`Role`] - already built and already checked - into nodes and edges:
//!
//! | node | one per | id |
//! |---|---|---|
//! | [`NodeKind::Agent`] | role | `agent:reviewer` |
//! | [`NodeKind::Prompt`] | role prompt file | `prompt:prompts/reviewer.md` |
//! | [`NodeKind::Capability`] | capability a role may reach | `capability:fs.write` |
//!
//! The agent node is labelled with its [`Invocation`](crate::replen_roles::role::Invocation)
//! and with its write scope, and it carries one edge per capability
//! [`Role::admit`] answers `Ok` for. A prompt node carries the three things
//! [`RoleRecord`](crate::replen_roles::role::RoleRecord) carries - its path (the id), its
//! version and its hash - so "who runs this prompt" is a lookup rather than a
//! grep.
//!
//! # The edges are a record, not a grant
//!
//! Every edge is read out of [`Role::admit`], the one door a call comes through,
//! so a role that cannot be handed a capability is a role with no edge to it.
//! That is why the reviewer's node has no write edge and the graph does not need
//! a special case to say so: [`Authority::ReadOnly`](crate::replen_roles::grant::Authority::ReadOnly)
//! holds no write set, and `admit` refuses every write name for it. The graph records the answer; it
//! cannot widen one, because it only holds [`Role`]s it was given.
//!
//! # Addons are not here yet
//!
//! An addon is the same kind of fact - a manifest that grants a capability -
//! and it becomes a node when `X7.1` lands. Nothing in this module guesses at
//! that shape; [`NodeKind`] gains a variant then, with its label in
//! the workspace's `labels.toml`.
//!
//! # Deterministic order
//!
//! Nodes live in a [`BTreeMap`] keyed by [`NodeId`], so iteration is sorted by
//! id and two graphs built from the same roles are the same graph node for
//! node.

use std::collections::{BTreeMap, BTreeSet};

use crate::replen_roles::capability::Capability;
use crate::replen_roles::error::RoleError;
use crate::replen_roles::role::{Role, RoleId};

/// What a node in the role graph is.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub enum NodeKind {
    /// One role the harness can run.
    Agent,
    /// One prompt file a role runs under.
    Prompt,
    /// One capability a role may reach.
    Capability,
}

impl NodeKind {
    /// Every kind, in declaration order.
    pub const ALL: [Self; 3] = [Self::Agent, Self::Prompt, Self::Capability];

    /// The word a query and a log line use.
    #[must_use]
    pub const fn tag(self) -> &'static str {
        match self {
            Self::Agent => "agent",
            Self::Prompt => "prompt",
            Self::Capability => "capability",
        }
    }

    /// The registry label that says a node is this kind.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Agent => "kind/agent",
            Self::Prompt => "kind/prompt",
            Self::Capability => "kind/capability",
        }
    }
}

impl core::fmt::Display for NodeKind {
    fn fmt(&self, formatter: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        formatter.write_str(self.tag())
    }
}

/// A node identity: `<kind>:<name>`.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub struct NodeId(String);

impl NodeId {
    /// The node of one role.
    #[must_use]
    pub fn agent(role: RoleId) -> Self {
        Self(format!("{}:{}", NodeKind::Agent.tag(), role.as_str()))
    }

    /// The node of one prompt file.
    #[must_use]
    pub fn prompt(file: &str) -> Self {
        Self(format!("{}:{file}", NodeKind::Prompt.tag()))
    }

    /// The node of one capability.
    #[must_use]
    pub fn capability(capability: Capability) -> Self {
        Self(format!(
            "{}:{}",
            NodeKind::Capability.tag(),
            capability.name()
        ))
    }

    /// The identity as one string.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl core::fmt::Display for NodeId {
    fn fmt(&self, formatter: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        formatter.write_str(&self.0)
    }
}

/// One node: its identity, its kind, its labels, and what a prompt carries.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Node {
    id: NodeId,
    kind: NodeKind,
    labels: BTreeSet<String>,
    version: Option<u32>,
    hash: Option<String>,
}

impl Node {
    /// The identity.
    #[must_use]
    pub const fn id(&self) -> &NodeId {
        &self.id
    }

    /// What the node is.
    #[must_use]
    pub const fn kind(&self) -> NodeKind {
        self.kind
    }

    /// Every label, sorted.
    pub fn labels(&self) -> impl Iterator<Item = &str> {
        self.labels.iter().map(String::as_str)
    }

    /// Whether the node carries `label`.
    #[must_use]
    pub fn has_label(&self, label: &str) -> bool {
        self.labels.contains(label)
    }

    /// The prompt's declared version, for a prompt node.
    #[must_use]
    pub const fn version(&self) -> Option<u32> {
        self.version
    }

    /// The prompt's fingerprint, for a prompt node.
    #[must_use]
    pub fn hash(&self) -> Option<&str> {
        self.hash.as_deref()
    }
}

/// What one node says about another.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub enum EdgeKind {
    /// An agent runs a prompt.
    Uses,
    /// An agent may reach a read capability.
    Reads,
    /// An agent may reach a run capability.
    Runs,
    /// An agent may reach a write capability.
    Writes,
}

impl EdgeKind {
    /// The word a query and a log line use.
    #[must_use]
    pub const fn tag(self) -> &'static str {
        match self {
            Self::Uses => "uses",
            Self::Reads => "reads",
            Self::Runs => "runs",
            Self::Writes => "writes",
        }
    }
}

impl core::fmt::Display for EdgeKind {
    fn fmt(&self, formatter: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        formatter.write_str(self.tag())
    }
}

/// One edge, from an agent to what it runs or may reach.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Edge {
    from: NodeId,
    to: NodeId,
    kind: EdgeKind,
}

impl Edge {
    /// The agent.
    #[must_use]
    pub const fn from(&self) -> &NodeId {
        &self.from
    }

    /// The prompt or capability.
    #[must_use]
    pub const fn to(&self) -> &NodeId {
        &self.to
    }

    /// What the edge says.
    #[must_use]
    pub const fn kind(&self) -> EdgeKind {
        self.kind
    }
}

/// The harness's agents, prompts and capabilities as nodes and edges.
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct RoleGraph {
    nodes: BTreeMap<NodeId, Node>,
    edges: Vec<Edge>,
}

impl RoleGraph {
    /// The graph of every role the harness declares.
    ///
    /// # Errors
    ///
    /// The first [`RoleError`] from [`Role::all`], which is a defect in the
    /// crate's own prompt files rather than anything a caller supplied.
    pub fn all() -> Result<Self, RoleError> {
        Ok(Self::of(&Role::all()?))
    }

    /// The graph of the roles given.
    ///
    /// Nothing is read from the filesystem here: a [`Role`] already holds its
    /// parsed prompt, its version and its fingerprint.
    #[must_use]
    pub fn of(roles: &[Role]) -> Self {
        let mut graph = Self::default();
        for role in roles {
            graph.add(role);
        }
        graph
    }

    /// Add one role: its agent node, its prompt node, and its edges.
    fn add(&mut self, role: &Role) {
        let agent = NodeId::agent(role.id());
        let mut labels = BTreeSet::new();
        labels.insert(NodeKind::Agent.label().to_owned());
        labels.insert(format!("invocation/{}", role.invocation().as_str()));
        labels.insert(format!(
            "asks-user/{}",
            if role.asks_user() { "true" } else { "false" }
        ));
        labels.insert(role.authority().write_scope().map_or_else(
            || "write-scope/none".to_owned(),
            |scope| format!("write-scope/{}", scope.as_str()),
        ));
        self.nodes.insert(
            agent.clone(),
            Node {
                id: agent.clone(),
                kind: NodeKind::Agent,
                labels,
                version: None,
                hash: None,
            },
        );

        // The prompt node is the record `RoleRecord` already carries: path,
        // version and hash. The path is the id, so a caller holding the node
        // names the file without a second lookup.
        let prompt = NodeId::prompt(role.prompt().file());
        let mut prompt_labels = BTreeSet::new();
        prompt_labels.insert(NodeKind::Prompt.label().to_owned());
        prompt_labels.insert(format!("role/{}", role.id().as_str()));
        self.nodes.insert(
            prompt.clone(),
            Node {
                id: prompt.clone(),
                kind: NodeKind::Prompt,
                labels: prompt_labels,
                version: Some(role.prompt().version()),
                hash: Some(role.prompt().hash()),
            },
        );
        self.edges.push(Edge {
            from: agent.clone(),
            to: prompt,
            kind: EdgeKind::Uses,
        });

        // One edge per capability the role's own door admits. A capability the
        // role cannot be handed produces no node and no edge, which is how the
        // reviewer's missing write edge needs no special case.
        for capability in Capability::all() {
            if role.admit(capability.name()).is_err() {
                continue;
            }
            let node = NodeId::capability(capability);
            let mut labels = BTreeSet::new();
            labels.insert(NodeKind::Capability.label().to_owned());
            labels.insert(format!(
                "access/{}",
                if capability.writes() {
                    "write"
                } else if matches!(capability, Capability::Run(_)) {
                    "run"
                } else {
                    "read"
                }
            ));
            self.nodes.insert(
                node.clone(),
                Node {
                    id: node.clone(),
                    kind: NodeKind::Capability,
                    labels,
                    version: None,
                    hash: None,
                },
            );
            let kind = match capability {
                Capability::Read(_) => EdgeKind::Reads,
                Capability::Run(_) => EdgeKind::Runs,
                Capability::Write(_) => EdgeKind::Writes,
            };
            self.edges.push(Edge {
                from: agent.clone(),
                to: node,
                kind,
            });
        }
    }

    /// One node, by identity.
    #[must_use]
    pub fn node(&self, id: &NodeId) -> Option<&Node> {
        self.nodes.get(id)
    }

    /// Every node, in id order.
    pub fn nodes(&self) -> impl Iterator<Item = &Node> {
        self.nodes.values()
    }

    /// Every node of one kind, in id order.
    #[must_use]
    pub fn of_kind(&self, kind: NodeKind) -> Vec<&Node> {
        self.nodes
            .values()
            .filter(|node| node.kind == kind)
            .collect()
    }

    /// Every node carrying `label`, in id order.
    #[must_use]
    pub fn with_label(&self, label: &str) -> Vec<&Node> {
        self.nodes
            .values()
            .filter(|node| node.has_label(label))
            .collect()
    }

    /// Every agent, in role order.
    #[must_use]
    pub fn agents(&self) -> Vec<&Node> {
        self.of_kind(NodeKind::Agent)
    }

    /// Every prompt, in path order.
    #[must_use]
    pub fn prompts(&self) -> Vec<&Node> {
        self.of_kind(NodeKind::Prompt)
    }

    /// The prompt node a role runs under.
    #[must_use]
    pub fn prompt_of(&self, role: RoleId) -> Option<&Node> {
        self.edges_from(&NodeId::agent(role))
            .into_iter()
            .find(|edge| edge.kind == EdgeKind::Uses)
            .and_then(|edge| self.nodes.get(edge.to()))
    }

    /// Who runs the prompt with this identity.
    ///
    /// The answer to "which agent uses this prompt", as the item asks: a query
    /// over the edges, not a search of the tree.
    #[must_use]
    pub fn who_runs(&self, prompt: &NodeId) -> Vec<&Node> {
        self.edges
            .iter()
            .filter(|edge| edge.kind == EdgeKind::Uses && &edge.to == prompt)
            .filter_map(|edge| self.nodes.get(&edge.from))
            .collect()
    }

    /// Every edge, in the order the roles were added.
    #[must_use]
    pub fn edges(&self) -> &[Edge] {
        &self.edges
    }

    /// Every edge leaving `from`.
    #[must_use]
    pub fn edges_from(&self, from: &NodeId) -> Vec<&Edge> {
        self.edges
            .iter()
            .filter(|edge| &edge.from == from)
            .collect()
    }

    /// Whether an edge of `kind` joins `from` to `to`.
    #[must_use]
    pub fn has_edge(&self, from: &NodeId, to: &NodeId, kind: EdgeKind) -> bool {
        self.edges
            .iter()
            .any(|edge| &edge.from == from && &edge.to == to && edge.kind == kind)
    }

    /// How many nodes the graph holds.
    #[must_use]
    pub fn len(&self) -> usize {
        self.nodes.len()
    }

    /// Whether the graph holds no node.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.nodes.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    type Fallible = Result<(), Box<dyn std::error::Error>>;

    #[test]
    fn every_role_is_an_agent_node_with_its_invocation_and_prompt() -> Fallible {
        let graph = RoleGraph::all()?;
        let agents = graph.agents();
        assert_eq!(agents.len(), RoleId::ALL.len());
        for role in Role::all()? {
            let agent = graph
                .node(&NodeId::agent(role.id()))
                .ok_or_else(|| format!("{} is not an agent node", role.id().as_str()))?;
            assert!(agent.has_label("kind/agent"), "{agent:?}");
            assert!(
                agent.has_label(&format!("invocation/{}", role.invocation().as_str())),
                "{} is labelled with the wrong invocation: {agent:?}",
                role.id().as_str()
            );
            let prompt = graph
                .prompt_of(role.id())
                .ok_or_else(|| format!("{} has no prompt edge", role.id().as_str()))?;
            assert_eq!(prompt.kind(), NodeKind::Prompt);
            assert_eq!(
                prompt.id().as_str(),
                format!("prompt:{}", role.prompt().file())
            );
        }
        Ok(())
    }

    #[test]
    fn a_prompt_node_carries_path_version_and_hash() -> Fallible {
        let graph = RoleGraph::all()?;
        for role in Role::all()? {
            let prompt = graph
                .prompt_of(role.id())
                .ok_or("every role runs a prompt")?;
            // The three things `RoleRecord` carries, read from the same role.
            let record = role.record();
            assert_eq!(
                prompt.id().as_str(),
                format!("prompt:{}", record.prompt_file)
            );
            assert_eq!(prompt.version(), Some(record.prompt_version));
            assert_eq!(prompt.hash(), Some(record.prompt_hash.as_str()));
            assert_eq!(prompt.hash().map(str::len), Some(16));
        }
        Ok(())
    }

    #[test]
    fn the_implementer_has_write_edges() -> Fallible {
        let graph = RoleGraph::all()?;
        let implementer = NodeId::agent(RoleId::Implementer);
        assert!(graph.has_edge(
            &implementer,
            &NodeId::capability(Capability::Write(
                crate::replen_roles::capability::WriteCapability::FsWrite
            )),
            EdgeKind::Writes
        ));
        Ok(())
    }

    #[test]
    fn a_capability_edge_is_the_roles_own_answer() -> Fallible {
        // The graph records what `admit` says, for every role and every name,
        // so a disagreement is a defect in this module rather than a rule the
        // module re-states.
        let graph = RoleGraph::all()?;
        for role in Role::all()? {
            let agent = NodeId::agent(role.id());
            for capability in Capability::all() {
                let edge = graph.has_edge(
                    &agent,
                    &NodeId::capability(capability),
                    match capability {
                        Capability::Read(_) => EdgeKind::Reads,
                        Capability::Run(_) => EdgeKind::Runs,
                        Capability::Write(_) => EdgeKind::Writes,
                    },
                );
                assert_eq!(
                    edge,
                    role.admit(capability.name()).is_ok(),
                    "{} and {} disagree",
                    role.id().as_str(),
                    capability.name()
                );
            }
        }
        Ok(())
    }

    #[test]
    fn the_order_is_the_id_order() -> Fallible {
        let forwards = RoleGraph::of(&Role::all()?);
        let mut roles = Role::all()?;
        roles.reverse();
        let backwards = RoleGraph::of(&roles);
        let ids = |graph: &RoleGraph| -> Vec<String> {
            graph.nodes().map(|node| node.id().to_string()).collect()
        };
        assert_eq!(ids(&forwards), ids(&backwards));
        assert_eq!(
            forwards
                .agents()
                .iter()
                .map(|node| node.id().as_str())
                .collect::<Vec<_>>(),
            ["agent:implementer", "agent:plan"]
        );
        Ok(())
    }

    #[test]
    fn an_empty_graph_answers_nothing() {
        let graph = RoleGraph::of(&[]);
        assert_eq!(graph.len(), 0);
        assert_eq!(graph.len(), 0);
        assert_eq!(graph.edges().len(), 0);
        assert_eq!(graph.who_runs(&NodeId::prompt("prompts/plan.md")).len(), 0);
    }
}
