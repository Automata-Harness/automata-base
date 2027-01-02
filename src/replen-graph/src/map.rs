//! The knowledge map's three bounded reads: overview, cluster, node.
//!
//! The map never loads the workspace. At L0 it asks for a SQL group-by over the
//! semantic cluster key ([`NodeRow::category`]) and receives counts, coverage,
//! labels, the top nodes and the edges between clusters. At L1 it asks for one
//! category's bounded [`Subgraph`], its subclusters and the degrees it draws a
//! radius from. At L2 it asks for one node's facts and its ego.
//!
//! # One graph, one query, one vocabulary
//!
//! Every read here is built on [`crate::replen_graph::api::GraphQuery`] and
//! [`crate::replen_graph::api::subgraph`]; the L1 selection is `Target::Category`, the L2 ego
//! is `Target::Ids` or `Target::Roots`. No function in this module selects a
//! node by a rule [`crate::replen_graph::api`] does not already own. The SQL it adds is a
//! group-by over the same columns the API reads (category, coverage, degree,
//! labels, project, language), and the category and coverage expressions are
//! shared with the API's filter builder so the two cannot drift.
//!
//! # Bounded by construction
//!
//! - [`MAX_CLUSTERS`] clusters are returned; the rest aggregate into one frame
//!   whose count and edges are named, never silently dropped.
//! - A cluster read is `Target::Category` at the query budget's row cap, and
//!   its scan is capped at [`crate::replen_graph::api::MAX_SCAN`].
//! - The top nodes are [`TOP_NODES`] per cluster, chosen by degree, then path,
//!   then label.
//! - The node panel carries [`MAX_NODE_EDGES`] edges and its ego is at most
//!   [`MAX_EGO`] nodes; both counts are reported beside the rows.
//!
//! # The order
//!
//! Clusters are grouped by category and ordered by a deterministic similarity
//! seriation: the largest cluster seeds the sequence, then the cluster with the
//! strongest score against the last placed wins. The score is shared labels
//! (Jaccard) at weight three, the inter-cluster edge count normalised by the
//! heaviest pair at weight one, and the same dominant project and language at
//! half and a quarter. Ties go to the larger cluster and then to the key, so a
//! data-identical graph always produces the same order.

use std::collections::{BTreeMap, BTreeSet};

use rusqlite::{Connection, params, params_from_iter};
use serde::Serialize;

use crate::replen_graph::api::{
    self, EdgeRow, GraphQuery, NodeId, NodeKind, NodeRow, Subgraph, subgraph,
};
use crate::replen_graph::error::GraphError;
use crate::replen_graph::model::{CoverageStatus, ProjectKey, SymbolRef, Visibility};
use crate::replen_graph::queries::{self, Budget};

/// The most clusters one overview returns before the rest aggregate.
pub const MAX_CLUSTERS: usize = 200;

/// The most nodes an L1 cluster draws before the rest aggregate.
///
/// It is the query model's page (`Budget::MAX_LIMIT`): a larger request is
/// clamped by the budget and reported in `SummaryCuts::clamped`, so the map asks
/// for the largest page the one query model will serve.
pub const MAX_CLUSTER_NODES: usize = crate::replen_graph::queries::Budget::MAX_LIMIT;

/// The most subclusters one cluster view returns before the rest aggregate.
pub const MAX_SUBCLUSTERS: usize = 200;

/// The top nodes a cluster frame names.
pub const TOP_NODES: usize = 5;

/// The most edges the node panel carries.
pub const MAX_NODE_EDGES: usize = 24;

/// The most nodes one ego draws.
pub const MAX_EGO: usize = 64;

/// The most claims and notes the node panel carries.
pub const MAX_NODE_NOTES: usize = 24;

/// How many labels a cluster carries for the Jaccard score and the filter bar.
pub const MAX_CLUSTER_LABELS: usize = 16;

/// A coverage distribution: one count per status.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Serialize)]
pub struct CoverageCounts {
    /// Claims that still match the code.
    pub fresh: usize,
    /// Claims whose code moved.
    pub stale: usize,
    /// Claims naming something the graph no longer holds.
    pub orphaned: usize,
    /// Nodes without a claim.
    pub unknown: usize,
}

impl CoverageCounts {
    /// Add one status.
    pub const fn add(&mut self, status: CoverageStatus) {
        self.add_many(status, 1);
    }

    /// Add `count` nodes of one status.
    pub const fn add_many(&mut self, status: CoverageStatus, count: usize) {
        match status {
            CoverageStatus::Fresh => self.fresh += count,
            CoverageStatus::Stale => self.stale += count,
            CoverageStatus::Orphaned => self.orphaned += count,
            CoverageStatus::Unknown => self.unknown += count,
        }
    }

    /// Add another distribution, field by field.
    pub const fn merge(&mut self, other: Self) {
        self.fresh += other.fresh;
        self.stale += other.stale;
        self.orphaned += other.orphaned;
        self.unknown += other.unknown;
    }

    /// The total.
    #[must_use]
    pub const fn total(&self) -> usize {
        self.fresh + self.stale + self.orphaned + self.unknown
    }

    /// The worst status in the distribution, by documentation urgency.
    ///
    /// A node with a stale claim is worse than one with none, and an orphaned
    /// claim is worse than both; `unknown` is a gap, not a clean bill of
    /// health, which is why it ranks above `fresh`.
    #[must_use]
    pub const fn worst(&self) -> CoverageStatus {
        if self.orphaned > 0 {
            CoverageStatus::Orphaned
        } else if self.stale > 0 {
            CoverageStatus::Stale
        } else if self.unknown > 0 {
            CoverageStatus::Unknown
        } else {
            CoverageStatus::Fresh
        }
    }
}

/// One node a cluster frame draws: an aggregate's top node.
#[derive(Clone, PartialEq, Eq, Debug, Serialize)]
pub struct MapNode {
    /// The stable identity a click sends to `graph.node`.
    pub id: NodeId,
    /// What a human calls it.
    pub label: String,
    /// Which sort of node it is.
    pub kind: NodeKind,
    /// Its path, when it has one.
    pub path: Option<String>,
    /// Its first line, for a symbol.
    pub line: Option<u32>,
    /// The worst coverage status its claims reach.
    pub coverage: CoverageStatus,
    /// The category it belongs to.
    pub category: String,
    /// How many graph edges touch it.
    pub degree: u64,
}

/// One L0 cluster.
#[derive(Clone, PartialEq, Eq, Debug, Serialize)]
pub struct ClusterSummary {
    /// The category key: a `category/<slug>` label or the path-derived key.
    pub key: String,
    /// How many selected nodes the cluster holds.
    pub nodes: usize,
    /// How many selected symbol edges stay inside the cluster.
    pub edges: usize,
    /// The cluster's coverage distribution.
    pub coverage: CoverageCounts,
    /// The labels its nodes share most, capped at [`MAX_CLUSTER_LABELS`].
    pub labels: Vec<String>,
    /// The dominant project, when every node names one.
    pub project: Option<String>,
    /// The dominant language, when the cluster is made of files.
    pub language: Option<String>,
    /// The top [`TOP_NODES`] nodes by degree, then path, then label.
    pub top: Vec<MapNode>,
}

/// The clusters an overview could not name individually.
#[derive(Clone, PartialEq, Eq, Debug, Serialize)]
pub struct Aggregated {
    /// How many clusters were folded.
    pub clusters: usize,
    /// How many nodes they hold.
    pub nodes: usize,
    /// How many symbol edges stay inside them.
    pub edges: usize,
    /// Their coverage distribution.
    pub coverage: CoverageCounts,
    /// Their keys, sorted and capped at [`MAX_CLUSTER_LABELS`].
    pub keys: Vec<String>,
    /// The frame's display key, `+N clusters`.
    pub key: String,
}

/// One bundled edge between two clusters.
#[derive(Clone, PartialEq, Eq, Debug, Serialize)]
pub struct ClusterEdge {
    /// The source cluster key.
    pub from: String,
    /// The destination cluster key.
    pub to: String,
    /// How many symbol edges cross this way.
    pub count: usize,
    /// How many of them are heuristic.
    pub heuristic: usize,
}

/// The filter words the graph offers, in the graph's own tags.
///
/// The TUI must not hardcode a second symbol vocabulary: `interface` is not a
/// [`crate::replen_graph::SymbolKind`] tag and `enum` is. The overview carries the four closed sets
/// so a client can offer exactly what the daemon will parse.
#[derive(Clone, PartialEq, Eq, Debug, Default, Serialize)]
pub struct Vocabulary {
    /// Node kinds: `file`, `symbol`, `note`.
    pub kinds: Vec<String>,
    /// Symbol kinds.
    pub symbol_kinds: Vec<String>,
    /// Coverage statuses.
    pub coverage: Vec<String>,
    /// Symbol visibilities.
    pub visibility: Vec<String>,
}

impl Vocabulary {
    /// The vocabulary of this graph build.
    #[must_use]
    pub fn all() -> Self {
        Self {
            kinds: NodeKind::ALL
                .iter()
                .map(|kind| kind.tag().to_owned())
                .collect(),
            symbol_kinds: crate::replen_graph::model::SymbolKind::ALL
                .iter()
                .map(|kind| kind.tag().to_owned())
                .collect(),
            coverage: CoverageStatus::ALL
                .iter()
                .map(|status| status.tag().to_owned())
                .collect(),
            visibility: Visibility::ALL
                .iter()
                .map(|visibility| visibility.tag().to_owned())
                .collect(),
        }
    }
}

/// The L0 answer: the clusters, their order and what was cut.
// The bools are the map's wire shape and public fields, read by the daemon;
// grouping them would break the public Rust API without changing the JSON.
#[derive(Clone, PartialEq, Eq, Debug, Serialize)]
pub struct Overview {
    /// The clusters, in the similarity order.
    pub clusters: Vec<ClusterSummary>,
    /// The frame for every cluster past [`MAX_CLUSTERS`], when there is one.
    pub aggregated: Option<Aggregated>,
    /// The inter-cluster edges, sorted by source and destination.
    pub inter: Vec<ClusterEdge>,
    /// How many selected nodes there are.
    pub nodes: usize,
    /// How many selected symbol edges there are, intra and inter.
    pub edges: usize,
    /// The workspace coverage distribution.
    pub coverage: CoverageCounts,
    /// How many nodes matched the filters before the row cap.
    pub matched: usize,
    /// The depth the query used.
    pub depth: u32,
    /// The cuts the answer carries.
    #[serde(flatten)]
    pub cuts: OverviewCuts,
    /// Whether the graph index exists and was readable.
    pub available: bool,
    /// Why the map has no data, when it has none.
    pub reason: Option<String>,
    /// The filter words the graph accepts, owned by the graph crate.
    pub vocabulary: Vocabulary,
}

impl Overview {
    /// The empty answer for a workspace with no graph index.
    #[must_use]
    pub fn absent(reason: impl Into<String>) -> Self {
        Self {
            clusters: Vec::new(),
            aggregated: None,
            inter: Vec::new(),
            nodes: 0,
            edges: 0,
            coverage: CoverageCounts::default(),
            matched: 0,
            depth: 0,
            cuts: OverviewCuts::default(),
            available: false,
            reason: Some(reason.into()),
            vocabulary: Vocabulary::default(),
        }
    }
}

/// The cuts one map overview carries.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Serialize)]
pub struct OverviewCuts {
    /// Whether the cluster cap, the scan or the row cap cut the answer.
    pub truncated: bool,
    /// Whether the caller's budget was clamped.
    pub clamped: bool,
    /// Whether a table scan reached [`api::MAX_SCAN`].
    pub scan_capped: bool,
}

/// One L1 subcluster: a directory or node kind inside the cluster.
#[derive(Clone, PartialEq, Eq, Debug, Serialize)]
pub struct Subcluster {
    /// The directory (or `(root)`/kind) the nodes share.
    pub key: String,
    /// How many nodes the subcluster holds under the filters.
    pub nodes: usize,
    /// The coverage distribution of those nodes.
    pub coverage: CoverageCounts,
    /// The top nodes by degree, then path, then label.
    pub top: Vec<MapNode>,
}

/// The L1 answer: one cluster's bounded subgraph and its frames.
#[derive(Clone, PartialEq, Eq, Debug, Serialize)]
pub struct ClusterView {
    /// The cluster key the view is about.
    pub cluster: String,
    /// The selected nodes and the edges they induce, capped by the query.
    pub subgraph: Subgraph,
    /// The subclusters, in the map's order (node count, then key).
    pub subclusters: Vec<Subcluster>,
    /// How many subclusters there were before [`MAX_SUBCLUSTERS`].
    pub subclusters_total: usize,
    /// Whether the subcluster cap folded the rest.
    pub subclusters_capped: bool,
    /// The graph degree of every returned node, keyed by identity.
    pub degrees: BTreeMap<String, u64>,
    /// The cluster's coverage distribution under the filters.
    pub coverage: CoverageCounts,
}

/// One coverage claim the node panel draws.
#[derive(Clone, PartialEq, Eq, Debug, Serialize)]
pub struct ClaimFact {
    /// The note that makes the claim.
    pub note: String,
    /// `symbol`, `path` or `glob`.
    pub kind: String,
    /// What the claim names.
    pub target: String,
    /// The compiled status.
    pub status: CoverageStatus,
}

/// One note the node panel draws, and how it is attached.
#[derive(Clone, PartialEq, Eq, Debug, Serialize)]
pub struct NoteFact {
    /// The vault-relative path.
    pub path: String,
    /// The note's title.
    pub title: String,
    /// `claims` or `links`.
    pub relation: String,
}

/// The L2 answer: one node's facts and its ego.
#[derive(Clone, PartialEq, Eq, Debug, Serialize)]
pub struct NodeDetail {
    /// The node itself.
    pub node: NodeRow,
    /// Every graph edge that touches it.
    pub degree: usize,
    /// Edges that point at it.
    pub incoming: usize,
    /// Edges that leave it.
    pub outgoing: usize,
    /// The first edges by identity, capped at [`MAX_NODE_EDGES`].
    pub edges: Vec<EdgeRow>,
    /// How many edges touched it before the cap.
    pub edges_total: usize,
    /// The claims that reach it, capped at [`MAX_NODE_NOTES`].
    pub claims: Vec<ClaimFact>,
    /// How many claims reach it before the cap.
    pub claims_total: usize,
    /// The notes that link or claim it, capped at [`MAX_NODE_NOTES`].
    pub notes: Vec<NoteFact>,
    /// How many notes are attached before the cap.
    pub notes_total: usize,
    /// The selected node and its one-hop ego.
    pub ego: Subgraph,
}

/// The L0 read through the non-migrating reader.
///
/// [`crate::replen_graph::queries::reader`] opens an existing file, reads its schema version
/// and refuses a mismatch; it never creates the directory, applies a migration
/// or changes `journal_mode`. A map read must not repair the index it is
/// drawing: an old or unreadable graph is the reason the client shows, not a
/// write the reader performed.
///
/// # Errors
///
/// [`GraphError::SchemaTooNew`] when the file's version is not this build's,
/// a SQLite failure when it is not a graph, and whatever [`overview`] returns.
pub fn overview_at(
    root: &std::path::Path,
    query: &GraphQuery,
    cluster_cap: usize,
) -> Result<Overview, GraphError> {
    let conn = queries::reader(root)?;
    overview(&conn, query, cluster_cap)
}

/// The L1 read through the non-migrating reader.
///
/// # Errors
///
/// The reader's typed refusal, and whatever [`cluster_view`] returns.
pub fn cluster_view_at(
    root: &std::path::Path,
    query: &GraphQuery,
    key: &str,
) -> Result<ClusterView, GraphError> {
    let conn = queries::reader(root)?;
    cluster_view(&conn, query, key)
}

/// The L2 read through the non-migrating reader.
///
/// # Errors
///
/// The reader's typed refusal, and whatever [`node_detail`] returns.
pub fn node_detail_at(
    root: &std::path::Path,
    id: &NodeId,
    query: &GraphQuery,
) -> Result<NodeDetail, GraphError> {
    let conn = queries::reader(root)?;
    node_detail(&conn, id, query)
}

/// The L0 read: the cluster summary over the same filters as the map.
///
/// `cluster_cap` is the caller's cluster page, clamped to [`MAX_CLUSTERS`]; a
/// caller that passes zero gets [`MAX_CLUSTERS`]. The answer is a SQL group-by
/// over categories, never a list of every node.
///
/// # Errors
///
/// A SQLite failure or a stored vocabulary word that no longer parses.
pub fn overview(
    conn: &Connection,
    query: &GraphQuery,
    cluster_cap: usize,
) -> Result<Overview, GraphError> {
    let cap = if cluster_cap == 0 {
        MAX_CLUSTERS
    } else {
        cluster_cap.min(MAX_CLUSTERS)
    };
    let scan_capped = table_count(conn, "symbols")? > api::MAX_SCAN
        || table_count(conn, "files")? > api::MAX_SCAN
        || table_count(conn, "notes")? > api::MAX_SCAN;
    let (cte, values) = selected_cte(query, SqlNeeds::COVERAGE);
    let (mut clusters, total_coverage, nodes) = fold_counts(conn, &cte, &values)?;

    let (edge_cte, edge_values) = selected_cte(query, SqlNeeds::NONE);
    let (inter, edges) = fold_edges(conn, &edge_cte, &edge_values, &mut clusters)?;
    fold_annotations(conn, &edge_cte, &edge_values, &mut clusters)?;
    let (top_cte, top_values) = selected_cte(query, SqlNeeds::ALL);
    fold_top(conn, &top_cte, &top_values, &mut clusters)?;

    let (mut aggregated, kept) = aggregate_clusters(&clusters, cap);
    let mut summaries = cluster_summaries(&clusters, &kept);
    let drawn = remap_inter(inter, &kept, &mut summaries, &mut aggregated);
    summaries = order_clusters(summaries, &drawn);
    let inter_edges: Vec<ClusterEdge> = drawn
        .into_iter()
        .map(|((from, to), (count, heuristic))| ClusterEdge {
            from,
            to,
            count,
            heuristic,
        })
        .collect();
    let matched = nodes;
    let truncated = aggregated.is_some() || scan_capped;
    let summary = Overview {
        clusters: summaries,
        aggregated,
        inter: inter_edges,
        nodes,
        edges,
        coverage: total_coverage,
        matched,
        // The overview is the workspace summary; it does not walk, so the
        // depth it reports is the depth it used: zero. `depth` is a
        // `graph.view`/`graph.node` radius and is documented there.
        depth: 0,
        cuts: OverviewCuts {
            truncated,
            clamped: cluster_cap > MAX_CLUSTERS,
            scan_capped,
        },
        available: true,
        reason: None,
        vocabulary: Vocabulary::all(),
    };
    Ok(summary)
}

/// Fold the group-by counts into the cluster builders.
fn fold_counts(
    conn: &Connection,
    cte: &str,
    values: &[rusqlite::types::Value],
) -> Result<(BTreeMap<String, ClusterBuilder>, CoverageCounts, usize), GraphError> {
    let mut clusters: BTreeMap<String, ClusterBuilder> = BTreeMap::new();
    let mut total_coverage = CoverageCounts::default();
    let mut nodes = 0usize;
    for (category, coverage, count) in run_counts(conn, cte, values)? {
        let entry = clusters.entry(category).or_default();
        entry.nodes += count;
        entry.coverage.add_many(coverage, count);
        total_coverage.add_many(coverage, count);
        nodes += count;
    }
    Ok((clusters, total_coverage, nodes))
}

/// The inter-cluster edge map: `(from, to)` to `(count, heuristic count)`.
type InterEdges = BTreeMap<(String, String), (usize, usize)>;

/// Fold the edges, keeping the intra-cluster counts on their cluster.
fn fold_edges(
    conn: &Connection,
    cte: &str,
    values: &[rusqlite::types::Value],
    clusters: &mut BTreeMap<String, ClusterBuilder>,
) -> Result<(InterEdges, usize), GraphError> {
    let mut inter: InterEdges = BTreeMap::new();
    let mut edges = 0usize;
    for (from, to, count, heuristic) in run_edges(conn, cte, values)? {
        edges += count;
        if from == to {
            if let Some(cluster) = clusters.get_mut(&from) {
                cluster.edges += count;
            }
        } else {
            let entry = inter.entry((from, to)).or_insert((0, 0));
            entry.0 += count;
            entry.1 += heuristic;
        }
    }
    Ok((inter, edges))
}

/// Fold the labels and the project and language distributions.
fn fold_annotations(
    conn: &Connection,
    cte: &str,
    values: &[rusqlite::types::Value],
    clusters: &mut BTreeMap<String, ClusterBuilder>,
) -> Result<(), GraphError> {
    for (category, label, count) in run_labels(conn, cte, values)? {
        if let Some(cluster) = clusters.get_mut(&category) {
            cluster.labels.push((label, count));
        }
    }
    for (category, project, count) in run_group(conn, cte, values, "project")? {
        if let Some(cluster) = clusters.get_mut(&category) {
            let entry = cluster.projects.entry(project).or_insert(0);
            *entry += count;
        }
    }
    for (category, language, count) in run_group(conn, cte, values, "language")? {
        if let Some(cluster) = clusters.get_mut(&category) {
            let entry = cluster.languages.entry(language).or_insert(0);
            *entry += count;
        }
    }
    Ok(())
}

/// Fold the top nodes into their cluster.
fn fold_top(
    conn: &Connection,
    cte: &str,
    values: &[rusqlite::types::Value],
    clusters: &mut BTreeMap<String, ClusterBuilder>,
) -> Result<(), GraphError> {
    for (category, node) in run_top(conn, cte, values)? {
        if let Some(cluster) = clusters.get_mut(&category) {
            cluster.top.push(node);
        }
    }
    Ok(())
}

/// Keep the largest clusters individually and aggregate the rest.
///
/// The cut is deterministic: node count, then key.
fn aggregate_clusters(
    clusters: &BTreeMap<String, ClusterBuilder>,
    cap: usize,
) -> (Option<Aggregated>, BTreeSet<String>) {
    let mut keys: Vec<(String, usize)> = clusters
        .iter()
        .map(|(key, cluster)| (key.clone(), cluster.nodes))
        .collect();
    keys.sort_by(|left, right| right.1.cmp(&left.1).then_with(|| left.0.cmp(&right.0)));
    let kept: BTreeSet<String> = keys.iter().take(cap).map(|(key, _)| key.clone()).collect();
    if keys.len() <= cap {
        return (None, kept);
    }
    let mut folded = Aggregated {
        clusters: keys.len() - cap,
        nodes: 0,
        edges: 0,
        coverage: CoverageCounts::default(),
        keys: Vec::new(),
        key: String::new(),
    };
    for (key, _) in keys.iter().skip(cap) {
        if let Some(cluster) = clusters.get(key) {
            folded.nodes += cluster.nodes;
            folded.edges += cluster.edges;
            folded.coverage.merge(cluster.coverage);
            folded.keys.push(key.clone());
        }
    }
    folded.keys.truncate(MAX_CLUSTER_LABELS);
    folded.key = format!("+{} clusters", folded.clusters);
    (Some(folded), kept)
}

/// The summaries of the clusters the page keeps.
fn cluster_summaries(
    clusters: &BTreeMap<String, ClusterBuilder>,
    kept: &BTreeSet<String>,
) -> Vec<ClusterSummary> {
    clusters
        .iter()
        .filter(|(key, _)| kept.contains(*key))
        .map(|(key, cluster)| cluster.summary(key))
        .collect()
}

/// Remap the inter-cluster edges onto the frames the client will draw.
fn remap_inter(
    inter: InterEdges,
    kept: &BTreeSet<String>,
    summaries: &mut [ClusterSummary],
    aggregated: &mut Option<Aggregated>,
) -> InterEdges {
    let aggregate_key = aggregated.as_ref().map(|folded| folded.key.clone());
    let mut drawn: InterEdges = BTreeMap::new();
    for ((from, to), (count, heuristic)) in inter {
        let from = if kept.contains(&from) {
            from
        } else {
            aggregate_key.clone().unwrap_or(from)
        };
        let to = if kept.contains(&to) {
            to
        } else {
            aggregate_key.clone().unwrap_or(to)
        };
        if from == to {
            if let Some(cluster) = summaries.iter_mut().find(|cluster| cluster.key == from) {
                cluster.edges += count;
            } else if let Some(folded) = aggregated.as_mut()
                && folded.key == from
            {
                folded.edges += count;
            }
            continue;
        }
        let entry = drawn.entry((from, to)).or_insert((0, 0));
        entry.0 += count;
        entry.1 += heuristic;
    }
    drawn
}

/// The L1 read: one category's subgraph, subclusters and degrees.
///
/// # Errors
///
/// [`GraphError::UnknownFile`] and friends from [`subgraph`], and a SQLite
/// failure from the group-by.
pub fn cluster_view(
    conn: &Connection,
    query: &GraphQuery,
    key: &str,
) -> Result<ClusterView, GraphError> {
    let sub = subgraph(conn, query)?;
    // The degree map is about the cluster's own symbols. An expanding view can
    // carry a reached node outside the category; it is drawn at the floor
    // radius until `graph.node` asks for it directly.
    let mut cluster_query = query.clone();
    cluster_query.categories = vec![key.to_owned()];
    let (degree_cte, degree_values) = selected_cte(&cluster_query, SqlNeeds::DEGREE);
    let mut degrees = run_degrees(conn, &degree_cte, &degree_values)?;
    for node in &sub.nodes {
        degrees.entry(node.id.as_str().to_owned()).or_insert(0);
    }

    // Depth is a real walk in `subgraph`. When it expands, the frames are the
    // returned page (the only nodes the client can draw); when it does not,
    // the frames are the whole cluster's group-by. The footer names the page
    // and the matched count either way, so the two are never confused.
    let expanded = query.expand && query.budget.depth() > 1;
    let (subclusters, subclusters_total, subclusters_capped, coverage) = if expanded {
        subclusters_from_page(&sub, key, &degrees)
    } else {
        subclusters_from_cte(conn, &cluster_query, key)?
    };

    Ok(ClusterView {
        cluster: key.to_owned(),
        subgraph: sub,
        subclusters,
        subclusters_total,
        subclusters_capped,
        degrees,
        coverage,
    })
}

/// The whole-cluster group-by, for a non-expanding view.
fn subclusters_from_cte(
    conn: &Connection,
    cluster_query: &GraphQuery,
    key: &str,
) -> Result<(Vec<Subcluster>, usize, bool, CoverageCounts), GraphError> {
    // The coverage column is what every subcluster frame and the view's
    // distribution are built from; `false` here would draw `unknown` over a
    // cluster the overview had already classified.
    let (cte, filter_values) = selected_cte(cluster_query, SqlNeeds::COVERAGE);
    let prefix = if key == "workspace" || key.is_empty() {
        String::new()
    } else {
        format!("{key}/")
    };
    let sub_expr = subcluster_expr(&prefix);
    let mut sub_values = filter_values;
    if !prefix.is_empty() {
        sub_values.push(rusqlite::types::Value::Text(prefix.clone()));
    }

    let mut groups: BTreeMap<String, ClusterBuilder> = BTreeMap::new();
    let mut coverage = CoverageCounts::default();
    let sql =
        format!("{cte} SELECT {sub_expr} AS sub, coverage, COUNT(*) FROM selected GROUP BY 1, 2");
    let mut statement = conn.prepare(&sql)?;
    let mut rows = statement.query(params_from_iter(sub_values.iter()))?;
    while let Some(row) = rows.next()? {
        let sub: String = row.get(0)?;
        let status = CoverageStatus::parse(&row.get::<_, String>(1)?)?;
        let count = usize::try_from(row.get::<_, i64>(2)?)
            .map_err(|_| GraphError::Number { field: "count" })?;
        let entry = groups.entry(sub).or_default();
        entry.nodes += count;
        entry.coverage.add_many(status, count);
        coverage.add_many(status, count);
    }
    drop(rows);
    drop(statement);

    let (top_cte, top_filter_values) = selected_cte(cluster_query, SqlNeeds::ALL);
    let top_sql = format!(
        "{top_cte} SELECT sub, node_kind, project, symbol_key, label, path, line, coverage, degree \
         FROM (SELECT mapped.*, ROW_NUMBER() OVER (PARTITION BY sub \
                 ORDER BY degree DESC, COALESCE(path, ''), label, raw) AS rn \
               FROM (SELECT selected.*, {sub_expr} AS sub FROM selected) mapped) \
         WHERE rn <= ? ORDER BY sub, rn"
    );
    let mut top_values = top_filter_values;
    if !prefix.is_empty() {
        top_values.push(rusqlite::types::Value::Text(prefix));
    }
    top_values.push(rusqlite::types::Value::Integer(
        i64::try_from(TOP_NODES).map_err(|_| GraphError::Number { field: "top" })?,
    ));
    let mut statement = conn.prepare(&top_sql)?;
    let mut rows = statement.query(params_from_iter(top_values.iter()))?;
    while let Some(row) = rows.next()? {
        let sub: String = row.get(0)?;
        let node = map_node(row, 1, sub.clone())?;
        if let Some(group) = groups.get_mut(&sub) {
            group.top.push(node);
        }
    }
    drop(rows);
    drop(statement);

    let mut subclusters: Vec<Subcluster> = groups
        .into_iter()
        .map(|(key, group)| Subcluster {
            key,
            nodes: group.nodes,
            coverage: group.coverage,
            top: group.top,
        })
        .collect();
    subclusters.sort_by(|left, right| {
        right
            .nodes
            .cmp(&left.nodes)
            .then_with(|| left.key.cmp(&right.key))
    });
    let total = subclusters.len();
    let capped = total > MAX_SUBCLUSTERS;
    subclusters.truncate(MAX_SUBCLUSTERS);
    Ok((subclusters, total, capped, coverage))
}

/// The frames of an expanding view: the returned page, grouped by the same
/// directory rule the group-by uses.
fn subclusters_from_page(
    sub: &Subgraph,
    key: &str,
    degrees: &BTreeMap<String, u64>,
) -> (Vec<Subcluster>, usize, bool, CoverageCounts) {
    let mut groups: BTreeMap<String, Vec<&NodeRow>> = BTreeMap::new();
    let mut coverage = CoverageCounts::default();
    for node in &sub.nodes {
        let group = subcluster_of(node.path.as_deref(), key);
        coverage.add(node.coverage);
        groups.entry(group).or_default().push(node);
    }
    let mut subclusters: Vec<Subcluster> = groups
        .into_iter()
        .map(|(key, mut nodes)| {
            let mut group_coverage = CoverageCounts::default();
            for node in &nodes {
                group_coverage.add(node.coverage);
            }
            nodes.sort_by(|left, right| {
                degree_of(degrees, right)
                    .cmp(&degree_of(degrees, left))
                    .then_with(|| left.path.cmp(&right.path))
                    .then_with(|| left.label.cmp(&right.label))
                    .then_with(|| left.id.cmp(&right.id))
            });
            let top = nodes
                .iter()
                .take(TOP_NODES)
                .map(|node| map_node_from_row(node, degrees))
                .collect();
            Subcluster {
                key,
                nodes: nodes.len(),
                coverage: group_coverage,
                top,
            }
        })
        .collect();
    subclusters.sort_by(|left, right| {
        right
            .nodes
            .cmp(&left.nodes)
            .then_with(|| left.key.cmp(&right.key))
    });
    let total = subclusters.len();
    let capped = total > MAX_SUBCLUSTERS;
    subclusters.truncate(MAX_SUBCLUSTERS);
    (subclusters, total, capped, coverage)
}

fn degree_of(degrees: &BTreeMap<String, u64>, node: &NodeRow) -> u64 {
    degrees.get(node.id.as_str()).copied().unwrap_or(0)
}

fn map_node_from_row(node: &NodeRow, degrees: &BTreeMap<String, u64>) -> MapNode {
    MapNode {
        id: node.id.clone(),
        label: node.label.clone(),
        kind: node.kind,
        path: node.path.clone(),
        line: node.line,
        coverage: node.coverage,
        category: node.category.clone(),
        degree: degree_of(degrees, node),
    }
}

/// The cluster-relative subcluster key, the Rust twin of [`subcluster_expr`].
fn subcluster_of(path: Option<&str>, cluster: &str) -> String {
    let Some(path) = path else {
        return String::from("(root)");
    };
    let prefix = if cluster.is_empty() || cluster == "workspace" {
        String::new()
    } else {
        format!("{cluster}/")
    };
    if !prefix.is_empty() && path.starts_with(&prefix) {
        let rest = &path[prefix.len()..];
        return match rest.split_once('/') {
            Some((first, _)) if !first.is_empty() => first.to_owned(),
            _ => String::from("(root)"),
        };
    }
    match path.split_once('/') {
        Some((first, _)) if !first.is_empty() => first.to_owned(),
        _ => String::from("(root)"),
    }
}

/// The L2 read: one node's facts and its ego.
///
/// # Errors
///
/// An unknown identity is [`GraphError::UnknownSymbol`],
/// [`GraphError::UnknownFile`] or [`GraphError::UnknownNote`]; a SQLite failure
/// is [`GraphError::Sqlite`].
pub fn node_detail(
    conn: &Connection,
    id: &NodeId,
    query: &GraphQuery,
) -> Result<NodeDetail, GraphError> {
    let single = subgraph(conn, &GraphQuery::ids(vec![id.clone()], 1))?;
    let node = single
        .nodes
        .into_iter()
        .next()
        .ok_or_else(|| unknown_for(id))?;
    let ident = id.ident()?;
    let (degree, incoming, outgoing) = match &ident {
        crate::replen_graph::api::NodeIdent::Symbol(symbol) => degree_of_symbol(conn, symbol)?,
        crate::replen_graph::api::NodeIdent::File { .. } => (0, 0, 0),
        crate::replen_graph::api::NodeIdent::Note { path } => note_degree(conn, path)?,
    };
    let (claims, claims_total) = claims_for(conn, &ident)?;
    let (notes, notes_total) = notes_for(conn, &ident)?;
    let ego = ego_for(conn, &ident, query)?;
    // The panel draws the selected node's edges, not every edge the ego
    // induces: an edge between two neighbours is not a fact about this node.
    let incident: Vec<EdgeRow> = ego
        .edges
        .iter()
        .filter(|edge| &edge.from == id || &edge.to == id)
        .cloned()
        .collect();
    let edges_total = incident.len();
    let edges = incident.into_iter().take(MAX_NODE_EDGES).collect();
    Ok(NodeDetail {
        node,
        degree,
        incoming,
        outgoing,
        edges,
        edges_total,
        claims,
        claims_total,
        notes,
        notes_total,
        ego,
    })
}

// ---------------------------------------------------------------- the L0 SQL

/// A cluster while the group-by is being folded.
#[derive(Default)]
struct ClusterBuilder {
    nodes: usize,
    edges: usize,
    coverage: CoverageCounts,
    labels: Vec<(String, usize)>,
    projects: BTreeMap<String, usize>,
    languages: BTreeMap<String, usize>,
    top: Vec<MapNode>,
}

impl ClusterBuilder {
    fn summary(&self, key: &str) -> ClusterSummary {
        let mut labels = self.labels.clone();
        labels.sort_by(|left, right| right.1.cmp(&left.1).then_with(|| left.0.cmp(&right.0)));
        labels.truncate(MAX_CLUSTER_LABELS);
        ClusterSummary {
            key: key.to_owned(),
            nodes: self.nodes,
            edges: self.edges,
            coverage: self.coverage,
            labels: labels.into_iter().map(|(label, _)| label).collect(),
            project: dominant(&self.projects),
            language: dominant(&self.languages),
            top: self.top.clone(),
        }
    }
}

fn dominant(values: &BTreeMap<String, usize>) -> Option<String> {
    values
        .iter()
        .max_by(|left, right| left.1.cmp(right.1).then_with(|| right.0.cmp(left.0)))
        .map(|(value, _)| value.clone())
}

/// The shared `WITH nodes AS (...), selected AS (...)` CTE.
///
/// Every statement in the overview and the cluster read starts with this text,
/// so the group-by and the page cannot disagree about what a selected row is.
#[derive(Clone, Copy)]
struct SqlNeeds {
    coverage: bool,
    degree: bool,
}

impl SqlNeeds {
    const NONE: Self = Self {
        coverage: false,
        degree: false,
    };
    const COVERAGE: Self = Self {
        coverage: true,
        degree: false,
    };
    const DEGREE: Self = Self {
        coverage: false,
        degree: true,
    };
    const ALL: Self = Self {
        coverage: true,
        degree: true,
    };
}

fn selected_cte(query: &GraphQuery, needs: SqlNeeds) -> (String, Vec<rusqlite::types::Value>) {
    // A coverage filter needs the derived status even when the caller asked for
    // groups that do not draw it; a degree is only read by the top-node order
    // and the cluster radius, so the other statements do not pay for it.
    let effective = SqlNeeds {
        coverage: needs.coverage || !query.coverage.is_empty(),
        degree: needs.degree,
    };
    let mut definitions = cte_definitions(effective);
    definitions.push(nodes_definition(effective));
    let (clause, values) = filter_clause(query);
    definitions.push(format!(
        "selected AS (SELECT * FROM nodes WHERE 1 = 1{clause})"
    ));
    (format!("WITH {}", definitions.join(", ")), values)
}

/// The reusable CTEs the node union and the reads share.
fn cte_definitions(needs: SqlNeeds) -> Vec<String> {
    let rank = "CASE COALESCE(st.status, 'unknown') \
                WHEN 'orphaned' THEN 4 WHEN 'stale' THEN 3 \
                WHEN 'unknown' THEN 2 WHEN 'fresh' THEN 1 ELSE 2 END";
    let status = |column: &str| {
        format!(
            "CASE {column} WHEN 4 THEN 'orphaned' WHEN 3 THEN 'stale' \
             WHEN 2 THEN 'unknown' WHEN 1 THEN 'fresh' ELSE 'unknown' END"
        )
    };
    let mut definitions: Vec<String> = vec![String::from(
        "cats AS (SELECT nl.node_kind AS node_kind, nl.node_id AS raw, MIN(l.name) AS name \
         FROM node_labels nl JOIN labels l ON l.id = nl.label_id \
         WHERE l.name LIKE 'category/%' GROUP BY 1, 2)",
    )];
    if needs.coverage {
        definitions.push(format!(
            "symbol_cov AS (SELECT c.symbol_id AS id, {} AS status \
             FROM coverage_claims c LEFT JOIN coverage_state st ON st.claim_id = c.id \
             WHERE c.symbol_id IS NOT NULL GROUP BY 1)",
            status(&format!("MAX({rank})"))
        ));
        definitions.push(format!(
            "note_cov AS (SELECT c.note_id AS id, {} AS status \
             FROM coverage_claims c LEFT JOIN coverage_state st ON st.claim_id = c.id \
             WHERE c.note_id IS NOT NULL GROUP BY 1)",
            status(&format!("MAX({rank})"))
        ));
        definitions.push(format!(
            "file_cov AS (SELECT id, {} AS status FROM (\
               SELECT f.id AS id, {rank} AS rank FROM files f \
               JOIN coverage_claims c ON c.kind = 'path' AND c.target = f.path \
               LEFT JOIN coverage_state st ON st.claim_id = c.id \
               UNION ALL \
               SELECT s.file_id AS id, {rank} AS rank FROM symbols s \
               JOIN coverage_claims c ON c.symbol_id = s.id \
               LEFT JOIN coverage_state st ON st.claim_id = c.id) GROUP BY id)",
            status("MAX(rank)")
        ));
    }
    if needs.degree {
        definitions.push(String::from(
            "degrees AS (SELECT id, SUM(n) AS n FROM (\
               SELECT src AS id, COUNT(*) AS n FROM edges GROUP BY src \
               UNION ALL SELECT dst AS id, COUNT(*) AS n FROM edges GROUP BY dst) \
             GROUP BY id)",
        ));
    }
    definitions
}

/// The column expressions and joins the node union needs, by kind.
struct NodeSql {
    symbol_category: String,
    file_category: String,
    note_category: String,
    symbol_coverage: String,
    file_coverage: String,
    note_coverage: String,
    symbol_degree: String,
    file_degree: String,
    note_degree: String,
    symbol_cov_join: &'static str,
    file_cov_join: &'static str,
    note_cov_join: &'static str,
    degree_join: &'static str,
}

/// The expressions [`nodes_definition`] substitutes into its three selects.
fn node_sql(needs: SqlNeeds) -> NodeSql {
    NodeSql {
        symbol_category: format!(
            "COALESCE(substr(cs.name, 10), {})",
            api::path_category("f.path")
        ),
        file_category: format!(
            "COALESCE(substr(cf.name, 10), {})",
            api::path_category("f.path")
        ),
        note_category: format!(
            "COALESCE(substr(cn.name, 10), {})",
            api::path_category("n.path")
        ),
        symbol_coverage: if needs.coverage {
            String::from("COALESCE(scov.status, 'unknown')")
        } else {
            String::from("'unknown'")
        },
        file_coverage: if needs.coverage {
            String::from("COALESCE(fcov.status, 'unknown')")
        } else {
            String::from("'unknown'")
        },
        note_coverage: if needs.coverage {
            String::from("COALESCE(ncov.status, 'unknown')")
        } else {
            String::from("'unknown'")
        },
        symbol_degree: if needs.degree {
            String::from("COALESCE(dg.n, 0)")
        } else {
            String::from("0")
        },
        file_degree: if needs.degree {
            String::from("(SELECT COUNT(*) FROM symbols sx WHERE sx.file_id = f.id)")
        } else {
            String::from("0")
        },
        note_degree: if needs.degree {
            String::from(
                "(SELECT COUNT(*) FROM note_links nl WHERE nl.note_id = n.id) + \
                 (SELECT COUNT(*) FROM coverage_claims c WHERE c.note_id = n.id)",
            )
        } else {
            String::from("0")
        },
        symbol_cov_join: if needs.coverage {
            "LEFT JOIN symbol_cov scov ON scov.id = s.id"
        } else {
            ""
        },
        file_cov_join: if needs.coverage {
            "LEFT JOIN file_cov fcov ON fcov.id = f.id"
        } else {
            ""
        },
        note_cov_join: if needs.coverage {
            "LEFT JOIN note_cov ncov ON ncov.id = n.id"
        } else {
            ""
        },
        degree_join: if needs.degree {
            "LEFT JOIN degrees dg ON dg.id = s.id"
        } else {
            ""
        },
    }
}

/// The `nodes AS (...)` union every read selects from.
fn nodes_definition(needs: SqlNeeds) -> String {
    let NodeSql {
        symbol_category,
        file_category,
        note_category,
        symbol_coverage,
        file_coverage,
        note_coverage,
        symbol_degree,
        file_degree,
        note_degree,
        symbol_cov_join,
        file_cov_join,
        note_cov_join,
        degree_join,
    } = node_sql(needs);
    let cap = api::MAX_SCAN;
    let symbol = format!(
        "SELECT 'symbol' AS node_kind, s.id AS raw, s.project_id AS project, \
         s.key AS symbol_key, f.language AS language, f.path AS path, \
         s.start_line AS line, s.human_key AS label, s.kind AS symbol_kind, \
         s.visibility AS visibility, {symbol_category} AS category, \
         {symbol_coverage} AS coverage, {symbol_degree} AS degree \
         FROM symbols s JOIN files f ON f.id = s.file_id \
         LEFT JOIN cats cs ON cs.node_kind = 'symbol' AND cs.raw = s.id \
         {symbol_cov_join} {degree_join} \
         ORDER BY s.project_id, f.path, s.start_line, s.key LIMIT {cap}"
    );
    let file = format!(
        "SELECT 'file' AS node_kind, f.id AS raw, f.project_id AS project, \
         NULL AS symbol_key, f.language AS language, f.path AS path, \
         0 AS line, f.path AS label, NULL AS symbol_kind, NULL AS visibility, \
         {file_category} AS category, {file_coverage} AS coverage, \
         {file_degree} AS degree \
         FROM files f LEFT JOIN cats cf ON cf.node_kind = 'file' AND cf.raw = f.id \
         {file_cov_join} \
         ORDER BY f.project_id, f.path LIMIT {cap}"
    );
    let note = format!(
        "SELECT 'note' AS node_kind, n.id AS raw, NULL AS project, \
         NULL AS symbol_key, NULL AS language, n.path AS path, \
         0 AS line, n.title AS label, NULL AS symbol_kind, NULL AS visibility, \
         {note_category} AS category, {note_coverage} AS coverage, \
         {note_degree} AS degree \
         FROM notes n LEFT JOIN cats cn ON cn.node_kind = 'note' AND cn.raw = n.id \
         {note_cov_join} \
         ORDER BY n.path LIMIT {cap}"
    );
    format!(
        "nodes AS (SELECT * FROM ({symbol}) UNION ALL SELECT * FROM ({file}) \
         UNION ALL SELECT * FROM ({note}))"
    )
}

/// The `AND ...` filters and their values, in clause order.
fn filter_clause(query: &GraphQuery) -> (String, Vec<rusqlite::types::Value>) {
    let mut clause = String::new();
    let mut values: Vec<rusqlite::types::Value> = Vec::new();
    if !query.kinds.is_empty() {
        clause.push_str(" AND node_kind IN (");
        push_placeholders(&mut clause, query.kinds.len());
        clause.push(')');
        for kind in &query.kinds {
            values.push(rusqlite::types::Value::Text(kind.tag().to_owned()));
        }
    }
    if !query.symbol_kinds.is_empty() {
        clause.push_str(" AND symbol_kind IN (");
        push_placeholders(&mut clause, query.symbol_kinds.len());
        clause.push(')');
        for kind in &query.symbol_kinds {
            values.push(rusqlite::types::Value::Text(kind.tag().to_owned()));
        }
    }
    if !query.visibility.is_empty() {
        clause.push_str(" AND visibility IN (");
        push_placeholders(&mut clause, query.visibility.len());
        clause.push(')');
        for value in &query.visibility {
            values.push(rusqlite::types::Value::Text(value.tag().to_owned()));
        }
    }
    if !query.labels.is_empty() {
        clause.push_str(
            " AND EXISTS (SELECT 1 FROM node_labels nl JOIN labels l ON l.id = nl.label_id \
             WHERE nl.node_kind = node_kind AND nl.node_id = raw \
               AND l.name IN (",
        );
        push_placeholders(&mut clause, query.labels.len());
        clause.push_str("))");
        for label in &query.labels {
            values.push(rusqlite::types::Value::Text(label.clone()));
        }
    }
    if !query.coverage.is_empty() {
        clause.push_str(" AND coverage IN (");
        push_placeholders(&mut clause, query.coverage.len());
        clause.push(')');
        for status in &query.coverage {
            values.push(rusqlite::types::Value::Text(status.tag().to_owned()));
        }
    }
    if !query.categories.is_empty() {
        clause.push_str(" AND category IN (");
        push_placeholders(&mut clause, query.categories.len());
        clause.push(')');
        for category in &query.categories {
            values.push(rusqlite::types::Value::Text(category.clone()));
        }
    }
    (clause, values)
}

fn push_placeholders(text: &mut String, count: usize) {
    for index in 0..count {
        if index > 0 {
            text.push(',');
        }
        text.push('?');
    }
}

fn run_counts(
    conn: &Connection,
    cte: &str,
    values: &[rusqlite::types::Value],
) -> Result<Vec<(String, CoverageStatus, usize)>, GraphError> {
    let sql = format!("{cte} SELECT category, coverage, COUNT(*) FROM selected GROUP BY 1, 2");
    let mut statement = conn.prepare(&sql)?;
    let mut rows = statement.query(params_from_iter(values.iter()))?;
    let mut found = Vec::new();
    while let Some(row) = rows.next()? {
        found.push((
            row.get::<_, String>(0)?,
            CoverageStatus::parse(&row.get::<_, String>(1)?)?,
            usize::try_from(row.get::<_, i64>(2)?)
                .map_err(|_| GraphError::Number { field: "count" })?,
        ));
    }
    Ok(found)
}

fn run_edges(
    conn: &Connection,
    cte: &str,
    values: &[rusqlite::types::Value],
) -> Result<Vec<(String, String, usize, usize)>, GraphError> {
    let sql = format!(
        "{cte} SELECT a.category, b.category, COUNT(*), \
         SUM(CASE WHEN e.confidence = 'heuristic' THEN 1 ELSE 0 END) \
         FROM edges e JOIN selected a ON a.node_kind = 'symbol' AND a.raw = e.src \
         JOIN selected b ON b.node_kind = 'symbol' AND b.raw = e.dst \
         GROUP BY 1, 2 ORDER BY 1, 2"
    );
    let mut statement = conn.prepare(&sql)?;
    let mut rows = statement.query(params_from_iter(values.iter()))?;
    let mut found = Vec::new();
    while let Some(row) = rows.next()? {
        found.push((
            row.get::<_, String>(0)?,
            row.get::<_, String>(1)?,
            usize::try_from(row.get::<_, i64>(2)?)
                .map_err(|_| GraphError::Number { field: "count" })?,
            usize::try_from(row.get::<_, i64>(3)?)
                .map_err(|_| GraphError::Number { field: "heuristic" })?,
        ));
    }
    Ok(found)
}

fn run_labels(
    conn: &Connection,
    cte: &str,
    values: &[rusqlite::types::Value],
) -> Result<Vec<(String, String, usize)>, GraphError> {
    let sql = format!(
        "{cte} SELECT s.category, l.name, COUNT(*) FROM selected s \
         JOIN node_labels nl ON nl.node_kind = s.node_kind AND nl.node_id = s.raw \
         JOIN labels l ON l.id = nl.label_id GROUP BY 1, 2 ORDER BY 1, 2"
    );
    let mut statement = conn.prepare(&sql)?;
    let mut rows = statement.query(params_from_iter(values.iter()))?;
    let mut found = Vec::new();
    while let Some(row) = rows.next()? {
        found.push((
            row.get::<_, String>(0)?,
            row.get::<_, String>(1)?,
            usize::try_from(row.get::<_, i64>(2)?)
                .map_err(|_| GraphError::Number { field: "labels" })?,
        ));
    }
    Ok(found)
}

fn run_group(
    conn: &Connection,
    cte: &str,
    values: &[rusqlite::types::Value],
    column: &str,
) -> Result<Vec<(String, String, usize)>, GraphError> {
    let sql = format!(
        "{cte} SELECT category, {column}, COUNT(*) FROM selected \
         WHERE {column} IS NOT NULL GROUP BY 1, 2 ORDER BY 1, 2"
    );
    let mut statement = conn.prepare(&sql)?;
    let mut rows = statement.query(params_from_iter(values.iter()))?;
    let mut found = Vec::new();
    while let Some(row) = rows.next()? {
        found.push((
            row.get::<_, String>(0)?,
            row.get::<_, String>(1)?,
            usize::try_from(row.get::<_, i64>(2)?)
                .map_err(|_| GraphError::Number { field: "group" })?,
        ));
    }
    Ok(found)
}

fn run_top(
    conn: &Connection,
    cte: &str,
    values: &[rusqlite::types::Value],
) -> Result<Vec<(String, MapNode)>, GraphError> {
    let top = i64::try_from(TOP_NODES).map_err(|_| GraphError::Number { field: "top" })?;
    let sql = format!(
        "{cte} SELECT category, node_kind, project, symbol_key, label, path, line, coverage, degree \
         FROM (SELECT selected.*, ROW_NUMBER() OVER (PARTITION BY category \
               ORDER BY degree DESC, COALESCE(path, ''), label, raw) AS rn \
               FROM selected) WHERE rn <= ? ORDER BY category, rn"
    );
    let mut all = values.to_vec();
    all.push(rusqlite::types::Value::Integer(top));
    let mut statement = conn.prepare(&sql)?;
    let mut rows = statement.query(params_from_iter(all.iter()))?;
    let mut found = Vec::new();
    while let Some(row) = rows.next()? {
        let category: String = row.get(0)?;
        let node = map_node(row, 1, category.clone())?;
        found.push((category, node));
    }
    Ok(found)
}

/// Read one map node from a row starting at `offset`.
fn map_node(
    row: &rusqlite::Row<'_>,
    offset: usize,
    category: String,
) -> Result<MapNode, GraphError> {
    let kind = NodeKind::parse(&row.get::<_, String>(offset)?)?;
    let project: Option<String> = row.get(offset + 1)?;
    let key: Option<String> = row.get(offset + 2)?;
    let label: String = row.get(offset + 3)?;
    let path: Option<String> = row.get(offset + 4)?;
    let line: Option<u32> = row
        .get::<_, Option<i64>>(offset + 5)?
        .and_then(|line| u32::try_from(line).ok());
    let coverage = CoverageStatus::parse(&row.get::<_, String>(offset + 6)?)?;
    let degree = u64::try_from(row.get::<_, i64>(offset + 7)?)
        .map_err(|_| GraphError::Number { field: "degree" })?;
    let id = match kind {
        NodeKind::Symbol => {
            let project = ProjectKey::parse(project.as_deref().unwrap_or_default())?;
            let key = key.ok_or_else(|| GraphError::Empty {
                field: "symbol key",
            })?;
            NodeId::symbol(&SymbolRef::new(&project, key)?)
        }
        NodeKind::File => {
            let project = ProjectKey::parse(project.as_deref().unwrap_or_default())?;
            let path = path
                .clone()
                .ok_or_else(|| GraphError::Empty { field: "file path" })?;
            NodeId::file(&project, &path)
        }
        NodeKind::Note => {
            let path = path
                .clone()
                .ok_or_else(|| GraphError::Empty { field: "note path" })?;
            NodeId::note(&path)
        }
    };
    Ok(MapNode {
        id,
        label,
        kind,
        path,
        line,
        coverage,
        category,
        degree,
    })
}

// ----------------------------------------------------------------- the order

/// Order the clusters by the similarity seriation.
fn order_clusters(summaries: Vec<ClusterSummary>, inter: &InterEdges) -> Vec<ClusterSummary> {
    if summaries.len() < 2 {
        return summaries;
    }
    let max_edge = inter.values().map(|(count, _)| *count).max().unwrap_or(0);
    let mut labels: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for summary in &summaries {
        labels.insert(
            summary.key.clone(),
            summary.labels.iter().cloned().collect(),
        );
    }
    let empty: BTreeSet<String> = BTreeSet::new();
    let edge = |left: &str, right: &str| -> usize {
        inter
            .get(&(left.to_owned(), right.to_owned()))
            .map_or(0, |(count, _)| *count)
            + inter
                .get(&(right.to_owned(), left.to_owned()))
                .map_or(0, |(count, _)| *count)
    };
    let score = |left: &ClusterSummary, right: &ClusterSummary| -> u64 {
        let left_labels = labels.get(&left.key).unwrap_or(&empty);
        let right_labels = labels.get(&right.key).unwrap_or(&empty);
        let union = left_labels.union(right_labels).count();
        let shared = left_labels.intersection(right_labels).count();
        let jaccard = (shared * 1000).checked_div(union).unwrap_or(0);
        let edges = edge(&left.key, &right.key);
        let edge_score = (edges * 1000).checked_div(max_edge).unwrap_or(0);
        let project = u64::from(left.project.is_some() && left.project == right.project);
        let language = u64::from(left.language.is_some() && left.language == right.language);
        u64::try_from(jaccard).unwrap_or(0) * 3
            + u64::try_from(edge_score).unwrap_or(0)
            + project * 500
            + language * 250
    };
    // The seed is the largest cluster, then the first key.
    let mut remaining: Vec<ClusterSummary> = summaries;
    remaining.sort_by(|left, right| {
        right
            .nodes
            .cmp(&left.nodes)
            .then_with(|| left.key.cmp(&right.key))
    });
    let mut placed = vec![remaining.remove(0)];
    while !remaining.is_empty() {
        let Some(last) = placed.last() else {
            break;
        };
        let mut best = 0usize;
        let mut best_score = score(last, &remaining[0]);
        for (index, candidate) in remaining.iter().enumerate().skip(1) {
            let candidate_score = score(last, candidate);
            if candidate_score > best_score
                || (candidate_score == best_score
                    && (candidate.nodes > remaining[best].nodes
                        || (candidate.nodes == remaining[best].nodes
                            && candidate.key < remaining[best].key)))
            {
                best = index;
                best_score = candidate_score;
            }
        }
        placed.push(remaining.remove(best));
    }
    placed
}

// ------------------------------------------------------------- the L1 SQL

/// The expression that names a node's subcluster inside a cluster.
///
/// The first directory after the cluster's category prefix; a node directly in
/// the cluster root is `(root)`, and a path outside the prefix falls back to
/// its own first directory. The prefix is a bound parameter.
fn subcluster_expr(prefix: &str) -> String {
    if prefix.is_empty() {
        return String::from(
            "CASE WHEN instr(path, '/') > 0 \
             THEN substr(path, 1, instr(path, '/') - 1) ELSE '(root)' END",
        );
    }
    let length = prefix.chars().count();
    let next = length + 1;
    format!(
        "CASE WHEN substr(path, 1, {length}) = ? \
           THEN CASE WHEN instr(substr(path, {next}), '/') > 0 \
                     THEN substr(path, {next}, instr(substr(path, {next}), '/') - 1) \
                     ELSE '(root)' END \
         WHEN instr(path, '/') > 0 THEN substr(path, 1, instr(path, '/') - 1) \
         ELSE '(root)' END"
    )
}

fn run_degrees(
    conn: &Connection,
    cte: &str,
    values: &[rusqlite::types::Value],
) -> Result<BTreeMap<String, u64>, GraphError> {
    let sql = format!(
        "{cte} SELECT project, symbol_key, degree FROM selected WHERE node_kind = 'symbol'"
    );
    let mut statement = conn.prepare(&sql)?;
    let mut rows = statement.query(params_from_iter(values.iter()))?;
    let mut found = BTreeMap::new();
    while let Some(row) = rows.next()? {
        let project = ProjectKey::parse(&row.get::<_, String>(0)?)?;
        let key: String = row.get(1)?;
        let degree = u64::try_from(row.get::<_, i64>(2)?)
            .map_err(|_| GraphError::Number { field: "degree" })?;
        found.insert(
            NodeId::symbol(&SymbolRef::new(&project, key)?)
                .as_str()
                .to_owned(),
            degree,
        );
    }
    Ok(found)
}

// ------------------------------------------------------------- the L2 SQL

fn table_count(conn: &Connection, table: &'static str) -> Result<usize, GraphError> {
    let value: i64 = conn.query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |row| {
        row.get(0)
    })?;
    usize::try_from(value).map_err(|_| GraphError::Number { field: "count" })
}

fn count_rows(
    conn: &Connection,
    sql: &str,
    values: &[rusqlite::types::Value],
) -> Result<usize, GraphError> {
    let value: i64 = conn.query_row(sql, params_from_iter(values.iter()), |row| row.get(0))?;
    usize::try_from(value).map_err(|_| GraphError::Number { field: "count" })
}

fn unknown_for(id: &NodeId) -> GraphError {
    match id.ident() {
        Ok(crate::replen_graph::api::NodeIdent::Symbol(symbol)) => GraphError::UnknownSymbol {
            project: symbol.project().to_string(),
            key: symbol.key().to_owned(),
        },
        Ok(crate::replen_graph::api::NodeIdent::File { project, path }) => {
            GraphError::UnknownFile {
                project: project.to_string(),
                path,
            }
        }
        Ok(crate::replen_graph::api::NodeIdent::Note { path }) => GraphError::UnknownNote { path },
        Err(error) => error,
    }
}

fn degree_of_symbol(
    conn: &Connection,
    symbol: &SymbolRef,
) -> Result<(usize, usize, usize), GraphError> {
    let sql = "SELECT (SELECT COUNT(*) FROM edges WHERE src = s.id), \
               (SELECT COUNT(*) FROM edges WHERE dst = s.id) \
               FROM symbols s WHERE s.project_id = ?1 AND s.key = ?2";
    let (outgoing, incoming): (i64, i64) = conn.query_row(
        sql,
        params![symbol.project().as_str(), symbol.key()],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?;
    let outgoing = usize::try_from(outgoing).map_err(|_| GraphError::Number { field: "out" })?;
    let incoming = usize::try_from(incoming).map_err(|_| GraphError::Number { field: "in" })?;
    Ok((outgoing + incoming, incoming, outgoing))
}

fn note_degree(conn: &Connection, path: &str) -> Result<(usize, usize, usize), GraphError> {
    let sql = "SELECT (SELECT COUNT(*) FROM note_links WHERE note_id = n.id), \
               (SELECT COUNT(*) FROM coverage_claims WHERE note_id = n.id) \
               FROM notes n WHERE n.path = ?1";
    let (links, claims): (i64, i64) =
        conn.query_row(sql, params![path], |row| Ok((row.get(0)?, row.get(1)?)))?;
    let links = usize::try_from(links).map_err(|_| GraphError::Number { field: "links" })?;
    let claims = usize::try_from(claims).map_err(|_| GraphError::Number { field: "claims" })?;
    Ok((links + claims, 0, links + claims))
}

fn claims_for(
    conn: &Connection,
    ident: &crate::replen_graph::api::NodeIdent,
) -> Result<(Vec<ClaimFact>, usize), GraphError> {
    let (where_clause, values) = claim_where(ident);
    let base = format!(
        "SELECT n.path, c.kind, c.target, COALESCE(st.status, 'unknown') \
         FROM coverage_claims c JOIN notes n ON n.id = c.note_id \
         LEFT JOIN coverage_state st ON st.claim_id = c.id \
         WHERE {where_clause} ORDER BY n.path, c.kind, c.target"
    );
    let total = count_rows(conn, &format!("SELECT COUNT(*) FROM ({base})"), &values)?;
    let mut all = values;
    all.push(rusqlite::types::Value::Integer(
        i64::try_from(MAX_NODE_NOTES).map_err(|_| GraphError::Number { field: "claims" })?,
    ));
    let mut statement = conn.prepare(&format!("{base} LIMIT ?"))?;
    let mut rows = statement.query(params_from_iter(all.iter()))?;
    let mut found = Vec::new();
    while let Some(row) = rows.next()? {
        found.push(ClaimFact {
            note: row.get(0)?,
            kind: row.get(1)?,
            target: row.get(2)?,
            status: CoverageStatus::parse(&row.get::<_, String>(3)?)?,
        });
    }
    Ok((found, total))
}

fn claim_where(
    ident: &crate::replen_graph::api::NodeIdent,
) -> (String, Vec<rusqlite::types::Value>) {
    match ident {
        crate::replen_graph::api::NodeIdent::Symbol(symbol) => (
            String::from("c.symbol_id = (SELECT id FROM symbols WHERE project_id = ? AND key = ?)"),
            vec![
                rusqlite::types::Value::Text(symbol.project().to_string()),
                rusqlite::types::Value::Text(symbol.key().to_owned()),
            ],
        ),
        crate::replen_graph::api::NodeIdent::File { project, path } => (
            String::from(
                "(c.kind = 'path' AND c.target = ?) OR c.symbol_id IN \
                 (SELECT id FROM symbols WHERE file_id = \
                   (SELECT id FROM files WHERE project_id = ? AND path = ?))",
            ),
            vec![
                rusqlite::types::Value::Text(path.clone()),
                rusqlite::types::Value::Text(project.to_string()),
                rusqlite::types::Value::Text(path.clone()),
            ],
        ),
        crate::replen_graph::api::NodeIdent::Note { path } => (
            String::from("c.note_id = (SELECT id FROM notes WHERE path = ?)"),
            vec![rusqlite::types::Value::Text(path.clone())],
        ),
    }
}

fn notes_for(
    conn: &Connection,
    ident: &crate::replen_graph::api::NodeIdent,
) -> Result<(Vec<NoteFact>, usize), GraphError> {
    let (base, mut values) = match ident {
        crate::replen_graph::api::NodeIdent::Symbol(symbol) => (
            String::from(
                "SELECT DISTINCT n.path, n.title, 'links' FROM notes n \
                 JOIN note_links nl ON nl.note_id = n.id \
                 WHERE nl.symbol_id = (SELECT id FROM symbols WHERE project_id = ? AND key = ?) \
                 UNION SELECT DISTINCT n.path, n.title, 'claims' FROM notes n \
                 JOIN coverage_claims c ON c.note_id = n.id \
                 WHERE c.symbol_id = (SELECT id FROM symbols WHERE project_id = ? AND key = ?) \
                 ORDER BY 1, 3",
            ),
            vec![
                rusqlite::types::Value::Text(symbol.project().to_string()),
                rusqlite::types::Value::Text(symbol.key().to_owned()),
                rusqlite::types::Value::Text(symbol.project().to_string()),
                rusqlite::types::Value::Text(symbol.key().to_owned()),
            ],
        ),
        crate::replen_graph::api::NodeIdent::File { project, path } => (
            String::from(
                "SELECT DISTINCT n.path, n.title, 'claims' FROM notes n \
                 JOIN coverage_claims c ON c.note_id = n.id \
                 WHERE (c.kind = 'path' AND c.target = ?) OR c.symbol_id IN \
                   (SELECT id FROM symbols WHERE file_id = \
                     (SELECT id FROM files WHERE project_id = ? AND path = ?)) \
                 ORDER BY 1",
            ),
            vec![
                rusqlite::types::Value::Text(path.clone()),
                rusqlite::types::Value::Text(project.to_string()),
                rusqlite::types::Value::Text(path.clone()),
            ],
        ),
        crate::replen_graph::api::NodeIdent::Note { path } => (
            String::from(
                "SELECT DISTINCT n.path, n.title, 'links' FROM notes n \
                 JOIN note_links nl ON nl.note_id = n.id \
                 WHERE nl.note_id = (SELECT id FROM notes WHERE path = ?) \
                 ORDER BY 1",
            ),
            vec![rusqlite::types::Value::Text(path.clone())],
        ),
    };
    let total = count_rows(conn, &format!("SELECT COUNT(*) FROM ({base})"), &values)?;
    values.push(rusqlite::types::Value::Integer(
        i64::try_from(MAX_NODE_NOTES).map_err(|_| GraphError::Number { field: "notes" })?,
    ));
    let mut statement = conn.prepare(&format!("{base} LIMIT ?"))?;
    let mut rows = statement.query(params_from_iter(values.iter()))?;
    let mut found = Vec::new();
    while let Some(row) = rows.next()? {
        found.push(NoteFact {
            path: row.get(0)?,
            title: row.get(1)?,
            relation: row.get(2)?,
        });
    }
    Ok((found, total))
}

fn ego_for(
    conn: &Connection,
    ident: &crate::replen_graph::api::NodeIdent,
    query: &GraphQuery,
) -> Result<Subgraph, GraphError> {
    let limit = query.budget.limit().min(MAX_EGO);
    // The map's depth is the ego radius: 1 is the one-hop ego, 2 two hops, 3
    // three. The query model counts the origin as depth 1, so the API depth is
    // the radius plus one. The default request (depth zero or one) still draws
    // the one-hop ego.
    let radius = query.budget.depth().max(1);
    let api_depth = if query.expand { radius + 1 } else { 2 };
    let mut ego = match ident {
        crate::replen_graph::api::NodeIdent::Symbol(symbol) => {
            GraphQuery::roots(vec![symbol.clone()], limit)
        }
        crate::replen_graph::api::NodeIdent::File { project, path } => {
            GraphQuery::file(project.clone(), path.clone(), limit)
        }
        crate::replen_graph::api::NodeIdent::Note { path } => {
            let mut ids = vec![NodeId::note(path)];
            ids.extend(note_neighbours(conn, path)?);
            GraphQuery::ids(ids, limit)
        }
    };
    // Every filter the caller sent applies to the ego too: a node that the
    // filter excludes is not in the neighbourhood the map draws.
    ego.kinds.clone_from(&query.kinds);
    ego.symbol_kinds.clone_from(&query.symbol_kinds);
    ego.labels.clone_from(&query.labels);
    ego.visibility.clone_from(&query.visibility);
    ego.coverage.clone_from(&query.coverage);
    ego.categories.clone_from(&query.categories);
    ego.budget = Budget::walk(api_depth, limit);
    ego.expand = api_depth > 1;
    subgraph(conn, &ego)
}

fn note_neighbours(conn: &Connection, path: &str) -> Result<Vec<NodeId>, GraphError> {
    let mut ids = BTreeSet::new();
    let mut statement = conn.prepare(
        "SELECT kind, target, symbol_id FROM note_links \
         WHERE note_id = (SELECT id FROM notes WHERE path = ?1) ORDER BY kind, target",
    )?;
    let mut rows = statement.query(params![path])?;
    while let Some(row) = rows.next()? {
        let kind: String = row.get(0)?;
        let target: String = row.get(1)?;
        let symbol: Option<i64> = row.get(2)?;
        match kind.as_str() {
            "symbol" => {
                if let Some(symbol) = symbol {
                    ids.insert(symbol_node(conn, symbol)?);
                }
            }
            "note" => {
                ids.insert(NodeId::note(&target));
            }
            other => {
                return Err(GraphError::Vocabulary {
                    field: "note_link kind",
                    found: other.to_owned(),
                });
            }
        }
    }
    drop(rows);
    drop(statement);
    let mut statement = conn.prepare(
        "SELECT kind, target, symbol_id FROM coverage_claims \
         WHERE note_id = (SELECT id FROM notes WHERE path = ?1) ORDER BY kind, target",
    )?;
    let mut rows = statement.query(params![path])?;
    while let Some(row) = rows.next()? {
        let kind: String = row.get(0)?;
        let target: String = row.get(1)?;
        let symbol: Option<i64> = row.get(2)?;
        match kind.as_str() {
            "symbol" => {
                if let Some(symbol) = symbol {
                    ids.insert(symbol_node(conn, symbol)?);
                }
            }
            "path" => {
                let files: Vec<(String, String)> = {
                    let mut files_statement = conn.prepare(
                        "SELECT project_id, path FROM files WHERE path = ?1 ORDER BY project_id",
                    )?;
                    let mut files_rows = files_statement.query(params![target])?;
                    let mut files = Vec::new();
                    while let Some(row) = files_rows.next()? {
                        files.push((row.get(0)?, row.get(1)?));
                    }
                    files
                };
                // The same rule document edges use: an ambiguous path in two
                // projects is not drawn rather than attached to the wrong one.
                if files.len() == 1 {
                    let (project, path) = &files[0];
                    let project = ProjectKey::parse(project)?;
                    ids.insert(NodeId::file(&project, path));
                }
            }
            "glob" => {}
            other => {
                return Err(GraphError::Vocabulary {
                    field: "claim kind",
                    found: other.to_owned(),
                });
            }
        }
    }
    Ok(ids.into_iter().collect())
}

fn symbol_node(conn: &Connection, raw: i64) -> Result<NodeId, GraphError> {
    let (project, key): (String, String) = conn.query_row(
        "SELECT project_id, key FROM symbols WHERE id = ?1",
        params![raw],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?;
    let project = ProjectKey::parse(&project)?;
    Ok(NodeId::symbol(&SymbolRef::new(&project, key)?))
}

/// Read the visibility filter from the wire words, for the caller that builds
/// a [`GraphQuery`] from a protocol request.
///
/// # Errors
///
/// The first word that is not a visibility.
pub fn parse_visibility(words: &[String]) -> Result<Vec<Visibility>, GraphError> {
    words.iter().map(|word| Visibility::parse(word)).collect()
}

/// The audits the map keeps in one place.
#[cfg(test)]
mod tests {
    use super::*;
    use crate::replen_graph::model::{
        FileSpec, ProjectSpec, Provenance, Range, SymbolDraft, SymbolKind,
    };
    use crate::replen_graph::snapshot::Snapshot;

    fn fixture() -> Result<crate::replen_testkit::TempDir, Box<dyn std::error::Error>> {
        let dir = crate::replen_testkit::TempDir::new("replen-graph-map")?;
        let project = ProjectKey::parse("core")?;
        let mut batch = Snapshot::new();
        batch.project(ProjectSpec::new(project.clone(), "Core", "crates/core")?);
        batch.file(FileSpec::new(
            &project,
            "crates/core/src/a.rs",
            "rust",
            "ha",
        )?);
        batch.file(FileSpec::new(
            &project,
            "crates/core/src/b.rs",
            "rust",
            "hb",
        )?);
        let a = batch.symbol(SymbolDraft::new(
            &project,
            "a",
            "a",
            SymbolKind::Function,
            "crates/core/src/a.rs",
            Range::new(1, 0, 2, 1)?,
        )?)?;
        let b = batch.symbol(SymbolDraft::new(
            &project,
            "b",
            "b",
            SymbolKind::Function,
            "crates/core/src/b.rs",
            Range::new(1, 0, 2, 1)?,
        )?)?;
        batch.edge(crate::replen_graph::Edge::new(
            a,
            b,
            crate::replen_graph::EdgeKind::Calls,
            crate::replen_graph::EdgeSource::resolved(Provenance::Resolver),
        ));
        let mut graph = crate::replen_graph::Graph::open_in(dir.path())?;
        graph.write(&batch)?;
        drop(graph);
        Ok(dir)
    }

    #[test]
    fn the_overview_groups_by_category_and_counts_the_edge()
    -> Result<(), Box<dyn std::error::Error>> {
        let dir = fixture()?;
        let reader = queries::reader(dir.path())?;
        let overview = overview(&reader, &GraphQuery::workspace(100), 200)?;
        assert!(overview.available);
        assert_eq!(overview.nodes, 4, "two files and two symbols");
        assert_eq!(overview.edges, 1);
        assert_eq!(overview.clusters.len(), 1);
        let cluster = &overview.clusters[0];
        assert_eq!(cluster.key, "crates/core");
        assert_eq!(cluster.nodes, 4);
        assert_eq!(cluster.edges, 1);
        assert_eq!(cluster.top[0].label, "a", "degree, then path, then label");
        Ok(())
    }

    #[test]
    fn a_cluster_target_reads_only_the_cluster() -> Result<(), Box<dyn std::error::Error>> {
        let dir = fixture()?;
        let reader = queries::reader(dir.path())?;
        let query = GraphQuery::cluster("crates/core", 100);
        let view = cluster_view(&reader, &query, "crates/core")?;
        assert_eq!(view.subgraph.summary.matched, 4);
        assert_eq!(view.subgraph.summary.returned, 4);
        assert_eq!(view.subclusters.len(), 1, "both files are in src");
        assert_eq!(view.subclusters[0].key, "src");
        assert_eq!(view.subclusters[0].nodes, 4);
        assert_eq!(
            view.degrees
                .get("symbol:core:a")
                .copied()
                .unwrap_or_default(),
            1
        );
        Ok(())
    }

    #[test]
    fn a_node_detail_has_its_edges_and_ego() -> Result<(), Box<dyn std::error::Error>> {
        let dir = fixture()?;
        let reader = queries::reader(dir.path())?;
        let id = NodeId::symbol(&SymbolRef::new(&ProjectKey::parse("core")?, "a")?);
        let detail = node_detail(&reader, &id, &GraphQuery::workspace(100))?;
        assert_eq!(detail.node.label, "a");
        assert_eq!(detail.degree, 1);
        assert_eq!(detail.outgoing, 1);
        assert_eq!(detail.edges_total, 1);
        assert_eq!(detail.ego.nodes.len(), 2);
        Ok(())
    }
}
