//! The query model the surfaces share: one filter, one subgraph.
//!
//! The REPL, the TUI, MCP and the canvas exporter need the same question
//! answered in different words: "which nodes match this filter, and which edges
//! join them?" This module is the one answer. A [`GraphQuery`] names a target (the
//! whole workspace, one file, a list of symbols, a category, or a scope
//! closure), the node filters (`kinds`, `labels`, `visibility`, `coverage`,
//! `symbol_kinds`), a [`Budget`] whose depth expands the selection through the
//! graph, and a row cap. [`subgraph`] returns the nodes, the edges between them,
//! and a [`Summary`] that says what the cap and the scan cut.
//!
//! # This is not a second `queries`
//!
//! [`crate::replen_graph::queries`] answers ten specific questions about one symbol -
//! `referrers`, `callers`, `callees`, `imports`, `implementers`, `containment`,
//! `impact`, `path`, `neighbourhood`, `definition` - and the knowledge crate
//! answers them again only by calling those functions. None of them is
//! re-implemented here. `GraphQuery` answers a different question: it selects a
//! *set* of nodes by their attributes and returns the subgraph they induce.
//! There is no existing function that selects by label, visibility or coverage,
//! because those are not one-symbol questions.
//!
//! Depth expansion is the one place the two could drift, so it is delegated
//! rather than copied: the seeds are walked with [`queries::neighbourhood`], the
//! same bounded, cycle-safe walk the `neighbourhood` question uses, and
//! `a_filter_returns_the_same_nodes_as_the_one_hop_walk` asserts the two agree
//! on a fixture. A caller that wants "who calls this symbol" asks
//! [`queries::callers`], not this module; the answer is paged by the same
//! [`Budget`] and carries the same evidence.
//!
//! # What `depth` means
//!
//! [`GraphQuery::budget`] is a [`Budget`], and its depth counts hops from the
//! selection. `Budget::walk(2, limit)` is the selected nodes **and** the nodes
//! one edge away. [`GraphQuery::plain`] does not walk at all, and its envelope
//! reports depth zero: the canvas export is a lens over the selection rather
//! than a walk from it. A depth or limit the budget was not built for is
//! clamped and [`SummaryCuts::clamped`] says so.
//!
//! Expansion follows every edge kind in both directions, exactly as
//! `neighbourhood` does. The node filters apply to the reached nodes too, so a
//! `visibility = public` filter shows public symbols and never the private ones
//! a walk passes through to find them.
//!
//! # Labels and coverage
//!
//! A node's labels come from `node_labels`; a filter listing several labels
//! matches a node carrying **any** of them. Coverage is the worst status of the
//! claims that reach a node: a symbol's own claims, a file's exact path claim
//! plus the claims on every symbol it defines, and a note's own claims. No
//! claims is [`CoverageStatus::Unknown`], never `Fresh`: "no claim" is a gap and
//! not a clean bill of health, which is the same rule the coverage compiler
//! states.
//!
//! # Determinism
//!
//! Nodes are ordered by kind (`file`, then `symbol`, then `note`), then project
//! and path, then line, then identity. Edges are ordered by source identity,
//! destination identity, kind, confidence and provenance. Labels are sorted.
//! Two runs over the same graph return the same rows in the same order; the
//! tests run every query twice.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fmt::Write as _;

use rusqlite::{Connection, OptionalExtension, params, params_from_iter};
use serde::Serialize;

use crate::replen_graph::error::GraphError;
use crate::replen_graph::model::{
    Confidence, CoverageStatus, EdgeKind, ProjectKey, Provenance, SymbolKind, SymbolRef, Visibility,
};
use crate::replen_graph::queries::{self, Budget};

/// The most nodes one query will read from one table before the scan is capped.
///
/// The graph is stated to hold a hundred thousand nodes; twice that is a graph
/// the query answers by refusing to pretend it read it all. A cap is not a
/// budget the caller can raise: it protects the process from a table that grew
/// past the design, and [`SummaryCaps::scan_capped`] is how the caller learns it
/// did.
pub const MAX_SCAN: usize = 200_000;

/// The most symbols a depth walk expands from before it says it cut seeds.
///
/// Each seed is one bounded [`queries::neighbourhood`] call. A filter that
/// selects a hundred thousand symbols and then asks for depth eight is not a
/// question a person asked; it is a query that should be narrowed. The first
/// [`MAX_SEEDS`] seeds in identity order are walked, and
/// [`SummaryCaps::roots_capped`] says the rest were not.
pub const MAX_SEEDS: usize = 1_000;

/// The most edges a subgraph carries before it reports a cut.
pub const MAX_EDGES: usize = 100_000;

/// Which sort of node a row is.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum NodeKind {
    /// A file the graph indexed.
    File,
    /// A definition the graph holds.
    Symbol,
    /// A note in the vault.
    Note,
}

impl NodeKind {
    /// Every node kind, in the order the map offers them.
    pub const ALL: [Self; 3] = [Self::File, Self::Symbol, Self::Note];

    /// The text stored and sent on the wire.
    #[must_use]
    pub const fn tag(self) -> &'static str {
        match self {
            Self::File => "file",
            Self::Symbol => "symbol",
            Self::Note => "note",
        }
    }

    /// Read the tag back.
    ///
    /// # Errors
    ///
    /// [`GraphError::Vocabulary`] when `text` is not `file`, `symbol` or
    /// `note`.
    pub fn parse(text: &str) -> Result<Self, GraphError> {
        match text {
            "file" => Ok(Self::File),
            "symbol" => Ok(Self::Symbol),
            "note" => Ok(Self::Note),
            other => Err(GraphError::Vocabulary {
                field: "NodeKind",
                found: other.to_owned(),
            }),
        }
    }

    /// The order this kind is drawn in, and the first key of a node's order.
    #[must_use]
    const fn rank(self) -> u8 {
        match self {
            Self::File => 0,
            Self::Symbol => 1,
            Self::Note => 2,
        }
    }
}

impl core::fmt::Display for NodeKind {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str(self.tag())
    }
}

/// A node identity in one string, stable across a rebuild.
///
/// Row ids are not identity: a rebuild renumbers them. The string is the
/// logical identity - `symbol:<project>:<key>`, `file:<project>:<path>` or
/// `note:<path>` - so a canvas id, a test assertion and a client cache key all
/// survive a rebuild. It is opaque to consumers: the prefixes are documented
/// here for the reader, but nothing should parse them.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Debug, Serialize)]
pub struct NodeId(String);

impl NodeId {
    /// The identity of a symbol.
    #[must_use]
    pub fn symbol(symbol: &SymbolRef) -> Self {
        Self(format!("symbol:{symbol}"))
    }

    /// The identity of a file.
    #[must_use]
    pub fn file(project: &ProjectKey, path: &str) -> Self {
        Self(format!("file:{project}:{path}"))
    }

    /// The identity of a note.
    #[must_use]
    pub fn note(path: &str) -> Self {
        Self(format!("note:{path}"))
    }

    /// Read an identity back into the parts the graph can look up.
    ///
    /// The prefixes are the three this module writes; a string of any other
    /// shape is [`GraphError::Vocabulary`], because a client that names a node
    /// the graph cannot look up must learn that rather than receive a miss.
    /// The key and the note path may contain colons, so only the first colon
    /// after the prefix is a separator.
    ///
    /// # Errors
    ///
    /// [`GraphError::Vocabulary`] when the prefix is not one of the three this
    /// module writes, [`GraphError::Empty`] when a file or note path is empty,
    /// and [`GraphError::InvalidSlug`] or [`GraphError::Empty`] when the
    /// project or symbol key does not parse.
    pub fn ident(&self) -> Result<NodeIdent, GraphError> {
        let (prefix, rest) = self
            .0
            .split_once(':')
            .ok_or_else(|| GraphError::Vocabulary {
                field: "NodeId",
                found: self.0.clone(),
            })?;
        match prefix {
            "symbol" => {
                let (project, key) =
                    rest.split_once(':').ok_or_else(|| GraphError::Vocabulary {
                        field: "NodeId",
                        found: self.0.clone(),
                    })?;
                let project = ProjectKey::parse(project)?;
                Ok(NodeIdent::Symbol(SymbolRef::new(&project, key)?))
            }
            "file" => {
                let (project, path) =
                    rest.split_once(':').ok_or_else(|| GraphError::Vocabulary {
                        field: "NodeId",
                        found: self.0.clone(),
                    })?;
                if path.is_empty() {
                    return Err(GraphError::Empty { field: "file path" });
                }
                Ok(NodeIdent::File {
                    project: ProjectKey::parse(project)?,
                    path: path.to_owned(),
                })
            }
            "note" => {
                if rest.is_empty() {
                    return Err(GraphError::Empty { field: "note path" });
                }
                Ok(NodeIdent::Note {
                    path: rest.to_owned(),
                })
            }
            other => Err(GraphError::Vocabulary {
                field: "NodeId",
                found: other.to_owned(),
            }),
        }
    }

    /// Read an identity a client sent, refusing a shape the graph cannot look
    /// up.
    ///
    /// # Errors
    ///
    /// As [`NodeId::ident`].
    pub fn parse(text: &str) -> Result<Self, GraphError> {
        let id = Self(text.to_owned());
        id.ident()?;
        Ok(id)
    }

    /// The string, for a consumer that has to store it.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// What a [`NodeId`] names, resolved to the keys the database indexes.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum NodeIdent {
    /// A definition.
    Symbol(SymbolRef),
    /// One file of one project.
    File {
        /// The project the file belongs to.
        project: ProjectKey,
        /// The project-relative path.
        path: String,
    },
    /// One note of the vault.
    Note {
        /// The vault-relative path.
        path: String,
    },
}

impl core::fmt::Display for NodeId {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str(&self.0)
    }
}

/// What a query is about, before filters narrow it.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Target {
    /// Every file, symbol and note the graph holds.
    Workspace,
    /// One file, the symbols it defines, and the notes that document it.
    File {
        /// The project the file belongs to.
        project: ProjectKey,
        /// The project-relative path.
        path: String,
    },
    /// Exactly these symbols.
    Roots(Vec<SymbolRef>),
    /// Exactly these nodes, of any kind.
    ///
    /// The map's node panel asks for one node and its ego; this is the
    /// selection that names identities rather than a filter, and it is the
    /// only target that can name a note without scanning the workspace.
    Ids(Vec<NodeId>),
    /// One semantic cluster: the nodes whose category is `key`.
    ///
    /// A category is the map's cluster key, the same one
    /// [`NodeRow::category`] carries: a `category/<slug>` label when the node
    /// has one, otherwise the first directory of its path (`crates/<name>` for
    /// a crate). The selection is pushed into SQL, so a cluster of a hundred
    /// thousand nodes still reads only the page the budget asks for.
    Category {
        /// The category, as [`NodeRow::category`] spells it.
        key: String,
    },
    /// Every node whose path matches one of these scope globs, and every node
    /// that reaches one of them through an incoming edge.
    ///
    /// This is the query the coordinator's graph-impact bridge asks: an item
    /// declares the paths it will touch, and the impact set is the reverse
    /// closure of those paths - the callers, importers and notes that would
    /// see the change. The glob grammar is the plan's: `/`-separated segments,
    /// `*`, `?`, `[abc]` and `**`.
    ///
    /// The closure is a walk, not a page: [`ScopeClosure::closure`] says
    /// whether every node that reaches a seed is present. A truncated closure
    /// is `unknown`, never "nothing reaches this scope".
    Scope {
        /// The declared scope globs, in file order.
        globs: Vec<String>,
    },
}

/// One filter language over the graph.
///
/// Empty vectors mean "no filter on that attribute", not "match nothing". A
/// filter on an attribute a node kind does not have excludes that kind: a
/// `symbol_kinds` or `visibility` filter can never match a file or a note,
/// because neither has the column.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct GraphQuery {
    /// What the query starts from.
    pub target: Target,
    /// Node kinds to keep; empty keeps all three.
    pub kinds: Vec<NodeKind>,
    /// Symbol kinds to keep; empty keeps every kind. Non-symbol nodes have no
    /// symbol kind and are excluded when this is non-empty.
    pub symbol_kinds: Vec<SymbolKind>,
    /// Labels to match, any of; empty matches every label state.
    pub labels: Vec<String>,
    /// Symbol visibilities to keep; non-symbol nodes are excluded when this is
    /// non-empty.
    pub visibility: Vec<Visibility>,
    /// Coverage statuses to keep; empty keeps every status.
    pub coverage: Vec<CoverageStatus>,
    /// Categories to keep; empty keeps every category.
    ///
    /// The map's L1 asks for one cluster; a client that wants several names
    /// them. The filter is the same [`NodeRow::category`] value, not a second
    /// semantic key.
    pub categories: Vec<String>,
    /// The depth and row cap.
    pub budget: Budget,
    /// Whether depth expands the selection through the graph.
    ///
    /// `false` is the lens: exactly the nodes the filter selects. `true` walks
    /// [`GraphQuery::budget`]'s depth with [`queries::neighbourhood`]. One field
    /// rather than two because "depth two, do not walk" is a contradiction with
    /// no reader.
    pub expand: bool,
}

impl GraphQuery {
    /// A selection over the whole workspace.
    #[must_use]
    pub fn workspace(limit: usize) -> Self {
        Self::plain(Target::Workspace, limit)
    }

    /// One file, the symbols it defines and the notes that document it.
    #[must_use]
    pub fn file(project: ProjectKey, path: impl Into<String>, limit: usize) -> Self {
        Self::plain(
            Target::File {
                project,
                path: path.into(),
            },
            limit,
        )
    }

    /// Exactly these symbols.
    #[must_use]
    pub fn roots(symbols: Vec<SymbolRef>, limit: usize) -> Self {
        Self::plain(Target::Roots(symbols), limit)
    }

    /// Exactly these nodes, of any kind.
    #[must_use]
    pub fn ids(ids: Vec<NodeId>, limit: usize) -> Self {
        Self::plain(Target::Ids(ids), limit)
    }

    /// One semantic cluster: the nodes whose category is `key`.
    ///
    /// This is the map's L1 selection. It is a target rather than a label
    /// filter because a category is derived from a label or a path and is not
    /// itself a label; [`GraphQuery::categories`] is the filter form for a
    /// client that has already named the categories it wants.
    #[must_use]
    pub fn cluster(key: impl Into<String>, limit: usize) -> Self {
        Self::plain(Target::Category { key: key.into() }, limit)
    }

    /// One category: the nodes carrying `category/<slug>`.
    ///
    /// The label registry calls this facet `category`; a canvas export names
    /// the slug and gets every node a human or a rule put in it.
    #[must_use]
    pub fn category(category: &str, limit: usize) -> Self {
        Self::workspace(limit).labels(vec![format!("category/{category}")])
    }

    /// The reverse closure of every node a set of scope globs names.
    ///
    /// The selection is every file, symbol and note whose path matches any
    /// glob, plus every node that reaches one of them through an incoming
    /// edge. The walk is transitive and cycle-safe, and [`scope_subgraph`]
    /// returns its completeness as a [`Closure`]. A scope target is already an
    /// expansion, so [`GraphQuery::expanding`] does not add a second walk.
    #[must_use]
    pub fn scope(globs: Vec<String>, limit: usize) -> Self {
        Self::plain(Target::Scope { globs }, limit)
    }

    /// The coverage gap set: nodes whose claims are stale or orphaned.
    ///
    /// `Unknown` is deliberately not a gap: a node with no claim is undocumented,
    /// which is a different question from a claim that moved away.
    #[must_use]
    pub fn coverage_gaps(limit: usize) -> Self {
        Self::workspace(limit).coverage(vec![CoverageStatus::Stale, CoverageStatus::Orphaned])
    }

    /// A selection that is not expanded through the graph.
    ///
    /// The budget is one hop so its `limit` and `clamped` are the ones a
    /// [`Budget`] would carry; no walk runs, and the envelope reports depth
    /// zero because that is the depth it really used.
    #[must_use]
    pub fn plain(target: Target, limit: usize) -> Self {
        Self {
            target,
            kinds: Vec::new(),
            symbol_kinds: Vec::new(),
            labels: Vec::new(),
            visibility: Vec::new(),
            coverage: Vec::new(),
            categories: Vec::new(),
            budget: Budget::hops(limit),
            expand: false,
        }
    }

    /// Walk `depth` hops from the selection.
    #[must_use]
    pub fn expanding(mut self, depth: u32) -> Self {
        self.budget = Budget::walk(depth, self.budget.limit());
        self.expand = true;
        self
    }

    /// Keep one node kind.
    #[must_use]
    pub fn only(mut self, kind: NodeKind) -> Self {
        self.kinds = vec![kind];
        self
    }

    /// Keep these node kinds.
    #[must_use]
    pub fn kinds(mut self, kinds: Vec<NodeKind>) -> Self {
        self.kinds = kinds;
        self
    }

    /// Keep these symbol kinds.
    #[must_use]
    pub fn symbol_kinds(mut self, kinds: Vec<SymbolKind>) -> Self {
        self.symbol_kinds = kinds;
        self
    }

    /// Keep nodes carrying any of these labels.
    #[must_use]
    pub fn labels(mut self, labels: Vec<String>) -> Self {
        self.labels = labels;
        self
    }

    /// Keep these visibilities.
    #[must_use]
    pub fn visibility(mut self, visibility: Vec<Visibility>) -> Self {
        self.visibility = visibility;
        self
    }

    /// Keep these coverage statuses.
    #[must_use]
    pub fn coverage(mut self, coverage: Vec<CoverageStatus>) -> Self {
        self.coverage = coverage;
        self
    }

    /// Keep these categories, any of; empty keeps every category.
    #[must_use]
    pub fn categories(mut self, categories: Vec<String>) -> Self {
        self.categories = categories;
        self
    }

    /// Change the row cap, clamped by [`Budget`].
    #[must_use]
    pub fn limit(mut self, limit: usize) -> Self {
        self.budget = Budget::walk(self.budget.depth(), limit);
        self
    }
}

/// One node the query selected.
///
/// The field names are the wire shape: a client receives `nodes` as an array of
/// these objects and the TUI draws them without a second selection pass.
#[derive(Clone, PartialEq, Eq, Debug, Serialize)]
pub struct NodeRow {
    /// The stable logical identity.
    pub id: NodeId,
    /// Which sort of node this is.
    pub kind: NodeKind,
    /// What a human calls it: `human_key`, the file path or the note title.
    pub label: String,
    /// The source path, the file path or the note path, when there is one.
    pub path: Option<String>,
    /// The first line, for a symbol; `None` for a file or a note.
    pub line: Option<u32>,
    /// The symbol's declaration span in lines; a file's furthest symbol line;
    /// `None` for a note.
    pub span: Option<u64>,
    /// How many symbols a file defines; `None` on a symbol or a note.
    pub symbols: Option<u64>,
    /// A symbol's visibility; `None` on a file or a note.
    pub visibility: Option<Visibility>,
    /// A symbol's kind; `None` on a file or a note.
    pub symbol_kind: Option<SymbolKind>,
    /// Every label attached to the node, sorted.
    pub labels: Vec<String>,
    /// The worst coverage status of the claims that reach the node.
    pub coverage: CoverageStatus,
    /// The group a canvas and a treemap put the node in.
    pub category: String,
}

/// One edge between two selected nodes.
///
/// `kind` is the stored tag. The ten graph kinds keep their own tags; a
/// document edge - a note that links or claims a symbol or a file - has the tag
/// `documents`, which is this module's and not [`EdgeKind`]'s. A consumer that
/// draws only call and import edges matches on the tag and ignores the rest;
/// the row still carries them so a second query is not needed to find out what
/// was left out.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Debug, Serialize)]
pub struct EdgeRow {
    /// The source node.
    pub from: NodeId,
    /// The destination node.
    pub to: NodeId,
    /// `calls`, `imports`, `documents`, or another [`EdgeKind`] tag.
    pub kind: String,
    /// The trust of a graph edge; `resolved` for a document link.
    pub confidence: String,
    /// The tier that produced a graph edge; `vault` for a document link.
    pub provenance: String,
}

/// Whether a [`Target::Scope`] query returned the whole reverse closure.
///
/// A caller must not read a raw boolean here: a closure that hit its budget is
/// `Truncated`, and a truncated closure is `unknown` territory - a node that
/// reaches the scope may be missing, so "the sets are disjoint" is not a fact
/// the graph can support. `NotAsked` keeps every other target from claiming a
/// closure it never computed.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Closure {
    /// The query did not ask for a reverse closure.
    #[default]
    NotAsked,
    /// Every node that reaches a seed is in the answer's nodes.
    Complete,
    /// The walk hit the row budget before it ran out of graph.
    Truncated,
}

impl Closure {
    /// Whether the closure covered every node that reaches a seed.
    #[must_use]
    pub const fn is_complete(self) -> bool {
        matches!(self, Self::Complete)
    }

    /// Whether the walk stopped at its budget.
    #[must_use]
    pub const fn is_truncated(self) -> bool {
        matches!(self, Self::Truncated)
    }

    /// The wire word.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::NotAsked => "not_asked",
            Self::Complete => "complete",
            Self::Truncated => "truncated",
        }
    }
}

/// What the query returned and what it cut.
///
/// Every field is measured, not hoped: `matched` is counted before the cap,
/// `edges_total` before the edge cap, `scan_capped` is a scan that reached
/// [`MAX_SCAN`], and `roots_capped` is a walk that reached [`MAX_SEEDS`].
// The bools are the wire shape, and `replen-canvas` constructs them by name:
// grouping them would break the public Rust API without changing the JSON.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Serialize)]
pub struct Summary {
    /// The depth the envelope reports: zero for a plain selection, the
    /// budget's depth for an expanding query.
    pub depth: u32,
    /// The row cap that was applied.
    pub limit: usize,
    /// How many nodes matched before the cap.
    pub matched: usize,
    /// How many nodes are in [`Subgraph::nodes`].
    pub returned: usize,
    /// How many edges are in [`Subgraph::edges`].
    pub edges: usize,
    /// How many edges the selection induced, counted before [`MAX_EDGES`].
    pub edges_total: usize,
    /// The cuts the answer carries.
    #[serde(flatten)]
    pub cuts: SummaryCuts,
    /// The caps the answer reached.
    #[serde(flatten)]
    pub caps: SummaryCaps,
}

/// The cuts one query answer carries.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Serialize)]
pub struct SummaryCuts {
    /// Whether rows, edges, seeds, the scan or a walk were cut.
    pub truncated: bool,
    /// Whether the caller's depth or limit was clamped to what this crate will
    /// run.
    pub clamped: bool,
}

/// The caps one query answer reached.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Serialize)]
pub struct SummaryCaps {
    /// Whether the candidate scan reached [`MAX_SCAN`].
    pub scan_capped: bool,
    /// Whether the walk seed set reached [`MAX_SEEDS`].
    pub roots_capped: bool,
}

/// The nodes a filter selects, the edges they induce, and the envelope.
#[derive(Clone, PartialEq, Eq, Debug, Serialize)]
pub struct Subgraph {
    /// The selected nodes, in the module's stated order.
    pub nodes: Vec<NodeRow>,
    /// The induced edges, in the module's stated order.
    pub edges: Vec<EdgeRow>,
    /// What was cut, and how much there was before the cut.
    pub summary: Summary,
}

/// The raw row id behind a candidate: the key an edge or a link stores.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum RawId {
    Symbol(i64),
    File(i64),
    Note(i64),
}

/// One node while it is being selected, before it becomes a [`NodeRow`].
#[derive(Clone)]
struct Candidate {
    id: NodeId,
    kind: NodeKind,
    raw: RawId,
    project: Option<String>,
    symbol: Option<SymbolRef>,
    label: String,
    path: Option<String>,
    line: Option<u32>,
    span: Option<u64>,
    symbols: Option<u64>,
    visibility: Option<Visibility>,
    symbol_kind: Option<SymbolKind>,
    labels: Vec<String>,
    coverage: CoverageStatus,
    category: String,
}

impl Candidate {
    fn row(&self) -> NodeRow {
        NodeRow {
            id: self.id.clone(),
            kind: self.kind,
            label: self.label.clone(),
            path: self.path.clone(),
            line: self.line,
            span: self.span,
            symbols: self.symbols,
            visibility: self.visibility,
            symbol_kind: self.symbol_kind,
            labels: self.labels.clone(),
            coverage: self.coverage,
            category: self.category.clone(),
        }
    }

    /// The order the module header states: kind, project, path, line, identity.
    ///
    /// The SQL each table is read with orders by the same keys, so the bounded
    /// workspace path can take a per-table prefix and still return the global
    /// first page rather than a table-local one.
    fn sort_key(&self) -> (u8, String, String, u32, String) {
        (
            self.kind.rank(),
            self.project.clone().unwrap_or_default(),
            self.path.clone().unwrap_or_default(),
            self.line.unwrap_or(0),
            self.id.0.clone(),
        )
    }
}

/// Select the nodes a filter names, and the edges between them.
///
/// # Errors
///
/// [`GraphError::UnknownFile`] when a [`Target::File`] names a file the graph
/// does not hold, [`GraphError::UnknownSymbol`] when a [`Target::Roots`] names a
/// symbol it does not hold, and [`GraphError::Sqlite`] when a statement fails.
/// A filter that matches nothing is an empty [`Subgraph`], not an error: "no
/// node carries this label" is a graph fact.
pub fn subgraph(conn: &Connection, query: &GraphQuery) -> Result<Subgraph, GraphError> {
    Ok(subgraph_parts(conn, query)?.0)
}

/// The selection plus the closure fact, for the caller that asked for one.
///
/// [`subgraph`] discards the closure because every other target has
/// [`Closure::NotAsked`]; [`scope_subgraph`] keeps it.
/// Walk from the selection's symbols and add every reached node.
///
/// Expansion seeds are the symbols the target names or defines, before the
/// attribute filters: a file selection walks from what the file defines even
/// when the visible set is narrowed to files. What is *shown* is filtered by
/// the caller, reached nodes included. Returns whether the seed set was capped
/// and whether a walk was cut.
fn expand_candidates(
    conn: &Connection,
    query: &GraphQuery,
    candidates: &mut Vec<Candidate>,
    labels: &HashMap<(&'static str, i64), Vec<String>>,
    coverage: &CoverageMaps,
) -> Result<(bool, bool), GraphError> {
    let mut seeds: Vec<SymbolRef> = candidates
        .iter()
        .filter_map(|candidate| candidate.symbol.clone())
        .collect();
    seeds.sort();
    seeds.dedup();
    if query.budget.depth() <= 1 {
        return Ok((false, false));
    }
    let roots_capped = if seeds.len() > MAX_SEEDS {
        seeds.truncate(MAX_SEEDS);
        true
    } else {
        false
    };
    let hops = query.budget.depth() - 1;
    let mut walk_cut = false;
    let mut reached = BTreeSet::new();
    for seed in &seeds {
        let answer = queries::neighbourhood(conn, seed, Budget::walk(hops, query.budget.limit()))?;
        walk_cut |= answer.envelope.truncated;
        for row in answer.rows {
            reached.insert(row.symbol);
        }
    }
    let known: BTreeSet<SymbolRef> = candidates
        .iter()
        .filter_map(|candidate| candidate.symbol.clone())
        .collect();
    for symbol in reached {
        if known.contains(&symbol) {
            continue;
        }
        let mut candidate = load_symbol(conn, &symbol)?;
        enrich(&mut candidate, labels, coverage);
        candidates.push(candidate);
    }
    Ok((roots_capped, walk_cut))
}

fn subgraph_parts(
    conn: &Connection,
    query: &GraphQuery,
) -> Result<(Subgraph, Closure), GraphError> {
    // A plain, unfiltered workspace selection is the canvas lens and the
    // hundred-thousand-node case. It can push the row cap into SQL and count
    // the matches separately, because every row passes the filters; a query
    // that filters after loading must see every candidate and takes the slow
    // path instead. A cluster target always pushes its category and filters
    // into SQL: the map's L1 must never read the workspace to draw one group.
    let (mut candidates, scan_capped, matched_early, closure) = match &query.target {
        Target::Category { key } => {
            let (candidates, scan_capped, matched) = load_category(conn, query, key)?;
            (candidates, scan_capped, Some(matched), Closure::NotAsked)
        }
        Target::Scope { globs } => {
            let (candidates, scan_capped, closure) = load_scope(conn, query.budget.limit(), globs)?;
            (candidates, scan_capped, None, closure)
        }
        _ if unbounded_workspace(query) => {
            let (candidates, scan_capped, matched) = load_bounded(conn, query.budget.limit())?;
            (candidates, scan_capped, matched, Closure::NotAsked)
        }
        target => {
            let (candidates, scan_capped) = load(conn, target)?;
            (candidates, scan_capped, None, Closure::NotAsked)
        }
    };
    let labels = labels_by_node(conn)?;
    let coverage = CoverageMaps::load(conn)?;
    for candidate in &mut candidates {
        enrich(candidate, &labels, &coverage);
    }

    // A scope target is its own expansion: the reverse closure already walked
    // the edges and reports its completeness. `expanding` on one would add a
    // second, bidirectional walk that the impact question never asks for.
    let expands = query.expand && !matches!(query.target, Target::Scope { .. });
    let (roots_capped, walk_cut) = if expands {
        expand_candidates(conn, query, &mut candidates, &labels, &coverage)?
    } else {
        (false, false)
    };
    candidates.retain(|candidate| matches(candidate, query));
    candidates.sort_by_key(Candidate::sort_key);
    candidates.dedup_by(|left, right| left.id == right.id);

    // An expanding query's matched count includes the nodes the walk reached.
    // `matched_early` is the pre-walk page the bounded loaders counted; using
    // it here would cap the walk at the selection's own size and silently drop
    // every reached node.
    let matched = if expands {
        candidates.len()
    } else {
        matched_early.unwrap_or(candidates.len())
    };
    let returned = matched.min(query.budget.limit());
    candidates.truncate(returned);
    let nodes: Vec<NodeRow> = candidates.iter().map(Candidate::row).collect();

    let symbol_ids: BTreeMap<i64, NodeId> = candidates
        .iter()
        .filter_map(|candidate| match candidate.raw {
            RawId::Symbol(id) => Some((id, candidate.id.clone())),
            _ => None,
        })
        .collect();
    let (graph_edges, graph_total) = edges_between(conn, &symbol_ids)?;
    let document = document_edges(conn, &candidates)?;
    let edges_total = graph_total + document.len();
    let mut edges = graph_edges;
    edges.extend(document);
    edges.sort();
    let edges_cut = edges.len() > MAX_EDGES;
    edges.truncate(MAX_EDGES);

    let truncated = matched > returned
        || scan_capped
        || roots_capped
        || walk_cut
        || edges_cut
        || edges.len() < edges_total
        || closure.is_truncated();
    let edge_count = edges.len();
    Ok((
        Subgraph {
            nodes,
            edges,
            summary: Summary {
                depth: if expands { query.budget.depth() } else { 0 },
                limit: query.budget.limit(),
                matched,
                returned,
                edges: edge_count,
                edges_total,
                cuts: SummaryCuts {
                    truncated,
                    clamped: query.budget.clamped(),
                },
                caps: SummaryCaps {
                    scan_capped,
                    roots_capped,
                },
            },
        },
        closure,
    ))
}

/// The tag [`EdgeRow::kind`] carries for a document link.
pub const DOCUMENTS: &str = "documents";

// ----------------------------------------------------------- the graph fact

/// The display kind the daemon sends and the TUI draws.
///
/// It is a **client-rendered** display kind, not one of the kernel's closed
/// `DISPLAY_KINDS`: a cell cannot produce a subgraph, because the Python
/// runtime has no graph query, and the daemon is the producer. The TUI's
/// `is_known_display` already accepts it from `replen_tui::feed::RENDERED_KINDS`,
/// so no mirrored list moves. This crate does not depend on the client; the
/// path is named here because that is where the half lives.
pub const DISPLAY_KIND: &str = "graph_view";

/// The `topic` member a display `note` carries when the workspace graph could
/// not be read.
///
/// The daemon sends the failure as a `note` (the display channel's text escape
/// hatch) rather than failing a session whose derived index is corrupt. The
/// TUI's graph pane matches this member and the note's `origin: daemon` marker
/// and draws the note as the pane's unreadable-graph state. The turn relay
/// strips `origin` from a cell's display fact, so a cell cannot forge the note;
/// a note without the marker belongs to the transcript and not to the pane.
pub const ERROR_TOPIC: &str = "graph";

/// The `topic` member a display `note` carries when the workspace graph fact
/// is too large for the reader's frame bound.
///
/// The daemon measures the serialized fact and sends this note instead of an
/// event every client would refuse to read. The graph pane draws the note as
/// its too-large state; it matches `origin: daemon` as well, because the turn
/// relay strips that marker from a cell's fact. A note without this topic is
/// the transcript's.
pub const TOO_LARGE_TOPIC: &str = "graph_too_large";

/// The most nodes one workspace graph fact carries.
///
/// The number is a **row cap**, not a scan cap: the query still reads the
/// first page in the API's order and reports how many nodes matched in
/// [`Summary::matched`], with [`SummaryCuts::truncated`] set when the selection
/// was larger. A thousand nodes is already far past what one pane draws - the
/// TUI aggregates above its own 120.
///
/// The **byte** bound is a separate decision. The daemon measures the
/// serialized fact against its frame budget and, when a pathological label or
/// path makes it too large, publishes a `note` instead of a frame every client
/// would refuse to read; it never logs an oversized event for every client to
/// fail on. The capped-frame test measures an ordinary full page against the
/// protocol's 1 MiB read bound. A refused hub publish is a third, unrelated
/// failure: the daemon publishes the fact best-effort, because `session.created`
/// is already in the log and a drawing must not fail the session.
///
/// The canvas exporter keeps its own smaller drawing cap
/// (`crate::replen_canvas::MAX_NODES`); both are lenses over the same [`Subgraph`].
pub const WORKSPACE_LIMIT: usize = 1_000;

/// Answer the workspace graph query for one open graph.
///
/// This is the one producer of the fact the TUI draws. It is deliberately a
/// thin call into [`subgraph`] with [`GraphQuery::workspace`]: the daemon
/// hands it the graph it already opened, and the query model does the
/// selection, the cap and the edge page. A workspace lens has depth zero
/// because the selection is every node; expanding a selection that already
/// contains everything adds no node, so [`Summary::depth`] reports the depth
/// the query really used rather than a number that looks like a walk.
///
/// # Errors
///
/// Whatever [`subgraph`] returns: a SQLite failure, or a candidate row whose
/// stored vocabulary no longer parses.
pub fn workspace_subgraph(
    graph: &crate::replen_graph::graph::Graph,
    limit: usize,
) -> Result<Subgraph, GraphError> {
    subgraph(graph.connection(), &GraphQuery::workspace(limit))
}

/// One scope-seeded reverse closure and its completeness fact.
///
/// The subgraph alone cannot say whether the walk ran out of graph or out of
/// budget: [`SummaryCuts::truncated`] is shared with edge and scan caps. This type
/// carries the answer as a [`Closure`], so a caller that needs to prove two
/// scopes disjoint matches on a typed fact instead of interpreting a boolean.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct ScopeClosure {
    /// The seeds, the nodes that reach them, and the edges between them.
    pub subgraph: Subgraph,
    /// Whether the reverse walk covered every node that reaches a seed.
    pub closure: Closure,
}

/// Answer a scope-seeded reverse closure over one open graph.
///
/// The callers to prefer are the coordinator's graph-impact bridge and a test
/// that already holds a read-only connection. The query is the same one
/// [`GraphQuery::scope`] names; this function supplies the target and keeps the
/// closure fact. [`Closure::Complete`] means every node that reaches a declared
/// scope is in [`ScopeClosure::subgraph`]'s nodes, and [`Closure::Truncated`]
/// means the budget cut the walk.
///
/// # Errors
///
/// Whatever [`subgraph`] returns: a SQLite failure, or a candidate row whose
/// stored vocabulary no longer parses.
pub fn scope_subgraph(
    conn: &Connection,
    globs: &[String],
    limit: usize,
) -> Result<ScopeClosure, GraphError> {
    let (subgraph, closure) = subgraph_parts(conn, &GraphQuery::scope(globs.to_vec(), limit))?;
    Ok(ScopeClosure { subgraph, closure })
}

/// Whether the graph holds any node at all.
///
/// A graph file can exist and hold no row: the indexer ran and wrote nothing.
/// That is [`Closure`]-independent - a scope can match nothing in a non-empty
/// graph and be complete - so the bridge asks this once instead of reading a
/// scope's empty page as an empty graph.
///
/// # Errors
///
/// [`GraphError::Sqlite`] when the statement fails.
pub fn is_empty(conn: &Connection) -> Result<bool, GraphError> {
    let any: i64 = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM symbols) \
                OR EXISTS(SELECT 1 FROM files) \
                OR EXISTS(SELECT 1 FROM notes)",
        [],
        |row| row.get(0),
    )?;
    Ok(any == 0)
}

fn enrich(
    candidate: &mut Candidate,
    labels: &HashMap<(&'static str, i64), Vec<String>>,
    coverage: &CoverageMaps,
) {
    let key = (candidate.kind.tag(), raw_key(candidate.raw));
    candidate.labels = labels.get(&key).cloned().unwrap_or_default();
    candidate.coverage = coverage.of(candidate);
    candidate.category = category_of(candidate.path.as_deref(), &candidate.labels);
}

const fn raw_key(raw: RawId) -> i64 {
    match raw {
        RawId::Symbol(id) | RawId::File(id) | RawId::Note(id) => id,
    }
}

fn matches(candidate: &Candidate, query: &GraphQuery) -> bool {
    (query.kinds.is_empty() || query.kinds.contains(&candidate.kind))
        && (query.symbol_kinds.is_empty()
            || candidate
                .symbol_kind
                .is_some_and(|kind| query.symbol_kinds.contains(&kind)))
        && (query.visibility.is_empty()
            || candidate
                .visibility
                .is_some_and(|visibility| query.visibility.contains(&visibility)))
        && (query.labels.is_empty()
            || query
                .labels
                .iter()
                .any(|label| candidate.labels.contains(label)))
        && (query.coverage.is_empty() || query.coverage.contains(&candidate.coverage))
        && (query.categories.is_empty() || query.categories.contains(&candidate.category))
}

fn worse(left: CoverageStatus, right: CoverageStatus) -> CoverageStatus {
    let rank = |status| match status {
        CoverageStatus::Fresh => 0,
        CoverageStatus::Unknown => 1,
        CoverageStatus::Stale => 2,
        CoverageStatus::Orphaned => 3,
    };
    if rank(right) > rank(left) {
        right
    } else {
        left
    }
}

fn category_of(path: Option<&str>, labels: &[String]) -> String {
    if let Some(category) = labels
        .iter()
        .find_map(|label| label.strip_prefix("category/"))
    {
        return category.to_owned();
    }
    let Some(path) = path else {
        return String::from("workspace");
    };
    let mut segments = path.split('/');
    match (segments.next(), segments.next()) {
        (Some("crates"), Some(name)) if !name.is_empty() => format!("crates/{name}"),
        (Some(first), _) if !first.is_empty() => first.to_owned(),
        _ => String::from("workspace"),
    }
}

fn u32_of(value: i64, field: &'static str) -> Result<u32, GraphError> {
    u32::try_from(value).map_err(|_| GraphError::Number { field })
}

fn u64_of(value: i64, field: &'static str) -> Result<u64, GraphError> {
    u64::try_from(value).map_err(|_| GraphError::Number { field })
}

const SYMBOLS_ALL: &str = "
SELECT s.id, s.project_id, s.key, s.human_key, s.kind, f.path, s.start_line, s.end_line,
       s.visibility, s.file_id
FROM symbols s JOIN files f ON f.id = s.file_id
ORDER BY s.project_id, f.path, s.start_line, s.key
LIMIT ?1";

const SYMBOLS_FILE: &str = "
SELECT s.id, s.project_id, s.key, s.human_key, s.kind, f.path, s.start_line, s.end_line,
       s.visibility, s.file_id
FROM symbols s JOIN files f ON f.id = s.file_id
WHERE s.file_id = ?1
ORDER BY s.start_line, s.key
LIMIT ?2";

const SYMBOL_BY_REF: &str = "
SELECT s.id, s.project_id, s.key, s.human_key, s.kind, f.path, s.start_line, s.end_line,
       s.visibility, s.file_id
FROM symbols s JOIN files f ON f.id = s.file_id
WHERE s.project_id = ?1 AND s.key = ?2";

const FILES_ALL: &str = "
SELECT f.id, f.project_id, f.path, f.size,
       (SELECT COUNT(*) FROM symbols s WHERE s.file_id = f.id),
       (SELECT COALESCE(MAX(s.end_line), 0) FROM symbols s WHERE s.file_id = f.id)
FROM files f
ORDER BY f.project_id, f.path
LIMIT ?1";

const FILE_ONE: &str = "
SELECT f.id, f.project_id, f.path, f.size,
       (SELECT COUNT(*) FROM symbols s WHERE s.file_id = f.id),
       (SELECT COALESCE(MAX(s.end_line), 0) FROM symbols s WHERE s.file_id = f.id)
FROM files f WHERE f.id = ?1";

const FILE_ID: &str = "SELECT id FROM files WHERE project_id = ?1 AND path = ?2";

const NOTES_ALL: &str = "SELECT id, path, title FROM notes ORDER BY path LIMIT ?1";

const NOTE_ONE: &str = "SELECT id, path, title FROM notes WHERE path = ?1";

const NOTES_FOR_FILE: &str = "
SELECT DISTINCT n.id, n.path, n.title FROM notes n
LEFT JOIN note_links nl ON nl.note_id = n.id
LEFT JOIN coverage_claims c ON c.note_id = n.id
WHERE (c.kind = 'path' AND c.target = ?2)
   OR c.symbol_id IN (SELECT id FROM symbols WHERE file_id = ?1)
   OR nl.symbol_id IN (SELECT id FROM symbols WHERE file_id = ?1)
ORDER BY n.path
LIMIT ?3";

const LABELS: &str = "
SELECT nl.node_kind, nl.node_id, l.name
FROM node_labels nl JOIN labels l ON l.id = nl.label_id
ORDER BY nl.node_kind, nl.node_id, l.name";

const CLAIMS: &str = "
SELECT c.symbol_id, c.note_id, c.kind, c.target, st.status
FROM coverage_claims c
LEFT JOIN coverage_state st ON st.claim_id = c.id
ORDER BY c.id";

const FILE_SYMBOLS: &str = "SELECT id, file_id FROM symbols ORDER BY id";

const NOTE_LINKS: &str =
    "SELECT note_id, kind, target, symbol_id FROM note_links ORDER BY note_id, kind, target";

/// Read the target's rows, with the hard scan cap applied per table.
/// Whether a query can push its row cap into SQL.
const fn unbounded_workspace(query: &GraphQuery) -> bool {
    !query.expand
        && matches!(query.target, Target::Workspace)
        && query.kinds.is_empty()
        && query.symbol_kinds.is_empty()
        && query.labels.is_empty()
        && query.visibility.is_empty()
        && query.coverage.is_empty()
        && query.categories.is_empty()
}

/// The category expression [`NodeRow::category`] and the SQL agree on.
///
/// A `category/<slug>` label wins; otherwise the first path segment is the
/// category, except that a crate is `crates/<name>`. The expression is built
/// from column names the caller controls, never from a value; every value is a
/// bound parameter at the call site.
pub(crate) fn category_expr(kind: &str, raw: &str, path: &str) -> String {
    format!(
        "COALESCE(substr((SELECT MIN(l.name) FROM node_labels nl \
         JOIN labels l ON l.id = nl.label_id \
         WHERE nl.node_kind = '{kind}' AND nl.node_id = {raw} \
           AND l.name LIKE 'category/%'), 10), {})",
        path_category(path)
    )
}

/// The path half of [`category_expr`]: a crate is `crates/<name>`, any other
/// path is its first segment, and an empty path is `workspace`.
pub(crate) fn path_category(path: &str) -> String {
    format!(
        "CASE WHEN {path} = '' THEN 'workspace' \
         WHEN instr({path}, '/') = 0 THEN {path} \
         WHEN substr({path}, 1, 7) = 'crates/' \
              AND instr(substr({path}, 8) || '/', '/') > 1 \
           THEN 'crates/' || substr({path}, 8, instr(substr({path}, 8) || '/', '/') - 1) \
         ELSE substr({path}, 1, instr({path}, '/') - 1) END"
    )
}

/// The worst coverage status a node's claims reach, in SQL.
///
/// It restates [`CoverageMaps::of`] clause for clause: a symbol's own claims, a
/// file's exact path claim plus the claims on every symbol it defines, and a
/// note's own claims. The ordering is [`worse`]'s; a claim with no state row is
/// `unknown`, which is a gap rather than a clean bill of health.
pub(crate) fn coverage_expr(kind: &str, raw: &str, path: &str) -> String {
    let claims = match kind {
        "symbol" => format!("c.symbol_id = {raw}"),
        "file" => format!(
            "(c.kind = 'path' AND c.target = {path}) \
             OR c.symbol_id IN (SELECT id FROM symbols WHERE file_id = {raw})"
        ),
        _ => format!("c.note_id = {raw}"),
    };
    format!(
        "COALESCE((SELECT COALESCE(st.status, 'unknown') FROM coverage_claims c \
         LEFT JOIN coverage_state st ON st.claim_id = c.id WHERE {claims} \
         ORDER BY CASE COALESCE(st.status, 'unknown') \
           WHEN 'orphaned' THEN 4 WHEN 'stale' THEN 3 \
           WHEN 'unknown' THEN 2 WHEN 'fresh' THEN 1 ELSE 2 END DESC LIMIT 1), 'unknown')"
    )
}

/// The SQL for one table's share of a [`GraphQuery`]'s filters.
pub(crate) struct FilterSql {
    /// The `AND ...` clauses, or empty.
    pub clause: String,
    /// The values, in clause order.
    pub values: Vec<rusqlite::types::Value>,
}

/// Build one table's filter clauses.
///
/// `kind` is the node kind being read, `raw` its row id column, `path` its path
/// column and the last two the symbol columns, absent on a file or a note. A
/// symbol-only filter on a table that has no such column matches nothing, which
/// is the same rule [`matches`] applies in Rust.
pub(crate) fn filter_sql(
    query: &GraphQuery,
    kind: &'static str,
    raw: &str,
    path: &str,
    symbol_kind: Option<&str>,
    visibility: Option<&str>,
) -> FilterSql {
    let node_kind = match kind {
        "symbol" => NodeKind::Symbol,
        "file" => NodeKind::File,
        _ => NodeKind::Note,
    };
    let mut clause = String::new();
    let mut values = Vec::new();
    let mut matches = true;
    if !query.kinds.is_empty() && !query.kinds.contains(&node_kind) {
        return FilterSql {
            clause: String::from(" AND 0"),
            values,
        };
    }
    if !query.symbol_kinds.is_empty() {
        match symbol_kind {
            Some(column) => {
                let _ = write!(clause, " AND {column} IN (");
                push_list(&mut clause, query.symbol_kinds.len());
                clause.push(')');
                for value in &query.symbol_kinds {
                    values.push(rusqlite::types::Value::Text(value.tag().to_owned()));
                }
            }
            None => matches = false,
        }
    }
    if !query.visibility.is_empty() {
        match visibility {
            Some(column) => {
                let _ = write!(clause, " AND {column} IN (");
                push_list(&mut clause, query.visibility.len());
                clause.push(')');
                for value in &query.visibility {
                    values.push(rusqlite::types::Value::Text(value.tag().to_owned()));
                }
            }
            None => matches = false,
        }
    }
    if !query.labels.is_empty() {
        let _ = write!(
            clause,
            " AND EXISTS (SELECT 1 FROM node_labels nl JOIN labels l ON l.id = nl.label_id \
             WHERE nl.node_kind = ? AND nl.node_id = {raw} AND l.name IN ("
        );
        push_list(&mut clause, query.labels.len());
        clause.push_str("))");
        values.push(rusqlite::types::Value::Text(kind.to_owned()));
        for label in &query.labels {
            values.push(rusqlite::types::Value::Text(label.clone()));
        }
    }
    if !query.coverage.is_empty() {
        let _ = write!(clause, " AND {} IN (", coverage_expr(kind, raw, path));
        push_list(&mut clause, query.coverage.len());
        clause.push(')');
        for status in &query.coverage {
            values.push(rusqlite::types::Value::Text(status.tag().to_owned()));
        }
    }
    if !query.categories.is_empty() {
        let _ = write!(clause, " AND {} IN (", category_expr(kind, raw, path));
        push_list(&mut clause, query.categories.len());
        clause.push(')');
        for category in &query.categories {
            values.push(rusqlite::types::Value::Text(category.clone()));
        }
    }
    if !matches {
        clause.push_str(" AND 0");
        values.clear();
    }
    FilterSql { clause, values }
}

fn push_list(clause: &mut String, count: usize) {
    for index in 0..count {
        if index > 0 {
            clause.push(',');
        }
        clause.push('?');
    }
}

/// The plain workspace query, with the cap in SQL and the totals counted.
///
/// Each table returns its first `limit` rows in the API's order, which is
/// enough for the global first `limit`: a row outside its table's first
/// `limit` cannot be inside the merged first `limit`. The counts are the
/// `matched` total, so the envelope still says how many there were without
/// materializing every row in Rust.
fn load_bounded(
    conn: &Connection,
    limit: usize,
) -> Result<(Vec<Candidate>, bool, Option<usize>), GraphError> {
    let cap = i64::try_from(limit).map_err(|_| GraphError::Number { field: "limit" })?;
    let symbols = count(conn, "SELECT COUNT(*) FROM symbols")?;
    let files = count(conn, "SELECT COUNT(*) FROM files")?;
    let notes = count(conn, "SELECT COUNT(*) FROM notes")?;
    let (mut all, symbols_capped) = load_symbols(conn, SYMBOLS_ALL, None, cap)?;
    let (files_rows, files_capped) = load_files(conn, FILES_ALL, None, cap)?;
    let (note_rows, notes_capped) = load_notes(conn, cap)?;
    all.extend(files_rows);
    all.extend(note_rows);
    let capped = symbols_capped || files_capped || notes_capped;
    Ok((all, capped, Some(symbols + files + notes)))
}

fn count(conn: &Connection, sql: &str) -> Result<usize, GraphError> {
    let value: i64 = conn.query_row(sql, [], |row| row.get(0))?;
    usize::try_from(value).map_err(|_| GraphError::Number { field: "count" })
}

fn load(conn: &Connection, target: &Target) -> Result<(Vec<Candidate>, bool), GraphError> {
    match target {
        Target::Workspace => {
            let (mut all, symbols_capped) = load_symbols(conn, SYMBOLS_ALL, None, scan_cap()?)?;
            let (files, files_capped) = load_files(conn, FILES_ALL, None, scan_cap()?)?;
            let (notes, notes_capped) = load_notes(conn, scan_cap()?)?;
            all.extend(files);
            all.extend(notes);
            Ok((all, symbols_capped || files_capped || notes_capped))
        }
        Target::File { project, path } => {
            let file_id: Option<i64> = conn
                .query_row(FILE_ID, params![project.as_str(), path], |row| row.get(0))
                .optional()?;
            let Some(file_id) = file_id else {
                return Err(GraphError::UnknownFile {
                    project: project.to_string(),
                    path: path.clone(),
                });
            };
            let (symbols, symbols_capped) =
                load_symbols(conn, SYMBOLS_FILE, Some(file_id), scan_cap()?)?;
            let (files, files_capped) = load_files(conn, FILE_ONE, Some(file_id), 1)?;
            let (notes, notes_capped) = load_notes_for_file(conn, file_id, path)?;
            let mut all = files;
            all.extend(symbols);
            all.extend(notes);
            Ok((all, symbols_capped || files_capped || notes_capped))
        }
        Target::Roots(symbols) => {
            let mut rows = Vec::new();
            for symbol in symbols {
                rows.push(load_symbol(conn, symbol)?);
            }
            Ok((rows, false))
        }
        Target::Ids(ids) => {
            let mut rows = Vec::new();
            for id in ids {
                rows.push(load_id(conn, id)?);
            }
            Ok((rows, false))
        }
        // A cluster and a scope always take their own loaders; this arm is
        // unreachable in practice and a scan here is the failure those paths
        // exist to prevent, so it is an error rather than a silent read.
        Target::Category { .. } => Err(GraphError::Vocabulary {
            field: "Target::Category without a bounded scan",
            found: String::from("category"),
        }),
        Target::Scope { .. } => Err(GraphError::Vocabulary {
            field: "Target::Scope without a reverse closure",
            found: String::from("scope"),
        }),
    }
}

fn scan_cap() -> Result<i64, GraphError> {
    i64::try_from(MAX_SCAN + 1).map_err(|_| GraphError::Number { field: "scan" })
}

fn load_symbols(
    conn: &Connection,
    sql: &str,
    file: Option<i64>,
    cap: i64,
) -> Result<(Vec<Candidate>, bool), GraphError> {
    let mut statement = conn.prepare(sql)?;
    let mut rows = match file {
        None => statement.query(params![cap])?,
        Some(file) => statement.query(params![file, cap])?,
    };
    let mut found = Vec::new();
    while let Some(row) = rows.next()? {
        found.push(symbol_candidate(row)?);
    }
    let capped = found.len() > MAX_SCAN;
    found.truncate(MAX_SCAN);
    Ok((found, capped))
}

fn load_symbol(conn: &Connection, symbol: &SymbolRef) -> Result<Candidate, GraphError> {
    let mut statement = conn.prepare(SYMBOL_BY_REF)?;
    let mut rows = statement.query(params![symbol.project().as_str(), symbol.key()])?;
    rows.next()?.map_or_else(
        || {
            Err(GraphError::UnknownSymbol {
                project: symbol.project().to_string(),
                key: symbol.key().to_owned(),
            })
        },
        symbol_candidate,
    )
}

fn symbol_candidate(row: &rusqlite::Row<'_>) -> Result<Candidate, GraphError> {
    let project = ProjectKey::parse(&row.get::<_, String>(1)?)?;
    let key: String = row.get(2)?;
    let symbol = SymbolRef::new(&project, key)?;
    let start = row.get::<_, i64>(6)?;
    let end = row.get::<_, i64>(7)?;
    let span = u64::try_from(end.saturating_sub(start) + 1)
        .map_err(|_| GraphError::Number { field: "span" })?;
    Ok(Candidate {
        id: NodeId::symbol(&symbol),
        kind: NodeKind::Symbol,
        raw: RawId::Symbol(row.get(0)?),
        project: Some(project.to_string()),
        symbol: Some(symbol),
        label: row.get(3)?,
        path: Some(row.get(5)?),
        line: Some(u32_of(start, "start_line")?),
        span: Some(span),
        symbols: None,
        visibility: Some(Visibility::parse(&row.get::<_, String>(8)?)?),
        symbol_kind: Some(SymbolKind::parse(&row.get::<_, String>(4)?)?),
        labels: Vec::new(),
        coverage: CoverageStatus::Unknown,
        category: String::new(),
    })
}

fn load_files(
    conn: &Connection,
    sql: &str,
    file: Option<i64>,
    cap: i64,
) -> Result<(Vec<Candidate>, bool), GraphError> {
    let mut statement = conn.prepare(sql)?;
    let mut rows = match file {
        None => statement.query(params![cap])?,
        Some(file) => statement.query(params![file])?,
    };
    let mut found = Vec::new();
    while let Some(row) = rows.next()? {
        let project = ProjectKey::parse(&row.get::<_, String>(1)?)?;
        let path: String = row.get(2)?;
        let end: i64 = row.get(5)?;
        found.push(Candidate {
            id: NodeId::file(&project, &path),
            kind: NodeKind::File,
            raw: RawId::File(row.get(0)?),
            project: Some(project.to_string()),
            symbol: None,
            label: path.clone(),
            path: Some(path),
            line: None,
            span: Some(u64_of(end, "span")?),
            symbols: Some(u64_of(row.get::<_, i64>(4)?, "symbols")?),
            visibility: None,
            symbol_kind: None,
            labels: Vec::new(),
            coverage: CoverageStatus::Unknown,
            category: String::new(),
        });
    }
    let capped = found.len() > MAX_SCAN;
    found.truncate(MAX_SCAN);
    Ok((found, capped))
}

fn note_candidate(row: &rusqlite::Row<'_>) -> Result<Candidate, GraphError> {
    let path: String = row.get(1)?;
    Ok(Candidate {
        id: NodeId::note(&path),
        kind: NodeKind::Note,
        raw: RawId::Note(row.get(0)?),
        project: None,
        symbol: None,
        label: row.get(2)?,
        path: Some(path),
        line: None,
        span: None,
        symbols: None,
        visibility: None,
        symbol_kind: None,
        labels: Vec::new(),
        coverage: CoverageStatus::Unknown,
        category: String::new(),
    })
}

fn load_notes(conn: &Connection, cap: i64) -> Result<(Vec<Candidate>, bool), GraphError> {
    let mut statement = conn.prepare(NOTES_ALL)?;
    let mut rows = statement.query(params![cap])?;
    let mut found = Vec::new();
    while let Some(row) = rows.next()? {
        found.push(note_candidate(row)?);
    }
    let capped = found.len() > MAX_SCAN;
    found.truncate(MAX_SCAN);
    Ok((found, capped))
}

fn load_notes_for_file(
    conn: &Connection,
    file: i64,
    path: &str,
) -> Result<(Vec<Candidate>, bool), GraphError> {
    let cap = scan_cap()?;
    let mut statement = conn.prepare(NOTES_FOR_FILE)?;
    let mut rows = statement.query(params![file, path, cap])?;
    let mut found = Vec::new();
    while let Some(row) = rows.next()? {
        found.push(note_candidate(row)?);
    }
    let capped = found.len() > MAX_SCAN;
    found.truncate(MAX_SCAN);
    Ok((found, capped))
}

/// Read the node one [`NodeId`] names.
fn load_id(conn: &Connection, id: &NodeId) -> Result<Candidate, GraphError> {
    match id.ident()? {
        NodeIdent::Symbol(symbol) => load_symbol(conn, &symbol),
        NodeIdent::File { project, path } => {
            let file_id: Option<i64> = conn
                .query_row(FILE_ID, params![project.as_str(), path], |row| row.get(0))
                .optional()?;
            let Some(file_id) = file_id else {
                return Err(GraphError::UnknownFile {
                    project: project.to_string(),
                    path,
                });
            };
            let (mut rows, _) = load_files(conn, FILE_ONE, Some(file_id), 1)?;
            rows.pop().ok_or(GraphError::UnknownFile {
                project: project.to_string(),
                path,
            })
        }
        NodeIdent::Note { path } => {
            let mut statement = conn.prepare(NOTE_ONE)?;
            let mut rows = statement.query(params![path])?;
            rows.next()?
                .map_or_else(|| Err(GraphError::UnknownNote { path }), note_candidate)
        }
    }
}

/// The bounded read of one category: the map's L1 selection.
///
/// The category expression and the filters are pushed into SQL, so a cluster
/// never loads the workspace. Each table returns its first `limit` rows in the
/// API's order and its true count under the same filters; a count is what
/// [`Summary::matched`] reports, and one table past [`MAX_SCAN`] sets the scan
/// cap rather than growing the page.
fn load_category(
    conn: &Connection,
    query: &GraphQuery,
    key: &str,
) -> Result<(Vec<Candidate>, bool, usize), GraphError> {
    let cap = query.budget.limit().min(MAX_SCAN);
    let cap_i64 = i64::try_from(cap).map_err(|_| GraphError::Number { field: "limit" })?;
    let mut found = Vec::new();
    let mut matched = 0usize;
    let mut scan_capped = false;

    if query.kinds.is_empty() || query.kinds.contains(&NodeKind::Symbol) {
        let (rows, capped, count) = load_category_symbols(conn, query, key, cap_i64)?;
        found.extend(rows);
        scan_capped |= capped;
        matched += count;
    }
    if query.kinds.is_empty() || query.kinds.contains(&NodeKind::File) {
        let (rows, capped, count) = load_category_files(conn, query, key, cap_i64)?;
        found.extend(rows);
        scan_capped |= capped;
        matched += count;
    }
    if query.kinds.is_empty() || query.kinds.contains(&NodeKind::Note) {
        let (rows, capped, count) = load_category_notes(conn, query, key, cap_i64)?;
        found.extend(rows);
        scan_capped |= capped;
        matched += count;
    }
    found.truncate(cap);
    Ok((found, scan_capped, matched))
}

/// One category's symbols, with their true count under the filters.
fn load_category_symbols(
    conn: &Connection,
    query: &GraphQuery,
    key: &str,
    cap: i64,
) -> Result<(Vec<Candidate>, bool, usize), GraphError> {
    let filters = filter_sql(
        query,
        "symbol",
        "s.id",
        "f.path",
        Some("s.kind"),
        Some("s.visibility"),
    );
    let from = format!(
        "FROM symbols s JOIN files f ON f.id = s.file_id \
         WHERE {} = ?",
        category_expr("symbol", "s.id", "f.path")
    );
    let count = count_values(
        conn,
        &format!("SELECT COUNT(*) {from}"),
        key,
        &filters.values,
    )?;
    let sql = format!(
        "SELECT s.id, s.project_id, s.key, s.human_key, s.kind, f.path, s.start_line, \
         s.end_line, s.visibility, s.file_id {from}{} \
         ORDER BY s.project_id, f.path, s.start_line, s.key LIMIT ?",
        filters.clause
    );
    let mut values = category_values(key, &filters.values);
    values.push(rusqlite::types::Value::Integer(cap));
    let mut statement = conn.prepare(&sql)?;
    let mut rows = statement.query(params_from_iter(values.iter()))?;
    let mut found = Vec::new();
    while let Some(row) = rows.next()? {
        found.push(symbol_candidate(row)?);
    }
    Ok((found, count > MAX_SCAN, count))
}

/// One category's files, with their true count under the filters.
fn load_category_files(
    conn: &Connection,
    query: &GraphQuery,
    key: &str,
    cap: i64,
) -> Result<(Vec<Candidate>, bool, usize), GraphError> {
    let filters = filter_sql(query, "file", "f.id", "f.path", None, None);
    let from = format!(
        "FROM files f WHERE {} = ?",
        category_expr("file", "f.id", "f.path")
    );
    let count = count_values(
        conn,
        &format!("SELECT COUNT(*) {from}"),
        key,
        &filters.values,
    )?;
    let sql = format!(
        "SELECT f.id, f.project_id, f.path, f.size, \
         (SELECT COUNT(*) FROM symbols s WHERE s.file_id = f.id), \
         (SELECT COALESCE(MAX(s.end_line), 0) FROM symbols s WHERE s.file_id = f.id) \
         {from}{} ORDER BY f.project_id, f.path LIMIT ?",
        filters.clause
    );
    let mut values = category_values(key, &filters.values);
    values.push(rusqlite::types::Value::Integer(cap));
    let mut statement = conn.prepare(&sql)?;
    let mut rows = statement.query(params_from_iter(values.iter()))?;
    let mut found = Vec::new();
    while let Some(row) = rows.next()? {
        let project = ProjectKey::parse(&row.get::<_, String>(1)?)?;
        let path: String = row.get(2)?;
        let end: i64 = row.get(5)?;
        found.push(Candidate {
            id: NodeId::file(&project, &path),
            kind: NodeKind::File,
            raw: RawId::File(row.get(0)?),
            project: Some(project.to_string()),
            symbol: None,
            label: path.clone(),
            path: Some(path),
            line: None,
            span: Some(u64_of(end, "span")?),
            symbols: Some(u64_of(row.get::<_, i64>(4)?, "symbols")?),
            visibility: None,
            symbol_kind: None,
            labels: Vec::new(),
            coverage: CoverageStatus::Unknown,
            category: String::new(),
        });
    }
    Ok((found, count > MAX_SCAN, count))
}

/// One category's notes, with their true count under the filters.
fn load_category_notes(
    conn: &Connection,
    query: &GraphQuery,
    key: &str,
    cap: i64,
) -> Result<(Vec<Candidate>, bool, usize), GraphError> {
    let filters = filter_sql(query, "note", "n.id", "n.path", None, None);
    let from = format!(
        "FROM notes n WHERE {} = ?",
        category_expr("note", "n.id", "n.path")
    );
    let count = count_values(
        conn,
        &format!("SELECT COUNT(*) {from}"),
        key,
        &filters.values,
    )?;
    let sql = format!(
        "SELECT n.id, n.path, n.title {from}{} ORDER BY n.path LIMIT ?",
        filters.clause
    );
    let mut values = category_values(key, &filters.values);
    values.push(rusqlite::types::Value::Integer(cap));
    let mut statement = conn.prepare(&sql)?;
    let mut rows = statement.query(params_from_iter(values.iter()))?;
    let mut found = Vec::new();
    while let Some(row) = rows.next()? {
        found.push(note_candidate(row)?);
    }
    Ok((found, count > MAX_SCAN, count))
}

fn category_values(key: &str, filters: &[rusqlite::types::Value]) -> Vec<rusqlite::types::Value> {
    let mut values = vec![rusqlite::types::Value::Text(key.to_owned())];
    values.extend(filters.iter().cloned());
    values
}

fn count_values(
    conn: &Connection,
    sql: &str,
    key: &str,
    filters: &[rusqlite::types::Value],
) -> Result<usize, GraphError> {
    let values = category_values(key, filters);
    let value: i64 = conn.query_row(sql, params_from_iter(values.iter()), |row| row.get(0))?;
    usize::try_from(value).map_err(|_| GraphError::Number { field: "count" })
}

/// A node a note can link or claim, as the reverse document walk needs it.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Debug)]
enum NoteTarget {
    /// A symbol the note links or claims.
    Symbol(i64),
    /// A file path the note claims.
    File(String),
    /// Another note the note links.
    Note(String),
}

/// The scope-seeded selection: paths first, then the reverse closure.
///
/// The walk has two halves. The first follows [`edges`] backwards from every
/// symbol whose path matches a glob, which is the call graph the impact
/// question is about. The second follows the document edges backwards - a note
/// that links or claims a selected symbol, file or note - because that note
/// reaches the scope too, and the scheduler's impact sets have always counted
/// it. Both halves stop at `limit` and report the cut as [`Closure::Truncated`];
/// a cut closure is never evidence that two scopes are disjoint.
///
/// The scan of every node is capped by [`MAX_SCAN`] exactly like the workspace
/// query, and a capped scan is a truncated closure for the same reason: a path
/// that never loaded cannot seed the walk.
fn load_scope(
    conn: &Connection,
    limit: usize,
    globs: &[String],
) -> Result<(Vec<Candidate>, bool, Closure), GraphError> {
    let (all, scan_capped) = load(conn, &Target::Workspace)?;
    let mut symbols: BTreeMap<i64, Candidate> = BTreeMap::new();
    let mut files: BTreeMap<i64, Candidate> = BTreeMap::new();
    let mut notes: BTreeMap<i64, Candidate> = BTreeMap::new();
    for candidate in all {
        match candidate.raw {
            RawId::Symbol(id) => {
                symbols.insert(id, candidate);
            }
            RawId::File(id) => {
                files.insert(id, candidate);
            }
            RawId::Note(id) => {
                notes.insert(id, candidate);
            }
        }
    }

    let mut seeded = seed_selection(&symbols, &files, &notes, globs, limit);
    let mut truncated = scan_capped || seeded.truncated;
    truncated |= walk_graph(
        conn,
        &symbols,
        limit,
        &mut seeded.selected,
        &mut seeded.selected_symbols,
    )?;
    truncated |= walk_documents(
        conn,
        &notes,
        limit,
        &mut seeded.selected,
        &seeded.selected_symbols,
        &seeded.selected_files,
        &mut seeded.selected_notes,
    )?;

    let mut candidates: Vec<Candidate> = seeded.selected.into_values().collect();
    candidates.sort_by_key(Candidate::sort_key);
    let closure = if truncated {
        Closure::Truncated
    } else {
        Closure::Complete
    };
    Ok((candidates, scan_capped, closure))
}

/// The glob-named seeds, split by kind.
struct ScopeSeed {
    selected: BTreeMap<NodeId, Candidate>,
    selected_symbols: BTreeSet<i64>,
    selected_files: BTreeSet<String>,
    selected_notes: BTreeSet<i64>,
    truncated: bool,
}

/// Select every node whose path a declared glob names.
///
/// Sorted by the same key the module returns, so a cut keeps the first page
/// the full answer would have shown rather than a table order.
fn seed_selection(
    symbols: &BTreeMap<i64, Candidate>,
    files: &BTreeMap<i64, Candidate>,
    notes: &BTreeMap<i64, Candidate>,
    globs: &[String],
    limit: usize,
) -> ScopeSeed {
    let mut seeds: Vec<Candidate> = symbols
        .values()
        .chain(files.values())
        .chain(notes.values())
        .filter(|candidate| {
            candidate.path.as_deref().is_some_and(|path| {
                globs
                    .iter()
                    .any(|glob| crate::replen_plan::matches(glob, path))
            })
        })
        .cloned()
        .collect();
    seeds.sort_by_key(Candidate::sort_key);

    let mut seeded = ScopeSeed {
        selected: BTreeMap::new(),
        selected_symbols: BTreeSet::new(),
        selected_files: BTreeSet::new(),
        selected_notes: BTreeSet::new(),
        truncated: false,
    };
    for candidate in seeds {
        if seeded.selected.len() >= limit {
            seeded.truncated = true;
            break;
        }
        match candidate.raw {
            RawId::Symbol(id) => {
                seeded.selected_symbols.insert(id);
            }
            RawId::File(_) => {
                if let Some(path) = &candidate.path {
                    seeded.selected_files.insert(path.clone());
                }
            }
            RawId::Note(id) => {
                seeded.selected_notes.insert(id);
            }
        }
        seeded.selected.insert(candidate.id.clone(), candidate);
    }
    seeded
}

/// The graph half: every symbol with an edge whose destination is selected.
///
/// Breadth-first over `edges_dst_kind`, chunked only because SQLite has a
/// bound on bound parameters. Returns whether the walk was cut.
fn walk_graph(
    conn: &Connection,
    symbols: &BTreeMap<i64, Candidate>,
    limit: usize,
    selected: &mut BTreeMap<NodeId, Candidate>,
    selected_symbols: &mut BTreeSet<i64>,
) -> Result<bool, GraphError> {
    let mut truncated = false;
    let mut frontier: Vec<i64> = selected_symbols.iter().copied().collect();
    let mut seen_symbols = selected_symbols.clone();
    while !frontier.is_empty() {
        let mut parents: BTreeSet<i64> = BTreeSet::new();
        for chunk in frontier.chunks(500) {
            let list = vec!["?"; chunk.len()].join(",");
            let sql = format!("SELECT DISTINCT src FROM edges WHERE dst IN ({list})");
            let mut statement = conn.prepare(&sql)?;
            let mut rows = statement.query(params_from_iter(chunk.iter().copied()))?;
            while let Some(row) = rows.next()? {
                parents.insert(row.get(0)?);
            }
        }
        let mut next: Vec<i64> = Vec::new();
        for parent in parents {
            if seen_symbols.contains(&parent) {
                continue;
            }
            let Some(candidate) = symbols.get(&parent) else {
                // A capped scan cannot produce a row for an id the edges name.
                seen_symbols.insert(parent);
                truncated = true;
                continue;
            };
            if selected.len() >= limit {
                truncated = true;
                next.clear();
                break;
            }
            seen_symbols.insert(parent);
            selected_symbols.insert(parent);
            next.push(parent);
            selected.insert(candidate.id.clone(), candidate.clone());
        }
        frontier = next;
    }
    Ok(truncated)
}

/// The document half: a note that links or claims a selected node reaches it.
///
/// Build the reverse map once, then walk note-to-note links the same way.
/// Returns whether the walk was cut.
fn walk_documents(
    conn: &Connection,
    notes: &BTreeMap<i64, Candidate>,
    limit: usize,
    selected: &mut BTreeMap<NodeId, Candidate>,
    selected_symbols: &BTreeSet<i64>,
    selected_files: &BTreeSet<String>,
    selected_notes: &mut BTreeSet<i64>,
) -> Result<bool, GraphError> {
    let mut truncated = false;
    let mut incoming_notes: BTreeMap<NoteTarget, BTreeSet<i64>> = BTreeMap::new();
    let mut statement = conn.prepare(NOTE_LINKS)?;
    let mut rows = statement.query([])?;
    while let Some(row) = rows.next()? {
        let note_id: i64 = row.get(0)?;
        let kind: String = row.get(1)?;
        let target: String = row.get(2)?;
        let symbol_id: Option<i64> = row.get(3)?;
        let key = match kind.as_str() {
            "symbol" => symbol_id.map(NoteTarget::Symbol),
            "note" => Some(NoteTarget::Note(target)),
            other => {
                return Err(GraphError::Vocabulary {
                    field: "note_link kind",
                    found: other.to_owned(),
                });
            }
        };
        if let Some(key) = key {
            incoming_notes.entry(key).or_default().insert(note_id);
        }
    }
    let mut statement = conn.prepare(CLAIMS)?;
    let mut rows = statement.query([])?;
    while let Some(row) = rows.next()? {
        let symbol_id: Option<i64> = row.get(0)?;
        let note_id: i64 = row.get(1)?;
        let kind: String = row.get(2)?;
        let target: String = row.get(3)?;
        let key = if kind == "path" {
            Some(NoteTarget::File(target))
        } else {
            symbol_id.map(NoteTarget::Symbol)
        };
        if let Some(key) = key {
            incoming_notes.entry(key).or_default().insert(note_id);
        }
    }

    let mut frontier: BTreeSet<i64> = selected_notes.clone();
    for symbol in selected_symbols {
        if let Some(parents) = incoming_notes.get(&NoteTarget::Symbol(*symbol)) {
            frontier.extend(parents.iter().copied());
        }
    }
    for path in selected_files {
        if let Some(parents) = incoming_notes.get(&NoteTarget::File(path.clone())) {
            frontier.extend(parents.iter().copied());
        }
    }
    let mut expanded: BTreeSet<i64> = BTreeSet::new();
    while let Some(note_id) = frontier.pop_first() {
        if !expanded.insert(note_id) {
            continue;
        }
        let Some(candidate) = notes.get(&note_id) else {
            truncated = true;
            continue;
        };
        if selected_notes.insert(note_id) {
            if selected.len() >= limit {
                truncated = true;
                break;
            }
            selected.insert(candidate.id.clone(), candidate.clone());
        }
        if let Some(path) = &candidate.path
            && let Some(parents) = incoming_notes.get(&NoteTarget::Note(path.clone()))
        {
            frontier.extend(parents.iter().copied());
        }
    }
    Ok(truncated)
}

/// Every label, grouped by the node it is attached to.
fn labels_by_node(
    conn: &Connection,
) -> Result<HashMap<(&'static str, i64), Vec<String>>, GraphError> {
    let mut statement = conn.prepare(LABELS)?;
    let mut rows = statement.query([])?;
    let mut found: HashMap<(&'static str, i64), Vec<String>> = HashMap::new();
    while let Some(row) = rows.next()? {
        let kind: String = row.get(0)?;
        let kind = match kind.as_str() {
            "symbol" => "symbol",
            "file" => "file",
            "note" => "note",
            other => {
                return Err(GraphError::Vocabulary {
                    field: "node_kind",
                    found: other.to_owned(),
                });
            }
        };
        found
            .entry((kind, row.get(1)?))
            .or_default()
            .push(row.get(2)?);
    }
    Ok(found)
}

/// The worst status each node's claims reach.
struct CoverageMaps {
    symbols: HashMap<i64, CoverageStatus>,
    notes: HashMap<i64, CoverageStatus>,
    paths: BTreeMap<String, CoverageStatus>,
    file_symbols: HashMap<i64, Vec<i64>>,
}

impl CoverageMaps {
    fn load(conn: &Connection) -> Result<Self, GraphError> {
        let mut symbols: HashMap<i64, CoverageStatus> = HashMap::new();
        let mut notes: HashMap<i64, CoverageStatus> = HashMap::new();
        let mut paths: BTreeMap<String, CoverageStatus> = BTreeMap::new();
        let mut statement = conn.prepare(CLAIMS)?;
        let mut rows = statement.query([])?;
        while let Some(row) = rows.next()? {
            let status = match row.get::<_, Option<String>>(4)? {
                Some(text) => CoverageStatus::parse(&text)?,
                // A claim the compiler has not reached is not fresh.
                None => CoverageStatus::Unknown,
            };
            if let Some(id) = row.get::<_, Option<i64>>(0)? {
                let entry = symbols.entry(id).or_insert(status);
                *entry = worse(*entry, status);
            }
            if let Some(id) = row.get::<_, Option<i64>>(1)? {
                let entry = notes.entry(id).or_insert(status);
                *entry = worse(*entry, status);
            }
            if row.get::<_, String>(2)? == "path" {
                let target: String = row.get(3)?;
                let entry = paths.entry(target).or_insert(status);
                *entry = worse(*entry, status);
            }
        }
        let mut file_symbols: HashMap<i64, Vec<i64>> = HashMap::new();
        let mut statement = conn.prepare(FILE_SYMBOLS)?;
        let mut rows = statement.query([])?;
        while let Some(row) = rows.next()? {
            file_symbols
                .entry(row.get(1)?)
                .or_default()
                .push(row.get(0)?);
        }
        Ok(Self {
            symbols,
            notes,
            paths,
            file_symbols,
        })
    }

    fn of(&self, candidate: &Candidate) -> CoverageStatus {
        match candidate.raw {
            RawId::Symbol(id) => self
                .symbols
                .get(&id)
                .copied()
                .unwrap_or(CoverageStatus::Unknown),
            RawId::Note(id) => self
                .notes
                .get(&id)
                .copied()
                .unwrap_or(CoverageStatus::Unknown),
            RawId::File(id) => {
                let mut status = candidate
                    .path
                    .as_ref()
                    .and_then(|path| self.paths.get(path).copied())
                    .unwrap_or(CoverageStatus::Unknown);
                if let Some(children) = self.file_symbols.get(&id) {
                    for child in children {
                        if let Some(child_status) = self.symbols.get(child) {
                            status = worse(status, *child_status);
                        }
                    }
                }
                status
            }
        }
    }
}

/// The edges whose two ends are both selected symbols.
///
/// The cap is applied after ordering, so the rows a cut keeps are the rows the
/// full answer would have shown first. `edges_total` is counted before the cap.
fn edges_between(
    conn: &Connection,
    selected: &BTreeMap<i64, NodeId>,
) -> Result<(Vec<EdgeRow>, usize), GraphError> {
    let mut found = Vec::new();
    let mut total = 0usize;
    let ids: Vec<i64> = selected.keys().copied().collect();
    for chunk in ids.chunks(500) {
        let list = vec!["?"; chunk.len()].join(",");
        let sql = format!(
            "SELECT src, dst, kind, confidence, provenance FROM edges WHERE src IN ({list})"
        );
        let mut statement = conn.prepare(&sql)?;
        let mut rows = statement.query(params_from_iter(chunk.iter().copied()))?;
        while let Some(row) = rows.next()? {
            let src: i64 = row.get(0)?;
            let dst: i64 = row.get(1)?;
            let (Some(from), Some(to)) = (selected.get(&src), selected.get(&dst)) else {
                continue;
            };
            total += 1;
            found.push(EdgeRow {
                from: (*from).clone(),
                to: (*to).clone(),
                kind: row.get(2)?,
                confidence: row.get(3)?,
                provenance: row.get(4)?,
            });
        }
    }
    Ok((found, total))
}

/// Document edges: a note that links or claims a selected symbol or note.
///
/// The vault's link table is the first source; a coverage claim that resolved
/// to a symbol is the second, so a note that says "covers `Store::open`" draws
/// the same edge whether it used a wikilink or a claim. Duplicates collapse on
/// `(from, to)`: one note documenting one symbol is one edge, however many
/// times the note says it.
fn document_edges(conn: &Connection, candidates: &[Candidate]) -> Result<Vec<EdgeRow>, GraphError> {
    let notes: BTreeMap<i64, NodeId> = candidates
        .iter()
        .filter_map(|candidate| match candidate.raw {
            RawId::Note(id) => Some((id, candidate.id.clone())),
            _ => None,
        })
        .collect();
    let symbols: BTreeMap<i64, NodeId> = candidates
        .iter()
        .filter_map(|candidate| match candidate.raw {
            RawId::Symbol(id) => Some((id, candidate.id.clone())),
            _ => None,
        })
        .collect();
    let selected_notes: BTreeMap<&str, &NodeId> =
        notes.values().map(|id| (id.as_str(), id)).collect();
    // A path claim records no project, so the same path in two projects is
    // ambiguous. Draw the document edge only when the path names one selected
    // file; inventing an attachment for the other project is worse than a
    // missing edge, and the ambiguity is reported by the absence.
    let mut selected_files: BTreeMap<&str, Vec<&NodeId>> = BTreeMap::new();
    for candidate in candidates {
        if let (RawId::File(_), Some(path)) = (candidate.raw, candidate.path.as_deref()) {
            selected_files.entry(path).or_default().push(&candidate.id);
        }
    }
    let mut found: BTreeMap<(NodeId, NodeId), EdgeRow> = BTreeMap::new();
    let mut statement = conn.prepare(NOTE_LINKS)?;
    let mut rows = statement.query([])?;
    while let Some(row) = rows.next()? {
        let Some(from) = notes.get(&row.get::<_, i64>(0)?) else {
            continue;
        };
        let kind: String = row.get(1)?;
        let target: String = row.get(2)?;
        let symbol_id: Option<i64> = row.get(3)?;
        let to = match kind.as_str() {
            "symbol" => symbol_id.and_then(|id| symbols.get(&id)).cloned(),
            "note" => {
                let id = NodeId::note(&target);
                selected_notes.contains_key(id.as_str()).then_some(id)
            }
            other => {
                return Err(GraphError::Vocabulary {
                    field: "note_link kind",
                    found: other.to_owned(),
                });
            }
        };
        if let Some(to) = to {
            found.insert((from.clone(), to.clone()), document_edge(from, &to));
        }
    }
    let mut statement = conn.prepare(CLAIMS)?;
    let mut rows = statement.query([])?;
    while let Some(row) = rows.next()? {
        let Some(from) = notes.get(&row.get::<_, i64>(1)?) else {
            continue;
        };
        let to = if row.get::<_, String>(2)? == "path" {
            let target = row.get::<_, String>(3)?;
            match selected_files.get(target.as_str()) {
                Some(files) if files.len() == 1 => Some((*files[0]).clone()),
                _ => None,
            }
        } else {
            row.get::<_, Option<i64>>(0)?
                .and_then(|id| symbols.get(&id))
                .cloned()
        };
        if let Some(to) = to {
            found.insert((from.clone(), to.clone()), document_edge(from, &to));
        }
    }
    Ok(found.into_values().collect())
}

fn document_edge(from: &NodeId, to: &NodeId) -> EdgeRow {
    EdgeRow {
        from: from.clone(),
        to: to.clone(),
        kind: DOCUMENTS.to_owned(),
        confidence: Confidence::Resolved.tag().to_owned(),
        provenance: Provenance::Vault.tag().to_owned(),
    }
}

/// The symbol kinds a query can name, for a surface that offers a menu.
#[must_use]
pub const fn symbol_kinds() -> &'static [SymbolKind] {
    SymbolKind::ALL
}

/// The edge kinds the graph stores, for a surface that offers a menu.
#[must_use]
pub const fn edge_kinds() -> &'static [EdgeKind] {
    EdgeKind::ALL
}

#[cfg(test)]
mod tests {
    use std::error::Error;
    use std::path::Path;

    use super::*;
    use crate::replen_graph::{
        ClaimKind, ClaimSpec, ClaimState, Edge, EdgeSource, FileSpec, LabelOrigin, LabelSpec,
        NodeLabelSpec, NodeRef, NoteLink, NoteLinkKind, NoteSpec, ProjectSpec, Range, Snapshot,
        SymbolDraft, local_key,
    };

    struct Fixture {
        dir: crate::replen_testkit::TempDir,
        open: SymbolRef,
        close: SymbolRef,
        main: SymbolRef,
    }

    impl Fixture {
        fn path(&self) -> &Path {
            self.dir.path()
        }
    }

    /// The fixture's four symbols, in one batch.
    fn fixture_symbols(
        core: &ProjectKey,
        batch: &mut Snapshot,
    ) -> Result<(SymbolRef, SymbolRef, SymbolRef, SymbolRef), Box<dyn Error>> {
        let store = batch.symbol(
            SymbolDraft::new(
                core,
                local_key("src/store.rs", "Store"),
                "Store",
                SymbolKind::Type,
                "src/store.rs",
                Range::new(2, 0, 40, 1)?,
            )?
            .with_visibility(Visibility::Public),
        )?;
        let open = batch.symbol(
            SymbolDraft::new(
                core,
                local_key("src/store.rs", "Store::open"),
                "Store::open",
                SymbolKind::Function,
                "src/store.rs",
                Range::new(6, 4, 9, 5)?,
            )?
            .in_container(store.clone())
            .with_visibility(Visibility::Public),
        )?;
        let close = batch.symbol(
            SymbolDraft::new(
                core,
                local_key("src/store.rs", "Store::close"),
                "Store::close",
                SymbolKind::Function,
                "src/store.rs",
                Range::new(11, 4, 13, 5)?,
            )?
            .in_container(store.clone())
            .with_visibility(Visibility::Private),
        )?;
        let main = batch.symbol(
            SymbolDraft::new(
                core,
                local_key("src/main.rs", "main"),
                "main",
                SymbolKind::Function,
                "src/main.rs",
                Range::new(1, 0, 5, 1)?,
            )?
            .with_visibility(Visibility::Private),
        )?;
        Ok((store, open, close, main))
    }

    /// The fixture's three code edges.
    fn fixture_edges(
        main: &SymbolRef,
        open: &SymbolRef,
        close: &SymbolRef,
        store: &SymbolRef,
        batch: &mut Snapshot,
    ) {
        batch.edge(
            Edge::new(
                main.clone(),
                open.clone(),
                EdgeKind::Calls,
                EdgeSource::heuristic(Provenance::TreeSitter),
            )
            .at("src/main.rs", 3),
        );
        batch.edge(
            Edge::new(
                open.clone(),
                close.clone(),
                EdgeKind::Calls,
                EdgeSource::resolved(Provenance::Resolver),
            )
            .at("src/store.rs", 8),
        );
        batch.edge(Edge::new(
            main.clone(),
            store.clone(),
            EdgeKind::References,
            EdgeSource::resolved(Provenance::Resolver),
        ));
    }

    /// The fixture's note, labels and claims.
    fn fixture_annotations(
        core: &ProjectKey,
        batch: &mut Snapshot,
        store: &SymbolRef,
        open: &SymbolRef,
        close: &SymbolRef,
    ) -> Result<(), Box<dyn Error>> {
        batch.note(NoteSpec::new(
            "notes/store.md",
            "The store",
            "# The store\n\n`Store::open` reads the log.",
            "hash-note",
        )?);
        batch.note_link(NoteLink::new(
            "notes/store.md",
            NoteLinkKind::Symbol,
            "Store::open",
            Some(open.clone()),
        )?);
        batch.label(LabelSpec::new("persistence", None)?);
        batch.node_label(NodeLabelSpec::new(
            NodeRef::Symbol(open.clone()),
            "persistence",
            LabelOrigin::Human,
        ));
        batch.label(LabelSpec::new("category/kernel", None)?);
        batch.node_label(NodeLabelSpec::new(
            NodeRef::Symbol(store.clone()),
            "category/kernel",
            LabelOrigin::Human,
        ));
        batch.node_label(NodeLabelSpec::new(
            NodeRef::File {
                project: core.clone(),
                path: String::from("src/store.rs"),
            },
            "persistence",
            LabelOrigin::Rule,
        ));
        batch.node_label(NodeLabelSpec::new(
            NodeRef::Note {
                path: String::from("notes/store.md"),
            },
            "persistence",
            LabelOrigin::Model,
        ));
        batch.claim(
            ClaimSpec::new(
                "notes/store.md",
                ClaimKind::Symbol,
                "Store::open",
                "symbol:Store::open",
            )?
            .about(open.clone()),
        );
        batch.coverage(
            ClaimState::new(
                "notes/store.md",
                "symbol:Store::open",
                CoverageStatus::Fresh,
            )?
            .computed("h1")
            .locked("h1"),
        );
        batch.claim(
            ClaimSpec::new(
                "notes/store.md",
                ClaimKind::Symbol,
                "Store::close",
                "symbol:Store::close",
            )?
            .about(close.clone()),
        );
        batch.coverage(
            ClaimState::new(
                "notes/store.md",
                "symbol:Store::close",
                CoverageStatus::Stale,
            )?
            .computed("h2")
            .locked("h1"),
        );
        batch.claim(ClaimSpec::new(
            "notes/store.md",
            ClaimKind::Path,
            "src/main.rs",
            "path:src/main.rs",
        )?);
        batch.coverage(
            ClaimState::new("notes/store.md", "path:src/main.rs", CoverageStatus::Fresh)?
                .computed("h3")
                .locked("h3"),
        );
        Ok(())
    }

    /// The fixture batch, and the symbols the tests reach through it.
    fn fixture_batch() -> Result<(Snapshot, SymbolRef, SymbolRef, SymbolRef), Box<dyn Error>> {
        let core = ProjectKey::parse("core")?;
        let mut batch = Snapshot::new();
        batch.project(ProjectSpec::new(core.clone(), "Core", "crates/core")?);
        batch.file(FileSpec::new(&core, "src/store.rs", "rust", "hash-store")?.sized(1200)?);
        batch.file(FileSpec::new(&core, "src/main.rs", "rust", "hash-main")?.sized(300)?);
        let (store, open, close, main) = fixture_symbols(&core, &mut batch)?;
        fixture_edges(&main, &open, &close, &store, &mut batch);
        fixture_annotations(&core, &mut batch, &store, &open, &close)?;
        Ok((batch, open, close, main))
    }

    fn fixture() -> Result<Fixture, Box<dyn Error>> {
        let dir = crate::replen_testkit::TempDir::new("replen-graph-api")?;
        let (batch, open, close, main) = fixture_batch()?;
        let mut graph = crate::replen_graph::Graph::open_in(dir.path())?;
        graph.write(&batch)?;
        drop(graph);
        Ok(Fixture {
            dir,
            open,
            close,
            main,
        })
    }

    fn run(fixture: &Fixture, query: &GraphQuery) -> Result<Subgraph, Box<dyn Error>> {
        let reader = queries::reader(fixture.path())?;
        Ok(subgraph(&reader, query)?)
    }

    fn labels(subgraph: &Subgraph) -> Vec<&str> {
        subgraph
            .nodes
            .iter()
            .map(|node| node.label.as_str())
            .collect()
    }

    #[test]
    fn a_filter_returns_the_same_nodes_as_the_one_hop_walk() -> Result<(), Box<dyn Error>> {
        let fixture = fixture()?;
        let query = GraphQuery::roots(vec![fixture.open.clone()], 100).expanding(2);
        let answer = run(&fixture, &query)?;
        let reader = queries::reader(fixture.path())?;
        let walk = queries::neighbourhood(&reader, &fixture.open, Budget::walk(1, 100))?;
        let mut expected: BTreeSet<String> = walk
            .rows
            .iter()
            .map(|row| NodeId::symbol(&row.symbol).as_str().to_owned())
            .collect();
        expected.insert(NodeId::symbol(&fixture.open).as_str().to_owned());
        let found: BTreeSet<String> = answer
            .nodes
            .iter()
            .map(|node| node.id.as_str().to_owned())
            .collect();
        assert_eq!(found, expected, "depth two must be the root plus one hop");
        Ok(())
    }

    #[test]
    fn kinds_narrow_the_result_to_one_node_kind() -> Result<(), Box<dyn Error>> {
        let fixture = fixture()?;
        let answer = run(&fixture, &GraphQuery::workspace(100).only(NodeKind::File))?;
        assert_eq!(labels(&answer), vec!["src/main.rs", "src/store.rs"]);
        assert!(answer.nodes.iter().all(|node| node.kind == NodeKind::File));
        Ok(())
    }

    #[test]
    fn labels_match_any_of_and_apply_to_all_three_kinds() -> Result<(), Box<dyn Error>> {
        let fixture = fixture()?;
        let answer = run(
            &fixture,
            &GraphQuery::workspace(100).labels(vec![String::from("persistence")]),
        )?;
        let mut kinds: Vec<NodeKind> = answer.nodes.iter().map(|node| node.kind).collect();
        kinds.sort();
        kinds.dedup();
        assert_eq!(
            kinds,
            vec![NodeKind::File, NodeKind::Symbol, NodeKind::Note]
        );
        assert!(
            answer
                .nodes
                .iter()
                .all(|node| node.labels == vec![String::from("persistence")])
        );
        assert_eq!(answer.nodes.len(), 3);
        Ok(())
    }

    #[test]
    fn visibility_never_matches_a_file_or_a_note() -> Result<(), Box<dyn Error>> {
        let fixture = fixture()?;
        let answer = run(
            &fixture,
            &GraphQuery::workspace(100).visibility(vec![Visibility::Public]),
        )?;
        assert!(
            answer
                .nodes
                .iter()
                .all(|node| node.kind == NodeKind::Symbol)
        );
        assert_eq!(labels(&answer), vec!["Store", "Store::open"]);
        Ok(())
    }

    #[test]
    fn a_coverage_filter_selects_the_gap_set_and_rolls_up_to_the_file() -> Result<(), Box<dyn Error>>
    {
        let fixture = fixture()?;
        let answer = run(
            &fixture,
            &GraphQuery::workspace(100).coverage(vec![CoverageStatus::Stale]),
        )?;
        let found = labels(&answer);
        assert!(found.contains(&"Store::close"), "{found:?}");
        assert!(
            found.contains(&"src/store.rs"),
            "a file whose symbol is stale is stale: {found:?}"
        );
        assert!(
            found.contains(&"The store"),
            "the note that declares the stale claim is stale: {found:?}"
        );
        assert!(!found.contains(&"Store::open"), "{found:?}");
        assert!(!found.contains(&"Store"), "{found:?}");
        Ok(())
    }

    #[test]
    fn a_file_target_includes_its_symbols_and_the_note_that_documents_it()
    -> Result<(), Box<dyn Error>> {
        let fixture = fixture()?;
        let core = ProjectKey::parse("core")?;
        let answer = run(&fixture, &GraphQuery::file(core, "src/store.rs", 100))?;
        assert_eq!(
            labels(&answer),
            vec![
                "src/store.rs",
                "Store",
                "Store::open",
                "Store::close",
                "The store",
            ]
        );
        Ok(())
    }

    #[test]
    fn the_limit_cuts_rows_and_says_how_many_there_were() -> Result<(), Box<dyn Error>> {
        let fixture = fixture()?;
        let answer = run(&fixture, &GraphQuery::workspace(2))?;
        assert_eq!(answer.nodes.len(), 2);
        assert_eq!(answer.summary.returned, 2);
        assert_eq!(answer.summary.matched, 7);
        assert!(answer.summary.cuts.truncated);
        assert_eq!(answer.summary.limit, 2);
        Ok(())
    }

    #[test]
    fn induced_edges_join_only_selected_symbols() -> Result<(), Box<dyn Error>> {
        let fixture = fixture()?;
        let answer = run(
            &fixture,
            &GraphQuery::workspace(100)
                .only(NodeKind::Symbol)
                .visibility(vec![Visibility::Public]),
        )?;
        assert_eq!(answer.nodes.len(), 2);
        assert!(answer.edges.is_empty(), "{:?}", answer.edges);
        let all = run(&fixture, &GraphQuery::workspace(100).only(NodeKind::Symbol))?;
        assert!(
            all.edges.iter().any(|edge| {
                edge.kind == EdgeKind::Calls.tag()
                    && edge.from == NodeId::symbol(&fixture.main)
                    && edge.to == NodeId::symbol(&fixture.open)
            }),
            "{:?}",
            all.edges
        );
        Ok(())
    }

    #[test]
    fn a_claim_draws_a_document_edge_to_its_symbol() -> Result<(), Box<dyn Error>> {
        let fixture = fixture()?;
        let answer = run(&fixture, &GraphQuery::workspace(100))?;
        let from = NodeId::note("notes/store.md");
        assert!(
            answer.edges.iter().any(|edge| edge.kind == DOCUMENTS
                && edge.from == from
                && edge.to == NodeId::symbol(&fixture.open)),
            "{:?}",
            answer.edges
        );
        assert!(
            answer.edges.iter().any(|edge| edge.kind == DOCUMENTS
                && edge.from == from
                && edge.to == NodeId::symbol(&fixture.close)),
            "the second claim is an edge too: {:?}",
            answer.edges
        );
        let core = ProjectKey::parse("core")?;
        assert!(
            answer.edges.iter().any(|edge| edge.kind == DOCUMENTS
                && edge.from == from
                && edge.to == NodeId::file(&core, "src/main.rs")),
            "a path claim documents its file: {:?}",
            answer.edges
        );
        Ok(())
    }

    #[test]
    fn a_missing_file_target_is_refused_and_a_missing_root_is_refused() -> Result<(), Box<dyn Error>>
    {
        let fixture = fixture()?;
        let core = ProjectKey::parse("core")?;
        let reader = queries::reader(fixture.path())?;
        let missing = GraphQuery::file(core.clone(), "src/nope.rs", 10);
        assert!(matches!(
            subgraph(&reader, &missing),
            Err(GraphError::UnknownFile { .. })
        ));
        let ghost = SymbolRef::new(&core, "src/nope.rs#ghost")?;
        let ghost = GraphQuery::roots(vec![ghost], 10);
        assert!(matches!(
            subgraph(&reader, &ghost),
            Err(GraphError::UnknownSymbol { .. })
        ));
        Ok(())
    }

    #[test]
    fn a_clamped_depth_is_reported() -> Result<(), Box<dyn Error>> {
        let fixture = fixture()?;
        let mut query = GraphQuery::roots(vec![fixture.open.clone()], 10);
        query.budget = Budget::walk(99, 10);
        query.expand = true;
        let answer = run(&fixture, &query)?;
        assert!(answer.summary.cuts.clamped);
        assert_eq!(answer.summary.depth, Budget::MAX_DEPTH);
        Ok(())
    }

    #[test]
    fn every_query_is_deterministic_across_two_runs() -> Result<(), Box<dyn Error>> {
        let fixture = fixture()?;
        let query = GraphQuery::workspace(100).expanding(2);
        let first = run(&fixture, &query)?;
        let second = run(&fixture, &query)?;
        assert_eq!(first, second);
        Ok(())
    }

    #[test]
    fn a_depth_walk_filters_the_private_nodes_it_passes_through() -> Result<(), Box<dyn Error>> {
        let fixture = fixture()?;
        let query = GraphQuery::roots(vec![fixture.main.clone()], 100)
            .visibility(vec![Visibility::Public])
            .expanding(2);
        let answer = run(&fixture, &query)?;
        assert!(
            answer
                .nodes
                .iter()
                .all(|node| node.visibility == Some(Visibility::Public)),
            "the private `main` root is filtered, and so is `close`: {:?}",
            labels(&answer)
        );
        assert_eq!(labels(&answer), vec!["Store", "Store::open"]);
        Ok(())
    }

    #[test]
    fn node_ids_are_kind_prefixed_and_stable() -> Result<(), Box<dyn Error>> {
        let core = ProjectKey::parse("core")?;
        let open = SymbolRef::new(&core, local_key("src/store.rs", "Store::open"))?;
        assert_eq!(
            NodeId::symbol(&open).as_str(),
            "symbol:core:src/store.rs#Store::open"
        );
        assert_eq!(
            NodeId::file(&core, "src/store.rs").as_str(),
            "file:core:src/store.rs"
        );
        assert_eq!(
            NodeId::note("notes/store.md").as_str(),
            "note:notes/store.md"
        );
        Ok(())
    }

    #[test]
    fn a_node_is_one_identity_not_one_occurrence() -> Result<(), Box<dyn Error>> {
        let fixture = fixture()?;
        let answer = run(&fixture, &GraphQuery::workspace(100).only(NodeKind::Symbol))?;
        let unique: BTreeSet<&str> = answer.nodes.iter().map(|node| node.id.as_str()).collect();
        assert_eq!(unique.len(), answer.nodes.len());
        assert_eq!(answer.nodes.len(), 4);
        Ok(())
    }

    #[test]
    fn a_document_edge_is_not_a_code_edge() -> Result<(), Box<dyn Error>> {
        let fixture = fixture()?;
        let answer = run(&fixture, &GraphQuery::workspace(100))?;
        for edge in &answer.edges {
            if edge.kind == DOCUMENTS {
                assert_eq!(edge.confidence, Confidence::Resolved.tag());
                assert_eq!(edge.provenance, Provenance::Vault.tag());
            }
        }
        Ok(())
    }
    #[test]
    fn the_bounded_workspace_path_agrees_with_the_full_scan() -> Result<(), Box<dyn Error>> {
        let fixture = fixture()?;
        for limit in [1, 2, 3, 7, 100] {
            let bounded = run(&fixture, &GraphQuery::workspace(limit))?;
            let full = run(
                &fixture,
                &GraphQuery::workspace(limit).kinds(vec![
                    NodeKind::File,
                    NodeKind::Symbol,
                    NodeKind::Note,
                ]),
            )?;
            assert_eq!(bounded.nodes, full.nodes, "limit {limit}");
            assert_eq!(bounded.edges, full.edges, "limit {limit}");
            assert_eq!(bounded.summary.matched, full.summary.matched);
            assert_eq!(bounded.summary.returned, full.summary.returned);
            assert_eq!(bounded.summary.cuts.truncated, full.summary.cuts.truncated);
        }
        Ok(())
    }

    #[test]
    fn a_bounded_query_counts_every_match_before_its_cap() -> Result<(), Box<dyn Error>> {
        let dir = crate::replen_testkit::TempDir::new("replen-graph-api-bounded")?;
        let core = ProjectKey::parse("core")?;
        let mut batch = Snapshot::new();
        batch.project(ProjectSpec::new(core.clone(), "Core", "crates/core")?);
        batch.file(FileSpec::new(&core, "src/many.rs", "rust", "hash-many")?);
        for index in 0..1_000u32 {
            let _symbol = batch.symbol(SymbolDraft::new(
                &core,
                local_key("src/many.rs", &format!("f{index}")),
                format!("f{index}"),
                SymbolKind::Function,
                "src/many.rs",
                Range::new(index + 1, 0, index + 2, 1)?,
            )?);
        }
        let mut graph = crate::replen_graph::Graph::open_in(dir.path())?;
        graph.write(&batch)?;
        drop(graph);
        let reader = queries::reader(dir.path())?;
        let answer = subgraph(&reader, &GraphQuery::workspace(10))?;
        assert_eq!(
            answer.summary.matched, 1_001,
            "one file and a thousand symbols"
        );
        assert_eq!(answer.summary.returned, 10);
        assert_eq!(answer.nodes.len(), 10);
        assert!(answer.summary.cuts.truncated);
        Ok(())
    }
    #[test]
    fn the_category_and_coverage_gap_targets_name_the_two_exports() -> Result<(), Box<dyn Error>> {
        let fixture = fixture()?;
        let category = run(&fixture, &GraphQuery::category("kernel", 100))?;
        assert_eq!(labels(&category), vec!["Store"]);
        assert_eq!(category.nodes[0].category, "kernel");
        let gaps = run(&fixture, &GraphQuery::coverage_gaps(100))?;
        let explicit = run(
            &fixture,
            &GraphQuery::workspace(100)
                .coverage(vec![CoverageStatus::Stale, CoverageStatus::Orphaned]),
        )?;
        assert_eq!(gaps, explicit);
        assert!(!gaps.nodes.iter().any(|node| node.label == "Store::open"));
        Ok(())
    }

    #[test]
    fn the_workspace_fact_is_the_query_the_canvas_uses_at_the_fact_cap()
    -> Result<(), Box<dyn Error>> {
        // The fact is not a second selection: it is `GraphQuery::workspace`
        // at `WORKSPACE_LIMIT`, run over the connection the caller already
        // holds. The assertion compares it to that exact query, so a change
        // that gave the fact its own filters or its own order fails here.
        let fixture = fixture()?;
        let graph = crate::replen_graph::Graph::open_in(fixture.path())?;
        let answer = workspace_subgraph(&graph, WORKSPACE_LIMIT)?;
        let direct = subgraph(graph.connection(), &GraphQuery::workspace(WORKSPACE_LIMIT))?;
        assert_eq!(answer, direct);
        assert_eq!(answer.summary.depth, 0, "a workspace lens is not a walk");
        assert_eq!(answer.summary.limit, WORKSPACE_LIMIT);
        assert_eq!(answer.summary.matched, 7, "two files, four symbols, a note");
        assert_eq!(answer.summary.returned, 7);
        assert!(!answer.summary.cuts.truncated);
        assert_ne!(answer.nodes, Vec::new());
        Ok(())
    }

    #[test]
    fn the_workspace_fact_caps_the_row_page_and_states_the_cut() -> Result<(), Box<dyn Error>> {
        // A fact carrying the whole graph is the failure this cap exists to
        // prevent. This is the row-cap case, not a hundred-thousand-node
        // benchmark: a thousand and one rows is the smallest graph that
        // proves the page is cut, and `MAX_SCAN` and `MAX_EDGES` still bound
        // the scan and edge cases at 200,000 and 100,000. The name says what
        // it builds.
        let dir = crate::replen_testkit::TempDir::new("replen-graph-workspace-fact")?;
        let core = ProjectKey::parse("core")?;
        let mut batch = Snapshot::new();
        batch.project(ProjectSpec::new(core.clone(), "Core", "crates/core")?);
        batch.file(FileSpec::new(&core, "src/many.rs", "rust", "hash-many")?);
        for index in 0..1_001u32 {
            let _symbol = batch.symbol(SymbolDraft::new(
                &core,
                local_key("src/many.rs", &format!("f{index}")),
                format!("f{index}"),
                SymbolKind::Function,
                "src/many.rs",
                Range::new(index + 1, 0, index + 2, 1)?,
            )?);
        }
        let mut graph = crate::replen_graph::Graph::open_in(dir.path())?;
        graph.write(&batch)?;
        let answer = workspace_subgraph(&graph, WORKSPACE_LIMIT)?;
        assert_eq!(answer.summary.matched, 1_002);
        assert_eq!(answer.summary.returned, WORKSPACE_LIMIT);
        assert_eq!(answer.nodes.len(), WORKSPACE_LIMIT);
        assert_eq!(answer.summary.limit, WORKSPACE_LIMIT);
        assert!(answer.summary.cuts.truncated);
        assert!(
            answer.nodes.len() < answer.summary.matched,
            "the fact must not carry every matched node"
        );
        Ok(())
    }
}
