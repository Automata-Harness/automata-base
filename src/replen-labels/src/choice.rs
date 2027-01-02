//! What a model is allowed to name: the curated layer and the open layer, and
//! nothing else.
//!
//! # The wall, stated exactly
//!
//! [`ModelChoice`] is the only type a model's answer can carry, and its key
//! field is a [`ModelKey`] - an enum with two variants, [`ModelKey::Curated`]
//! and [`ModelKey::Tag`]. There is no third variant and no facet variant to
//! widen into. So:
//!
//! - there is no expression that builds a `ModelChoice` naming `audience`,
//!   because the type has no room for one;
//! - `ModelChoice` has private fields, so no struct literal outside this crate
//!   can forge one;
//! - there is no `From<Facet>`, no `From<Key>` and no setter, so a facet cannot
//!   be converted into one either.
//!
//! That is the boundary, and it is a type rather than a check: a check is
//! something a future writer forgets to call, and this is something a future
//! writer cannot write. It is the shape `replen-permissions` used for
//! `Containment::No`: the value that would grant power cannot be constructed
//! without the proof.
//!
//! # A choice is not permission to attach it
//!
//! The crate-private `assign_from_model` takes a `ModelChoice`, and outside
//! this crate the only path to it is
//! [`Registry::assign_confirmed`](crate::replen_labels::Registry::assign_confirmed), whose
//! argument proves a validator and a named human already ran. A judged facet -
//! `category`, `domain`, `subsystem` - therefore cannot be attached from a bare
//! model answer; the open layer can, because a tag is the model's word to make.
//!
//! # The string door, and why it is not the boundary
//!
//! A model emits text, so [`ModelChoice::parse`] exists and it does refuse a
//! facet - with [`LabelError::ProtectedFacet`], which names the facet so the
//! model can be told what it did. That refusal is an *explanation*: it is the
//! one place a facet name can even appear on the way in, and everything after it
//! is typed. If the refusal were the whole boundary, deleting one `if` would
//! open the core layer; deleting it here leaves the caller holding a type that
//! cannot say `audience`.
//!
//! # Scope is narrowed the same way
//!
//! A model may create a term in session or project scope, never workspace
//! scope, because a workspace-wide word is the workspace's and not one run's.
//! [`ModelScope`] has exactly those two variants, so the wider scope is not a
//! value the model door can carry.
//!
//! ```compile_fail,E0308
//! use replen_base::replen_labels::{Facet, Key, ModelChoice, ModelScope};
//!
//! // `curated` takes a `CuratedKey`. A `Key` is not one, and a `Key::Facet`
//! // is not one either: the model type has no facet in it.
//! let choice = ModelChoice::curated(Key::Facet(Facet::Audience), "public", ModelScope::Project);
//! # let _ = choice;
//! ```
//!
//! ```compile_fail,E0308
//! use replen_base::replen_labels::{Facet, ModelChoice, ModelScope};
//!
//! // No conversion exists from a facet to a model choice, and the fields are
//! // private, so there is nothing to convert and nothing to fill in.
//! let choice = ModelChoice::from(Facet::Audience);
//! # let _ = choice;
//! ```
//!
//! ```compile_fail,E0599
//! use replen_base::replen_labels::{ModelChoice, ModelScope};
//!
//! // A model may not create a workspace-wide term.
//! let choice = ModelChoice::tag("retrieval-budget", ModelScope::Workspace);
//! # let _ = choice;
//! ```
//!
//! ```compile_fail,E0624
//! use replen_base::replen_graph::NodeRef;
//! use replen_base::replen_labels::{Confidence, Evidence, ModelChoice, ModelScope, Registry, Timestamp};
//!
//! // The raw model door is crate-private. Outside this crate a model's answer
//! // reaches a node only through `assign_confirmed`, which needs a reviewed
//! // proposal and a named human; there is no expression that attaches a judged
//! // facet from a bare choice.
//! let registry = Registry::new();
//! let choice = ModelChoice::parse("category/retrieval", ModelScope::Project).unwrap();
//! let _ = registry.assign_from_model(
//!     NodeRef::Note { path: String::from("a.md") },
//!     &choice,
//!     "a-model",
//!     Confidence::CERTAIN,
//!     Evidence::new("x").unwrap(),
//!     Timestamp::unix(0),
//! );
//! ```

use core::fmt;

use serde::{Deserialize, Serialize};

use crate::replen_labels::entry::Scope;
use crate::replen_labels::error::LabelError;
use crate::replen_labels::key::{CuratedKey, Facet, Key, Name, is_slug, slugify};

/// A key a model may name: the curated layer or the open layer.
///
/// Two variants. [`Facet`] is not one of them, which is what makes
/// [`ModelChoice`] unable to hold a protected facet rather than merely unwilling
/// to.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug, Serialize, Deserialize)]
pub enum ModelKey {
    /// A curated key, from which a model selects.
    Curated(CuratedKey),
    /// The open layer, which a model may extend.
    Tag,
}

impl ModelKey {
    /// The key, as the registry spells it.
    #[must_use]
    pub const fn key(self) -> Key {
        match self {
            Self::Curated(curated) => Key::Curated(curated),
            Self::Tag => Key::Tag,
        }
    }
}

impl fmt::Display for ModelKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.key().tag())
    }
}

/// How far a model may make a term reach.
///
/// Session and project, never the workspace: a word that governs every project
/// is a human's to add.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug, Serialize, Deserialize)]
pub enum ModelScope {
    /// One session.
    Session,
    /// One project of the workspace.
    Project,
}

impl ModelScope {
    /// The scope to register the term with.
    #[must_use]
    pub const fn scope(self) -> Scope {
        match self {
            Self::Session => Scope::Session,
            Self::Project => Scope::Project,
        }
    }
}

impl fmt::Display for ModelScope {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.scope().tag())
    }
}

/// A term a model proposed: a curated value it selected or invented, or a tag.
///
/// Built only by the two constructors below, and it cannot name a core facet.
/// See the module documentation for why that is a wall and not a check.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct ModelChoice {
    key: ModelKey,
    raw: String,
    slug: String,
    definition: Option<String>,
    scope: ModelScope,
}

impl fmt::Display for ModelChoice {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}/{}", self.key, self.slug)
    }
}

impl ModelChoice {
    /// A model selecting or proposing a value of a curated key.
    ///
    /// `raw` is what the model wrote, and it is kept: `Read Model` becomes the
    /// alias of `read-model` rather than being silently rewritten, because the
    /// spelling is the evidence of what the model meant.
    ///
    /// # Errors
    ///
    /// [`LabelError::Empty`] when `raw` is blank, and
    /// [`LabelError::InvalidName`] when it has no letter or digit to fold into
    /// a slug.
    pub fn curated(
        key: CuratedKey,
        raw: impl Into<String>,
        scope: ModelScope,
    ) -> Result<Self, LabelError> {
        Self::build(ModelKey::Curated(key), raw.into(), scope)
    }

    /// A model creating an open tag.
    ///
    /// # Errors
    ///
    /// [`LabelError::Empty`] when `raw` is blank, and
    /// [`LabelError::InvalidName`] when it has no letter or digit to fold into
    /// a slug.
    pub fn tag(raw: impl Into<String>, scope: ModelScope) -> Result<Self, LabelError> {
        Self::build(ModelKey::Tag, raw.into(), scope)
    }

    /// Read a model choice from `key/value` text.
    ///
    /// This is the only door a string can come through, and a core facet head is
    /// refused here with [`LabelError::ProtectedFacet`]. The refusal is for the
    /// model's benefit; the boundary is that the value it would have built
    /// cannot name a facet anyway.
    ///
    /// # Errors
    ///
    /// [`LabelError::InvalidName`] when the text is not exactly `key/value` or
    /// the value folds to no slug, [`LabelError::ProtectedFacet`] for a core
    /// facet head, [`LabelError::UnknownKey`] for a head outside [`Key::ALL`],
    /// and [`LabelError::Empty`] for an empty value.
    pub fn parse(text: &str, scope: ModelScope) -> Result<Self, LabelError> {
        let Some((key, value)) = text.split_once('/') else {
            return Err(LabelError::InvalidName {
                found: text.to_owned(),
                reason: "a model choice is `key/value`",
            });
        };
        if value.contains('/') {
            return Err(LabelError::InvalidName {
                found: text.to_owned(),
                reason: "a model choice has exactly one slash",
            });
        }
        if let Some(facet) = Facet::from_tag(key) {
            return Err(LabelError::ProtectedFacet {
                found: facet.to_string(),
            });
        }
        if let Some(curated) = CuratedKey::from_tag(key) {
            return Self::curated(curated, value, scope);
        }
        if key == Key::Tag.tag() {
            return Self::tag(value, scope);
        }
        Err(LabelError::UnknownKey {
            found: key.to_owned(),
        })
    }

    /// The shared body of both constructors.
    fn build(key: ModelKey, raw: String, scope: ModelScope) -> Result<Self, LabelError> {
        if raw.trim().is_empty() {
            return Err(LabelError::Empty {
                field: "model choice value",
            });
        }
        let slug = slugify(&raw);
        if !is_slug(&slug) {
            return Err(LabelError::InvalidName {
                found: raw,
                reason: "the value has no letter or digit in it",
            });
        }
        Ok(Self {
            key,
            raw,
            slug,
            definition: None,
            scope,
        })
    }

    /// What the model said the term means, when it said anything.
    #[must_use]
    pub fn with_definition(mut self, definition: impl Into<String>) -> Self {
        self.definition = Some(definition.into());
        self
    }

    /// The key the model named.
    #[must_use]
    pub const fn key(&self) -> ModelKey {
        self.key
    }

    /// The spelling the model wrote.
    #[must_use]
    pub fn raw(&self) -> &str {
        &self.raw
    }

    /// The spelling folded to a slug, which is what a lookup compares.
    #[must_use]
    pub fn slug(&self) -> &str {
        &self.slug
    }

    /// What the model said the term means.
    #[must_use]
    pub fn definition(&self) -> Option<&str> {
        self.definition.as_deref()
    }

    /// How far the model asked the term to reach.
    #[must_use]
    pub const fn scope(&self) -> ModelScope {
        self.scope
    }

    /// The name the choice would register, if it is new.
    ///
    /// # Errors
    ///
    /// [`LabelError::InvalidName`] when the slug is not a valid value.
    pub fn name(&self) -> Result<Name, LabelError> {
        Name::new(self.key.key(), self.slug.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_facet_head_is_refused_by_name() {
        for facet in Facet::ALL {
            let text = format!("{facet}/public");
            let error = ModelChoice::parse(&text, ModelScope::Project);
            assert!(
                matches!(&error, Err(LabelError::ProtectedFacet { found }) if found == facet.tag()),
                "{text} was not refused: {error:?}"
            );
        }
    }

    #[test]
    fn a_curated_or_open_head_is_accepted() {
        for text in ["category/retrieval", "tag/retrieval-budget"] {
            assert!(
                ModelChoice::parse(text, ModelScope::Session).is_ok(),
                "{text} was refused"
            );
        }
        assert!(matches!(
            ModelChoice::parse("nope/x", ModelScope::Session),
            Err(LabelError::UnknownKey { .. })
        ));
    }

    #[test]
    fn a_choice_keeps_the_spelling_and_folds_the_slug() -> Result<(), LabelError> {
        let choice = ModelChoice::parse("category/Read Model", ModelScope::Project)?;
        assert_eq!(choice.raw(), "Read Model");
        assert_eq!(choice.slug(), "read-model");
        assert_eq!(choice.key(), ModelKey::Curated(CuratedKey::Category));
        assert_eq!(
            choice.name().ok().map(|name| name.to_string()),
            Some(String::from("category/read-model"))
        );
        Ok(())
    }

    #[test]
    fn a_choice_with_no_letter_or_digit_is_refused() {
        assert!(ModelChoice::curated(CuratedKey::Category, "!!!", ModelScope::Project).is_err());
        assert!(ModelChoice::tag("   ", ModelScope::Session).is_err());
    }

    #[test]
    fn a_model_scope_is_never_the_workspace() {
        assert_eq!(ModelScope::Session.scope(), Scope::Session);
        assert_eq!(ModelScope::Project.scope(), Scope::Project);
    }
}
