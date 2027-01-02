//! The projection: the five core facets a node's rows already answer.
//!
//! `kind`, `project`, `language`, `origin` and `confidence` are not judgements.
//! The indexer holds every one of them in a column it is about to write, so the
//! label is a function of the row and never a model call (SPEC section 4, rung
//! 1). This module is that function:
//!
//! | Facet | What the column says |
//! |---|---|
//! | `kind` | which table the node is in: `symbol`, `file` or `note` |
//! | `project` | `project_id`, absent for a workspace-scoped note |
//! | `language` | `files.language`, absent for a note |
//! | `origin` | the tier that produced the row: `tree-sitter`, or `scip` |
//! | `confidence` | what that tier may claim: `exact` only from the precise one |
//!
//! [`Registry::assign_derived_facts`] returns one [`Assignment`] per facet the
//! registry can name, in facet order, each with
//! [`Provenance::Derived`](crate::replen_labels::Provenance::Derived), the
//! system as its actor, and evidence naming the column it was read from. The
//! graph row such an assignment produces is its [`Assignment::node_label`].
//!
//! # Absence is projected too
//!
//! A note has no `project_id` and no `language`, so it gets no `project` or
//! `language` label. Writing `project/replen` on every note because the workspace
//! happens to be named `replen` would be a guess dressed as a derivation, and the
//! equality test would have to lie to pass.
//!
//! # This is the only projection
//!
//! [`LabelProjector`] has one implementation, this one. The trait exists in
//! `replen-graph` so the indexer can call a projection without depending on this
//! crate; the vocabulary stays here. A second implementation elsewhere would be
//! a second set of names for one fact, which is the defect the registry was
//! built to prevent.

use crate::replen_graph::{
    LabelProjector, LabelSpec, NodeFacts, NodeLabelSpec, NodeRef, ProjectionError,
};

use crate::replen_labels::assignment::{Assignment, Evidence};
use crate::replen_labels::entry::Timestamp;
use crate::replen_labels::error::LabelError;
use crate::replen_labels::key::{Facet, Key, Name};
use crate::replen_labels::registry::Registry;

/// The five facets a node's rows already answer.
///
/// The other three - `audience`, `doc_status`, `state` - are judgements and go
/// through `assign_authored` or the proposal cycle, never through this list.
pub const PROJECTED_FACETS: [Facet; 5] = [
    Facet::Kind,
    Facet::Project,
    Facet::Language,
    Facet::Origin,
    Facet::Confidence,
];

impl Registry {
    /// Project the column facets of one node that the registry can name, in
    /// facet order.
    ///
    /// This is one call for one node, so a writer labels a node in the pass that
    /// writes its rows instead of walking the graph again afterwards. A facet
    /// whose column is absent is skipped rather than guessed: a note has no
    /// project and no language, so it carries three of the five.
    ///
    /// A facet whose every term has left the registry is skipped too, and for
    /// the same reason: there is no word to write, and refusing the node would
    /// cost it the facets that are still named. A facet that is still named but
    /// does not hold this value is the other case, and that one is a refusal.
    ///
    /// # Errors
    ///
    /// Returns [`LabelError::UnknownTerm`] when a facet the registry still names
    /// has no term for a column value. That is a vocabulary gap, not a projection
    /// failure: the fix is to declare the term, never to spell one here.
    pub fn assign_derived_facts(
        &self,
        facts: &NodeFacts,
        at: Timestamp,
    ) -> Result<Vec<Assignment>, LabelError> {
        let node = facts.node().clone();
        // The facets this registry can still name. `facets` on the projector
        // declares the columns it owns; this decides which of them have a word
        // to write today, and the two are deliberately different questions: a
        // wholly retired facet is still owned and is no longer named.
        let named: Vec<Facet> = PROJECTED_FACETS
            .iter()
            .copied()
            .filter(|facet| self.declares(*facet))
            .collect();
        let mut assignments = Vec::with_capacity(named.len());

        let (kind, table) = match &node {
            NodeRef::Symbol(_) => ("symbol", "symbols"),
            NodeRef::File { .. } => ("file", "files"),
            NodeRef::Note { .. } => ("note", "notes"),
        };
        if named.contains(&Facet::Kind) {
            assignments.push(self.derived(
                &node,
                Facet::Kind,
                kind,
                format!("the node is a row in `{table}`"),
                table,
                at,
            )?);
        }

        if let Some(project) = node.project()
            && named.contains(&Facet::Project)
        {
            assignments.push(self.derived(
                &node,
                Facet::Project,
                project.as_str(),
                format!("the row's `project_id` is `{project}`"),
                "project_id",
                at,
            )?);
        }

        if let Some(language) = facts.language()
            && named.contains(&Facet::Language)
        {
            assignments.push(self.derived(
                &node,
                Facet::Language,
                language,
                format!("`files.language` is `{language}`"),
                "files.language",
                at,
            )?);
        }

        if named.contains(&Facet::Origin) {
            assignments.push(self.derived(
                &node,
                Facet::Origin,
                facts.origin().tag(),
                format!("the row was produced by the `{}` tier", facts.origin()),
                "edges.provenance",
                at,
            )?);
        }

        if named.contains(&Facet::Confidence) {
            assignments.push(self.derived(
                &node,
                Facet::Confidence,
                facts.confidence().tag(),
                format!("the tier may claim `{}` and no more", facts.confidence()),
                "edges.confidence",
                at,
            )?);
        }

        Ok(assignments)
    }

    /// Whether the registry can name any value of `facet` today.
    ///
    /// A term retired in place keeps its row but is no longer assignable, and
    /// [`Registry::assign_derived`] cannot render it; a facet whose every term
    /// is retired that way is as unnamed as one whose terms were removed from
    /// the file. Both are skipped by the projection.
    fn declares(&self, facet: Facet) -> bool {
        self.entries()
            .any(|entry| entry.key() == Key::Facet(facet) && entry.status().is_assignable())
    }

    /// One projected facet, attached through the derivation door.
    fn derived(
        &self,
        node: &NodeRef,
        facet: Facet,
        value: &str,
        reason: String,
        source: &'static str,
        at: Timestamp,
    ) -> Result<Assignment, LabelError> {
        let name = Name::new(Key::Facet(facet), value)?;
        let evidence = Evidence::new(reason)?.with_source(source);
        self.assign_derived(node.clone(), &name, evidence, at)
    }
}

/// The projection the indexer calls while it writes a node's rows.
///
/// The graph row carries no timestamp - `node_labels` has no `at` column - and
/// the indexer has no clock to read, because a pass that read one would not
/// replay to the same rows. The epoch is therefore the honest value here; the
/// four-value record with its evidence is what [`Registry::assign_derived_facts`]
/// returns to a caller that has a timestamp of its own.
impl LabelProjector for Registry {
    fn facets(&self) -> Vec<String> {
        // The constant, not the entries: the five are the columns this
        // projection answers for, and a facet whose last term was retired is
        // still one of them. Reading the set from the vocabulary would drop the
        // facet with its last term and leave the old rows on the node.
        PROJECTED_FACETS
            .iter()
            .map(|facet| facet.tag().to_owned())
            .collect()
    }

    fn vocabulary(&self) -> Result<Vec<LabelSpec>, ProjectionError> {
        self.entries()
            .filter(|entry| {
                entry.status().is_assignable()
                    && matches!(entry.key(), Key::Facet(facet) if PROJECTED_FACETS.contains(&facet))
            })
            .map(|entry| {
                LabelSpec::new(
                    entry.name().to_string(),
                    entry.definition().map(str::to_owned),
                )
                .map_err(|error| ProjectionError::Refused {
                    detail: error.to_string(),
                })
            })
            .collect()
    }

    fn project(&self, facts: &NodeFacts) -> Result<Vec<NodeLabelSpec>, ProjectionError> {
        self.assign_derived_facts(facts, Timestamp::unix(0))
            .map(|assignments| assignments.iter().map(Assignment::node_label).collect())
            .map_err(|error| match error {
                LabelError::UnknownTerm { name } => {
                    let (facet, value) = name.split_once('/').unwrap_or(("unknown", &name));
                    ProjectionError::Vocabulary {
                        facet: facet.to_owned(),
                        value: value.to_owned(),
                    }
                }
                other => ProjectionError::Refused {
                    detail: other.to_string(),
                },
            })
    }
}

/// The term a projected assignment names, when it is one of the five.
///
/// A caller that has an [`Assignment`] and wants its facet without parsing the
/// name: `None` for any term that is not projected, which includes every curated
/// term and every tag.
#[must_use]
pub fn projected_facet(name: &Name) -> Option<Facet> {
    match name.key() {
        Key::Facet(facet) if PROJECTED_FACETS.contains(&facet) => Some(facet),
        _ => None,
    }
}

/// The term a projection attached to `node`, by facet.
///
/// Stored beside [`projected_facet`] because the pair is what an equality test
/// reads: a label, the facet it belongs to, and the value it claims.
#[must_use]
pub fn projected(assignments: &[Assignment], facet: Facet) -> Option<&Assignment> {
    assignments
        .iter()
        .find(|assignment| assignment.name().key() == Key::Facet(facet))
}

#[cfg(test)]
mod tests {
    use std::error::Error;

    use crate::replen_graph::{
        Confidence as GraphConfidence, FileSpec, Graph, LabelOrigin, ProjectKey, ProjectSpec,
        Provenance as GraphProvenance, Snapshot,
    };

    use super::*;
    use crate::replen_labels::format;

    /// The registry this workspace ships, read from the checkout under the marker.
    fn shipped_text() -> String {
        let path = std::path::Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/src/replen-labels"))
            .join("..")
            .join("..")
            .join(crate::replen_labels::WORKSPACE_MARKER)
            .join("labels.toml");
        match std::fs::read_to_string(&path) {
            Ok(text) => text,
            Err(error) => panic!("{} must be readable: {error}", path.display()),
        }
    }

    /// The shipped registry with every `language` term removed, as a workspace
    /// that retired the whole facet writes the file.
    fn registry_without_language() -> Result<Registry, LabelError> {
        let mut specs = format::parse(&shipped_text())?;
        specs.retain(|spec| spec.name().key() != Key::Facet(Facet::Language));
        let mut registry = Registry::new();
        registry.load(specs)?;
        Ok(registry)
    }

    /// The facts of the file both passes label.
    fn file_facts(project: &ProjectKey) -> NodeFacts {
        NodeFacts::new(
            NodeRef::File {
                project: project.clone(),
                path: String::from("src/a.rs"),
            },
            GraphProvenance::TreeSitter,
            GraphConfidence::Heuristic,
        )
        .with_language("rust")
    }

    /// The label names attached to one node, from the canonical dump.
    fn labels_of(
        graph: &Graph,
        node_kind: &str,
        identity: &str,
    ) -> Result<Vec<String>, Box<dyn Error>> {
        let dump = graph.canonical_dump()?;
        let mut names = Vec::new();
        let mut inside = false;
        for line in dump.lines() {
            if line == "node_labels" {
                inside = true;
                continue;
            }
            if !inside {
                continue;
            }
            if !line.contains('\u{1f}') {
                inside = false;
                continue;
            }
            let fields: Vec<&str> = line.split('\u{1f}').collect();
            if fields.len() == 4 && fields[1] == node_kind && fields[2] == identity {
                names.push(fields[0].to_owned());
            }
        }
        Ok(names)
    }

    #[test]
    fn a_wholly_retired_facet_is_skipped_and_its_rows_leave_on_reindex()
    -> Result<(), Box<dyn Error>> {
        let project = ProjectKey::parse("replen")?;
        let facts = file_facts(&project);
        let node = facts.node().clone();
        let mut graph = Graph::open_in_memory()?;

        // The first pass runs with the shipped vocabulary, so the file carries
        // `language/rust`, and a human's term sits beside the projection's.
        let first = format::load(&shipped_text())?;
        assert!(first.facets().iter().any(|facet| facet == "language"));
        let mut before = Snapshot::new();
        before.project(ProjectSpec::new(project.clone(), "replen", "replen")?);
        before.file(FileSpec::new(&project, "src/a.rs", "rust", "hash-1")?);
        let vocabulary = first.vocabulary()?;
        before.label_scope(vocabulary.iter().map(|label| label.name().to_owned()));
        before.label_facet_scope(first.facets());
        for label in vocabulary {
            before.label(label);
        }
        before.replace_node_labels(node.clone(), first.project(&facts)?);
        before.label(LabelSpec::new(
            "audience/operator",
            Some(String::from("assigned by a person")),
        )?);
        before.node_label(NodeLabelSpec::new(
            node.clone(),
            "audience/operator",
            LabelOrigin::Human,
        ));
        graph.write(&before)?;
        assert!(
            labels_of(&graph, "file", "replen:src/a.rs")?
                .iter()
                .any(|name| name == "language/rust"),
            "the first pass wrote no language label"
        );

        // `labels.toml` under the marker loses every `language` term between the passes. The
        // facet is still the projection's, so it is still declared, and the
        // projection writes the four facets it can still name.
        let second = registry_without_language()?;
        assert!(second.facets().iter().any(|facet| facet == "language"));
        assert!(
            second
                .vocabulary()?
                .iter()
                .all(|label| !label.name().starts_with("language/")),
            "a language term survived the retirement"
        );
        let rows = second.project(&facts)?;
        let written: Vec<&str> = rows.iter().map(NodeLabelSpec::label).collect();
        assert_eq!(
            written,
            [
                "kind/file",
                "project/replen",
                "origin/tree-sitter",
                "confidence/heuristic"
            ],
            "the wholly retired facet was refused instead of skipped"
        );

        // The re-index the indexer runs: today's terms exactly, the declared
        // facets by prefix, the projection's rows as the replacement.
        let mut after = Snapshot::new();
        let vocabulary = second.vocabulary()?;
        after.label_scope(vocabulary.iter().map(|label| label.name().to_owned()));
        after.label_facet_scope(second.facets());
        for label in vocabulary {
            after.label(label);
        }
        after.replace_node_labels(node, rows);
        graph.write(&after)?;

        let names = labels_of(&graph, "file", "replen:src/a.rs")?;
        assert!(
            !names.iter().any(|name| name == "language/rust"),
            "the retired facet survived the re-index: {names:?}"
        );
        for kept in [
            "kind/file",
            "project/replen",
            "origin/tree-sitter",
            "confidence/heuristic",
            "audience/operator",
        ] {
            assert!(
                names.iter().any(|name| name == kept),
                "the re-index dropped `{kept}`: {names:?}"
            );
        }
        Ok(())
    }

    #[test]
    fn a_missing_value_in_a_present_facet_is_still_refused() -> Result<(), Box<dyn Error>> {
        let registry = format::load(&shipped_text())?;
        let project = ProjectKey::parse("replen")?;
        let facts = NodeFacts::new(
            NodeRef::File {
                project,
                path: String::from("src/a.rs"),
            },
            GraphProvenance::TreeSitter,
            GraphConfidence::Heuristic,
        )
        .with_language("typescript");

        // `language` is present and `typescript` is not one of its terms: that
        // is the K3.12b mislabel path, and the skip above must not swallow it.
        match registry.project(&facts) {
            Err(ProjectionError::Vocabulary { facet, value }) => {
                assert_eq!(facet, "language");
                assert_eq!(value, "typescript");
            }
            other => return Err(format!("expected a vocabulary refusal, got {other:?}").into()),
        }
        Ok(())
    }
}
