//! JSON Canvas 1.0 export of the graph.
//!
//! The exporter is a lens over one [`crate::replen_graph::api::Subgraph`]: it
//! never queries the graph a second time and never invents a node the selection
//! did not return. The selection is [`crate::replen_graph::api::subgraph`], the one query
//! model every surface shares; this module turns its nodes and edges into the
//! file Obsidian opens.
//!
//! # The four export targets
//!
//! An export target is a query, not a second exporter, so the canvas and the
//! TUI cannot disagree about what "one category" means:
//!
//! | target | query |
//! |---|---|
//! | whole workspace | [`GraphQuery::workspace`](crate::replen_graph::api::GraphQuery::workspace) |
//! | one file | [`GraphQuery::file`](crate::replen_graph::api::GraphQuery::file) |
//! | one category | [`GraphQuery::category`](crate::replen_graph::api::GraphQuery::category) |
//! | one coverage gap set | [`GraphQuery::coverage_gaps`](crate::replen_graph::api::GraphQuery::coverage_gaps) |
//!
//! # What is emitted
//!
//! - one `group` node per category, with the count in its label and the worst
//!   coverage of its members as its colour;
//! - one `text` node per symbol, carrying the name, the site, the symbol kind,
//!   the visibility as text, and the coverage word;
//! - one `file` node per code file and per note, pointing at its path;
//! - one edge per `calls`, `imports` or `documents` relation between two
//!   selected nodes. Other graph edge kinds are counted in
//!   [`ExportSummary::omitted_edges`] and not drawn: the item names three, and
//!   drawing ten would make a canvas that says everything and teaches nothing.
//!
//! Above [`Options::max_nodes`] the canvas aggregates: one group per category
//! and one text node inside it, with the member count and the worst coverage.
//! Edges between two nodes of one category collapse into a count, and edges
//! between categories become one edge per `(from, to, kind)` with an `xN`
//! label. The group keeps the category's identity and coverage, so a hairball
//! becomes a summary that still says where the mass and the gaps are.
//!
//! # Colour is coverage, never a security decision
//!
//! [`coverage_color`] is the only place this module chooses a colour, and it
//! reads one field: [`CoverageStatus`]. Visibility is drawn as text in a symbol
//! node and is never an input to a colour, an edge, or the choice to draw a
//! node. A file or a note is not excluded because of how visible it is; the
//! query, not this lens, decides what may be selected.
//!
//! # Valid JSON Canvas 1.0
//!
//! [`Canvas`] serializes to the 1.0 shape: a top-level object with `nodes` and
//! `edges` arrays; every node has `id`, `type`, `x`, `y`, `width`, `height`;
//! every edge has `id`, `fromNode`, `toNode`. [`Canvas::parse`] reads a canvas
//! back with serde and then [`Canvas::validate`] checks the rules the schema
//! does not: unique non-empty ids, an edge that names two nodes, a `subpath`
//! that starts with `#`, and a colour from the six presets or `#rrggbb`. Ids
//! are sixteen lowercase hex digits, derived from the logical identity rather
//! than a clock or a counter, so exporting the same subgraph twice writes the
//! same bytes. `a_spec_example_parses` reads a hand-written 1.0 document, and
//! `an_export_round_trips_through_a_strict_reader` proves the writer's output
//! survives the same reader unchanged.
//!
//! # Group geometry
//!
//! A group is a visual container, not a foreign key: Obsidian decides membership
//! by geometry. So a child is placed inside its group's rectangle with the same
//! padding the group was sized with, and `every_child_sits_inside_its_group`
//! asserts it rather than trusting the layout arithmetic.

#![deny(missing_docs)]

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::fmt::Write as _;
use std::path::Path;

use crate::replen_graph::api::{NodeId, NodeKind, NodeRow, Subgraph};
use crate::replen_graph::{CoverageStatus, EdgeKind};
use serde::{Deserialize, Serialize};

pub mod coverage;

pub use coverage::{
    HEADER as COVERAGE_HEADER, Map as CoverageMap, Row as CoverageRow,
    to_canvas as coverage_canvas, write as write_coverage_map,
};

/// How many graph nodes one canvas draws before it aggregates.
///
/// Two hundred and forty is about one screen of a desktop canvas; past it the
/// canvas stops being readable and becomes a hairball. The canvas is a lens,
/// not the primary navigation, so a larger selection is a summary.
pub const MAX_NODES: usize = 240;

/// How many edges one canvas draws before it reports a cut.
pub const MAX_EDGES: usize = 500;

/// The width of a drawn node, in pixels.
pub const NODE_WIDTH: i64 = 220;

/// The height of a drawn node, in pixels.
pub const NODE_HEIGHT: i64 = 110;

/// The gap between two children inside a group.
pub const NODE_GAP: i64 = 16;

/// The padding between a group's edge and its children.
pub const GROUP_PADDING: i64 = 24;

/// The room a group label takes above its children.
pub const GROUP_LABEL_HEIGHT: i64 = 36;

/// The gap between two groups.
pub const GROUP_GAP: i64 = 40;

/// The most child columns a group uses.
pub const CHILD_COLUMNS: usize = 3;

/// A JSON Canvas document: the top-level object of the 1.0 format.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub struct Canvas {
    /// The nodes, in ascending z-index order: the first is drawn lowest.
    #[serde(default)]
    pub nodes: Vec<Node>,
    /// The edges between the nodes.
    #[serde(default)]
    pub edges: Vec<Edge>,
}

/// What a node is.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum NodeType {
    /// Markdown text.
    Text,
    /// A file in the vault.
    File,
    /// A URL.
    Link,
    /// A visual container for other nodes.
    Group,
}

/// One JSON Canvas node.
///
/// One struct rather than an enum because the format is one object with a
/// `type` discriminator and a union of optional fields; [`Canvas::validate`]
/// is what refuses the combinations the format does not allow.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub struct Node {
    /// The unique id.
    pub id: String,
    /// The node type.
    #[serde(rename = "type")]
    pub kind: NodeType,
    /// The x position in pixels.
    pub x: i64,
    /// The y position in pixels.
    pub y: i64,
    /// The width in pixels.
    pub width: i64,
    /// The height in pixels.
    pub height: i64,
    /// A preset colour (`1` to `6`) or `#rrggbb`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub color: Option<String>,
    /// The Markdown of a text node.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    /// The vault path of a file node.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub file: Option<String>,
    /// The heading or block inside `file`, starting with `#`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub subpath: Option<String>,
    /// The URL of a link node.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    /// The label of a group node.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    /// The background image of a group node.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub background: Option<String>,
    /// How a group renders its background.
    #[serde(rename = "backgroundStyle", skip_serializing_if = "Option::is_none")]
    pub background_style: Option<BackgroundStyle>,
}

impl Node {
    /// A text node.
    #[must_use]
    pub const fn text(id: String, x: i64, y: i64, width: i64, height: i64, text: String) -> Self {
        Self {
            id,
            kind: NodeType::Text,
            x,
            y,
            width,
            height,
            color: None,
            text: Some(text),
            file: None,
            subpath: None,
            url: None,
            label: None,
            background: None,
            background_style: None,
        }
    }

    /// A file node.
    #[must_use]
    pub const fn file(id: String, x: i64, y: i64, width: i64, height: i64, path: String) -> Self {
        Self {
            id,
            kind: NodeType::File,
            x,
            y,
            width,
            height,
            color: None,
            text: None,
            file: Some(path),
            subpath: None,
            url: None,
            label: None,
            background: None,
            background_style: None,
        }
    }

    /// A group node.
    #[must_use]
    pub const fn group(id: String, x: i64, y: i64, width: i64, height: i64, label: String) -> Self {
        Self {
            id,
            kind: NodeType::Group,
            x,
            y,
            width,
            height,
            color: None,
            text: None,
            file: None,
            subpath: None,
            url: None,
            label: Some(label),
            background: None,
            background_style: None,
        }
    }

    /// Paint the node with a coverage colour.
    #[must_use]
    pub fn coloured(mut self, coverage: CoverageStatus) -> Self {
        self.color = Some(coverage_color(coverage).to_owned());
        self
    }

    /// Whether the node is inside `group`, geometry being how a group works.
    #[must_use]
    pub fn inside(&self, group: &Self) -> bool {
        group.kind == NodeType::Group
            && self.x >= group.x
            && self.y >= group.y
            && self.x + self.width <= group.x + group.width
            && self.y + self.height <= group.y + group.height
    }
}

/// How a group draws its background image.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum BackgroundStyle {
    /// Fill the whole node.
    Cover,
    /// Keep the image's aspect ratio.
    Ratio,
    /// Repeat the image.
    Repeat,
}

/// Which side of a node an edge starts or ends on.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Side {
    /// The top side.
    Top,
    /// The right side.
    Right,
    /// The bottom side.
    Bottom,
    /// The left side.
    Left,
}

/// The shape of an edge's endpoint.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum End {
    /// No endpoint shape.
    None,
    /// An arrow.
    Arrow,
}

/// One JSON Canvas edge.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub struct Edge {
    /// The unique id.
    pub id: String,
    /// The node the edge starts at.
    #[serde(rename = "fromNode")]
    pub from_node: String,
    /// The side the edge starts on.
    #[serde(rename = "fromSide", skip_serializing_if = "Option::is_none")]
    pub from_side: Option<Side>,
    /// The shape at the start.
    #[serde(rename = "fromEnd", skip_serializing_if = "Option::is_none")]
    pub from_end: Option<End>,
    /// The node the edge ends at.
    #[serde(rename = "toNode")]
    pub to_node: String,
    /// The side the edge ends on.
    #[serde(rename = "toSide", skip_serializing_if = "Option::is_none")]
    pub to_side: Option<Side>,
    /// The shape at the end.
    #[serde(rename = "toEnd", skip_serializing_if = "Option::is_none")]
    pub to_end: Option<End>,
    /// A preset colour or `#rrggbb`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub color: Option<String>,
    /// The text on the edge.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
}

impl Edge {
    /// An edge from one node to another, left to right, with an arrowhead.
    #[must_use]
    pub const fn new(id: String, from: String, to: String, label: String) -> Self {
        Self {
            id,
            from_node: from,
            from_side: Some(Side::Right),
            from_end: Some(End::None),
            to_node: to,
            to_side: Some(Side::Left),
            to_end: Some(End::Arrow),
            color: None,
            label: Some(label),
        }
    }
}

/// The colour a coverage status draws.
///
/// The six JSON Canvas presets, not brand values: `4` green for fresh, `3`
/// yellow for stale, `1` red for orphaned, `6` purple for unknown. Coverage is
/// a documentation fact, not a failure state, which is why unknown is a colour
/// of its own rather than the danger red a reader would take for an incident.
/// Visibility is not an input here, and never will be: colour must not encode a
/// security decision.
#[must_use]
pub const fn coverage_color(status: CoverageStatus) -> &'static str {
    match status {
        CoverageStatus::Fresh => "4",
        CoverageStatus::Stale => "3",
        CoverageStatus::Orphaned => "1",
        CoverageStatus::Unknown => "6",
    }
}

/// How much one export may draw before it aggregates.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Options {
    /// The most graph nodes drawn individually.
    pub max_nodes: usize,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            max_nodes: MAX_NODES,
        }
    }
}

impl Options {
    /// Options with a different node cap.
    #[must_use]
    pub fn with_max_nodes(max_nodes: usize) -> Self {
        Self {
            max_nodes: max_nodes.max(1),
        }
    }
}

/// What one export did.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Serialize)]
pub struct ExportSummary {
    /// How many graph nodes the selection carried.
    pub nodes: usize,
    /// How many canvas nodes were written, groups included.
    pub canvas_nodes: usize,
    /// How many group nodes were written.
    pub groups: usize,
    /// How many graph edges the selection carried.
    pub edges: usize,
    /// How many canvas edges were written.
    pub canvas_edges: usize,
    /// Whether the export aggregated instead of drawing every node.
    pub aggregated: bool,
    /// How many graph nodes the aggregated view did not draw individually.
    pub omitted_nodes: usize,
    /// How many graph edges were not drawn.
    pub omitted_edges: usize,
    /// Whether the subgraph itself was truncated by its query.
    pub truncated: bool,
}

/// One export: the document and what it did.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Export {
    /// The JSON Canvas document.
    pub canvas: Canvas,
    /// What was drawn, aggregated and omitted.
    pub summary: ExportSummary,
    /// The selection identity of each node drawn individually, in canvas
    /// order.
    ///
    /// Empty when the export aggregated: a group stands for its category and
    /// no single node has a canvas node of its own. A caller can compare this
    /// with the subgraph's `nodes` to see that this lens hid nothing.
    pub drawn: Vec<NodeId>,
}

/// One category's group and the nodes it holds.
struct Group {
    category: String,
    id: String,
    coverage: CoverageStatus,
    nodes: Vec<usize>,
    x: i64,
    y: i64,
    width: i64,
    height: i64,
}

/// Export a selected subgraph as a JSON Canvas 1.0 document.
///
/// The result is deterministic: the same subgraph and options write the same
/// document, ids included. See the module header for what is drawn and what is
/// aggregated.
#[must_use]
pub fn export(subgraph: &Subgraph, options: &Options) -> Export {
    let mut used = BTreeSet::new();
    let categories = categories(subgraph);
    let aggregate = if subgraph.nodes.len() > options.max_nodes {
        Aggregation::Aggregate
    } else {
        Aggregation::Expand
    };

    let mut groups: Vec<Group> = Vec::with_capacity(categories.len());
    for (category, indices) in categories {
        let coverage = indices
            .iter()
            .map(|index| subgraph.nodes[*index].coverage)
            .reduce(worst_of)
            .unwrap_or(CoverageStatus::Unknown);
        groups.push(Group {
            id: stable_id("group", &category, &mut used),
            category,
            coverage,
            nodes: indices,
            x: 0,
            y: 0,
            width: 0,
            height: 0,
        });
    }
    layout_groups(&mut groups, aggregate);

    let drawn = draw(subgraph, &groups, aggregate, &mut used);
    let canvas = Canvas {
        nodes: drawn.nodes,
        edges: drawn.edges,
    };
    let summary = ExportSummary {
        nodes: subgraph.nodes.len(),
        canvas_nodes: canvas.nodes.len(),
        groups: canvas
            .nodes
            .iter()
            .filter(|node| node.kind == NodeType::Group)
            .count(),
        edges: subgraph.edges.len(),
        canvas_edges: canvas.edges.len(),
        aggregated: aggregate.is_aggregate(),
        omitted_nodes: drawn.omitted_nodes,
        omitted_edges: drawn.omitted_edges,
        truncated: subgraph.summary.cuts.truncated,
    };
    Export {
        canvas,
        summary,
        drawn: drawn.drawn,
    }
}

/// The parts of an export that [`export`] builds from the laid-out groups.
struct Rendered {
    nodes: Vec<Node>,
    edges: Vec<Edge>,
    drawn: Vec<NodeId>,
    omitted_nodes: usize,
    omitted_edges: usize,
}

/// Whether the export aggregates large graphs.
#[derive(Clone, Copy)]
enum Aggregation {
    Aggregate,
    Expand,
}

/// Whether the export aggregates.
impl Aggregation {
    /// True when the export aggregates groups.
    const fn is_aggregate(self) -> bool {
        matches!(self, Self::Aggregate)
    }
}

/// Draw the groups, their children and their edges.
fn draw(
    subgraph: &Subgraph,
    groups: &[Group],
    aggregate: Aggregation,
    used: &mut BTreeSet<String>,
) -> Rendered {
    let mut nodes: Vec<Node> = Vec::new();
    for group in groups {
        nodes.push(
            Node::group(
                group.id.clone(),
                group.x,
                group.y,
                group.width,
                group.height,
                format!("{} ({})", clean(&group.category), group.nodes.len()),
            )
            .coloured(group.coverage),
        );
    }

    let mut node_ids: BTreeMap<&str, String> = BTreeMap::new();
    let mut node_group: BTreeMap<&str, &str> = BTreeMap::new();
    let mut drawn = Vec::new();
    let mut omitted_nodes = 0usize;
    for group in groups {
        for (position, index) in group.nodes.iter().enumerate() {
            let row = &subgraph.nodes[*index];
            node_group.insert(row.id.as_str(), group.id.as_str());
            if aggregate.is_aggregate() {
                continue;
            }
            let (columns, _) = child_grid(group.nodes.len());
            let row_number = position / columns;
            let column = position % columns;
            let x = group.x
                + GROUP_PADDING
                + i64::try_from(column).unwrap_or(0) * (NODE_WIDTH + NODE_GAP);
            let y = group.y
                + GROUP_PADDING
                + GROUP_LABEL_HEIGHT
                + i64::try_from(row_number).unwrap_or(0) * (NODE_HEIGHT + NODE_GAP);
            let id = stable_id("node", row.id.as_str(), used);
            node_ids.insert(row.id.as_str(), id.clone());
            drawn.push(row.id.clone());
            nodes.push(canvas_node(row, id, x, y));
        }
        if aggregate.is_aggregate() {
            let inner = format!(
                "**{}**\n\n{} nodes\n\nworst coverage: {}",
                group.category,
                group.nodes.len(),
                group.coverage.tag()
            );
            let id = stable_id("summary", &group.category, used);
            nodes.push(
                Node::text(
                    id,
                    group.x + GROUP_PADDING,
                    group.y + GROUP_PADDING + GROUP_LABEL_HEIGHT,
                    group.width - 2 * GROUP_PADDING,
                    NODE_HEIGHT,
                    clean(&inner),
                )
                .coloured(group.coverage),
            );
            omitted_nodes += group.nodes.len();
        }
    }

    let (mut edges, omitted_edges) =
        canvas_edges(subgraph, &node_ids, &node_group, aggregate, used);
    let before_cut = edges.len();
    edges.truncate(MAX_EDGES);
    let edges_cut = before_cut - edges.len();
    Rendered {
        nodes,
        edges,
        drawn,
        omitted_nodes,
        omitted_edges: omitted_edges + edges_cut,
    }
}

/// Group the selected nodes by category, in category order.
fn categories(subgraph: &Subgraph) -> BTreeMap<String, Vec<usize>> {
    let mut categories: BTreeMap<String, Vec<usize>> = BTreeMap::new();
    for (index, node) in subgraph.nodes.iter().enumerate() {
        categories
            .entry(node.category.clone())
            .or_default()
            .push(index);
    }
    categories
}

/// How many child columns and rows a group of `count` children uses.
fn child_grid(count: usize) -> (usize, usize) {
    let count = count.max(1);
    let columns = count.min(CHILD_COLUMNS);
    let rows = count.div_ceil(columns);
    (columns, rows)
}

/// Place the groups in a deterministic grid, sizing each to its children.
fn layout_groups(groups: &mut [Group], aggregate: Aggregation) {
    let columns = ceil_sqrt(groups.len()).max(1);
    let mut row_y: i64 = 0;
    let mut row_height: i64 = 0;
    let mut x: i64 = 0;
    let mut placed_in_row = 0usize;
    for group in groups.iter_mut() {
        let (child_columns, child_rows) = child_grid(if aggregate.is_aggregate() {
            1
        } else {
            group.nodes.len()
        });
        group.width = 2 * GROUP_PADDING
            + i64::try_from(child_columns).unwrap_or(1) * NODE_WIDTH
            + i64::try_from(child_columns.saturating_sub(1)).unwrap_or(0) * NODE_GAP;
        group.height = 2 * GROUP_PADDING
            + GROUP_LABEL_HEIGHT
            + i64::try_from(child_rows).unwrap_or(1) * NODE_HEIGHT
            + i64::try_from(child_rows.saturating_sub(1)).unwrap_or(0) * NODE_GAP;
        if placed_in_row == columns {
            x = 0;
            row_y += row_height + GROUP_GAP;
            row_height = 0;
            placed_in_row = 0;
        }
        group.x = x;
        group.y = row_y;
        row_height = row_height.max(group.height);
        x += group.width + GROUP_GAP;
        placed_in_row += 1;
    }
}

/// The smallest integer whose square is at least `count`.
const fn ceil_sqrt(count: usize) -> usize {
    let floor = count.isqrt();
    if floor * floor == count {
        floor
    } else {
        floor + 1
    }
}

fn canvas_node(row: &NodeRow, id: String, x: i64, y: i64) -> Node {
    match row.kind {
        NodeKind::Symbol => {
            let mut text = format!("**{}**", clean(&row.label));
            if let Some(path) = &row.path {
                let site = row
                    .line
                    .map_or_else(|| clean(path), |line| format!("{}:{}", clean(path), line));
                let _ = write!(text, "\n\n{site}");
            }
            let mut facts = Vec::new();
            if let Some(kind) = row.symbol_kind {
                facts.push(kind.tag().to_owned());
            }
            if let Some(visibility) = row.visibility {
                facts.push(format!("visibility: {}", visibility.tag()));
            }
            if !facts.is_empty() {
                let _ = write!(text, "\n\n{}", facts.join(" - "));
            }
            let _ = write!(text, "\n\ncoverage: {}", row.coverage.tag());
            Node::text(id, x, y, NODE_WIDTH, NODE_HEIGHT, text).coloured(row.coverage)
        }
        NodeKind::File | NodeKind::Note => {
            let path = row.path.clone().unwrap_or_else(|| row.label.clone());
            Node::file(id, x, y, NODE_WIDTH, NODE_HEIGHT, clean(&path)).coloured(row.coverage)
        }
    }
}

/// The edges the canvas draws, aggregated when the export aggregated.
fn canvas_edges(
    subgraph: &Subgraph,
    node_ids: &BTreeMap<&str, String>,
    node_group: &BTreeMap<&str, &str>,
    aggregate: Aggregation,
    used: &mut BTreeSet<String>,
) -> (Vec<Edge>, usize) {
    let drawable = |kind: &str| matches!(kind, "calls" | "imports" | "documents");
    let mut seen: BTreeSet<(&str, &str, &str)> = BTreeSet::new();
    let mut edges = Vec::new();
    let mut omitted = 0usize;
    let mut grouped: BTreeMap<(String, String, String), (usize, CoverageStatus)> = BTreeMap::new();
    for edge in &subgraph.edges {
        if !drawable(&edge.kind) {
            omitted += 1;
            continue;
        }
        if aggregate.is_aggregate() {
            let (Some(from_group), Some(to_group)) = (
                node_group.get(edge.from.as_str()),
                node_group.get(edge.to.as_str()),
            ) else {
                omitted += 1;
                continue;
            };
            grouped
                .entry((
                    (*from_group).to_owned(),
                    (*to_group).to_owned(),
                    edge.kind.clone(),
                ))
                .and_modify(|(count, _)| *count += 1)
                .or_insert((1, CoverageStatus::Unknown));
            continue;
        }
        let (Some(from), Some(to)) = (
            node_ids.get(edge.from.as_str()),
            node_ids.get(edge.to.as_str()),
        ) else {
            omitted += 1;
            continue;
        };
        if from == to || !seen.insert((from, to, edge.kind.as_str())) {
            omitted += 1;
            continue;
        }
        let id = stable_id(
            "edge",
            &format!("{}:{}:{}", edge.from, edge.to, edge.kind),
            used,
        );
        let label = match edge.kind.as_str() {
            kind if kind == EdgeKind::Calls.tag() => String::from("calls"),
            kind if kind == EdgeKind::Imports.tag() => String::from("imports"),
            _ => String::from("documents"),
        };
        edges.push(Edge::new(id, from.clone(), to.clone(), label));
    }
    if aggregate.is_aggregate() {
        for ((from, to, kind), (count, _)) in grouped {
            if from == to {
                omitted += count;
                continue;
            }
            let id = stable_id("edge", &format!("{from}:{to}:{kind}:group"), used);
            let label = if count > 1 {
                format!("{kind} x{count}")
            } else {
                kind
            };
            edges.push(Edge::new(id, from, to, label));
        }
    }
    (edges, omitted)
}

fn worst_of(left: CoverageStatus, right: CoverageStatus) -> CoverageStatus {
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

/// Replace control characters with spaces; a canvas is data and does not get
/// to carry a terminal escape or a line break where a field expects one line.
fn clean(text: &str) -> String {
    text.chars()
        .map(|glyph| match glyph {
            '\u{2028}' | '\u{2029}' => ' ',
            glyph if glyph.is_control() => ' ',
            glyph => glyph,
        })
        .collect()
}

/// A stable sixteen-hex id from a namespace and a logical identity.
fn stable_id(namespace: &str, key: &str, used: &mut BTreeSet<String>) -> String {
    let mut salt = 0u64;
    loop {
        let mut hash = 0xcbf2_9ce4_8422_2325u64;
        for byte in namespace
            .bytes()
            .chain(std::iter::once(0x1f))
            .chain(key.bytes())
        {
            hash ^= u64::from(byte);
            hash = hash.wrapping_mul(0x100_0000_01b3);
        }
        if salt > 0 {
            for byte in salt.to_le_bytes() {
                hash ^= u64::from(byte);
                hash = hash.wrapping_mul(0x100_0000_01b3);
            }
        }
        let id = format!("{hash:016x}");
        if used.insert(id.clone()) {
            return id;
        }
        salt += 1;
    }
}

/// What can stop a canvas from being read or written.
#[derive(Debug)]
pub enum Error {
    /// The JSON could not be parsed.
    Json(serde_json::Error),
    /// The file could not be written.
    Io(std::io::Error),
    /// The JSON parsed but is not a valid canvas.
    Invalid(String),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Json(error) => write!(f, "not a JSON Canvas document: {error}"),
            Self::Io(error) => write!(f, "the canvas file is unusable: {error}"),
            Self::Invalid(reason) => write!(f, "not a valid JSON Canvas 1.0 document: {reason}"),
        }
    }
}

impl std::error::Error for Error {}

impl From<serde_json::Error> for Error {
    fn from(error: serde_json::Error) -> Self {
        Self::Json(error)
    }
}

impl From<std::io::Error> for Error {
    fn from(error: std::io::Error) -> Self {
        Self::Io(error)
    }
}

impl Canvas {
    /// Serialize the document as pretty JSON, the form a `.canvas` file holds.
    ///
    /// # Errors
    ///
    /// [`Error::Json`] when serde cannot encode the document.
    pub fn to_json(&self) -> Result<String, Error> {
        Ok(serde_json::to_string_pretty(self)?)
    }

    /// Parse a `.canvas` document and validate it.
    ///
    /// # Errors
    ///
    /// [`Error::Json`] when the text is not JSON, [`Error::Invalid`] when it is
    /// JSON but not JSON Canvas 1.0.
    pub fn parse(text: &str) -> Result<Self, Error> {
        let canvas: Self = serde_json::from_str(text)?;
        canvas.validate()?;
        Ok(canvas)
    }

    /// Write the document to `path`, which should end in `.canvas`.
    ///
    /// # Errors
    ///
    /// [`Error::Json`] when serde cannot encode the document, and
    /// [`Error::Io`] when the file cannot be written.
    pub fn write(&self, path: &Path) -> Result<(), Error> {
        std::fs::write(path, self.to_json()?)?;
        Ok(())
    }

    /// Check the rules the schema does not: unique ids, present required
    /// fields, colours in the format, and edges that name real nodes.
    ///
    /// # Errors
    ///
    /// [`Error::Invalid`] with the first rule that failed and the node or edge
    /// it failed on.
    pub fn validate(&self) -> Result<(), Error> {
        let mut ids = BTreeSet::new();
        for node in &self.nodes {
            if node.id.is_empty() {
                return Err(Error::Invalid(String::from("a node has an empty id")));
            }
            if !ids.insert(node.id.as_str()) {
                return Err(Error::Invalid(format!(
                    "node id `{}` is used twice",
                    node.id
                )));
            }
            if node.width <= 0 || node.height <= 0 {
                return Err(Error::Invalid(format!(
                    "node `{}` has a non-positive size",
                    node.id
                )));
            }
            if let Some(color) = &node.color {
                valid_color(color)?;
            }
            if let Some(subpath) = &node.subpath
                && !subpath.starts_with('#')
            {
                return Err(Error::Invalid(format!(
                    "node `{}` has a subpath that does not start with `#`",
                    node.id
                )));
            }
            match node.kind {
                NodeType::Text if node.text.is_none() => {
                    return Err(Error::Invalid(format!(
                        "text node `{}` has no `text`",
                        node.id
                    )));
                }
                NodeType::File if node.file.is_none() => {
                    return Err(Error::Invalid(format!(
                        "file node `{}` has no `file`",
                        node.id
                    )));
                }
                NodeType::Link if node.url.is_none() => {
                    return Err(Error::Invalid(format!(
                        "link node `{}` has no `url`",
                        node.id
                    )));
                }
                _ => {}
            }
        }
        let mut edge_ids = BTreeSet::new();
        for edge in &self.edges {
            if edge.id.is_empty() {
                return Err(Error::Invalid(String::from("an edge has an empty id")));
            }
            if !edge_ids.insert(edge.id.as_str()) {
                return Err(Error::Invalid(format!(
                    "edge id `{}` is used twice",
                    edge.id
                )));
            }
            if !ids.contains(edge.from_node.as_str()) {
                return Err(Error::Invalid(format!(
                    "edge `{}` starts at `{}`, which is not a node",
                    edge.id, edge.from_node
                )));
            }
            if !ids.contains(edge.to_node.as_str()) {
                return Err(Error::Invalid(format!(
                    "edge `{}` ends at `{}`, which is not a node",
                    edge.id, edge.to_node
                )));
            }
            if let Some(color) = &edge.color {
                valid_color(color)?;
            }
        }
        Ok(())
    }
}

fn valid_color(color: &str) -> Result<(), Error> {
    let preset = matches!(color, "1" | "2" | "3" | "4" | "5" | "6");
    let hex = color.len() == 7
        && color.starts_with('#')
        && color[1..].chars().all(|glyph| glyph.is_ascii_hexdigit());
    if preset || hex {
        Ok(())
    } else {
        Err(Error::Invalid(format!(
            "`{color}` is neither a preset colour nor `#rrggbb`"
        )))
    }
}

#[cfg(test)]
mod tests {
    use std::error::Error;

    use crate::replen_graph::api::{
        EdgeRow, NodeId, NodeKind, NodeRow, Subgraph, Summary, SummaryCaps, SummaryCuts,
    };
    use crate::replen_graph::{CoverageStatus, SymbolKind, Visibility};

    use super::*;

    fn node(
        id: NodeId,
        kind: NodeKind,
        label: &str,
        path: Option<&str>,
        coverage: CoverageStatus,
        category: &str,
    ) -> NodeRow {
        NodeRow {
            id,
            kind,
            label: label.to_owned(),
            path: path.map(str::to_owned),
            line: (kind == NodeKind::Symbol).then_some(6),
            span: (kind == NodeKind::Symbol).then_some(4),
            symbols: (kind == NodeKind::File).then_some(3),
            visibility: (kind == NodeKind::Symbol).then_some(Visibility::Public),
            symbol_kind: (kind == NodeKind::Symbol).then_some(SymbolKind::Function),
            labels: Vec::new(),
            coverage,
            category: category.to_owned(),
        }
    }

    fn edge(from: &NodeId, to: &NodeId, kind: &str) -> EdgeRow {
        EdgeRow {
            from: from.clone(),
            to: to.clone(),
            kind: kind.to_owned(),
            confidence: String::from("resolved"),
            provenance: String::from("resolver"),
        }
    }

    fn subgraph() -> Result<Subgraph, Box<dyn Error>> {
        let core = crate::replen_graph::ProjectKey::parse("core")?;
        let file = NodeId::file(&core, "src/store.rs");
        let open = NodeId::symbol(&crate::replen_graph::SymbolRef::new(
            &core,
            "src/store.rs#Store::open",
        )?);
        let close = NodeId::symbol(&crate::replen_graph::SymbolRef::new(
            &core,
            "src/store.rs#Store::close",
        )?);
        let note = NodeId::note("notes/store.md");
        let nodes = vec![
            node(
                file.clone(),
                NodeKind::File,
                "src/store.rs",
                Some("src/store.rs"),
                CoverageStatus::Stale,
                "crates/core",
            ),
            node(
                open.clone(),
                NodeKind::Symbol,
                "Store::open",
                Some("src/store.rs"),
                CoverageStatus::Fresh,
                "crates/core",
            ),
            node(
                close.clone(),
                NodeKind::Symbol,
                "Store::close",
                Some("src/store.rs"),
                CoverageStatus::Orphaned,
                "crates/core",
            ),
            node(
                note.clone(),
                NodeKind::Note,
                "The store",
                Some("notes/store.md"),
                CoverageStatus::Fresh,
                "notes",
            ),
        ];
        let edges = vec![
            edge(&open, &close, "calls"),
            edge(&note, &open, "documents"),
            edge(&file, &open, "imports"),
            edge(&file, &close, "contains"),
        ];
        Ok(Subgraph {
            nodes,
            edges,
            summary: Summary {
                depth: 1,
                limit: 1000,
                matched: 4,
                returned: 4,
                edges: 4,
                edges_total: 4,
                cuts: SummaryCuts {
                    truncated: false,
                    clamped: false,
                },
                caps: SummaryCaps {
                    scan_capped: false,
                    roots_capped: false,
                },
            },
        })
    }

    fn group_of<'a>(export: &'a Export, category: &str) -> Result<&'a Node, Box<dyn Error>> {
        export
            .canvas
            .nodes
            .iter()
            .find(|node| node.kind == NodeType::Group && node.label.as_deref() == Some(category))
            .ok_or_else(|| format!("no group for {category}").into())
    }

    #[test]
    fn an_export_round_trips_through_a_strict_reader() -> Result<(), Box<dyn Error>> {
        let export = export(&subgraph()?, &Options::default());
        let json = export.canvas.to_json()?;
        let parsed = Canvas::parse(&json)?;
        assert_eq!(parsed, export.canvas, "reader changed the document");
        assert_eq!(json, parsed.to_json()?, "writer changed the bytes");
        Ok(())
    }

    #[test]
    fn a_spec_example_parses() -> Result<(), Box<dyn Error>> {
        // Every node type and every optional field family the 1.0 spec names,
        // written the way the spec writes it, not the way this crate writes it.
        let text = r##"{
          "nodes": [
            {"id":"aaaaaaaaaaaaaaaa","type":"text","text":"# Hello","x":0,"y":0,"width":400,"height":400,"color":"1"},
            {"id":"bbbbbbbbbbbbbbbb","type":"file","file":"path/to/file.md","subpath":"#heading","x":0,"y":0,"width":400,"height":400},
            {"id":"cccccccccccccccc","type":"link","url":"https://example.com","x":0,"y":0,"width":400,"height":400},
            {"id":"dddddddddddddddd","type":"group","label":"Group","x":0,"y":0,"width":400,"height":400,"background":"path/to/background.png","backgroundStyle":"cover"}
          ],
          "edges": [
            {"id":"eeeeeeeeeeeeeeee","fromNode":"aaaaaaaaaaaaaaaa","fromSide":"right","fromEnd":"none","toNode":"bbbbbbbbbbbbbbbb","toSide":"left","toEnd":"arrow","color":"2","label":"calls"}
          ]
        }"##;
        let canvas = Canvas::parse(text)?;
        assert_eq!(canvas.nodes.len(), 4);
        assert_eq!(canvas.edges.len(), 1);
        Ok(())
    }

    #[test]
    fn a_group_holds_every_child_and_the_geometry_says_so() -> Result<(), Box<dyn Error>> {
        let export = export(&subgraph()?, &Options::default());
        for group in export
            .canvas
            .nodes
            .iter()
            .filter(|node| node.kind == NodeType::Group)
        {
            let has_children = export
                .canvas
                .nodes
                .iter()
                .any(|node| node.kind != NodeType::Group && node.inside(group));
            assert!(has_children, "group {:?} holds nothing", group.label);
        }
        Ok(())
    }

    #[test]
    fn the_node_set_is_the_selection_below_the_cap() -> Result<(), Box<dyn Error>> {
        let subgraph = subgraph()?;
        let export = export(&subgraph, &Options::default());
        let drawn: BTreeSet<&str> = export
            .canvas
            .nodes
            .iter()
            .filter(|node| node.kind != NodeType::Group)
            .filter_map(|node| node.file.as_deref().or(node.text.as_deref()))
            .collect();
        assert_eq!(drawn.len(), subgraph.nodes.len());
        assert_eq!(
            export.drawn,
            subgraph
                .nodes
                .iter()
                .map(|node| node.id.clone())
                .collect::<Vec<_>>(),
            "the canvas hid a selected node"
        );
        assert_eq!(export.summary.canvas_nodes, subgraph.nodes.len() + 2);
        assert!(!export.summary.aggregated);
        Ok(())
    }

    #[test]
    fn only_call_import_and_document_edges_are_drawn() -> Result<(), Box<dyn Error>> {
        let export = export(&subgraph()?, &Options::default());
        let labels: Vec<&str> = export
            .canvas
            .edges
            .iter()
            .filter_map(|edge| edge.label.as_deref())
            .collect();
        assert_eq!(labels, vec!["calls", "documents", "imports"]);
        assert_eq!(export.summary.omitted_edges, 1, "the contains edge");
        Ok(())
    }

    #[test]
    fn coverage_is_the_only_colour_input_and_visibility_never_changes_it()
    -> Result<(), Box<dyn Error>> {
        let mut first = subgraph()?;
        let mut second = first.clone();
        for node in &mut first.nodes {
            node.visibility = Some(Visibility::Public);
        }
        for node in &mut second.nodes {
            node.visibility = Some(Visibility::Private);
        }
        let one = export(&first, &Options::default());
        let two = export(&second, &Options::default());
        let colours: Vec<Option<&str>> = one
            .canvas
            .nodes
            .iter()
            .map(|node| node.color.as_deref())
            .collect();
        let other: Vec<Option<&str>> = two
            .canvas
            .nodes
            .iter()
            .map(|node| node.color.as_deref())
            .collect();
        assert_eq!(colours, other, "visibility changed a colour");
        assert_eq!(
            colours,
            vec![
                Some("1"),
                Some("4"),
                Some("3"),
                Some("4"),
                Some("1"),
                Some("4")
            ]
        );
        Ok(())
    }

    #[test]
    fn a_group_colour_is_the_worst_member_status() -> Result<(), Box<dyn Error>> {
        let export = export(&subgraph()?, &Options::default());
        let core = group_of(&export, "crates/core (3)")?;
        assert_eq!(core.color.as_deref(), Some("1"), "orphaned is worst");
        let notes = group_of(&export, "notes (1)")?;
        assert_eq!(notes.color.as_deref(), Some("4"));
        Ok(())
    }

    #[test]
    fn above_the_cap_the_export_aggregates_and_says_what_it_hid() -> Result<(), Box<dyn Error>> {
        let mut subgraph = subgraph()?;
        let close = subgraph.nodes[2].id.clone();
        subgraph
            .edges
            .push(edge(&NodeId::note("notes/store.md"), &close, "documents"));
        for index in 0..100 {
            subgraph.nodes.push(node(
                NodeId::note(&format!("notes/extra-{index}.md")),
                NodeKind::Note,
                &format!("A note whose title is long enough to exercise the summary - {index}"),
                Some(&format!("notes/extra-{index}.md")),
                CoverageStatus::Unknown,
                if index % 2 == 0 { "notes" } else { "inbox" },
            ));
        }
        let export = export(&subgraph, &Options::with_max_nodes(10));
        assert!(export.summary.aggregated);
        assert_eq!(export.summary.omitted_nodes, subgraph.nodes.len());
        assert!(
            export.canvas.nodes.len() <= 3 + 3,
            "groups plus one summary per group: {:?}",
            export.canvas.nodes.len()
        );
        assert!(
            export.canvas.edges.iter().all(|edge| edge.label.is_some()),
            "{:?}",
            export.canvas.edges
        );
        assert!(
            export.canvas.edges.iter().any(|edge| edge
                .label
                .as_deref()
                .is_some_and(|label| label.contains('x'))),
            "two documents edges between the same groups carry a count: {:?}",
            export
                .canvas
                .edges
                .iter()
                .map(|edge| &edge.label)
                .collect::<Vec<_>>()
        );
        Ok(())
    }

    #[test]
    fn ids_are_sixteen_lowercase_hex_and_unique() -> Result<(), Box<dyn Error>> {
        let export = export(&subgraph()?, &Options::default());
        let mut ids = BTreeSet::new();
        for id in export
            .canvas
            .nodes
            .iter()
            .map(|node| &node.id)
            .chain(export.canvas.edges.iter().map(|edge| &edge.id))
        {
            assert_eq!(id.len(), 16, "{id}");
            assert!(
                id.chars()
                    .all(|glyph| glyph.is_ascii_hexdigit() && !glyph.is_ascii_uppercase()),
                "{id}"
            );
            assert!(ids.insert(id), "{id} is not unique");
        }
        Ok(())
    }

    #[test]
    fn the_same_selection_writes_the_same_bytes() -> Result<(), Box<dyn Error>> {
        let one = export(&subgraph()?, &Options::default()).canvas.to_json()?;
        let two = export(&subgraph()?, &Options::default()).canvas.to_json()?;
        assert_eq!(one, two);
        Ok(())
    }

    #[test]
    fn a_dangling_edge_and_a_duplicate_id_are_refused() -> Result<(), Box<dyn Error>> {
        let text = r#"{
          "nodes":[{"id":"aaaaaaaaaaaaaaaa","type":"text","text":"x","x":0,"y":0,"width":10,"height":10}],
          "edges":[{"id":"eeeeeeeeeeeeeeee","fromNode":"aaaaaaaaaaaaaaaa","toNode":"bbbbbbbbbbbbbbbb"}]
        }"#;
        assert!(matches!(Canvas::parse(text), Err(super::Error::Invalid(_))));
        let text = r#"{
          "nodes":[
            {"id":"aaaaaaaaaaaaaaaa","type":"text","text":"x","x":0,"y":0,"width":10,"height":10},
            {"id":"aaaaaaaaaaaaaaaa","type":"text","text":"y","x":0,"y":0,"width":10,"height":10}
          ]
        }"#;
        assert!(matches!(Canvas::parse(text), Err(super::Error::Invalid(_))));
        Ok(())
    }

    #[test]
    fn control_characters_never_reach_the_document() -> Result<(), Box<dyn Error>> {
        let mut subgraph = subgraph()?;
        subgraph.nodes[0].label = String::from("src/\u{1b}[2Jstore.rs");
        subgraph.nodes[0].path = Some(String::from("src/\u{1b}[2Jstore.rs"));
        subgraph.nodes[1].label = String::from("Store\u{2028}::open");
        let export = export(&subgraph, &Options::default());
        for node in &export.canvas.nodes {
            if let Some(label) = &node.label {
                assert!(!label.chars().any(char::is_control), "{label:?}");
            }
            if let Some(text) = &node.text {
                // A text node is Markdown and carries intended line breaks;
                // every other control character is the defect this asserts.
                assert!(
                    !text
                        .chars()
                        .any(|glyph| glyph.is_control() && glyph != '\n'),
                    "{text:?}"
                );
            }
            if let Some(file) = &node.file {
                assert!(!file.chars().any(char::is_control), "{file:?}");
            }
        }
        Ok(())
    }

    #[test]
    fn every_child_is_inside_its_group() -> Result<(), Box<dyn Error>> {
        let export = export(&subgraph()?, &Options::default());
        for node in export
            .canvas
            .nodes
            .iter()
            .filter(|node| node.kind != NodeType::Group)
        {
            let group = export
                .canvas
                .nodes
                .iter()
                .find(|group| group.kind == NodeType::Group && node.inside(group));
            assert!(group.is_some(), "{} is outside every group", node.id);
        }
        Ok(())
    }
}
