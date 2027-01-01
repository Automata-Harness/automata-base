//! A batch of logical rows, applied atomically.
//!
//! The graph is written in batches rather than row by row, and both build
//! paths use the same one. An incremental build is the batch of rows that
//! changed; a full rebuild is the batch of every row there is, applied after
//! the tables are cleared. That is what makes "a rebuild is logically
//! identical to an incremental build" a property of the code rather than a
//! hope: there is one insert path, so the only difference between the two is
//! the `DELETE` in front.
//!
//! A batch is a set of rows, not an ordered list of operations. Rows may name
//! each other in any order - a symbol may name a container that appears later
//! in the batch - and the writer resolves the references after everything is
//! in. What it may not do is name something that is neither in the batch nor
//! already in the graph: that is an [`crate::replen_graph::GraphError::UnknownSymbol`], not
//! a dangling row.

use crate::replen_graph::error::GraphError;
use crate::replen_graph::model::{
    ClaimSpec, ClaimState, Edge, FileSpec, LabelSpec, NodeLabelSpec, NodeRef, NoteLink, NoteSpec,
    OccurrenceDraft, ProjectSpec, SymbolDraft, SymbolRef,
};

/// How many rows of each kind a batch carried.
///
/// Counts, not ids: a caller that logs a rebuild wants "12 000 symbols, 41 000
/// edges", and a caller that needs an id asks the graph for one by identity.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Counts {
    /// Projects.
    pub projects: usize,
    /// Files.
    pub files: usize,
    /// Symbols.
    pub symbols: usize,
    /// Occurrences.
    pub occurrences: usize,
    /// Edges.
    pub edges: usize,
    /// Notes.
    pub notes: usize,
    /// Note links.
    pub note_links: usize,
    /// Labels.
    pub labels: usize,
    /// Label attachments.
    pub node_labels: usize,
    /// Coverage claims.
    pub claims: usize,
    /// Compiled claim statuses.
    pub coverage: usize,
}

impl Counts {
    /// Every row in the batch.
    #[must_use]
    pub const fn total(&self) -> usize {
        self.projects
            + self.files
            + self.symbols
            + self.occurrences
            + self.edges
            + self.notes
            + self.note_links
            + self.labels
            + self.node_labels
            + self.claims
            + self.coverage
    }
}

/// A batch of logical rows.
#[derive(Clone, Debug, Default)]
pub struct Snapshot {
    pub(crate) projects: Vec<ProjectSpec>,
    pub(crate) files: Vec<FileSpec>,
    pub(crate) symbols: Vec<SymbolDraft>,
    pub(crate) occurrences: Vec<OccurrenceDraft>,
    pub(crate) edges: Vec<Edge>,
    pub(crate) notes: Vec<NoteSpec>,
    pub(crate) note_links: Vec<NoteLink>,
    pub(crate) labels: Vec<LabelSpec>,
    pub(crate) node_labels: Vec<NodeLabelSpec>,
    pub(crate) label_scope: Vec<String>,
    pub(crate) label_prefix_scope: Vec<String>,
    pub(crate) replaced_nodes: Vec<NodeRef>,
    pub(crate) claims: Vec<ClaimSpec>,
    pub(crate) coverage: Vec<ClaimState>,
}

impl Snapshot {
    /// An empty batch.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Add a project.
    pub fn project(&mut self, spec: ProjectSpec) -> &mut Self {
        self.projects.push(spec);
        self
    }

    /// Add a file.
    pub fn file(&mut self, spec: FileSpec) -> &mut Self {
        self.files.push(spec);
        self
    }

    /// Add a symbol, and get the identity edges should use for it.
    ///
    /// # Errors
    ///
    /// [`GraphError::Empty`] when the draft's key is empty or whitespace;
    /// [`SymbolDraft::new`] already refuses that, so a draft built by the
    /// constructor always yields `Ok`.
    pub fn symbol(&mut self, draft: SymbolDraft) -> Result<SymbolRef, GraphError> {
        let reference = draft.symbol_ref()?;
        self.symbols.push(draft);
        Ok(reference)
    }

    /// Add an occurrence.
    pub fn occurrence(&mut self, draft: OccurrenceDraft) -> &mut Self {
        self.occurrences.push(draft);
        self
    }

    /// Add an edge.
    pub fn edge(&mut self, edge: Edge) -> &mut Self {
        self.edges.push(edge);
        self
    }

    /// Add a note.
    pub fn note(&mut self, spec: NoteSpec) -> &mut Self {
        self.notes.push(spec);
        self
    }

    /// Add a note link.
    pub fn note_link(&mut self, link: NoteLink) -> &mut Self {
        self.note_links.push(link);
        self
    }

    /// Add a label.
    pub fn label(&mut self, spec: LabelSpec) -> &mut Self {
        self.labels.push(spec);
        self
    }

    /// Attach a label to a node.
    pub fn node_label(&mut self, spec: NodeLabelSpec) -> &mut Self {
        self.node_labels.push(spec);
        self
    }

    /// Declare the label names a projection owns in this batch.
    ///
    /// The writer removes these names from every node named by
    /// [`Snapshot::replace_node_labels`] before inserting the new rows. The
    /// graph does not interpret the names: the caller that owns the vocabulary
    /// says which spellings it is replacing, so the graph cannot grow a second
    /// one.
    ///
    /// The scope is what makes a re-index honest. A facet whose value changed -
    /// a file that moved from `rust` to `python` - leaves the old term out of
    /// the new rows, so "delete, then insert" has to know which old label the
    /// same writer put there. Only the names listed here are removed; a human's
    /// `audience` label and any other writer's term survive a re-index.
    ///
    /// Exact names are not enough on their own: a term retired from the
    /// vocabulary is no longer one of these names while its row is still on the
    /// node. [`Snapshot::label_prefix_scope`] is the other half of the scope.
    pub fn label_scope(&mut self, names: impl IntoIterator<Item = String>) -> &mut Self {
        self.label_scope.extend(names);
        self
    }

    /// Declare the label prefixes a projection owns in this batch.
    ///
    /// A prefix is matched literally, as a string prefix, against the names of
    /// the labels attached to the nodes named by
    /// [`Snapshot::replace_node_labels`]. It exists because a term can leave the
    /// vocabulary while its row stays on the node: [`Snapshot::label_scope`] no
    /// longer names it, and a re-index that only removed today's terms would
    /// keep a label the projection can no longer defend. `language/` covers
    /// every `language/*` term, current or retired, and names no other facet.
    ///
    /// An empty prefix is ignored by the writer: it would name every label in
    /// the database, which no projection means by a facet.
    pub fn label_prefix_scope(&mut self, prefixes: impl IntoIterator<Item = String>) -> &mut Self {
        self.label_prefix_scope.extend(prefixes);
        self
    }

    /// Declare the facets a projection owns, by name.
    ///
    /// Each name is a facet (`language`), not a label and not a prefix: the batch
    /// expands it to the literal prefix the writer matches (`language/`) and
    /// appends that to [`Snapshot::label_prefix_scope`]. This is the door the
    /// indexer uses, so the caller that owns the vocabulary names a facet and
    /// never spells a separator itself.
    ///
    /// The facet set is what lets a fully retired facet leave the node. When the
    /// last term of a facet is retired, the vocabulary names none of the facet's
    /// terms, so [`Snapshot::label_scope`] cannot remove the old row; the
    /// projection still owns the facet, declares it here, and the prefix covers
    /// every term the facet could have written.
    ///
    /// A trailing separator is tolerated and not doubled, and an empty name is
    /// ignored: neither is a facet, and an empty prefix would name every label.
    pub fn label_facet_scope(&mut self, facets: impl IntoIterator<Item = String>) -> &mut Self {
        for facet in facets {
            let facet = facet.as_str();
            let facet = facet.strip_suffix('/').unwrap_or(facet);
            if facet.is_empty() {
                continue;
            }
            let prefix = format!("{facet}/");
            if !self.label_prefix_scope.contains(&prefix) {
                self.label_prefix_scope.push(prefix);
            }
        }
        self
    }

    /// Replace the scoped labels of `node` with `labels`.
    ///
    /// Both halves happen in the transaction the batch is written in: the node's
    /// existing rows among the batch's `label_scope` are deleted, then `labels`
    /// are inserted. Calling this with an empty `labels` clears the node's
    /// projected labels and writes none, which is what a projection that
    /// refused a column value reports.
    pub fn replace_node_labels(&mut self, node: NodeRef, labels: Vec<NodeLabelSpec>) -> &mut Self {
        self.replaced_nodes.push(node);
        self.node_labels.extend(labels);
        self
    }

    /// Add a coverage claim.
    pub fn claim(&mut self, spec: ClaimSpec) -> &mut Self {
        self.claims.push(spec);
        self
    }

    /// Add the compiled status of a claim.
    pub fn coverage(&mut self, state: ClaimState) -> &mut Self {
        self.coverage.push(state);
        self
    }

    /// Append every row of `other` to this batch.
    ///
    /// Concatenation, not reconciliation: a rebuild replays the union of the
    /// batches an incremental build applied one at a time, and it replays them
    /// through the same insert path, which is why the two agree.
    pub fn merge(&mut self, other: &Self) -> &mut Self {
        self.projects.extend(other.projects.iter().cloned());
        self.files.extend(other.files.iter().cloned());
        self.symbols.extend(other.symbols.iter().cloned());
        self.occurrences.extend(other.occurrences.iter().cloned());
        self.edges.extend(other.edges.iter().cloned());
        self.notes.extend(other.notes.iter().cloned());
        self.note_links.extend(other.note_links.iter().cloned());
        self.labels.extend(other.labels.iter().cloned());
        self.node_labels.extend(other.node_labels.iter().cloned());
        self.label_scope.extend(other.label_scope.iter().cloned());
        self.label_prefix_scope
            .extend(other.label_prefix_scope.iter().cloned());
        self.replaced_nodes
            .extend(other.replaced_nodes.iter().cloned());
        self.claims.extend(other.claims.iter().cloned());
        self.coverage.extend(other.coverage.iter().cloned());
        self
    }

    /// How many rows of each kind the batch holds.
    #[must_use]
    pub const fn counts(&self) -> Counts {
        Counts {
            projects: self.projects.len(),
            files: self.files.len(),
            symbols: self.symbols.len(),
            occurrences: self.occurrences.len(),
            edges: self.edges.len(),
            notes: self.notes.len(),
            note_links: self.note_links.len(),
            labels: self.labels.len(),
            node_labels: self.node_labels.len(),
            claims: self.claims.len(),
            coverage: self.coverage.len(),
        }
    }

    /// Whether the batch holds nothing.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.counts().total() == 0
    }
}
