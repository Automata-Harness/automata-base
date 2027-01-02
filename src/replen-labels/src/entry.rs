//! A registry entry: the term, its governance, and the history that outlives it.
//!
//! An [`Entry`] is one term of the vocabulary, `key/value`, with everything a
//! curator needs to decide whether to use it: a definition, a parent, aliases,
//! examples, a status, a scope, an owner and the cardinality of its key.
//!
//! # A canonical label has earned it
//!
//! [`Status::Canonical`] means a human has curated the term, and curation is
//! checkable: a definition and at least [`EXAMPLES_REQUIRED`] examples. There is
//! no constructor that skips the check and no builder flag that disables it, so
//! "a canonical label without examples" is not a state this crate can hold -
//! not a warning, not a log line, and not a row a later reader has to distrust.
//!
//! # History is a field, never a delete
//!
//! A merged or deprecated term keeps its id and its row. [`Entry::retirement`]
//! names the term that replaced it, and the registry's `entries` vector is
//! append-only, so `resolve(id)` answers for a term that was merged away a year
//! ago. That is why [`TermId`] is a slot and not a hash: a slot that is never
//! removed is a history that cannot be lost by a merge.

use core::fmt;

use serde::{Deserialize, Serialize};

use crate::replen_labels::error::{LabelError, Missing};
use crate::replen_labels::key::{Key, Layer, Name};

/// How many examples a canonical label needs.
pub const EXAMPLES_REQUIRED: usize = 2;

/// A term's identity inside one registry.
///
/// Dense, assigned in registration order, and never reused: the registry stores
/// its entries in a vector indexed by this value, so an id that has been merged
/// away still names the row that recorded the merge.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug, Serialize, Deserialize)]
pub struct TermId(u32);

impl TermId {
    /// The number, for a caller that has to store an id outside the registry.
    #[must_use]
    pub const fn value(self) -> u32 {
        self.0
    }

    /// The id at `value`, for a caller that stored one.
    ///
    /// Reading an id back is safe because every id is only ever compared and
    /// looked up; a value the registry never assigned simply finds no entry.
    #[must_use]
    pub const fn from_value(value: u32) -> Self {
        Self(value)
    }

    /// The id the registry assigns next, after `count` registrations.
    #[must_use]
    pub(crate) fn nth(index: usize) -> Self {
        Self(u32::try_from(index).unwrap_or(u32::MAX))
    }
}

impl fmt::Display for TermId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

/// Where a term is in the governance lifecycle.
///
/// A `proposed` term is usable immediately - a query matches it and a model may
/// assign it - and it is not yet curated. That is what makes the open layer
/// open: a tag a model creates in a session is `proposed` on creation and needs
/// no human to be useful, while `canonical` is the mark of a term a human has
/// defined and shown two instances of.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug, Serialize, Deserialize)]
pub enum Status {
    /// Registered, usable, not yet curated.
    Proposed,
    /// Curated: it has a definition and at least two examples.
    Canonical,
    /// Retired. The row stays, and `replaced_by` names the successor.
    Deprecated,
}

impl Status {
    /// The text stored in the registry file.
    #[must_use]
    pub const fn tag(self) -> &'static str {
        match self {
            Self::Proposed => "proposed",
            Self::Canonical => "canonical",
            Self::Deprecated => "deprecated",
        }
    }

    /// Read a status back.
    #[must_use]
    pub fn from_tag(text: &str) -> Option<Self> {
        match text {
            "proposed" => Some(Self::Proposed),
            "canonical" => Some(Self::Canonical),
            "deprecated" => Some(Self::Deprecated),
            _ => None,
        }
    }

    /// Whether a term with this status may be attached to a node.
    #[must_use]
    pub const fn is_assignable(self) -> bool {
        matches!(self, Self::Proposed | Self::Canonical)
    }
}

impl fmt::Display for Status {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.tag())
    }
}

/// How far a term reaches.
///
/// A core facet reaches the whole workspace, because the graph it describes is
/// workspace-wide. A tag may be narrower: a session tag is one run's shorthand
/// and a project tag is one tree's, and neither pretends to be the workspace's
/// word for the thing.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug, Serialize, Deserialize)]
pub enum Scope {
    /// One session.
    Session,
    /// One project of the workspace.
    Project,
    /// The whole workspace.
    Workspace,
}

impl Scope {
    /// The text stored in the registry file.
    #[must_use]
    pub const fn tag(self) -> &'static str {
        match self {
            Self::Session => "session",
            Self::Project => "project",
            Self::Workspace => "workspace",
        }
    }

    /// Read a scope back.
    #[must_use]
    pub fn from_tag(text: &str) -> Option<Self> {
        match text {
            "session" => Some(Self::Session),
            "project" => Some(Self::Project),
            "workspace" => Some(Self::Workspace),
            _ => None,
        }
    }
}

impl fmt::Display for Scope {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.tag())
    }
}

/// Who governs a term.
///
/// There is no `Model` variant, and there never will be: a model proposes terms
/// and a human or the system owns them. A vocabulary whose words are owned by
/// the thing being described is not a vocabulary.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Debug, Serialize, Deserialize)]
pub enum Owner {
    /// The system: the eight facets and their values.
    System,
    /// A named human curator.
    Human(String),
    /// Nobody yet: a term a model proposed, or a tag created in a session.
    Unclaimed,
}

impl Owner {
    /// The text stored in the registry file.
    #[must_use]
    pub fn tag(&self) -> String {
        match self {
            Self::System => String::from("system"),
            Self::Human(name) => format!("human:{name}"),
            Self::Unclaimed => String::from("unclaimed"),
        }
    }

    /// Read an owner back.
    ///
    /// # Errors
    ///
    /// [`LabelError::InvalidName`] when the text is not `system`, `unclaimed`
    /// or `human:<name>`, or when the name after the prefix is blank.
    pub fn parse(text: &str) -> Result<Self, LabelError> {
        if text == "system" {
            return Ok(Self::System);
        }
        if text == "unclaimed" {
            return Ok(Self::Unclaimed);
        }
        if let Some(name) = text.strip_prefix("human:") {
            if name.trim().is_empty() {
                return Err(LabelError::InvalidName {
                    found: text.to_owned(),
                    reason: "an owner of the form `human:` names no human",
                });
            }
            return Ok(Self::Human(name.to_owned()));
        }
        Err(LabelError::InvalidName {
            found: text.to_owned(),
            reason: "an owner is `system`, `unclaimed`, or `human:<name>`",
        })
    }
}

impl fmt::Display for Owner {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.tag())
    }
}

/// How many values of a key a node may carry.
///
/// A property of the key, not of the term: `audience` is one and `category`
/// is many, and an entry that disagreed with its key would make "how many
/// categories may a symbol have" unanswerable. A term inherits its key's
/// cardinality from the terms already registered, and a term that *declares* a
/// different one is refused rather than silently corrected - so the field is a
/// statement when a file sets it and an inheritance when it does not.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug, Serialize, Deserialize)]
pub enum Cardinality {
    /// At most one value of the key per node.
    One,
    /// Any number of values of the key per node.
    Many,
}

impl Cardinality {
    /// The text stored in the registry file.
    #[must_use]
    pub const fn tag(self) -> &'static str {
        match self {
            Self::One => "one",
            Self::Many => "many",
        }
    }

    /// Read a cardinality back.
    #[must_use]
    pub fn from_tag(text: &str) -> Option<Self> {
        match text {
            "one" => Some(Self::One),
            "many" => Some(Self::Many),
            _ => None,
        }
    }
}

impl fmt::Display for Cardinality {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.tag())
    }
}

/// A timestamp, in seconds since the Unix epoch.
///
/// Carried by every assignment and every retirement, and never read from a
/// clock: the crate takes the time from its caller, so a replay of the same
/// events produces the same registry twice (SPEC section 4).
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug, Serialize, Deserialize)]
pub struct Timestamp(i64);

impl Timestamp {
    /// The instant `seconds` after the epoch.
    #[must_use]
    pub const fn unix(seconds: i64) -> Self {
        Self(seconds)
    }

    /// The seconds.
    #[must_use]
    pub const fn seconds(self) -> i64 {
        self.0
    }
}

impl fmt::Display for Timestamp {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

/// How a term left the vocabulary.
///
/// Kept on the entry rather than in a separate log because the entry is what a
/// lookup finds: a reader who resolves a merged id reads the retirement in the
/// same row, and cannot conclude the term simply vanished.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub struct Retirement {
    /// The term that took over, when one did.
    pub(crate) replaced_by: Option<TermId>,
    /// Why, in one clause, as the retiring actor wrote it.
    pub(crate) reason: String,
    /// Who retired it.
    pub(crate) by: String,
    /// When.
    pub(crate) at: Timestamp,
}

impl Retirement {
    /// The successor, when the term was replaced rather than merely dropped.
    #[must_use]
    pub const fn replaced_by(&self) -> Option<TermId> {
        self.replaced_by
    }

    /// Why it was retired.
    #[must_use]
    pub fn reason(&self) -> &str {
        &self.reason
    }

    /// Who retired it.
    #[must_use]
    pub fn by(&self) -> &str {
        &self.by
    }

    /// When.
    #[must_use]
    pub const fn at(&self) -> Timestamp {
        self.at
    }
}

/// The description a caller hands the registry to register a term.
///
/// A builder rather than a struct literal so that adding a field never breaks a
/// caller, and so that the defaults are the conservative ones: a term is
/// `proposed`, workspace-scoped, unclaimed and single-valued until someone says
/// otherwise. Canonical is not a default, and the registry refuses to make a
/// term canonical until it has a definition and two examples.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct TermSpec {
    pub(crate) name: Name,
    pub(crate) definition: Option<String>,
    pub(crate) parent: Option<Name>,
    pub(crate) aliases: Vec<String>,
    pub(crate) examples: Vec<String>,
    pub(crate) status: Status,
    pub(crate) scope: Scope,
    pub(crate) owner: Owner,
    pub(crate) cardinality: Option<Cardinality>,
    pub(crate) replaced_by: Option<Name>,
}

impl TermSpec {
    /// A proposed, workspace-scoped, unclaimed term.
    ///
    /// Its cardinality is not declared: it inherits the one its key already has,
    /// and is single-valued only if it is the first term of a new key.
    #[must_use]
    pub const fn new(name: Name) -> Self {
        Self {
            name,
            definition: None,
            parent: None,
            aliases: Vec::new(),
            examples: Vec::new(),
            status: Status::Proposed,
            scope: Scope::Workspace,
            owner: Owner::Unclaimed,
            cardinality: None,
            replaced_by: None,
        }
    }

    /// The term's full name.
    #[must_use]
    pub const fn name(&self) -> &Name {
        &self.name
    }

    /// What the term means, in one sentence.
    #[must_use]
    pub fn with_definition(mut self, definition: impl Into<String>) -> Self {
        self.definition = Some(definition.into());
        self
    }

    /// The broader term this one sits under.
    #[must_use]
    pub fn with_parent(mut self, parent: Name) -> Self {
        self.parent = Some(parent);
        self
    }

    /// Spellings that mean this term but are not its name.
    #[must_use]
    pub fn with_aliases(mut self, aliases: Vec<String>) -> Self {
        self.aliases = aliases;
        self
    }

    /// Instances of the term, which a canonical label needs two of.
    #[must_use]
    pub fn with_examples(mut self, examples: Vec<String>) -> Self {
        self.examples = examples;
        self
    }

    /// The lifecycle status to register the term with.
    #[must_use]
    pub const fn with_status(mut self, status: Status) -> Self {
        self.status = status;
        self
    }

    /// Make the term canonical, which the registry validates.
    #[must_use]
    pub const fn canonical(self) -> Self {
        self.with_status(Status::Canonical)
    }

    /// How far the term reaches.
    #[must_use]
    pub const fn in_scope(mut self, scope: Scope) -> Self {
        self.scope = scope;
        self
    }

    /// Who governs the term.
    #[must_use]
    pub fn owned_by(mut self, owner: Owner) -> Self {
        self.owner = owner;
        self
    }

    /// How many values of the key a node may carry.
    ///
    /// A declaration, not a default: a term that leaves this unset inherits its
    /// key's cardinality from the terms already registered.
    #[must_use]
    pub const fn with_cardinality(mut self, cardinality: Cardinality) -> Self {
        self.cardinality = Some(cardinality);
        self
    }

    /// Register the term as already retired, replaced by `successor`.
    #[must_use]
    pub fn replaced_by(mut self, successor: Name) -> Self {
        self.replaced_by = Some(successor);
        self
    }
}

/// One term of the vocabulary, with its governance and its history.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub struct Entry {
    id: TermId,
    name: Name,
    definition: Option<String>,
    parent: Option<TermId>,
    aliases: Vec<String>,
    examples: Vec<String>,
    status: Status,
    scope: Scope,
    owner: Owner,
    cardinality: Cardinality,
    retirement: Option<Retirement>,
    merged_from: Vec<TermId>,
}

impl Entry {
    /// Build the row a [`TermSpec`] describes.
    ///
    /// The only constructor, and the canonical check lives here: a spec that
    /// asks for [`Status::Canonical`] without a definition and
    /// [`EXAMPLES_REQUIRED`] examples is refused, so no row of this type can
    /// claim to be curated without saying what it means and showing two
    /// instances of it.
    pub(crate) fn build(id: TermId, spec: TermSpec) -> Result<Self, LabelError> {
        if spec.status == Status::Canonical {
            validate_canonical(&spec.name, spec.definition.as_deref(), &spec.examples)?;
        }
        let mut entry = Self {
            id,
            name: spec.name,
            definition: spec.definition,
            parent: None,
            aliases: Vec::new(),
            examples: spec.examples,
            status: spec.status,
            scope: spec.scope,
            owner: spec.owner,
            cardinality: spec.cardinality.unwrap_or(Cardinality::One),
            retirement: None,
            merged_from: Vec::new(),
        };
        for alias in spec.aliases {
            entry.add_alias(&alias)?;
        }
        Ok(entry)
    }

    /// The term's identity inside its registry.
    #[must_use]
    pub const fn id(&self) -> TermId {
        self.id
    }

    /// The term's full name.
    #[must_use]
    pub const fn name(&self) -> &Name {
        &self.name
    }

    /// The key, and therefore the layer.
    #[must_use]
    pub const fn key(&self) -> Key {
        self.name.key
    }

    /// The layer the term belongs to.
    #[must_use]
    pub const fn layer(&self) -> Layer {
        self.name.layer()
    }

    /// The canonical spelling of the value, which is a slug.
    #[must_use]
    pub fn value(&self) -> &str {
        self.name.value()
    }

    /// What the term means.
    #[must_use]
    pub fn definition(&self) -> Option<&str> {
        self.definition.as_deref()
    }

    /// The broader term this one sits under.
    #[must_use]
    pub const fn parent(&self) -> Option<TermId> {
        self.parent
    }

    /// Spellings that mean this term but are not its name.
    #[must_use]
    pub fn aliases(&self) -> &[String] {
        &self.aliases
    }

    /// Instances of the term.
    #[must_use]
    pub fn examples(&self) -> &[String] {
        &self.examples
    }

    /// Where the term is in the governance lifecycle.
    #[must_use]
    pub const fn status(&self) -> Status {
        self.status
    }

    /// How far the term reaches.
    #[must_use]
    pub const fn scope(&self) -> Scope {
        self.scope
    }

    /// Who governs the term.
    #[must_use]
    pub const fn owner(&self) -> &Owner {
        &self.owner
    }

    /// How many values of the key a node may carry.
    #[must_use]
    pub const fn cardinality(&self) -> Cardinality {
        self.cardinality
    }

    /// How the term left the vocabulary, when it did.
    #[must_use]
    pub const fn retirement(&self) -> Option<&Retirement> {
        self.retirement.as_ref()
    }

    /// The term that took over, when this one was replaced.
    #[must_use]
    pub fn replaced_by(&self) -> Option<TermId> {
        self.retirement.as_ref().and_then(Retirement::replaced_by)
    }

    /// The terms that were merged into this one, oldest first.
    ///
    /// The other half of the merge edge: the merged-away entry names its
    /// successor through [`Entry::replaced_by`], and the successor names what it
    /// absorbed here, so neither direction is a deletion.
    #[must_use]
    pub fn merged_from(&self) -> &[TermId] {
        &self.merged_from
    }

    /// Whether `spelling` means this term, by name or by alias.
    #[must_use]
    pub(crate) fn answers_to(&self, slug: &str) -> bool {
        self.value() == slug
            || self
                .aliases
                .iter()
                .any(|alias| crate::replen_labels::key::slugify(alias) == slug)
    }

    /// Record `spelling` as another way to say this term.
    ///
    /// Idempotent by slug: a spelling that already means this term, or that is
    /// the term's own value, adds nothing. The raw spelling is kept rather than
    /// the slug, because the point of an alias is that a human wrote it that
    /// way.
    pub(crate) fn add_alias(&mut self, spelling: &str) -> Result<(), LabelError> {
        let slug = crate::replen_labels::key::slugify(spelling);
        if slug.is_empty() {
            return Err(LabelError::InvalidName {
                found: spelling.to_owned(),
                reason: "an alias carries no letter or digit",
            });
        }
        if self.answers_to(&slug) {
            return Ok(());
        }
        self.aliases.push(spelling.to_owned());
        Ok(())
    }

    /// Curate the term: it must have a definition and two examples.
    pub(crate) fn promote(&mut self) -> Result<(), LabelError> {
        match self.status {
            Status::Proposed => {
                validate_canonical(&self.name, self.definition.as_deref(), &self.examples)?;
                self.status = Status::Canonical;
                Ok(())
            }
            other => Err(LabelError::Status {
                name: self.name.to_string(),
                had: other,
                wanted: Status::Canonical,
            }),
        }
    }

    /// Retire the term, naming the successor when there is one.
    pub(crate) fn retire(&mut self, retirement: Retirement) {
        self.status = Status::Deprecated;
        self.retirement = Some(retirement);
    }

    /// Point the parent edge at `parent`.
    pub(crate) const fn adopt(&mut self, parent: Option<TermId>) {
        self.parent = parent;
    }

    /// Record that `id` was merged into this term.
    pub(crate) fn absorb(&mut self, id: TermId) {
        if !self.merged_from.contains(&id) {
            self.merged_from.push(id);
        }
    }
}

/// Refuse a canonical claim that has not been earned.
fn validate_canonical(
    name: &Name,
    definition: Option<&str>,
    examples: &[String],
) -> Result<(), LabelError> {
    if definition.is_none_or(|text| text.trim().is_empty()) {
        return Err(LabelError::InvalidCanonical {
            name: name.to_string(),
            missing: Missing::Definition,
        });
    }
    if examples.len() < EXAMPLES_REQUIRED {
        return Err(LabelError::InvalidCanonical {
            name: name.to_string(),
            missing: Missing::Examples {
                have: examples.len(),
                need: EXAMPLES_REQUIRED,
            },
        });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spec() -> Result<TermSpec, LabelError> {
        Ok(TermSpec::new(Name::parse("category/retrieval")?))
    }

    #[test]
    fn a_canonical_term_without_a_definition_is_refused() -> Result<(), LabelError> {
        let error = Entry::build(TermId::nth(0), spec()?.canonical());
        assert!(
            matches!(
                error,
                Err(LabelError::InvalidCanonical {
                    missing: Missing::Definition,
                    ..
                })
            ),
            "unexpected: {error:?}"
        );
        Ok(())
    }

    #[test]
    fn a_canonical_term_without_two_examples_is_refused() -> Result<(), LabelError> {
        for examples in [vec![], vec![String::from("one example")]] {
            let error = Entry::build(
                TermId::nth(0),
                spec()?
                    .with_definition("finding the notes that answer a question")
                    .with_examples(examples.clone())
                    .canonical(),
            );
            assert!(
                matches!(
                    error,
                    Err(LabelError::InvalidCanonical {
                        missing: Missing::Examples { have, need: 2 },
                        ..
                    }) if have == examples.len()
                ),
                "unexpected: {error:?}"
            );
        }
        Ok(())
    }

    #[test]
    fn a_canonical_term_with_a_definition_and_two_examples_is_built() -> Result<(), LabelError> {
        let entry = Entry::build(
            TermId::nth(0),
            spec()?
                .with_definition("finding the notes that answer a question")
                .with_examples(vec![String::from("a search"), String::from("a rerank")])
                .canonical(),
        )?;
        assert_eq!(entry.status(), Status::Canonical);
        Ok(())
    }

    #[test]
    fn a_proposed_term_needs_nothing() -> Result<(), LabelError> {
        let entry = Entry::build(TermId::nth(0), spec()?)?;
        assert_eq!(entry.status(), Status::Proposed);
        assert_eq!(entry.examples(), Vec::<String>::new());
        Ok(())
    }

    #[test]
    fn promoting_validates_the_same_rule() -> Result<(), LabelError> {
        let mut entry = Entry::build(TermId::nth(0), spec()?)?;
        assert!(matches!(
            entry.promote(),
            Err(LabelError::InvalidCanonical { .. })
        ));
        assert_eq!(entry.status(), Status::Proposed);
        Ok(())
    }

    #[test]
    fn an_owner_is_system_human_or_unclaimed() {
        assert_eq!(Owner::parse("system").ok(), Some(Owner::System));
        assert_eq!(Owner::parse("unclaimed").ok(), Some(Owner::Unclaimed));
        assert_eq!(
            Owner::parse("human:alice").ok(),
            Some(Owner::Human(String::from("alice")))
        );
        for bad in ["model:gpt", "human:", ""] {
            assert!(Owner::parse(bad).is_err(), "{bad} was accepted");
        }
        assert_eq!(Owner::Human(String::from("alice")).tag(), "human:alice");
    }

    #[test]
    fn an_alias_is_idempotent_by_slug() -> Result<(), LabelError> {
        let mut entry = Entry::build(
            TermId::nth(0),
            spec()?.with_aliases(vec![String::from("Read Model")]),
        )?;
        assert_eq!(entry.aliases(), ["Read Model"]);
        entry.add_alias("read-model")?;
        entry.add_alias("read model")?;
        assert_eq!(entry.aliases(), ["Read Model"]);
        assert!(entry.answers_to("read-model"));
        assert!(!entry.answers_to("search"));
        Ok(())
    }
}
