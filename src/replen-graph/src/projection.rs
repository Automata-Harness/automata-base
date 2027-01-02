//! The projection seam: what a node's rows already say, and who turns it into
//! label rows.
//!
//! Five of the eight core facets are not a judgement. They are columns the
//! writer already holds:
//!
//! | Facet | Column |
//! |---|---|
//! | `kind` | which table the node is in |
//! | `project` | `symbols.project_id`, `files.project_id` |
//! | `language` | `files.language` |
//! | `origin` | the provenance of the row, `edges.provenance` |
//! | `confidence` | `edges.confidence` |
//!
//! Reading one off the other is deterministic, so it must not go through a
//! model (SPEC section 4). But the *names* those values carry are the label
//! registry's, and this crate owns no vocabulary - the registry does. The seam
//! is therefore a trait: this module states the facts a writer holds and what a
//! projection must return, `replen-labels` implements it against the registry, and
//! the indexer calls it while it writes the node's own rows.
//!
//! # Why the trait lives here
//!
//! `replen-index` may depend on this crate and on nothing that depends on
//! `replen-labels`, and `replen-labels` already depends on this crate. A trait in
//! either of those two would add a dependency in the wrong direction; a trait
//! here is reachable from both without an edge between them. The vocabulary
//! still has one owner.
//!
//! # A projection may refuse a value, and that is not silence
//!
//! Two refusals are possible, and they are different facts:
//!
//! - [`ProjectionError::Vocabulary`] when the value is a legal label value but
//!   the registry has no term for it. `typescript` is a slug, and the shipped
//!   `labels.toml` under the marker declares no `language/typescript`: the word is missing.
//! - [`ProjectionError::Refused`] when the registry cannot render a label at
//!   all. `c++` is a language the graph knows and not a slug (`+` is outside
//!   the alphabet), so `Name::new` refuses it as an invalid name and there is no
//!   `language/c++` to write.
//!
//! The caller reports the node as unlabelled rather than writing a guess. The
//! alternative - deriving a slug from the column text - would put a second
//! naming rule beside the registry's, and a query for `language/cpp` would then
//! match one layer and not another.

use core::fmt;

use crate::replen_graph::model::{
    Confidence, LabelSpec, NodeLabelSpec, NodeRef, ProjectKey, Provenance,
};

/// The column facts a writer already holds about one node.
///
/// Built by the writer, never by a reader: only the pass that is about to write
/// the node's rows knows which tier produced them and at what confidence.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct NodeFacts {
    node: NodeRef,
    language: Option<String>,
    origin: Provenance,
    confidence: Confidence,
}

impl NodeFacts {
    /// The facts of `node`, produced by `origin` at `confidence`.
    #[must_use]
    pub const fn new(node: NodeRef, origin: Provenance, confidence: Confidence) -> Self {
        Self {
            node,
            language: None,
            origin,
            confidence,
        }
    }

    /// The language the node's file was written in.
    ///
    /// Absent for a note, which is prose in the vault and has no compiler; the
    /// projection then writes no `language` label, because the column is absent
    /// too.
    #[must_use]
    pub fn with_language(mut self, language: impl Into<String>) -> Self {
        self.language = Some(language.into());
        self
    }

    /// The node the facts describe.
    #[must_use]
    pub const fn node(&self) -> &NodeRef {
        &self.node
    }

    /// The language, when the node belongs to a source file.
    #[must_use]
    pub fn language(&self) -> Option<&str> {
        self.language.as_deref()
    }

    /// Which tier produced the fact.
    #[must_use]
    pub const fn origin(&self) -> Provenance {
        self.origin
    }

    /// How strongly the fact is proven.
    #[must_use]
    pub const fn confidence(&self) -> Confidence {
        self.confidence
    }
}

/// Why a projection could not name a node.
///
/// Both variants are terminal and both name what has to change. Neither is a
/// warning: a projection that wrote a label it could not defend would be the
/// failure this module exists to prevent.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum ProjectionError {
    /// The registry has no term for this facet value.
    Vocabulary {
        /// The facet, as the projection names it.
        facet: String,
        /// The value the column carried.
        value: String,
    },
    /// The registry refused to produce the label.
    ///
    /// Either it could not render a term it holds, or a column value is not a
    /// legal label value at all (`c++` is not a slug). The detail says which.
    Refused {
        /// The refusal, in one clause.
        detail: String,
    },
}

impl fmt::Display for ProjectionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Vocabulary { facet, value } => write!(
                f,
                "the vocabulary has no term `{facet}/{value}`: the registry file must declare it \
                 before the column can be projected"
            ),
            Self::Refused { detail } => write!(f, "the registry refused the projection: {detail}"),
        }
    }
}

impl std::error::Error for ProjectionError {}

/// Turns a node's column facts into the label rows the graph should hold.
///
/// One implementation exists: `crate::replen_labels::Registry`. A second would be a
/// second vocabulary, and a node labelled by two vocabularies is a query whose
/// answer depends on which writer ran last.
pub trait LabelProjector {
    /// The facets this projection owns, in facet order.
    ///
    /// A facet is the key half of a label name - `language` for
    /// `language/rust` - and the writer expands each one to the prefix it
    /// matches, so a re-index removes every term of the facet, current or
    /// retired.
    ///
    /// The set is the projection's, not the vocabulary's. A facet whose last
    /// term was retired has no name in [`LabelProjector::vocabulary`], and it is
    /// exactly the facet whose old rows a re-index has to clear: deriving the
    /// set from the vocabulary would leave them on the node. Naming a facet
    /// another writer owns would delete that writer's terms from every node the
    /// projection replaces, so the set is stated by the projection and has no
    /// default.
    fn facets(&self) -> Vec<String>;

    /// The label rows the projection needs, written once per pass.
    ///
    /// Separate from [`LabelProjector::project`] because the vocabulary is the
    /// same for every node: a caller that wrote it per node would spend the
    /// whole pass upserting sixty descriptions.
    ///
    /// # Errors
    ///
    /// Returns [`ProjectionError::Refused`] when the registry cannot render a
    /// term it holds.
    fn vocabulary(&self) -> Result<Vec<LabelSpec>, ProjectionError>;

    /// The labels `facts` implies, in facet order.
    ///
    /// A facet the projection cannot name at all - a wholly retired facet, no
    /// term left under it - is omitted, not refused: there is no word to write,
    /// and a refusal costs the node every other facet it could still carry.
    ///
    /// # Errors
    ///
    /// Returns [`ProjectionError::Vocabulary`] when the registry has no term
    /// for one of the column values under a facet it does name, so the caller
    /// can report the node rather than label it wrongly.
    fn project(&self, facts: &NodeFacts) -> Result<Vec<NodeLabelSpec>, ProjectionError>;
}

/// The project a node belongs to, when it belongs to one.
impl NodeRef {
    /// The node's project, or `None` for a note.
    ///
    /// A note is workspace-scoped: there is one vault per workspace (SPEC
    /// section 3), so it has no `project` column to project.
    #[must_use]
    pub const fn project(&self) -> Option<&ProjectKey> {
        match self {
            Self::Symbol(symbol) => Some(symbol.project()),
            Self::File { project, .. } => Some(project),
            Self::Note { .. } => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::replen_graph::model::SymbolRef;

    fn symbol() -> Result<SymbolRef, crate::replen_graph::GraphError> {
        let project = ProjectKey::parse("core")?;
        SymbolRef::new(&project, "src/a.rs#open")
    }

    #[test]
    fn facts_carry_the_columns_and_nothing_else() -> Result<(), crate::replen_graph::GraphError> {
        let facts = NodeFacts::new(
            NodeRef::Symbol(symbol()?),
            Provenance::TreeSitter,
            Confidence::Heuristic,
        );
        assert_eq!(facts.language(), None, "a symbol without a file's language");
        assert_eq!(facts.origin(), Provenance::TreeSitter);
        assert_eq!(facts.confidence(), Confidence::Heuristic);
        assert_eq!(facts.node().project().map(ProjectKey::as_str), Some("core"));

        let file = NodeFacts::new(
            NodeRef::File {
                project: ProjectKey::parse("core")?,
                path: String::from("src/a.rs"),
            },
            Provenance::TreeSitter,
            Confidence::Heuristic,
        )
        .with_language("rust");
        assert_eq!(file.language(), Some("rust"));
        Ok(())
    }

    #[test]
    fn a_note_has_no_project_to_project() {
        let note = NodeRef::Note {
            path: String::from("records/adr/0001.md"),
        };
        assert!(note.project().is_none());
    }
}
