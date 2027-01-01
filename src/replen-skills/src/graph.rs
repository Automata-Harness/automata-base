//! The installed catalog as a graph, and the queries a consumer asks it.
//!
//! # One catalog, and the graph is a view of it
//!
//! Discovery stays in [`catalog`](crate::replen_skills::catalog): a directory walk, three
//! layers, one conflict rule. This module does not walk anything. Every node
//! here is built from a [`Catalog`] that was already loaded, by
//! [`SkillGraph::of`], which takes `&Catalog` and therefore cannot reach the
//! filesystem at all. A test renames the skills directory after the catalog is
//! loaded and the graph still answers, which is the property stated as code: the
//! catalog is the query's only source, so there is no second scan to disagree
//! with it.
//!
//! # What is a node
//!
//! | kind | one per | example id |
//! |---|---|---|
//! | [`NodeKind::Skill`] | installed skill | `skill:triage` |
//! | [`NodeKind::Tool`] | tool the skill registers | `tool:triage:group` |
//! | [`NodeKind::McpServer`] | MCP server it declares | `mcp:triage:obsidian` |
//! | [`NodeKind::Permission`] | capability it declares | `permission:triage:network` |
//!
//! Every node carries labels in the registry's spelling (`kind/skill`,
//! `layer/project`, `visibility/internal`, `activation/auto`, `category/build`,
//! `transport/stdio`, `capability/fs.read`), so a query is a label lookup and a
//! new question does not need a new method on this type. [`SkillGraph::of_kind`]
//! and [`SkillGraph::with_label`] are that lookup.
//!
//! # Edges are declarations, not grants
//!
//! A skill *provides* a tool, *declares* an MCP server and *requires* a
//! capability. Nothing here says what the skill gets: that is the intersection
//! with the calling agent's profile (`crate::replen_skills::worker`), and a graph that said
//! otherwise would be a second, false answer to the same question.
//!
//! # The order is the key order
//!
//! Nodes live in a [`BTreeMap`] keyed by [`NodeId`], so iteration is sorted by
//! id - `skill:alpha` before `skill:beta`, tools after their skill, and the same
//! order on every run and on every machine. [`SkillGraph::skills`] is therefore
//! in name order without a second sort, which is what the catalog's own
//! [`Catalog::list`] promises.

use std::collections::{BTreeMap, BTreeSet};

use crate::replen_skills::catalog::Catalog;
use crate::replen_skills::schema::{Skill, SkillName};

/// What a node in the catalog graph is.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub enum NodeKind {
    /// One installed skill.
    Skill,
    /// One tool a skill registers.
    Tool,
    /// One MCP server a skill declares.
    McpServer,
    /// One capability a skill declares it needs.
    Permission,
}

impl NodeKind {
    /// Every kind, in declaration order.
    pub const ALL: [Self; 4] = [Self::Skill, Self::Tool, Self::McpServer, Self::Permission];

    /// The word a query and a log line use.
    #[must_use]
    pub const fn tag(self) -> &'static str {
        match self {
            Self::Skill => "skill",
            Self::Tool => "tool",
            Self::McpServer => "mcp",
            Self::Permission => "permission",
        }
    }

    /// The registry label that says a node is this kind.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Skill => "kind/skill",
            Self::Tool => "kind/tool",
            Self::McpServer => "kind/mcp",
            Self::Permission => "kind/permission",
        }
    }
}

impl core::fmt::Display for NodeKind {
    fn fmt(&self, formatter: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        formatter.write_str(self.tag())
    }
}

/// A node identity, stable across a reload and readable in a log line.
///
/// The string is `<kind>:<skill>` for a skill and `<kind>:<skill>:<leaf>` for
/// everything else, so a node's owner is visible without a second lookup and
/// the sort order groups a skill with the nodes it owns.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub struct NodeId(String);

impl NodeId {
    /// The node of an installed skill.
    #[must_use]
    pub fn skill(name: &SkillName) -> Self {
        Self(format!("{}:{}", NodeKind::Skill.tag(), name.as_str()))
    }

    /// The node of a tool a skill registers.
    #[must_use]
    pub fn tool(skill: &SkillName, tool: &str) -> Self {
        Self(format!(
            "{}:{}:{tool}",
            NodeKind::Tool.tag(),
            skill.as_str()
        ))
    }

    /// The node of an MCP server a skill declares.
    #[must_use]
    pub fn mcp(skill: &SkillName, server: &str) -> Self {
        Self(format!(
            "{}:{}:{server}",
            NodeKind::McpServer.tag(),
            skill.as_str()
        ))
    }

    /// The node of a capability a skill declares.
    #[must_use]
    pub fn permission(skill: &SkillName, capability: &str) -> Self {
        Self(format!(
            "{}:{}:{capability}",
            NodeKind::Permission.tag(),
            skill.as_str()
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

/// One node: its identity, its kind, and the labels a query selects on.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Node {
    id: NodeId,
    kind: NodeKind,
    labels: BTreeSet<String>,
    line: Option<String>,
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

    /// The catalog line, for a skill node.
    ///
    /// A skill node carries the same one line [`Skill::catalog_line`] renders,
    /// so a caller that holds the graph does not go back to the catalog to
    /// print it. No other kind has one.
    #[must_use]
    pub fn line(&self) -> Option<&str> {
        self.line.as_deref()
    }
}

/// What one node says about another.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub enum EdgeKind {
    /// A skill provides a tool.
    Provides,
    /// A skill declares an MCP server.
    Declares,
    /// A skill requires a capability.
    Requires,
}

impl EdgeKind {
    /// The word a query and a log line use.
    #[must_use]
    pub const fn tag(self) -> &'static str {
        match self {
            Self::Provides => "provides",
            Self::Declares => "declares",
            Self::Requires => "requires",
        }
    }
}

impl core::fmt::Display for EdgeKind {
    fn fmt(&self, formatter: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        formatter.write_str(self.tag())
    }
}

/// One edge, from the skill that declares something to the node it declares.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Edge {
    from: NodeId,
    to: NodeId,
    kind: EdgeKind,
}

impl Edge {
    /// The declaring node.
    #[must_use]
    pub const fn from(&self) -> &NodeId {
        &self.from
    }

    /// The declared node.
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

/// The catalog as nodes and edges, built from one [`Catalog`].
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct SkillGraph {
    nodes: BTreeMap<NodeId, Node>,
    edges: Vec<Edge>,
}

impl SkillGraph {
    /// The graph of one loaded catalog.
    ///
    /// This is the only constructor, and it takes the catalog rather than a
    /// root: there is no path here to walk, so the graph cannot hold a skill
    /// the catalog refused and cannot miss one it installed.
    #[must_use]
    pub fn of(catalog: &Catalog) -> Self {
        let mut graph = Self::default();
        for skill in catalog.list() {
            graph.add(skill);
        }
        graph
    }

    /// Add one installed skill and the nodes it declares.
    fn add(&mut self, skill: &Skill) {
        let name = skill.name();
        let mut labels = BTreeSet::new();
        labels.insert(NodeKind::Skill.label().to_owned());
        labels.insert(format!("layer/{}", skill.layer().as_str()));
        labels.insert(format!("visibility/{}", skill.visibility().as_str()));
        labels.insert(format!("activation/{}", skill.activation().as_str()));
        labels.insert(format!("category/{}", skill.category()));
        self.nodes.insert(
            NodeId::skill(name),
            Node {
                id: NodeId::skill(name),
                kind: NodeKind::Skill,
                labels,
                line: Some(skill.catalog_line()),
            },
        );

        let from = NodeId::skill(name);
        for tool in skill.tools().values() {
            let id = NodeId::tool(name, tool.name());
            self.insert(id, NodeKind::Tool, [format!("tool/{}", tool.name())]);
            self.link(&from, NodeId::tool(name, tool.name()), EdgeKind::Provides);
        }
        for server in skill.mcp() {
            let id = NodeId::mcp(name, server.name());
            self.insert(
                id,
                NodeKind::McpServer,
                [format!("transport/{}", server.transport().as_str())],
            );
            self.link(&from, NodeId::mcp(name, server.name()), EdgeKind::Declares);
        }
        for grant in skill.permissions().filesystem() {
            let capability = format!("fs.{}", grant.access().as_str());
            let id = NodeId::permission(
                name,
                &format!("filesystem.{}:{}", grant.access().as_str(), grant.path()),
            );
            self.insert(
                id.clone(),
                NodeKind::Permission,
                [format!("capability/{capability}")],
            );
            self.link(&from, id, EdgeKind::Requires);
        }
        if skill.permissions().network() {
            let id = NodeId::permission(name, "network");
            self.insert(
                id.clone(),
                NodeKind::Permission,
                ["capability/net.access".to_owned()],
            );
            self.link(&from, id, EdgeKind::Requires);
        }
        if skill.permissions().subprocess() {
            let id = NodeId::permission(name, "subprocess");
            self.insert(
                id.clone(),
                NodeKind::Permission,
                ["capability/proc.exec".to_owned()],
            );
            self.link(&from, id, EdgeKind::Requires);
        }
    }

    /// Insert a non-skill node with its kind label and any extra labels.
    fn insert<const N: usize>(&mut self, id: NodeId, kind: NodeKind, extra: [String; N]) {
        let mut labels = BTreeSet::new();
        labels.insert(kind.label().to_owned());
        labels.extend(extra);
        self.nodes.insert(
            id.clone(),
            Node {
                id,
                kind,
                labels,
                line: None,
            },
        );
    }

    /// Record one edge.
    fn link(&mut self, from: &NodeId, to: NodeId, kind: EdgeKind) {
        self.edges.push(Edge {
            from: from.clone(),
            to,
            kind,
        });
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

    /// The catalog query: every installed skill, in name order.
    ///
    /// This is what a catalog view reads instead of walking the skill
    /// directories a second time. The order is the id order, which for
    /// `skill:<name>` is the name order [`Catalog::list`] returns.
    #[must_use]
    pub fn skills(&self) -> Vec<&Node> {
        self.of_kind(NodeKind::Skill)
    }

    /// The catalog lines, in name order, exactly as the catalog renders them.
    #[must_use]
    pub fn catalog_lines(&self) -> Vec<String> {
        self.skills()
            .into_iter()
            .filter_map(|node| node.line().map(str::to_owned))
            .collect()
    }

    /// Every edge, in the order the skills were added.
    #[must_use]
    pub fn edges(&self) -> &[Edge] {
        &self.edges
    }

    /// Every edge leaving `from`, in declaration order.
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

    /// How many skills are installed.
    #[must_use]
    pub fn skill_count(&self) -> usize {
        self.of_kind(NodeKind::Skill).len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::path::Path;

    use crate::replen_skills::catalog::Layers;
    use crate::replen_skills::manifest;
    use crate::replen_skills::schema::{Layer, Transport, Visibility};

    use crate::replen_testkit::TempDir;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    const DESCRIPTION: &str = "Triage a failing build log and name the first actionable error.";

    fn temp_dir(name: &str) -> TempDir {
        match TempDir::new(name) {
            Ok(dir) => dir,
            Err(error) => panic!("the fixture directory must be creatable: {error}"),
        }
    }

    fn manifest(name: &str) -> String {
        format!(
            "[skill]\n\
             name = \"{name}\"\n\
             version = \"0.1.0\"\n\
             description = \"{DESCRIPTION}\"\n\
             category = \"build\"\n\
             visibility = \"internal\"\n\
             activation = \"manual\"\n\
             instructions = \"\"\"\n\
             Read the log and report the first actionable error.\n\
             \"\"\"\n"
        )
    }

    fn write_skill(root: &Path, name: &str, body: &str) -> TestResult {
        let directory = root.join(name);
        std::fs::create_dir_all(&directory)?;
        std::fs::write(directory.join(manifest::MANIFEST), body)?;
        Ok(())
    }

    /// Write the Python module a skill's tools and declarations point at.
    fn write_module(root: &Path, name: &str) -> TestResult {
        let directory = root.join(name);
        std::fs::create_dir_all(&directory)?;
        std::fs::write(
            directory.join(format!("{name}.py")),
            "def run(args):\n    return args\n",
        )?;
        Ok(())
    }

    /// A skill that declares one tool, one MCP server and two capabilities.
    fn declared(name: &str) -> String {
        use std::fmt::Write as _;

        let mut body = manifest(name);
        let _ = write!(
            body,
            "[python]\nmodule = \"{name}\"\npure = false\n\
             [tools.{name}]\nentry = \"{name}:run\"\ndescription = \"Group failures.\"\n\
             [[mcp]]\nname = \"notes\"\ntransport = \"stdio\"\ncommand = \"notes-mcp\"\n\
             [permissions]\nfilesystem = [\"read:.\"]\nsubprocess = true\n"
        );
        body
    }

    #[test]
    fn graph_catalog_is_the_one_catalog() -> TestResult {
        let dir = temp_dir("graph-one-catalog");
        let root = dir.join("skills");
        write_skill(&root, "alpha", &manifest("alpha"))?;
        write_skill(&root, "beta", &manifest("beta"))?;
        // A malformed declaration is refused by the catalog and must not be a
        // node here: the graph holds what the catalog installed, nothing else.
        let mut broken = manifest("broken");
        broken.push_str("categry = \"build\"\n");
        write_skill(&root, "broken", &broken)?;

        let catalog = Catalog::load(&Layers::new().with_workspace(&root))?;
        let graph = SkillGraph::of(&catalog);

        assert_eq!(graph.skill_count(), catalog.len());
        let names: Vec<&str> = graph
            .skills()
            .into_iter()
            .map(|node| node.id().as_str())
            .collect();
        assert_eq!(names, ["skill:alpha", "skill:beta"]);
        assert_eq!(
            graph.catalog_lines(),
            catalog
                .list()
                .into_iter()
                .map(Skill::catalog_line)
                .collect::<Vec<_>>()
        );
        assert!(
            graph
                .node(&NodeId::skill(
                    &crate::replen_skills::schema::SkillName::parse("broken")?
                ))
                .is_none(),
            "a refused declaration is not a node"
        );
        Ok(())
    }

    #[test]
    fn graph_catalog_answers_after_the_directories_are_gone() -> TestResult {
        // The graph is a query over the catalog that was loaded, not a second
        // walk. Moving the tree out from under it changes nothing: an
        // implementation that re-read the directories would come back empty.
        let dir = temp_dir("graph-no-rescan");
        let root = dir.join("skills");
        write_skill(&root, "alpha", &manifest("alpha"))?;
        let catalog = Catalog::load(&Layers::new().with_workspace(&root))?;

        std::fs::rename(&root, dir.join("moved"))?;
        assert!(!root.exists(), "the fixture must be out of reach");

        let graph = SkillGraph::of(&catalog);
        assert_eq!(graph.skill_count(), 1);
        assert_eq!(graph.catalog_lines(), vec![format!("alpha: {DESCRIPTION}")]);
        Ok(())
    }

    #[test]
    fn graph_catalog_labels_every_node() -> TestResult {
        let dir = temp_dir("graph-labels");
        let root = dir.join("skills");
        write_skill(&root, "triage", &declared("triage"))?;
        write_module(&root, "triage")?;
        let catalog = Catalog::load(&Layers::new().with_workspace(&root))?;
        let graph = SkillGraph::of(&catalog);

        let skill = graph
            .node(&NodeId::skill(
                &crate::replen_skills::schema::SkillName::parse("triage")?,
            ))
            .ok_or("the skill node must exist")?;
        for label in [
            "kind/skill",
            "layer/workspace",
            "visibility/internal",
            "activation/manual",
            "category/build",
        ] {
            assert!(skill.has_label(label), "{label} is missing: {skill:?}");
        }

        // The declared nodes are nodes with labels, and an edge from the skill.
        let tool = graph
            .of_kind(NodeKind::Tool)
            .into_iter()
            .next()
            .ok_or("the declared tool must be a node")?;
        assert!(tool.has_label("kind/tool"), "{tool:?}");
        let server = graph
            .of_kind(NodeKind::McpServer)
            .into_iter()
            .next()
            .ok_or("the declared server must be a node")?;
        assert!(server.has_label("transport/stdio"), "{server:?}");
        let permissions = graph.of_kind(NodeKind::Permission);
        assert_eq!(permissions.len(), 2, "{permissions:?}");
        assert!(
            permissions
                .iter()
                .any(|node| node.has_label("capability/fs.read"))
        );
        assert!(
            permissions
                .iter()
                .any(|node| node.has_label("capability/proc.exec"))
        );

        let from = skill.id();
        assert!(graph.has_edge(from, tool.id(), EdgeKind::Provides));
        assert!(graph.has_edge(from, server.id(), EdgeKind::Declares));
        assert_eq!(graph.edges_from(from).len(), 4);
        Ok(())
    }

    #[test]
    fn graph_catalog_order_is_deterministic() -> TestResult {
        // Two fixtures with the same skills written in opposite orders: the
        // graph is the same graph, node for node, and the lines are in name
        // order rather than in directory order.
        let first = temp_dir("graph-order-a");
        let second = temp_dir("graph-order-b");
        let a = first.join("skills");
        let b = second.join("skills");
        for (root, names) in [
            (&a, ["gamma", "alpha", "beta"]),
            (&b, ["beta", "gamma", "alpha"]),
        ] {
            for name in names {
                write_skill(root, name, &manifest(name))?;
            }
        }

        let one = SkillGraph::of(&Catalog::load(&Layers::new().with_workspace(&a))?);
        let two = SkillGraph::of(&Catalog::load(&Layers::new().with_workspace(&b))?);

        let ids = |graph: &SkillGraph| -> Vec<String> {
            graph.nodes().map(|node| node.id().to_string()).collect()
        };
        assert_eq!(ids(&one), ids(&two));
        assert_eq!(ids(&one), ["skill:alpha", "skill:beta", "skill:gamma"]);
        assert_eq!(one.catalog_lines(), two.catalog_lines());
        Ok(())
    }

    #[test]
    fn graph_catalog_queries_by_label() -> TestResult {
        let dir = temp_dir("graph-label-query");
        let project = dir.join("project");
        let global = dir.join("global");
        write_skill(&project, "alpha", &manifest("alpha"))?;
        write_skill(&global, "beta", &manifest("beta"))?;
        let catalog = Catalog::load(&Layers::new().with_project(&project).with_global(&global))?;
        let graph = SkillGraph::of(&catalog);

        let project_skills: Vec<&str> = graph
            .with_label("layer/project")
            .iter()
            .map(|node| node.id().as_str())
            .collect();
        assert_eq!(project_skills, ["skill:alpha"]);
        let global_skills: Vec<&str> = graph
            .with_label("layer/global")
            .iter()
            .map(|node| node.id().as_str())
            .collect();
        assert_eq!(global_skills, ["skill:beta"]);
        assert_eq!(graph.with_label("layer/nowhere").len(), 0);

        // The kind a layer is read from is the catalog's, not a second table.
        assert_eq!(
            catalog.show("alpha").map(Skill::layer),
            Some(Layer::Project)
        );
        assert_eq!(catalog.show("beta").map(Skill::layer), Some(Layer::Global));
        Ok(())
    }

    #[test]
    fn graph_catalog_maps_a_http_server_to_its_transport() -> TestResult {
        let dir = temp_dir("graph-http");
        let root = dir.join("skills");
        let mut body = manifest("notes");
        body.push_str(
            "[[mcp]]\nname = \"vault\"\ntransport = \"http\"\n\
             url = \"https://notes.example/mcp\"\n\
             [permissions]\nnetwork = true\n",
        );
        write_skill(&root, "notes", &body)?;
        let catalog = Catalog::load(&Layers::new().with_workspace(&root))?;
        let graph = SkillGraph::of(&catalog);

        let server = graph
            .of_kind(NodeKind::McpServer)
            .into_iter()
            .next()
            .ok_or("the server must be a node")?;
        assert!(server.has_label("transport/http"), "{server:?}");
        assert_eq!(
            catalog
                .show("notes")
                .map(|skill| skill.mcp()[0].transport()),
            Some(Transport::Http)
        );
        assert!(
            graph
                .of_kind(NodeKind::Permission)
                .iter()
                .any(|node| node.has_label("capability/net.access"))
        );
        Ok(())
    }

    #[test]
    fn graph_catalog_is_empty_for_an_empty_catalog() -> TestResult {
        let graph = SkillGraph::of(&Catalog::load(&Layers::new())?);
        assert!(graph.is_empty());
        assert_eq!(graph.len(), 0);
        assert_eq!(graph.skills().len(), 0);
        assert_eq!(graph.edges().len(), 0);
        Ok(())
    }

    #[test]
    fn graph_catalog_keeps_a_public_auto_skill_visible() -> TestResult {
        let dir = temp_dir("graph-public");
        let root = dir.join("skills");
        let mut body = manifest("triage");
        body = body.replace("visibility = \"internal\"", "visibility = \"public\"");
        body = body.replace("activation = \"manual\"", "activation = \"auto\"");
        body.push_str("triggers = [\"build failed\"]\n");
        write_skill(&root, "triage", &body)?;
        let catalog = Catalog::load(&Layers::new().with_workspace(&root))?;
        let graph = SkillGraph::of(&catalog);

        assert_eq!(
            catalog.show("triage").map(Skill::visibility),
            Some(Visibility::Public)
        );
        assert_eq!(graph.with_label("visibility/public").len(), 1);
        assert_eq!(graph.with_label("activation/auto").len(), 1);
        Ok(())
    }
}
