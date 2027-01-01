//! The four properties a review of this item turns on, exercised through the
//! public API only.
//!
//! 1. assigning a core facet from a model call is refused;
//! 2. a duplicate proposal becomes an alias;
//! 3. a canonical label without examples is rejected;
//! 4. history is never destroyed by a merge.
//!
//! The registry is built from a document in the format `labels.toml` under the marker uses,
//! so the fixture is also a reader test: a property that only holds for
//! hand-built terms would not hold for the file the workspace actually loads.

use replen_base::replen_graph::{LabelOrigin, NodeRef};
use replen_base::replen_labels::{
    Assignment, AssignmentProposal, Confidence, CuratedKey, Entry, Evidence, Facet, HumanGate, Key,
    LabelError, LabelValidator, Missing, ModelChoice, ModelScope, Name, Offered, Palette, Proposal,
    Provenance, Registry, Status, Strength, TermId, TermSpec, Timestamp, format,
};

/// A registry with one curated term that a duplicate can collide with, one
/// near-duplicate to merge, and a core facet to try to assign.
const DOCUMENT: &str = r#"
version = 1

[terms.audience.public]
definition = "Another project may depend on it."
status = "canonical"
owner = "system"
examples = ["Graph::open, which a client crate calls", "a pub item in a library crate"]

[terms.audience.private]
definition = "Visible inside its own module or crate and nowhere else."
status = "canonical"
owner = "system"
examples = ["a function one file uses", "a test-only helper"]

[terms.category.retrieval]
definition = "Finding the notes and symbols that answer a question."
status = "canonical"
owner = "human:owner"
cardinality = "many"
examples = ["hybrid search over notes and symbols", "reranking a candidate set"]

[terms.category.semantic-search]
definition = "Matching a question to a passage by meaning rather than by words."
status = "canonical"
owner = "human:owner"
cardinality = "many"
examples = ["a query answered by a paraphrase", "a nearest-neighbour hit"]
"#;

fn fixture() -> Result<Registry, LabelError> {
    format::load(DOCUMENT)
}

fn node() -> NodeRef {
    NodeRef::Note {
        path: String::from("records/adr/0003-customization-layers.md"),
    }
}

fn evidence() -> Result<Evidence, LabelError> {
    Evidence::new("the note names the retrieval pipeline")
}

const fn at() -> Timestamp {
    Timestamp::unix(1_763_000_000)
}

fn term(registry: &Registry, key: Key, spelling: &str) -> Result<TermId, LabelError> {
    registry
        .lookup(key, spelling)
        .ok_or_else(|| LabelError::UnknownTerm {
            name: format!("{key}/{spelling}"),
        })
}

/// A model's answer through the public path: a palette, a proposal, the
/// validator and a named human.
fn model_assignment(
    registry: &mut Registry,
    choice: ModelChoice,
    model: &str,
    confidence: Confidence,
) -> Result<Assignment, Box<dyn std::error::Error>> {
    let palette = Palette::new(
        2,
        vec![Offered::new(choice.name()?, 0.8, Strength::Strong)?],
    )?;
    let proposal = AssignmentProposal::new(
        node(),
        palette,
        choice,
        model,
        confidence,
        "the fixture says the note is about retrieval",
    )?;
    let reviewed = LabelValidator::new().validate(registry, &proposal)?;
    let confirmed = HumanGate::new("alice")?.confirm(reviewed);
    let judged = registry.assign_confirmed(&confirmed, at())?;
    Ok(Assignment::clone(judged.assignment()))
}

#[test]
fn protected_facet_refused() -> Result<(), Box<dyn std::error::Error>> {
    let mut registry = fixture()?;
    let category = Key::Curated(CuratedKey::Category);

    // A model naming a core facet is refused, and told which facet it named.
    for facet in Facet::ALL {
        let error = ModelChoice::parse(&format!("{facet}/public"), ModelScope::Project);
        assert!(
            matches!(&error, Err(LabelError::ProtectedFacet { found }) if found == facet.tag()),
            "`{facet}` was not refused: {error:?}"
        );
        assert!(
            error
                .err()
                .and_then(|error| error.protected_facet().map(str::to_owned))
                .is_some(),
            "the refusal did not name `{facet}`"
        );
    }

    // The curated and open heads are accepted, so the refusal is about the
    // layer and not about the shape of the string.
    assert!(ModelChoice::parse("category/retrieval", ModelScope::Project).is_ok());
    assert!(ModelChoice::parse("tag/retrieval-budget", ModelScope::Session).is_ok());

    // The public model path takes a `ModelChoice` inside a proposal and a
    // `Confirmed` outside it. There is no facet variant, no conversion and no
    // public field, so the only assignments it can produce are curated or open
    // ones. The `compile_fail` doctests in `replen_base::replen_labels::choice` hold the type
    // half; this holds the half a test can run.
    let choice = ModelChoice::parse("category/retrieval", ModelScope::Project)?;
    let chosen = model_assignment(
        &mut registry,
        choice,
        "deepseek-v4.1-flash",
        Confidence::permille(800)?,
    )?;
    assert_eq!(chosen.provenance(), Provenance::AiProposed);
    assert_eq!(chosen.name().key(), category);
    assert_ne!(
        chosen.name().key().layer(),
        replen_base::replen_labels::Layer::Core
    );
    assert_eq!(chosen.label_origin(), LabelOrigin::Model);

    // A core facet is assignable, and only through a door with no model in it.
    let audience = Name::parse("audience/public")?;
    let authored = registry.assign_authored(
        node(),
        &audience,
        "alice",
        Confidence::CERTAIN,
        evidence()?,
        at(),
    )?;
    assert_eq!(authored.provenance(), Provenance::Authored);
    assert_eq!(authored.label_origin(), LabelOrigin::Human);

    let derived = registry.assign_derived(node(), &audience, evidence()?, at())?;
    assert_eq!(derived.provenance(), Provenance::Derived);
    assert_eq!(derived.label_origin(), LabelOrigin::Rule);
    assert!(!derived.is_model_chosen());

    // And every door records who acted: a facet is never attributed to a model.
    for assignment in [&authored, &derived] {
        assert_eq!(assignment.name().key(), Key::Facet(Facet::Audience));
        assert!(!assignment.provenance().is_model());
        assert_ne!(assignment.label_origin(), LabelOrigin::Model);
    }
    Ok(())
}

#[test]
fn duplicate_becomes_alias() -> Result<(), LabelError> {
    let mut registry = fixture()?;
    let category = Key::Curated(CuratedKey::Category);
    let retrieval = term(&registry, category, "retrieval")?;
    let before = registry.len();

    // An exact duplicate: the same key, the same spelling.
    let exact = ModelChoice::parse("category/retrieval", ModelScope::Project)?;
    let outcome = registry.propose(&exact)?;
    assert!(
        matches!(outcome, Proposal::Duplicate(id) if id == retrieval),
        "unexpected: {outcome:?}"
    );
    assert_eq!(registry.len(), before, "a duplicate added a term");

    // A near-duplicate: another spelling, the same definition, punctuation
    // aside. This is what a model actually emits.
    let near = ModelChoice::parse("category/Lookup", ModelScope::Project)?
        .with_definition("Finding the notes and symbols that answer a question");
    let outcome = registry.propose(&near)?;
    assert!(
        matches!(&outcome, Proposal::Aliased { spelling, of } if spelling == "Lookup" && *of == retrieval),
        "unexpected: {outcome:?}"
    );
    assert_eq!(registry.len(), before, "a near-duplicate added a term");
    assert!(!outcome.created());

    // The proposed spelling now means the term that already said it, and the
    // spelling is kept as written.
    assert_eq!(registry.lookup(category, "lookup"), Some(retrieval));
    let entry = registry
        .entry(retrieval)
        .ok_or_else(|| LabelError::UnknownTerm {
            name: String::from("category/retrieval"),
        })?;
    assert_eq!(entry.aliases().first().map(String::as_str), Some("Lookup"));
    assert_eq!(entry.status(), Status::Canonical);

    // Proposing it again is idempotent, and still creates nothing.
    assert!(matches!(
        registry.propose(&near)?,
        Proposal::Aliased { .. } | Proposal::Duplicate(_)
    ));
    assert_eq!(registry.len(), before);

    // A term that is genuinely new does create one, in the proposed state, so
    // the deduplication is not simply refusing everything.
    let fresh = ModelChoice::parse("category/ranking", ModelScope::Project)?;
    let outcome = registry.propose(&fresh)?;
    assert!(outcome.created(), "unexpected: {outcome:?}");
    assert_eq!(
        registry.entry(outcome.term()).map(Entry::status),
        Some(Status::Proposed)
    );
    Ok(())
}

#[test]
fn canonical_without_examples_is_rejected() -> Result<(), LabelError> {
    let mut registry = fixture()?;
    let name = Name::parse("category/ranking")?;

    // A definition alone is not enough.
    let error = registry.define(
        TermSpec::new(name.clone())
            .with_definition("Ordering candidates by how well they answer the question.")
            .canonical(),
    );
    assert!(
        matches!(
            &error,
            Err(LabelError::InvalidCanonical {
                missing: Missing::Examples { have: 0, need: 2 },
                ..
            })
        ),
        "unexpected: {error:?}"
    );
    assert!(
        registry.find(&name).is_none(),
        "a rejected term was registered"
    );

    // One example is still not enough, and the refusal says how many it saw.
    let error = registry.define(
        TermSpec::new(name.clone())
            .with_definition("Ordering candidates by how well they answer the question.")
            .with_examples(vec![String::from("reranking by a cross-encoder")])
            .canonical(),
    );
    assert!(
        matches!(
            &error,
            Err(LabelError::InvalidCanonical {
                missing: Missing::Examples { have: 1, need: 2 },
                ..
            })
        ),
        "unexpected: {error:?}"
    );
    assert!(
        registry.find(&name).is_none(),
        "a rejected term was registered"
    );

    // Without a definition is refused too, even with examples.
    let error = registry.define(
        TermSpec::new(name.clone())
            .with_examples(vec![String::from("one"), String::from("two")])
            .canonical(),
    );
    assert!(
        matches!(
            &error,
            Err(LabelError::InvalidCanonical {
                missing: Missing::Definition,
                ..
            })
        ),
        "unexpected: {error:?}"
    );

    // Promotion applies the same rule, so a proposed term cannot be waved
    // through later either.
    let id = registry.define(TermSpec::new(name))?;
    assert!(matches!(
        registry.promote(id),
        Err(LabelError::InvalidCanonical { .. })
    ));
    assert_eq!(
        registry.entry(id).map(Entry::status),
        Some(Status::Proposed)
    );

    // Two examples and a definition is what it takes.
    let id = registry.define(
        TermSpec::new(Name::parse("category/ordering")?)
            .with_definition("Ordering candidates by how well they answer the question.")
            .with_examples(vec![
                String::from("reranking by a cross-encoder"),
                String::from("sorting by fused score"),
            ])
            .canonical(),
    )?;
    assert_eq!(
        registry.entry(id).map(Entry::status),
        Some(Status::Canonical)
    );

    // And every canonical term in the fixture has earned it.
    for entry in registry
        .entries()
        .filter(|entry| entry.status() == Status::Canonical)
    {
        assert!(
            entry.definition().is_some(),
            "{entry:?} is canonical with no definition"
        );
        assert!(
            entry.examples().len() >= replen_base::replen_labels::EXAMPLES_REQUIRED,
            "{entry:?} is canonical with too few examples"
        );
    }
    Ok(())
}

#[test]
fn merge_keeps_history() -> Result<(), Box<dyn std::error::Error>> {
    let mut registry = fixture()?;
    let category = Key::Curated(CuratedKey::Category);
    let old = term(&registry, category, "semantic-search")?;
    let new = term(&registry, category, "retrieval")?;
    let before = registry.len();
    let old_definition = registry
        .entry(old)
        .and_then(Entry::definition)
        .map(str::to_owned);
    assert!(
        old_definition.is_some(),
        "the fixture term has no definition"
    );

    let merge = registry.merge(old, new, "human:owner", at())?;
    assert_eq!((merge.from(), merge.target()), (old, new));
    assert!(merge.aliases() >= 1, "no spelling moved: {merge:?}");

    // The old id still resolves, and it still says what it said.
    let retired = registry.entry(old).ok_or_else(|| LabelError::UnknownTerm {
        name: format!("term {old}"),
    })?;
    assert_eq!(retired.status(), Status::Deprecated);
    assert_eq!(retired.replaced_by(), Some(new));
    assert_eq!(retired.definition().map(str::to_owned), old_definition);
    assert_ne!(retired.examples(), [] as [String; 0]);

    // It names its replacement, which is an edge and not a deletion.
    assert_eq!(registry.live(old).map(Entry::id).ok(), Some(new));
    assert_eq!(
        registry
            .entry(new)
            .map(|entry| entry.merged_from().to_vec()),
        Some(vec![old])
    );

    // The old spelling now means the term that absorbed it, for every reader.
    assert_eq!(registry.lookup(category, "semantic-search"), Some(new));
    assert_eq!(registry.lookup(category, "semantic search"), Some(new));

    // Nothing was removed: a merge moves words, it does not lose rows.
    assert_eq!(registry.len(), before);

    // The replacement is still assignable, and an assignment naming the old
    // spelling lands on it.
    let choice = ModelChoice::parse("category/semantic-search", ModelScope::Project)?;
    let assignment =
        model_assignment(&mut registry, choice, "a-model", Confidence::permille(600)?)?;
    assert_eq!(assignment.term(), new);

    // A second merge of the same term is refused rather than silently
    // rewriting the history it already recorded.
    assert!(matches!(
        registry.merge(old, new, "human:owner", at()),
        Err(LabelError::Merge { .. })
    ));
    assert_eq!(registry.entry(old).and_then(Entry::replaced_by), Some(new));

    // Proposing the merged-away spelling again lands on the replacement, so a
    // later session cannot resurrect the retired row.
    let again = ModelChoice::parse("category/Semantic Search", ModelScope::Project)?;
    assert!(
        matches!(&registry.propose(&again)?, Proposal::Aliased { of, .. } if *of == new),
        "a proposal resurrected the retired term"
    );
    assert_eq!(
        registry.entry(old).map(|entry| entry.aliases().len()),
        Some(0),
        "the retired row gained an alias"
    );
    Ok(())
}

#[test]
fn every_assignment_records_its_provenance() -> Result<(), Box<dyn std::error::Error>> {
    let mut registry = fixture()?;
    let retrieval = Name::parse("category/retrieval")?;
    let choice = ModelChoice::parse("category/retrieval", ModelScope::Project)?;
    let model = model_assignment(&mut registry, choice, "a-model", Confidence::permille(900)?)?;

    let doors = [
        registry.assign_derived(node(), &retrieval, evidence()?, at())?,
        registry.assign_inferred(
            node(),
            &retrieval,
            Confidence::permille(400)?,
            evidence()?,
            at(),
        )?,
        registry.assign_authored(
            node(),
            &retrieval,
            "alice",
            Confidence::CERTAIN,
            evidence()?,
            at(),
        )?,
        model,
    ];
    let provenances: Vec<Provenance> = doors
        .iter()
        .map(replen_base::replen_labels::Assignment::provenance)
        .collect();
    assert_eq!(
        provenances,
        [
            Provenance::Derived,
            Provenance::Inferred,
            Provenance::Authored,
            Provenance::AiProposed
        ]
    );
    for assignment in &doors {
        assert_eq!(assignment.term(), doors[0].term());
        assert_eq!(assignment.at(), at());
        assert_ne!(assignment.actor().tag(), "");
        assert!(
            !assignment.evidence().note().trim().is_empty(),
            "{assignment:?} carries no evidence"
        );
        // The row the graph stores carries the layer's summary of it.
        assert_eq!(
            assignment.label_origin(),
            match assignment.provenance() {
                Provenance::Authored => LabelOrigin::Human,
                Provenance::Derived | Provenance::Inferred => LabelOrigin::Rule,
                Provenance::AiProposed => LabelOrigin::Model,
            }
        );
    }

    // The three system/human doors carry the evidence their caller gave. The
    // model door builds its own: the candidates, the scores, the rationale and
    // the human who confirmed it.
    for assignment in &doors[..3] {
        assert_eq!(
            assignment.evidence().note(),
            "the note names the retrieval pipeline"
        );
    }
    let record = doors[3].evidence().note();
    assert!(record.contains("category/retrieval"), "{record}");
    assert!(record.contains("alice"), "{record}");
    assert!(record.contains("0.800"), "{record}");
    Ok(())
}

#[test]
fn a_key_keeps_one_cardinality() -> Result<(), LabelError> {
    let mut registry = fixture()?;
    let error = registry.define(
        TermSpec::new(Name::parse("category/ranking")?)
            .with_cardinality(replen_base::replen_labels::Cardinality::One),
    );
    assert!(
        matches!(
            &error,
            Err(LabelError::KeyConflict {
                field: "cardinality",
                ..
            })
        ),
        "unexpected: {error:?}"
    );
    Ok(())
}

#[test]
fn the_candidates_are_the_assignable_terms_of_a_key() -> Result<(), LabelError> {
    let mut registry = fixture()?;
    let category = Key::Curated(CuratedKey::Category);
    let names: Vec<String> = registry
        .candidates(category)
        .iter()
        .map(|entry| entry.name().to_string())
        .collect();
    assert_eq!(
        names,
        ["category/retrieval", "category/semantic-search"],
        "the candidate list is what a model selects from"
    );

    let old = term(&registry, category, "semantic-search")?;
    let new = term(&registry, category, "retrieval")?;
    registry.merge(old, new, "human:owner", at())?;
    let names: Vec<String> = registry
        .candidates(category)
        .iter()
        .map(|entry| entry.name().to_string())
        .collect();
    assert_eq!(
        names,
        ["category/retrieval"],
        "a retired term stayed a candidate"
    );
    Ok(())
}
