//! The graph impact set: what a scope's change can reach.
//!
//! Two items with disjoint paths can still collide. If both files are called by
//! one shared consumer, or both are reached by one shared caller, a change to
//! either changes what that consumer sees. The graph already knows the reverse
//! edges; this module turns a scope into the transitive set of nodes that
//! depend on it.
//!
//! # Why a `Subgraph` and not a database
//!
//! `replen-graph` owns the connection, the query plans and the bound. The
//! scheduler does not open the graph database under the marker: it receives one
//! [`Subgraph`], which is already bounded, and reads it.
//! A scheduler that could open a database would have a second source of truth
//! and a second place for a query to be wrong.
//!
//! # Direction, and why the seeds are every matching node
//!
//! [`crate::replen_graph::queries::impact`] walks edges backwards: a node's impact set is
//! everything that reaches it. This module does the same over the subgraph's
//! edges, and it seeds with every node whose `path` matches a scope glob. That
//! includes the file node and the symbols defined in it, because a symbol row
//! carries its file's path. Seeding only the file would stop the walk at the
//! file's outgoing `contains` edges, and the callers of the file's symbols -
//! the nodes that actually break - would never be reached.
//!
//! # Truncation is not silence
//!
//! A subgraph reports whether it was cut. A cut graph cannot prove that two
//! impact sets are disjoint, so an incomplete set conflicts with every other
//! set: see [`ImpactSet::conflict`]. That serializes more work than a complete
//! graph would, which is the only safe direction. A missing node is not
//! evidence that nothing depends on it.

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use crate::replen_graph::{NodeId, Subgraph};
use crate::replen_plan::{Glob, matches};

/// Whether an impact set came from a complete graph.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Completeness {
    /// The graph was complete.
    Complete,
    /// The graph was cut.
    Incomplete,
}

/// What two impact sets have in common.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum ImpactOverlap {
    /// One node both sets reach.
    At(NodeId),
    /// At least one set is incomplete, so the graph cannot prove the sets are
    /// disjoint.
    Unknown,
}

/// The nodes a change can affect, and whether the graph was complete.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct ImpactSet {
    nodes: BTreeSet<NodeId>,
    complete: bool,
}

impl ImpactSet {
    /// The empty, complete set: the graph says nothing depends on this scope.
    #[must_use]
    pub const fn empty() -> Self {
        Self {
            nodes: BTreeSet::new(),
            complete: true,
        }
    }

    /// A set whose graph was cut, and which therefore conflicts with any other
    /// set.
    #[must_use]
    pub const fn unknown() -> Self {
        Self {
            nodes: BTreeSet::new(),
            complete: false,
        }
    }

    /// A set built from explicit nodes.
    #[must_use]
    pub fn new(nodes: impl IntoIterator<Item = NodeId>, completeness: Completeness) -> Self {
        Self {
            nodes: nodes.into_iter().collect(),
            complete: matches!(completeness, Completeness::Complete),
        }
    }

    /// The nodes, in identity order.
    pub fn nodes(&self) -> impl Iterator<Item = &NodeId> {
        self.nodes.iter()
    }

    /// How many nodes the set holds.
    #[must_use]
    pub fn len(&self) -> usize {
        self.nodes.len()
    }

    /// Whether the set holds no nodes.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.nodes.is_empty()
    }

    /// Whether the graph that produced this set was complete.
    #[must_use]
    pub const fn is_complete(&self) -> bool {
        self.complete
    }

    /// Whether one node is in the set.
    #[must_use]
    pub fn contains(&self, node: &NodeId) -> bool {
        self.nodes.contains(node)
    }

    /// What this set shares with another, if anything.
    ///
    /// The intersection is reported at the smallest shared node, so two runs
    /// over the same graph name the same collision. An incomplete set reports
    /// [`ImpactOverlap::Unknown`] even when the known halves are disjoint.
    #[must_use]
    pub fn conflict(&self, other: &Self) -> Option<ImpactOverlap> {
        if let Some(shared) = self.nodes.intersection(&other.nodes).next() {
            return Some(ImpactOverlap::At(shared.clone()));
        }
        if !self.complete || !other.complete {
            return Some(ImpactOverlap::Unknown);
        }
        None
    }
}

/// The reverse edges of a subgraph, indexed for a scope's impact walk.
#[derive(Clone, Debug)]
pub struct ImpactIndex {
    paths: BTreeMap<NodeId, String>,
    incoming: BTreeMap<NodeId, BTreeSet<NodeId>>,
    complete: bool,
}

impl Default for ImpactIndex {
    fn default() -> Self {
        Self::empty()
    }
}

impl ImpactIndex {
    /// An index over no graph. Every impact set is empty and complete.
    #[must_use]
    pub const fn empty() -> Self {
        Self {
            paths: BTreeMap::new(),
            incoming: BTreeMap::new(),
            complete: true,
        }
    }

    /// Index one bounded subgraph.
    ///
    /// Every edge is kept, including the ones this walk does not need, because
    /// a later question about the same index should not need a second pass over
    /// the graph. A node without a path is still an edge endpoint; it simply
    /// cannot be a seed.
    #[must_use]
    pub fn from_subgraph(subgraph: &Subgraph) -> Self {
        let mut paths = BTreeMap::new();
        for node in &subgraph.nodes {
            if let Some(path) = &node.path {
                paths.insert(node.id.clone(), path.clone());
            }
        }
        let mut incoming: BTreeMap<NodeId, BTreeSet<NodeId>> = BTreeMap::new();
        for edge in &subgraph.edges {
            incoming
                .entry(edge.to.clone())
                .or_default()
                .insert(edge.from.clone());
        }
        Self {
            paths,
            incoming,
            complete: !subgraph.summary.cuts.truncated,
        }
    }

    /// Whether the indexed graph was complete.
    #[must_use]
    pub const fn is_complete(&self) -> bool {
        self.complete
    }

    /// The transitive reverse neighbours of every node a scope names.
    ///
    /// The walk is breadth-first over incoming edges and includes the seeds
    /// themselves. It terminates on a cycle because a node enters the set once.
    #[must_use]
    pub fn impact(&self, scope: &[Glob]) -> ImpactSet {
        let mut found: BTreeSet<NodeId> = BTreeSet::new();
        let mut frontier: VecDeque<NodeId> = VecDeque::new();
        for (node, path) in &self.paths {
            if scope.iter().any(|pattern| matches(pattern.as_str(), path))
                && found.insert(node.clone())
            {
                frontier.push_back(node.clone());
            }
        }
        while let Some(node) = frontier.pop_front() {
            let Some(parents) = self.incoming.get(&node) else {
                continue;
            };
            for parent in parents {
                if found.insert(parent.clone()) {
                    frontier.push_back(parent.clone());
                }
            }
        }
        ImpactSet {
            nodes: found,
            complete: self.complete,
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::replen_graph::ProjectKey;
    use crate::replen_graph::api::{EdgeRow, NodeKind, NodeRow, Subgraph, Summary, SummaryCuts};

    use super::*;

    #[test]
    fn an_empty_graph_has_an_empty_complete_impact() {
        let index = ImpactIndex::empty();
        let impact = index.impact(&[glob("crates/a/**")]);
        assert!(impact.is_empty());
        assert!(impact.is_complete());
        assert_eq!(impact.conflict(&ImpactSet::empty()), None);
    }

    #[test]
    fn a_scope_reaches_the_nodes_that_point_at_it() {
        let index = ImpactIndex::from_subgraph(&fixture(Truncation::Complete));
        let impact = index.impact(&[glob("crates/a/**")]);
        assert!(impact.contains(&node("crates/a/src/lib.rs")));
        assert!(impact.contains(&node("crates/core/src/registry.rs")));
        assert!(!impact.contains(&node("crates/b/src/lib.rs")));
        assert!(impact.is_complete());
    }

    #[test]
    fn intersecting_impacts_are_reported_at_the_shared_node() {
        let index = ImpactIndex::from_subgraph(&fixture(Truncation::Complete));
        let left = index.impact(&[glob("crates/a/**")]);
        let right = index.impact(&[glob("crates/b/**")]);
        assert_eq!(
            left.conflict(&right),
            Some(ImpactOverlap::At(node("crates/core/src/registry.rs")))
        );
    }

    #[test]
    fn a_truncated_graph_cannot_prove_two_sets_disjoint() {
        let index = ImpactIndex::from_subgraph(&fixture(Truncation::Truncated));
        let left = index.impact(&[glob("crates/a/**")]);
        let right = index.impact(&[glob("crates/elsewhere/**")]);
        assert!(!left.is_complete());
        assert_eq!(left.conflict(&right), Some(ImpactOverlap::Unknown));
    }

    #[derive(Clone, Copy)]
    enum Truncation {
        Truncated,
        Complete,
    }

    fn fixture(truncation: Truncation) -> Subgraph {
        let a = node("crates/a/src/lib.rs");
        let b = node("crates/b/src/lib.rs");
        let registry = node("crates/core/src/registry.rs");
        let nodes = vec![
            row(a.clone(), "crates/a/src/lib.rs"),
            row(b.clone(), "crates/b/src/lib.rs"),
            row(registry.clone(), "crates/core/src/registry.rs"),
        ];
        let edges = vec![edge(registry.clone(), a), edge(registry, b)];
        Subgraph {
            nodes,
            edges,
            summary: Summary {
                matched: 3,
                returned: 3,
                edges: 2,
                edges_total: 2,
                cuts: SummaryCuts {
                    truncated: matches!(truncation, Truncation::Truncated),
                    ..SummaryCuts::default()
                },
                ..Summary::default()
            },
        }
    }

    fn node(path: &str) -> NodeId {
        let project = match ProjectKey::parse("scheduler") {
            Ok(project) => project,
            Err(error) => panic!("the fixture project should parse: {error}"),
        };
        NodeId::file(&project, path)
    }

    fn row(id: NodeId, path: &str) -> NodeRow {
        NodeRow {
            id,
            kind: NodeKind::File,
            label: path.to_owned(),
            path: Some(path.to_owned()),
            line: None,
            span: None,
            symbols: Some(0),
            visibility: None,
            symbol_kind: None,
            labels: Vec::new(),
            coverage: crate::replen_graph::CoverageStatus::Unknown,
            category: String::from("file"),
        }
    }

    fn edge(from: NodeId, to: NodeId) -> EdgeRow {
        EdgeRow {
            from,
            to,
            kind: String::from("imports"),
            confidence: String::from("resolved"),
            provenance: String::from("tree-sitter"),
        }
    }

    fn glob(text: &str) -> Glob {
        match Glob::parse(text) {
            Ok(glob) => glob,
            Err(error) => panic!("the fixture `{text}` should parse: {error}"),
        }
    }
}
