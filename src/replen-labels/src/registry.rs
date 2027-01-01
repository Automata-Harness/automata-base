//! The registry: the terms, and the four doors that write them.
//!
//! # Four doors, one per provenance
//!
//! A label is attached through exactly one of these, and each fixes its own
//! provenance, so no caller chooses one and the model door is the only one that
//! can produce `ai_proposed`:
//!
//! | Door | Layer it can reach | Provenance |
//! |---|---|---|
//! | [`Registry::assign_derived`] | any, including a core facet | `derived` |
//! | [`Registry::assign_inferred`] | any, including a core facet | `inferred` |
//! | [`Registry::assign_authored`] | any, including a core facet | `authored` |
//! | [`Registry::assign_confirmed`] | the three judged curated keys | `ai_proposed` |
//!
//! The first three take a [`Name`], which can spell any of the thirteen keys:
//! a derivation reading `language` off a file extension and a human setting
//! `audience` are both legitimate, and SPEC section 4 makes the core facets
//! exactly that - derived or human-set. The fourth takes a
//! [`Confirmed`](crate::replen_labels::Confirmed), which only a reviewed proposal and a named
//! human can produce; under it, the crate-private `assign_from_model` takes a
//! [`ModelChoice`], whose key type has no facet in it. That asymmetry is
//! ADR-0003 rule 1 in miniature: the model may narrow what the system
//! declared, never widen it.
//!
//! The raw model door is deliberately not public. A public function taking a
//! `&ModelChoice` would let a caller attach `category`, `domain` or `subsystem`
//! with no proposal, no validator and no human, and the gate would be a story
//! rather than a type.
//!
//! # A duplicate becomes an alias
//!
//! [`Registry::propose`] is rung 3 of the determinism boundary: a function
//! decides, never a model. A proposal whose value folds to an existing term's
//! value is a duplicate; a proposal whose *definition* matches an existing
//! term's is a near-duplicate under another spelling. Both record the proposed
//! spelling as an alias of the existing term and neither creates a second label.
//! The spelling is kept as written, because the spelling is the evidence of what
//! the model meant.
//!
//! # A merge never deletes
//!
//! [`Registry::merge`] retires the source with `replaced_by` pointing at the
//! target, copies the source's spellings onto the target as aliases, and records
//! the source on the target's `merged_from`. The entries vector is append-only,
//! so the old id keeps resolving, keeps its definition and examples, and names
//! its replacement. A lookup by the old name finds the live target, because
//! [`Registry::lookup`] prefers an assignable match and otherwise follows the
//! retirement edge.

use crate::replen_graph::{LabelSpec, NodeRef};

use crate::replen_labels::assignment::{Actor, Assignment, Confidence, Evidence, Provenance};
use crate::replen_labels::choice::ModelChoice;
use crate::replen_labels::entry::{
    Cardinality, Entry, Retirement, Status, TermId, TermSpec, Timestamp,
};
use crate::replen_labels::error::LabelError;
use crate::replen_labels::key::{Key, Name, slugify};

/// What a proposal did.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Proposal {
    /// The vocabulary had no such term, so a `proposed` entry now exists.
    Created(TermId),
    /// The vocabulary already said this, under another spelling: the spelling
    /// is now an alias of that term.
    Aliased {
        /// The spelling as proposed.
        spelling: String,
        /// The term it now means.
        of: TermId,
    },
    /// The vocabulary already said this in exactly this spelling.
    Duplicate(TermId),
}

impl Proposal {
    /// The term the proposal resolves to.
    #[must_use]
    pub const fn term(&self) -> TermId {
        match self {
            Self::Created(id) | Self::Duplicate(id) => *id,
            Self::Aliased { of, .. } => *of,
        }
    }

    /// Whether the proposal added a term to the vocabulary.
    #[must_use]
    pub const fn created(&self) -> bool {
        matches!(self, Self::Created(_))
    }
}

/// What a merge moved.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Merge {
    pub(crate) from: TermId,
    pub(crate) into: TermId,
    pub(crate) aliases: usize,
}

impl Merge {
    /// The term that was merged away, which still resolves.
    #[must_use]
    pub const fn from(&self) -> TermId {
        self.from
    }

    /// The term that absorbed it.
    ///
    /// Named `target` rather than `into`, because a method called `into` on a
    /// value is shadowed by [`Into::into`] and would answer with the merge
    /// itself.
    #[must_use]
    pub const fn target(&self) -> TermId {
        self.into
    }

    /// How many spellings moved onto the target as aliases.
    #[must_use]
    pub const fn aliases(&self) -> usize {
        self.aliases
    }
}

/// The vocabulary: every term the workspace has declared, and its history.
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct Registry {
    entries: Vec<Entry>,
}

impl Registry {
    /// The registry file version this build reads and writes.
    pub const FORMAT_VERSION: u32 = 1;

    /// An empty registry.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// How many terms the registry holds, retired ones included.
    #[must_use]
    pub const fn len(&self) -> usize {
        self.entries.len()
    }

    /// Whether the registry holds no term.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Every term, in registration order.
    pub fn entries(&self) -> impl Iterator<Item = &Entry> {
        self.entries.iter()
    }

    /// The row registered as `id`, retired or not.
    ///
    /// A merged-away term still answers here. That is the whole of the "history
    /// is never destroyed" property: the id is a slot in an append-only vector,
    /// so it cannot be freed by a merge.
    #[must_use]
    pub fn entry(&self, id: TermId) -> Option<&Entry> {
        self.slot(id).map(|slot| &self.entries[slot])
    }

    /// The term registered under exactly this name.
    #[must_use]
    pub fn find(&self, name: &Name) -> Option<&Entry> {
        self.entries.iter().find(|entry| entry.name() == name)
    }

    /// The term a spelling means now, by name or alias.
    ///
    /// An assignable match wins; a retired one redirects to its replacement, so
    /// the name of a merged-away term resolves to the term that absorbed it.
    #[must_use]
    pub fn lookup(&self, key: Key, spelling: &str) -> Option<TermId> {
        let slug = slugify(spelling);
        if slug.is_empty() {
            return None;
        }
        let mut retired = None;
        for entry in &self.entries {
            if entry.key() != key || !entry.answers_to(&slug) {
                continue;
            }
            if entry.status().is_assignable() {
                return Some(entry.id());
            }
            retired.get_or_insert_with(|| entry.id());
        }
        retired.and_then(|id| self.live(id).ok().map(Entry::id))
    }

    /// The term `id` means now: itself, or whatever replaced it.
    ///
    /// The chain is bounded by the number of entries, so a hand-edited registry
    /// with a retirement cycle is refused instead of hanging a query.
    ///
    /// # Errors
    ///
    /// [`LabelError::UnknownTerm`] when `id` or a successor on the chain does
    /// not exist, [`LabelError::Retired`] when the chain ends with no
    /// successor, and [`LabelError::Cycle`] when `replaced_by` loops.
    pub fn live(&self, id: TermId) -> Result<&Entry, LabelError> {
        let mut current = self.entry(id).ok_or_else(|| LabelError::UnknownTerm {
            name: format!("term {id}"),
        })?;
        let origin = current.name().to_string();
        for _ in 0..=self.entries.len() {
            if current.status().is_assignable() {
                return Ok(current);
            }
            let Some(next) = current.replaced_by() else {
                return Err(LabelError::Retired {
                    name: origin,
                    replaced_by: None,
                });
            };
            current = self.entry(next).ok_or_else(|| LabelError::UnknownTerm {
                name: format!("term {next}"),
            })?;
        }
        Err(LabelError::Cycle {
            name: origin,
            edge: "replaced_by",
        })
    }

    /// The terms a selector may choose from: every assignable term of `key`,
    /// in registration order.
    ///
    /// This is the candidate list a model is handed. It is the whole of the
    /// curated layer's selection story: the model picks from this, and a value
    /// outside it is a proposal rather than an assignment.
    #[must_use]
    pub fn candidates(&self, key: Key) -> Vec<&Entry> {
        self.entries
            .iter()
            .filter(|entry| entry.key() == key && entry.status().is_assignable())
            .collect()
    }

    /// Register a term, with its parent and replacement edges resolved.
    ///
    /// # Errors
    ///
    /// [`LabelError::AlreadyDefined`] when the name is already a term,
    /// [`LabelError::Duplicate`] when the value or an alias already answers to
    /// the key, [`LabelError::KeyConflict`] when the declared cardinality
    /// disagrees with the key's existing terms,
    /// [`LabelError::InvalidCanonical`] for a canonical term missing its
    /// definition or examples, [`LabelError::InvalidName`] for a malformed
    /// alias, and the refusals of the edge resolution:
    /// [`LabelError::UnknownParent`], [`LabelError::KeyMismatch`] and
    /// [`LabelError::Cycle`].
    pub fn define(&mut self, spec: TermSpec) -> Result<TermId, LabelError> {
        let parent = spec.parent.clone();
        let replaced_by = spec.replaced_by.clone();
        let id = self.insert(spec)?;
        if let Some(parent) = parent {
            self.link_parent(id, &parent)?;
        }
        if let Some(name) = replaced_by {
            self.link_replacement(id, &name)?;
        }
        Ok(id)
    }

    /// Register a whole vocabulary, then resolve the edges between its terms.
    ///
    /// Two passes, because a registry file is a set and not a sequence: a term
    /// may name a parent or a replacement that appears later in the file, and an
    /// order-sensitive loader would make the file's line order mean something.
    ///
    /// # Errors
    ///
    /// [`Registry::define`]'s refusals for each term, including an edge that
    /// names a term the file does not declare.
    pub fn load(&mut self, specs: Vec<TermSpec>) -> Result<(), LabelError> {
        let mut edges = Vec::with_capacity(specs.len());
        for spec in specs {
            let parent = spec.parent.clone();
            let replaced_by = spec.replaced_by.clone();
            let id = self.insert(spec)?;
            edges.push((id, parent, replaced_by));
        }
        for (id, parent, replaced_by) in edges {
            if let Some(parent) = parent {
                self.link_parent(id, &parent)?;
            }
            if let Some(name) = replaced_by {
                self.link_replacement(id, &name)?;
            }
        }
        Ok(())
    }

    /// Propose a term, as a model does.
    ///
    /// A duplicate becomes an alias of the existing term, never a second label.
    /// "Duplicate" is decided two ways, both deterministic: the value folds to a
    /// term of the same key, or the definition matches one. The first catches
    /// the same word spelled differently; the second catches the same idea under
    /// another word, which is what a near-duplicate actually is.
    ///
    /// # Errors
    ///
    /// [`LabelError::InvalidName`] when the choice's raw spelling is not an
    /// alias the entry accepts, and [`Registry::define`]'s refusals when the
    /// proposal creates a term. A term retired by a merge redirects to its
    /// replacement instead of failing.
    pub fn propose(&mut self, choice: &ModelChoice) -> Result<Proposal, LabelError> {
        let key = choice.key().key();
        let slug = choice.slug();
        let mut existing = self.raw_lookup(key, slug).map(Entry::id);
        if existing.is_none()
            && let Some(definition) = choice.definition()
            && !fold_definition(definition).is_empty()
        {
            existing = self
                .entries
                .iter()
                .find(|entry| {
                    entry.key() == key
                        && entry.definition().is_some_and(|text| {
                            !fold_definition(text).is_empty() && same_definition(text, definition)
                        })
                })
                .map(Entry::id);
        }
        if let Some(found) = existing {
            // A spelling of a merged-away term means its replacement, so the
            // alias lands on the live row rather than on the retired one.
            let id = self.live(found).map_or(found, Entry::id);
            let spelling = choice.raw().to_owned();
            let slot = self.slot(id).ok_or_else(|| LabelError::UnknownTerm {
                name: format!("term {id}"),
            })?;
            let entry = &mut self.entries[slot];
            let duplicate = entry.value() == slug;
            entry.add_alias(&spelling)?;
            return Ok(if duplicate {
                Proposal::Duplicate(id)
            } else {
                Proposal::Aliased { spelling, of: id }
            });
        }
        let mut spec = TermSpec::new(choice.name()?).in_scope(choice.scope().scope());
        if let Some(definition) = choice.definition() {
            spec = spec.with_definition(definition);
        }
        Ok(Proposal::Created(self.define(spec)?))
    }

    /// Curate a term: it must have a definition and two examples.
    ///
    /// # Errors
    ///
    /// [`LabelError::UnknownTerm`] when `id` does not exist,
    /// [`LabelError::Status`] when the term is not `Proposed`, and
    /// [`LabelError::InvalidCanonical`] when the definition or examples the
    /// canonical layer requires are missing.
    pub fn promote(&mut self, id: TermId) -> Result<(), LabelError> {
        let slot = self.slot(id).ok_or_else(|| LabelError::UnknownTerm {
            name: format!("term {id}"),
        })?;
        self.entries[slot].promote()
    }

    /// Merge `from` into `into`, keeping both.
    ///
    /// The source is retired with `replaced_by` naming the target, its spellings
    /// move onto the target as aliases, and the target records what it absorbed.
    /// Nothing is removed, so `entry(from)` still answers afterwards and still
    /// names its replacement.
    ///
    /// # Errors
    ///
    /// [`LabelError::UnknownTerm`] when either id does not exist,
    /// [`LabelError::Merge`] when the two ids are equal or either term is
    /// retired, [`LabelError::KeyMismatch`] when the terms have different keys,
    /// and [`LabelError::InvalidName`] when an alias the target inherits is not
    /// a valid spelling.
    pub fn merge(
        &mut self,
        from: TermId,
        into: TermId,
        by: &str,
        at: Timestamp,
    ) -> Result<Merge, LabelError> {
        let source = self.entry(from).ok_or_else(|| LabelError::UnknownTerm {
            name: format!("term {from}"),
        })?;
        let target = self.entry(into).ok_or_else(|| LabelError::UnknownTerm {
            name: format!("term {into}"),
        })?;
        let (from_name, into_name) = (source.name().to_string(), target.name().to_string());
        if from == into {
            return Err(LabelError::Merge {
                from: from_name,
                into: into_name,
                reason: "a term cannot be merged into itself",
            });
        }
        if source.key() != target.key() {
            return Err(LabelError::KeyMismatch {
                name: from_name,
                other: into_name,
                edge: "merge",
            });
        }
        if !source.status().is_assignable() {
            return Err(LabelError::Merge {
                from: from_name,
                into: into_name,
                reason: "the term merged away is already retired",
            });
        }
        if !target.status().is_assignable() {
            return Err(LabelError::Merge {
                from: from_name,
                into: into_name,
                reason: "the term merged into is retired, so it cannot absorb a live one",
            });
        }
        let spellings: Vec<String> = source
            .aliases()
            .iter()
            .cloned()
            .chain(std::iter::once(source.value().to_owned()))
            .collect();
        let mut aliases = 0;
        let target_slot = self.slot(into).ok_or_else(|| LabelError::UnknownTerm {
            name: into_name.clone(),
        })?;
        for spelling in spellings {
            let before = self.entries[target_slot].aliases().len();
            self.entries[target_slot].add_alias(&spelling)?;
            if self.entries[target_slot].aliases().len() > before {
                aliases += 1;
            }
        }
        self.entries[target_slot].absorb(from);
        let source_slot = self.slot(from).ok_or_else(|| LabelError::UnknownTerm {
            name: from_name.clone(),
        })?;
        self.entries[source_slot].retire(Retirement {
            replaced_by: Some(into),
            reason: format!("merged into `{into_name}`"),
            by: by.to_owned(),
            at,
        });
        Ok(Merge {
            from,
            into,
            aliases,
        })
    }

    /// Retire a term, naming its successor when there is one.
    ///
    /// # Errors
    ///
    /// [`LabelError::UnknownTerm`] when `id` does not exist,
    /// [`LabelError::Status`] when the term is already retired, and the
    /// `replaced_by` edge refusals: [`LabelError::UnknownTerm`],
    /// [`LabelError::KeyMismatch`] and [`LabelError::Cycle`].
    pub fn deprecate(
        &mut self,
        id: TermId,
        replaced_by: Option<TermId>,
        reason: &str,
        by: &str,
        at: Timestamp,
    ) -> Result<(), LabelError> {
        let entry = self.entry(id).ok_or_else(|| LabelError::UnknownTerm {
            name: format!("term {id}"),
        })?;
        let name = entry.name().to_string();
        if !entry.status().is_assignable() {
            return Err(LabelError::Status {
                name,
                had: entry.status(),
                wanted: Status::Deprecated,
            });
        }
        if let Some(successor) = replaced_by {
            self.check_edge(id, successor, "replaced_by")?;
        }
        let slot = self.slot(id).ok_or_else(|| LabelError::UnknownTerm {
            name: format!("term {id}"),
        })?;
        self.entries[slot].retire(Retirement {
            replaced_by,
            reason: reason.to_owned(),
            by: by.to_owned(),
            at,
        });
        Ok(())
    }

    /// Attach a term a function read off an authoritative source.
    ///
    /// Confidence is whole: a derivation that is unsure of itself is an
    /// inference, and [`Registry::assign_inferred`] is the door for that.
    ///
    /// # Errors
    ///
    /// [`LabelError::UnknownTerm`] when the name does not resolve,
    /// [`LabelError::Retired`] when it resolves to a term that is not
    /// assignable or whose replacement chain ends, and [`LabelError::Cycle`]
    /// when the chain loops.
    pub fn assign_derived(
        &self,
        node: NodeRef,
        name: &Name,
        evidence: Evidence,
        at: Timestamp,
    ) -> Result<Assignment, LabelError> {
        let entry = self.resolve(name)?;
        Assignment::build(
            entry,
            node,
            Provenance::Derived,
            Actor::System,
            Confidence::CERTAIN,
            evidence,
            at,
        )
    }

    /// Attach a term a heuristic guessed.
    ///
    /// # Errors
    ///
    /// [`LabelError::UnknownTerm`] when the name does not resolve,
    /// [`LabelError::Retired`] when it resolves to a term that is not
    /// assignable or whose replacement chain ends, and [`LabelError::Cycle`]
    /// when the chain loops.
    pub fn assign_inferred(
        &self,
        node: NodeRef,
        name: &Name,
        confidence: Confidence,
        evidence: Evidence,
        at: Timestamp,
    ) -> Result<Assignment, LabelError> {
        let entry = self.resolve(name)?;
        Assignment::build(
            entry,
            node,
            Provenance::Inferred,
            Actor::System,
            confidence,
            evidence,
            at,
        )
    }

    /// Attach a term a human wrote.
    ///
    /// # Errors
    ///
    /// [`LabelError::Empty`] when `human` is blank, and the same resolution
    /// refusals as [`Registry::assign_inferred`].
    pub fn assign_authored(
        &self,
        node: NodeRef,
        name: &Name,
        human: &str,
        confidence: Confidence,
        evidence: Evidence,
        at: Timestamp,
    ) -> Result<Assignment, LabelError> {
        if human.trim().is_empty() {
            return Err(LabelError::Empty {
                field: "assigning human",
            });
        }
        let entry = self.resolve(name)?;
        Assignment::build(
            entry,
            node,
            Provenance::Authored,
            Actor::Human(human.to_owned()),
            confidence,
            evidence,
            at,
        )
    }

    /// Attach a term a model proposed, inside this crate only.
    ///
    /// The choice cannot name a core facet - see [`ModelChoice`] - so this door
    /// reaches the curated and open layers and nothing else. It is the only
    /// door that produces [`Provenance::AiProposed`].
    ///
    /// # Why it is not public
    ///
    /// A public door taking a `&ModelChoice` lets a caller attach `category`,
    /// `domain` or `subsystem` with no proposal, no validator and no human: the
    /// three judged facets would be one function call away from a model's word.
    /// The public path is [`Registry::assign_confirmed`], and this function is
    /// the crate-private half it calls after the gate has already run. A tag or
    /// a `doc_kind` reaches here the same way - through an assignment a caller
    /// built, never through a bare model answer.
    pub(crate) fn assign_from_model(
        &self,
        node: NodeRef,
        choice: &ModelChoice,
        model: &str,
        confidence: Confidence,
        evidence: Evidence,
        at: Timestamp,
    ) -> Result<Assignment, LabelError> {
        if model.trim().is_empty() {
            return Err(LabelError::Empty { field: "model" });
        }
        let id = self
            .lookup(choice.key().key(), choice.slug())
            .ok_or_else(|| LabelError::UnknownTerm {
                name: format!("{}/{}", choice.key(), choice.slug()),
            })?;
        let entry = self.live(id)?;
        Assignment::build(
            entry,
            node,
            Provenance::AiProposed,
            Actor::Model(model.to_owned()),
            confidence,
            evidence,
            at,
        )
    }

    /// The `labels` rows for the whole vocabulary.
    ///
    /// The registry decides what a term is; the graph stores the row. A caller
    /// writes these into an [`crate::replen_graph::Snapshot`] once and then attaches
    /// assignments by name.
    ///
    /// # Errors
    ///
    /// [`LabelError::Graph`] when a row the graph owns cannot be built.
    pub fn label_specs(&self) -> Result<Vec<LabelSpec>, LabelError> {
        self.entries
            .iter()
            .map(|entry| {
                LabelSpec::new(
                    entry.name().to_string(),
                    entry.definition().map(str::to_owned),
                )
                .map_err(|source| LabelError::Graph { source })
            })
            .collect()
    }

    /// The row a term's id names, refusing a term that does not exist.
    fn resolve(&self, name: &Name) -> Result<&Entry, LabelError> {
        let id = self
            .lookup(name.key(), name.value())
            .ok_or_else(|| LabelError::UnknownTerm {
                name: name.to_string(),
            })?;
        self.live(id)
    }

    /// The index of a term in the entries vector.
    fn slot(&self, id: TermId) -> Option<usize> {
        usize::try_from(id.value())
            .ok()
            .filter(|slot| *slot < self.entries.len())
    }

    /// The entry a spelling already names under `key`, retired or not.
    ///
    /// A live match wins over a retired one, so a merge that leaves both rows
    /// answering to one spelling still resolves to the term in use.
    fn raw_lookup(&self, key: Key, slug: &str) -> Option<&Entry> {
        let mut retired = None;
        for entry in &self.entries {
            if entry.key() != key || !entry.answers_to(slug) {
                continue;
            }
            if entry.status().is_assignable() {
                return Some(entry);
            }
            retired.get_or_insert(entry);
        }
        retired
    }

    /// Add a term to the vector, refusing anything the vocabulary forbids.
    fn insert(&mut self, mut spec: TermSpec) -> Result<TermId, LabelError> {
        let name = spec.name.clone();
        if let Some(existing) = self.find(&name) {
            return Err(LabelError::AlreadyDefined {
                name: name.to_string(),
                id: existing.id(),
            });
        }
        if let Some(existing) = self.raw_lookup(name.key(), name.value()) {
            return Err(LabelError::Duplicate {
                name: existing.name().to_string(),
                id: existing.id(),
            });
        }
        for alias in &spec.aliases {
            if let Some(existing) = self.raw_lookup(name.key(), &slugify(alias)) {
                return Err(LabelError::Duplicate {
                    name: existing.name().to_string(),
                    id: existing.id(),
                });
            }
        }
        // Cardinality belongs to the key. A term that declares one must agree
        // with the terms already registered; a term that declares none inherits.
        let declared = self
            .entries
            .iter()
            .find(|entry| entry.key() == name.key())
            .map(Entry::cardinality);
        let cardinality = match (spec.cardinality, declared) {
            (Some(found), Some(had)) if found != had => {
                return Err(LabelError::KeyConflict {
                    key: name.key(),
                    field: "cardinality",
                    had: had.to_string(),
                    found: found.to_string(),
                });
            }
            (Some(found), _) => found,
            (None, Some(inherited)) => inherited,
            (None, None) => Cardinality::One,
        };
        spec.cardinality = Some(cardinality);
        let id = TermId::nth(self.entries.len());
        self.entries.push(Entry::build(id, spec)?);
        Ok(id)
    }

    /// Point a term's parent edge at a name.
    fn link_parent(&mut self, id: TermId, parent: &Name) -> Result<(), LabelError> {
        let target = self
            .find(parent)
            .ok_or_else(|| LabelError::UnknownParent {
                name: self.name_of(id),
                parent: parent.to_string(),
            })?
            .id();
        self.check_edge(id, target, "parent")?;
        let slot = self.slot(id).ok_or_else(|| LabelError::UnknownTerm {
            name: format!("term {id}"),
        })?;
        self.entries[slot].adopt(Some(target));
        Ok(())
    }

    /// Retire a term because the registry file declared it retired.
    fn link_replacement(&mut self, id: TermId, successor: &Name) -> Result<(), LabelError> {
        let target = self
            .find(successor)
            .ok_or_else(|| LabelError::UnknownParent {
                name: self.name_of(id),
                parent: successor.to_string(),
            })?
            .id();
        self.check_edge(id, target, "replaced_by")?;
        let slot = self.slot(id).ok_or_else(|| LabelError::UnknownTerm {
            name: format!("term {id}"),
        })?;
        self.entries[slot].retire(Retirement {
            replaced_by: Some(target),
            reason: String::from("declared retired by the registry file"),
            by: String::from("registry"),
            at: Timestamp::unix(0),
        });
        Ok(())
    }

    /// Refuse an edge that is self-referential, cross-key or cyclic.
    fn check_edge(&self, id: TermId, other: TermId, edge: &'static str) -> Result<(), LabelError> {
        let name = self.name_of(id);
        if id == other {
            return Err(LabelError::Cycle { name, edge });
        }
        let Some(entry) = self.entry(id) else {
            return Err(LabelError::UnknownTerm { name });
        };
        let Some(target) = self.entry(other) else {
            return Err(LabelError::UnknownTerm {
                name: format!("term {other}"),
            });
        };
        if entry.key() != target.key() {
            return Err(LabelError::KeyMismatch {
                name,
                other: target.name().to_string(),
                edge,
            });
        }
        // Walk the same edge from `other`, bounded by the number of entries, so
        // a hand-edited cycle is refused rather than followed.
        let mut cursor = Some(other);
        for _ in 0..=self.entries.len() {
            let Some(current) = cursor.and_then(|id| self.entry(id)) else {
                return Ok(());
            };
            let next = match edge {
                "parent" => current.parent(),
                _ => current.replaced_by(),
            };
            if next == Some(id) {
                return Err(LabelError::Cycle { name, edge });
            }
            cursor = next;
        }
        Err(LabelError::Cycle { name, edge })
    }

    /// A term's name, or its id when the id is unknown.
    fn name_of(&self, id: TermId) -> String {
        self.entry(id)
            .map_or_else(|| format!("term {id}"), |entry| entry.name().to_string())
    }
}

/// Whether two definitions say the same thing.
///
/// Lowercased, punctuation dropped, whitespace collapsed: a near-duplicate is
/// the same sentence with a different ending, and this is the rung-3 comparison
/// that decides it. A trailing full stop is not a second meaning.
fn same_definition(left: &str, right: &str) -> bool {
    fold_definition(left) == fold_definition(right)
}

/// Fold a definition for comparison.
fn fold_definition(text: &str) -> String {
    text.split(|character: char| !character.is_alphanumeric())
        .filter(|word| !word.is_empty())
        .map(str::to_lowercase)
        .collect::<Vec<String>>()
        .join(" ")
}
