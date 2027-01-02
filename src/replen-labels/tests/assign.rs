//! The assignment properties K3.12b exists for, exercised through the public
//! API only.
//!
//! 1. five core facets are projected from columns, with no inference, in one
//!    call per node;
//! 2. a derived label equals its column, for every node kind;
//! 3. the three judged facets go through a proposal, a validator and a human
//!    gate;
//! 4. a new term starts `proposed` and every assignment records its provenance,
//!    actor and evidence;
//! 5. a model cannot name a core facet on the assignment path.
//!
//! The derived half reads `labels.toml` under the marker from the checkout, so
//! the test is also a reader test: a projection that only held for hand-built
//! terms would not hold for the file the workspace ships.

use std::collections::BTreeMap;

use replen_base::replen_graph::{
    Confidence as GraphConfidence, LabelOrigin, LabelProjector, NodeRef, ProjectKey,
    ProjectionError, Provenance as GraphProvenance, SymbolRef,
};
use replen_base::replen_labels::{
    Actor, AssignmentProposal, Confidence, Entry, Evidence, Facet, HumanGate, Key, LabelError,
    LabelValidator, ModelChoice, ModelScope, Name, Offered, PROJECTED_FACETS, Palette, Proposal,
    Provenance, Registry, Status, Strength, Timestamp, Violation, Violations, format, projected,
    projected_facet,
};

/// The registry this workspace ships, read from the checkout under the marker.
fn shipped() -> Result<Registry, LabelError> {
    let path = std::path::Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/src/replen-labels"))
        .join("..")
        .join("..")
        .join(replen_base::replen_labels::WORKSPACE_MARKER)
        .join("labels.toml");
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(error) => panic!("{} must be readable: {error}", path.display()),
    };
    format::load(&text)
}

/// A registry with the three judged facets declared.
const JUDGED: &str = r#"
version = 1

[terms.category.retrieval]
definition = "Finding the notes and symbols that answer a question."
status = "canonical"
owner = "human:owner"
cardinality = "many"
examples = ["hybrid search over notes and symbols", "reranking a candidate set"]

[terms.category.indexing]
definition = "Turning a tree into a graph."
status = "canonical"
owner = "human:owner"
cardinality = "many"
examples = ["walking a project and hashing its files", "pruning a deleted file"]

[terms.domain.knowledge]
definition = "The graph, the vault and the records that describe the tree."
status = "canonical"
owner = "human:owner"
cardinality = "many"
examples = ["the label registry", "the coverage matrix"]

[terms.subsystem.graph]
definition = "The derived code graph and its schema."
status = "canonical"
owner = "human:owner"
cardinality = "many"
examples = ["crates/replen-graph", "the canonical dump of a graph"]
"#;

fn judged() -> Result<Registry, LabelError> {
    format::load(JUDGED)
}

const fn at() -> Timestamp {
    Timestamp::unix(1_763_000_000)
}

fn project() -> Result<ProjectKey, Box<dyn std::error::Error>> {
    Ok(ProjectKey::parse("replen")?)
}

fn symbol_node() -> Result<NodeRef, Box<dyn std::error::Error>> {
    let reference = SymbolRef::new(
        &project()?,
        "crates/replen-labels/src/projection.rs#project",
    )?;
    Ok(NodeRef::Symbol(reference))
}

fn file_node() -> Result<NodeRef, Box<dyn std::error::Error>> {
    Ok(NodeRef::File {
        project: project()?,
        path: String::from("crates/replen-labels/src/lib.rs"),
    })
}

fn note_node() -> NodeRef {
    NodeRef::Note {
        path: String::from("records/adr/0003-customization-layers.md"),
    }
}

/// A node in one clause, so a failure names which case drifted.
fn describe(node: &NodeRef) -> String {
    match node {
        NodeRef::Symbol(symbol) => symbol.to_string(),
        NodeRef::File { project, path } => format!("{project}:{path}"),
        NodeRef::Note { path } => path.clone(),
    }
}

/// One node, and the column value each projected facet should carry.
type Case = (
    replen_base::replen_graph::NodeFacts,
    BTreeMap<Facet, String>,
);

/// The columns each node carries, as the graph speaks them.
fn cases() -> Result<Vec<Case>, Box<dyn std::error::Error>> {
    let mut cases = Vec::new();

    let symbol = replen_base::replen_graph::NodeFacts::new(
        symbol_node()?,
        GraphProvenance::TreeSitter,
        GraphConfidence::Heuristic,
    )
    .with_language("rust");
    cases.push((
        symbol,
        BTreeMap::from([
            (Facet::Kind, String::from("symbol")),
            (Facet::Project, String::from("replen")),
            (Facet::Language, String::from("rust")),
            (Facet::Origin, String::from("tree-sitter")),
            (Facet::Confidence, String::from("heuristic")),
        ]),
    ));

    let file = replen_base::replen_graph::NodeFacts::new(
        file_node()?,
        GraphProvenance::TreeSitter,
        GraphConfidence::Heuristic,
    )
    .with_language("rust");
    cases.push((
        file,
        BTreeMap::from([
            (Facet::Kind, String::from("file")),
            (Facet::Project, String::from("replen")),
            (Facet::Language, String::from("rust")),
            (Facet::Origin, String::from("tree-sitter")),
            (Facet::Confidence, String::from("heuristic")),
        ]),
    ));

    // A note is workspace-scoped prose: no project column and no language
    // column, so neither facet is projected. Absence equals absence.
    let note = replen_base::replen_graph::NodeFacts::new(
        note_node(),
        GraphProvenance::Manual,
        GraphConfidence::Exact,
    );
    cases.push((
        note,
        BTreeMap::from([
            (Facet::Kind, String::from("note")),
            (Facet::Origin, String::from("manual")),
            (Facet::Confidence, String::from("exact")),
        ]),
    ));

    Ok(cases)
}

#[test]
fn a_derived_label_equals_its_column() -> Result<(), Box<dyn std::error::Error>> {
    let registry = shipped()?;

    // Every node kind, with the columns a writer holds when it is about to write
    // the node's rows.
    for (facts, columns) in cases()? {
        let assignments = registry.assign_derived_facts(&facts, at())?;

        // One label per present column, and no others: a projection that
        // invented a `project` on a note or dropped `language` on a file fails
        // here, not in a consumer three layers away.
        assert_eq!(
            assignments.len(),
            columns.len(),
            "{} was assigned {} labels for {} columns",
            describe(facts.node()),
            assignments.len(),
            columns.len()
        );

        let mut seen = BTreeMap::new();
        for assignment in &assignments {
            let Some(facet) = projected_facet(assignment.name()) else {
                return Err(
                    format!("`{}` is not one of the projected facets", assignment.name()).into(),
                );
            };
            assert_eq!(
                assignment.name().key(),
                Key::Facet(facet),
                "a projected label carries a key that is not its facet"
            );
            seen.insert(facet, assignment.name().value().to_owned());

            // The price of an assignment: provenance, actor, evidence, and the
            // graph's own summary of it.
            assert_eq!(assignment.provenance(), Provenance::Derived);
            assert_eq!(assignment.actor(), &Actor::System);
            assert_eq!(assignment.confidence(), Confidence::CERTAIN);
            assert_eq!(assignment.label_origin(), LabelOrigin::Rule);
            assert!(
                !assignment.evidence().note().trim().is_empty(),
                "`{}` carries no evidence",
                assignment.name()
            );
            assert!(
                assignment.evidence().source().is_some(),
                "`{}` names no column",
                assignment.name()
            );
            assert_eq!(assignment.at(), at());

            // The name is a term the shipped registry actually declares.
            let entry = registry
                .entry(assignment.term())
                .ok_or_else(|| format!("`{}` is not a term", assignment.name()))?;
            assert_eq!(entry.name(), assignment.name());
        }

        // The equality that catches a projection drifting from the schema: the
        // label's value is the column's own tag or text, facet by facet.
        assert_eq!(seen, columns, "{}", describe(facts.node()));
    }
    Ok(())
}

#[test]
fn a_node_is_assigned_its_five_columns_in_one_pass() -> Result<(), Box<dyn std::error::Error>> {
    let registry = shipped()?;
    let facts = replen_base::replen_graph::NodeFacts::new(
        symbol_node()?,
        GraphProvenance::TreeSitter,
        GraphConfidence::Heuristic,
    )
    .with_language("rust");

    // One call, five labels, in facet order. Nothing here walks the graph a
    // second time or queues the node for a later pass.
    let assignments = registry.assign_derived_facts(&facts, at())?;
    let projected: Vec<Facet> = assignments
        .iter()
        .filter_map(|assignment| projected_facet(assignment.name()))
        .collect();
    assert_eq!(projected, PROJECTED_FACETS);
    assert_eq!(assignments.len(), PROJECTED_FACETS.len());

    // The same five rows the graph stores, from the trait the indexer calls.
    let rows = registry.project(&facts)?;
    assert_eq!(rows.len(), 5);
    for row in &rows {
        assert_eq!(row.origin(), LabelOrigin::Rule);
        assert_eq!(row.node(), facts.node());
    }

    // The vocabulary the indexer writes once per pass is exactly the terms the
    // projection can name, never the whole registry.
    let vocabulary = registry.vocabulary()?;
    assert_ne!(vocabulary, [] as [replen_base::replen_graph::LabelSpec; 0]);
    for row in &vocabulary {
        let name = Name::parse(row.name())?;
        assert!(
            projected_facet(&name).is_some(),
            "`{name}` is not projected"
        );
        assert!(row.description().is_some(), "`{name}` has no definition");
    }

    // A note has three columns, so it gets three labels rather than five
    // guesses.
    let note = replen_base::replen_graph::NodeFacts::new(
        note_node(),
        GraphProvenance::Manual,
        GraphConfidence::Exact,
    );
    assert_eq!(registry.project(&note)?.len(), 3);
    Ok(())
}

fn palette() -> Result<Palette, LabelError> {
    Palette::new(
        4,
        vec![Offered::new(
            Name::parse("category/retrieval")?,
            0.812,
            Strength::Strong,
        )?],
    )
}

fn retrieval() -> Result<ModelChoice, LabelError> {
    ModelChoice::parse("category/retrieval", ModelScope::Project)
}

#[test]
fn a_judged_facet_is_assigned_only_after_a_human_confirms() -> Result<(), Box<dyn std::error::Error>>
{
    let mut registry = judged()?;
    let terms_before = registry.len();
    let proposal = AssignmentProposal::new(
        note_node(),
        palette()?,
        retrieval()?,
        "deepseek-v4.1-flash",
        Confidence::permille(800)?,
        "the note names the retrieval pipeline",
    )?;

    // The validator is the only way to a `Reviewed`, and `HumanGate::confirm`
    // is the only way from there to a `Confirmed`; `assign_confirmed` accepts
    // nothing else. There is no expression in this test that skips either.
    let reviewed = LabelValidator::new().validate(&registry, &proposal)?;
    let gate = HumanGate::new("alice")?;
    let confirmed = gate.confirm(reviewed);
    assert_eq!(confirmed.reviewer(), "alice");

    let judged = registry.assign_confirmed(&confirmed, at())?;
    let assignment = judged.assignment();

    // The assignment records all four: the ai_proposed provenance, the model as
    // actor, the evidence with the palette and the rationale, and the instant.
    assert_eq!(assignment.provenance(), Provenance::AiProposed);
    assert_eq!(
        assignment.actor(),
        &Actor::Model(String::from("deepseek-v4.1-flash"))
    );
    assert_eq!(assignment.at(), at());
    assert_eq!(assignment.label_origin(), LabelOrigin::Model);
    let evidence = assignment.evidence();
    assert!(
        evidence.note().contains("category/retrieval"),
        "{evidence:?}"
    );
    assert!(evidence.note().contains("0.812"), "{evidence:?}");
    assert!(evidence.note().contains("alice"), "{evidence:?}");
    assert!(
        evidence
            .note()
            .contains("the note names the retrieval pipeline"),
        "{evidence:?}"
    );

    // The term already existed, so nothing was added to the vocabulary and the
    // answer is the duplicate the model selected.
    assert_eq!(registry.len(), terms_before);
    assert!(
        matches!(judged.outcome(), Proposal::Duplicate(_)),
        "unexpected: {:?}",
        judged.outcome()
    );
    Ok(())
}

#[test]
fn a_new_term_is_assigned_as_proposed() -> Result<(), Box<dyn std::error::Error>> {
    let mut registry = judged()?;
    let choice = ModelChoice::parse("category/semantic-ranking", ModelScope::Project)?
        .with_definition("Ordering candidates by how well they answer the question.");
    let proposal = AssignmentProposal::new(
        note_node(),
        palette()?,
        choice,
        "deepseek-v4.1-flash",
        Confidence::permille(650)?,
        "the note is about ranking candidates",
    )?;
    let reviewed = LabelValidator::new().validate(&registry, &proposal)?;
    let confirmed = HumanGate::new("alice")?.confirm(reviewed);
    let judged = registry.assign_confirmed(&confirmed, at())?;

    // A term nobody registered starts `proposed`, is usable immediately, and is
    // the term the assignment points at.
    assert!(
        judged.outcome().created(),
        "unexpected: {:?}",
        judged.outcome()
    );
    let term = judged.outcome().term();
    assert_eq!(
        registry.entry(term).map(Entry::status),
        Some(Status::Proposed)
    );
    assert_eq!(
        registry
            .entry(term)
            .map(Entry::name)
            .map(ToString::to_string),
        Some(String::from("category/semantic-ranking"))
    );
    assert_eq!(judged.assignment().term(), term);
    assert_eq!(judged.assignment().provenance(), Provenance::AiProposed);

    // The record keeps the list the model was shown, with its score, not a
    // summary that lost what the model could have chosen.
    assert!(
        judged
            .assignment()
            .evidence()
            .note()
            .contains("category/retrieval (0.812, strong)"),
        "{:?}",
        judged.assignment().evidence()
    );
    Ok(())
}

#[test]
fn a_projection_names_a_missing_term_and_an_unspellable_value()
-> Result<(), Box<dyn std::error::Error>> {
    let registry = shipped()?;
    let symbol = symbol_node()?;

    // A legal slug the registry never declared is a missing word.
    let typescript = replen_base::replen_graph::NodeFacts::new(
        symbol.clone(),
        GraphProvenance::TreeSitter,
        GraphConfidence::Heuristic,
    )
    .with_language("typescript");
    let error = registry
        .project(&typescript)
        .err()
        .ok_or("typescript was labelled")?;
    match error {
        ProjectionError::Vocabulary { facet, value } => {
            assert_eq!(facet, "language");
            assert_eq!(value, "typescript");
        }
        other @ ProjectionError::Refused { .. } => {
            return Err(format!("unexpected: {other:?}").into());
        }
    }

    // `c++` is a language the graph knows and not a slug, so the name itself is
    // refused: no term could ever be declared for it under this rule.
    let cpp = replen_base::replen_graph::NodeFacts::new(
        symbol,
        GraphProvenance::TreeSitter,
        GraphConfidence::Heuristic,
    )
    .with_language("c++");
    let error = registry.project(&cpp).err().ok_or("c++ was labelled")?;
    match error {
        ProjectionError::Refused { detail } => assert!(detail.contains("c++"), "{detail}"),
        other @ ProjectionError::Vocabulary { .. } => {
            return Err(format!("unexpected: {other:?}").into());
        }
    }
    Ok(())
}

#[test]
fn a_proposal_records_a_bounded_palette() -> Result<(), Box<dyn std::error::Error>> {
    // The suggester's `k` is bounded with the type that has to be read.
    assert!(matches!(
        Palette::new(0, vec![]),
        Err(LabelError::Palette { .. })
    ));
    assert!(matches!(
        Palette::new(replen_base::replen_labels::MAX_OFFERED + 1, vec![]),
        Err(LabelError::Palette { .. })
    ));
    assert!(matches!(
        Palette::new(
            1,
            vec![
                Offered::new(Name::parse("category/retrieval")?, 0.5, Strength::Weak)?,
                Offered::new(Name::parse("category/indexing")?, 0.25, Strength::Weak)?,
            ]
        ),
        Err(LabelError::Palette { .. })
    ));
    assert!(matches!(
        Offered::new(Name::parse("category/retrieval")?, 1.5, Strength::Weak),
        Err(LabelError::Score { .. })
    ));

    // A proposal can only answer for the three judged facets. `doc_kind` is
    // curated but not judged, and a tag belongs to the open layer.
    for text in ["doc_kind/adr", "tag/retrieval-budget"] {
        let choice = ModelChoice::parse(text, ModelScope::Project)?;
        let error = AssignmentProposal::new(
            note_node(),
            palette()?,
            choice,
            "a-model",
            Confidence::CERTAIN,
            "because",
        );
        assert!(
            matches!(error, Err(LabelError::NotJudged { .. })),
            "`{text}` was accepted: {error:?}"
        );
    }

    // A model that selects a term the registry holds but the suggester did not
    // offer is refused, and the refusal names it.
    let registry = judged()?;
    let outside = AssignmentProposal::new(
        note_node(),
        palette()?,
        ModelChoice::parse("category/indexing", ModelScope::Project)?,
        "a-model",
        Confidence::CERTAIN,
        "because",
    )?;
    let violations = LabelValidator::new()
        .validate(&registry, &outside)
        .err()
        .ok_or("a term outside the palette was accepted")?;
    assert!(
        matches!(
            violations.as_slice(),
            [Violation::SelectionOutsidePalette { name }] if name == "category/indexing"
        ),
        "unexpected: {violations:?}"
    );

    // A new term is not a selection, so it needs no candidate to be offered.
    let fresh = AssignmentProposal::new(
        note_node(),
        palette()?,
        ModelChoice::parse("category/semantic-ranking", ModelScope::Project)?,
        "a-model",
        Confidence::CERTAIN,
        "because",
    )?;
    assert!(LabelValidator::new().validate(&registry, &fresh).is_ok());

    // And every violation is reported, not only the first.
    let mut too_many = palette()?.offered().to_vec();
    too_many.push(Offered::new(
        Name::parse("category/indexing")?,
        0.25,
        Strength::Weak,
    )?);
    let wide = Palette::new(3, too_many)?;
    let proposal = AssignmentProposal::new(
        note_node(),
        wide,
        ModelChoice::parse("category/indexing", ModelScope::Project)?,
        "a-model",
        Confidence::CERTAIN,
        "because",
    )?;
    let violations = LabelValidator::new()
        .with_max_offered(1)
        .validate(&registry, &proposal)
        .err()
        .ok_or("an oversized palette was accepted")?;
    assert!(
        matches!(
            violations.as_slice(),
            [Violation::PaletteTooLarge { k: 3, max: 1 }]
        ),
        "unexpected: {violations:?}"
    );
    Ok(())
}

#[test]
fn a_model_cannot_name_a_core_facet_on_the_assignment_path()
-> Result<(), Box<dyn std::error::Error>> {
    // The string door refuses a facet by name, so a model that emitted
    // `audience/public` is told what it did.
    for facet in Facet::ALL {
        let error = ModelChoice::parse(&format!("{facet}/public"), ModelScope::Project);
        assert!(
            matches!(&error, Err(LabelError::ProtectedFacet { found }) if found == facet.tag()),
            "`{facet}` was not refused: {error:?}"
        );
    }

    // The type door is the actual boundary: `AssignmentProposal` takes a
    // `ModelChoice`, and `ModelChoice` has no facet variant. The `compile_fail`
    // doctests in `replen_base::replen_labels::choice` prove the expression does not compile;
    // this proves the string that reaches a model is refused with its name.
    let error = ModelChoice::parse("audience/public", ModelScope::Project);
    assert!(matches!(&error, Err(LabelError::ProtectedFacet { found }) if found == "audience"));

    // The rename is not an alias: the old facet is gone, not deprecated.
    assert_eq!(Facet::from_tag("audience"), Some(Facet::Audience));
    assert_eq!(Facet::from_tag("visibility"), None);
    assert!(matches!(
        Name::parse("visibility/public"),
        Err(LabelError::UnknownKey { .. })
    ));

    // And the registry's own door still takes a core facet from the two people
    // who may set one: a derivation and a named human.
    let registry = shipped()?;
    let audience = Name::parse("audience/public")?;
    let derived = registry.assign_derived(
        note_node(),
        &audience,
        Evidence::new("the note is published")?,
        at(),
    )?;
    assert_eq!(derived.provenance(), Provenance::Derived);
    let authored = registry.assign_authored(
        note_node(),
        &audience,
        "alice",
        Confidence::CERTAIN,
        Evidence::new("the owner published it")?,
        at(),
    )?;
    assert_eq!(authored.provenance(), Provenance::Authored);
    assert_eq!(authored.actor(), &Actor::Human(String::from("alice")));
    Ok(())
}

#[test]
fn the_projected_helper_finds_one_facet_and_ignores_curated_terms()
-> Result<(), Box<dyn std::error::Error>> {
    let registry = shipped()?;
    let facts = replen_base::replen_graph::NodeFacts::new(
        symbol_node()?,
        GraphProvenance::TreeSitter,
        GraphConfidence::Heuristic,
    )
    .with_language("rust");
    let assignments = registry.assign_derived_facts(&facts, at())?;
    let kind = projected(&assignments, Facet::Kind).ok_or("no kind label")?;
    assert_eq!(kind.name().value(), "symbol");
    assert!(projected(&assignments, Facet::Audience).is_none());
    assert!(projected(&assignments, Facet::DocStatus).is_none());
    assert!(projected(&assignments, Facet::State).is_none());

    let curated = Name::parse("category/retrieval")?;
    assert!(projected_facet(&curated).is_none());

    // The exported list is the five the module documents, in order.
    assert_eq!(
        PROJECTED_FACETS,
        [
            Facet::Kind,
            Facet::Project,
            Facet::Language,
            Facet::Origin,
            Facet::Confidence
        ]
    );

    // `Violations` prints every one it holds, which is what a retry reads.
    let violations = Violations::from(vec![
        Violation::PaletteTooLarge { k: 20, max: 16 },
        Violation::MoreOfferedThanAsked { offered: 2, k: 1 },
    ]);
    let text = violations.to_string();
    assert!(text.contains("20"), "{text}");
    assert!(text.contains("2 candidates"), "{text}");
    Ok(())
}
