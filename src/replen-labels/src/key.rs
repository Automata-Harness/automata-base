//! The three layers of the vocabulary, and the names that identify a term.
//!
//! A term is `key/value`. The key decides which layer the term belongs to, and
//! the layer decides who may write it:
//!
//! | Layer | Keys | Who writes it |
//! |---|---|---|
//! | core | the eight facets below | a derivation, or a human. Never a model |
//! | curated | `category`, `domain`, `subsystem`, `doc_kind` | a human; a model selects from candidates and proposes |
//! | open | `tag` | a model, immediately, in session or project scope |
//!
//! The key is the whole of the layering. [`Facet`] is a closed enum with eight
//! variants, [`CuratedKey`] a closed enum with four, and `tag` is one more key
//! with no enumeration at all - so a term's layer is readable from its key and
//! cannot be claimed by a spelling. There is no `category` variant in [`Facet`]
//! to be forgotten and no `audience` variant in [`CuratedKey`] to be widened
//! into.
//!
//! # A value is a slug
//!
//! `audience/public`, `category/retrieval`, `tag/retrieval-budget`: a value is
//! lowercase ASCII letters and digits, hyphen-separated, at most
//! [`MAX_SLUG`] characters. A spelling that is not a slug is still a legal
//! *alias* - [`slugify`] is what turns `Read Model` into `read-model` - but it
//! is never the canonical name, because the canonical name is what every query
//! matches and a spelling with a capital in it is a query that misses.

use core::fmt;

use serde::{Deserialize, Serialize};

use crate::replen_labels::error::LabelError;

/// The longest key or value, matching the graph's slug limit.
pub const MAX_SLUG: usize = 64;

/// A closed vocabulary: the enum, its storage text, and the reader that turns
/// the text back.
///
/// Written once because seven vocabularies share the shape. The `tag` is spelled
/// out rather than derived from the variant name: a vocabulary that renames a
/// variant without renaming its tag silently rewrites the meaning of every row
/// already written under the old tag.
macro_rules! vocabulary {
    (
        $(#[$meta:meta])*
        pub enum $name:ident {
            $(
                $(#[$variant_meta:meta])*
                $variant:ident => $tag:literal
            ),+ $(,)?
        }
    ) => {
        $(#[$meta])*
        #[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug, Serialize, Deserialize)]
        pub enum $name {
            $(
                $(#[$variant_meta])*
                #[serde(rename = $tag)]
                $variant,
            )+
        }

        impl $name {
            /// Every value, in declaration order.
            pub const ALL: &'static [Self] = &[$(Self::$variant),+];

            /// The text stored in the registry file and on the wire.
            #[must_use]
            pub const fn tag(self) -> &'static str {
                match self {
                    $(Self::$variant => $tag),+
                }
            }

            /// Read a tag back, or `None` when no variant carries it.
            #[must_use]
            pub fn from_tag(text: &str) -> Option<Self> {
                match text {
                    $($tag => Some(Self::$variant),)+
                    _ => None,
                }
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(self.tag())
            }
        }
    };
}

vocabulary! {
    /// A core facet: a dimension of a node whose value the system derives or a
    /// human sets (SPEC section 4, rungs 1 and 5).
    ///
    /// The eight are closed. A model writing one is not a policy the registry
    /// enforces at runtime - it is a value the model-facing type cannot carry,
    /// because [`ModelChoice`](crate::replen_labels::ModelChoice) holds a
    /// [`ModelKey`](crate::replen_labels::ModelKey) and that type has no facet variant.
    pub enum Facet {
        /// What the node is: a symbol, a file or a note.
        Kind => "kind",
        /// Who may see the node.
        ///
        /// Named `visibility` until K3.12b. `symbols.visibility` answers a
        /// different question - Rust's `pub` versus private - and a query for
        /// `visibility:private` would have meant one of two things depending on
        /// which layer answered it. The rename is recorded here and in
        /// `labels.toml` under the marker; the code column keeps its name and its four
        /// values.
        Audience => "audience",
        /// Where a document is in its own lifecycle.
        DocStatus => "doc_status",
        /// What language the file is written in.
        Language => "language",
        /// Which project of the workspace the node belongs to.
        Project => "project",
        /// Which tier produced the fact about the node.
        Origin => "origin",
        /// How strongly the fact about the node is proven.
        Confidence => "confidence",
        /// Whether the node is live, experimental or retired.
        State => "state",
    }
}

vocabulary! {
    /// A curated key: a dimension a human curates, from which a model selects
    /// and into which a model may propose.
    ///
    /// There is no variant here for any of the eight facets, and that is the
    /// point: a model can be handed this enum and still cannot name
    /// `audience`.
    pub enum CuratedKey {
        /// What area of the work a node is about.
        Category => "category",
        /// Which part of the domain model it belongs to.
        Domain => "domain",
        /// Which component owns it.
        Subsystem => "subsystem",
        /// What kind of document it is.
        DocKind => "doc_kind",
    }
}

/// Which of the three layers a key belongs to.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug, Serialize, Deserialize)]
pub enum Layer {
    /// A core facet: derived or human-set, and never writable by a model.
    Core,
    /// A curated key: a model selects from candidates and may propose.
    Curated,
    /// The open layer: `tag/<slug>`, which a model may create in session or
    /// project scope.
    Open,
}

impl Layer {
    /// The text the layer is rendered as.
    #[must_use]
    pub const fn tag(self) -> &'static str {
        match self {
            Self::Core => "core",
            Self::Curated => "curated",
            Self::Open => "open",
        }
    }
}

impl fmt::Display for Layer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.tag())
    }
}

/// A key: which dimension of a node a term describes.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug, Serialize, Deserialize)]
pub enum Key {
    /// One of the eight core facets.
    Facet(Facet),
    /// One of the four curated keys.
    Curated(CuratedKey),
    /// The open layer.
    Tag,
}

impl Key {
    /// Every key the vocabulary declares, in layer order.
    pub const ALL: &'static [Self] = &[
        Self::Facet(Facet::Kind),
        Self::Facet(Facet::Audience),
        Self::Facet(Facet::DocStatus),
        Self::Facet(Facet::Language),
        Self::Facet(Facet::Project),
        Self::Facet(Facet::Origin),
        Self::Facet(Facet::Confidence),
        Self::Facet(Facet::State),
        Self::Curated(CuratedKey::Category),
        Self::Curated(CuratedKey::Domain),
        Self::Curated(CuratedKey::Subsystem),
        Self::Curated(CuratedKey::DocKind),
        Self::Tag,
    ];

    /// Read a key from its text.
    ///
    /// # Errors
    ///
    /// [`LabelError::UnknownKey`] when `text` is not one of [`Key::ALL`].
    pub fn parse(text: &str) -> Result<Self, LabelError> {
        if let Some(facet) = Facet::from_tag(text) {
            return Ok(Self::Facet(facet));
        }
        if let Some(curated) = CuratedKey::from_tag(text) {
            return Ok(Self::Curated(curated));
        }
        if text == Self::Tag.tag() {
            return Ok(Self::Tag);
        }
        Err(LabelError::UnknownKey {
            found: text.to_owned(),
        })
    }

    /// Which layer the key belongs to.
    #[must_use]
    pub const fn layer(self) -> Layer {
        match self {
            Self::Facet(_) => Layer::Core,
            Self::Curated(_) => Layer::Curated,
            Self::Tag => Layer::Open,
        }
    }

    /// Whether a model may write a term of this key.
    ///
    /// A `true` here is the curated and open layers only. A core key answers
    /// `false`, and the model-facing types have no way to ask about it: this
    /// method exists for reporting, not for gating.
    #[must_use]
    pub const fn is_model_writable(self) -> bool {
        matches!(self.layer(), Layer::Curated | Layer::Open)
    }

    /// The text stored in the registry file.
    #[must_use]
    pub const fn tag(self) -> &'static str {
        match self {
            Self::Facet(facet) => facet.tag(),
            Self::Curated(curated) => curated.tag(),
            Self::Tag => "tag",
        }
    }
}

impl fmt::Display for Key {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.tag())
    }
}

/// Whether `text` is a slug: the canonical spelling of a key's value.
#[must_use]
pub fn is_slug(text: &str) -> bool {
    !text.is_empty()
        && text.len() <= MAX_SLUG
        && !text.starts_with('-')
        && !text.ends_with('-')
        && text
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
}

/// Fold a spelling into the slug it means.
///
/// Deterministic, and that is the whole requirement: this is the rung-3
/// heuristic of SPEC section 4, so a duplicate proposal is decided by a
/// function and never by a model. Runs of anything that is not an ASCII letter
/// or digit become one hyphen, letters are lowercased, and the result is
/// trimmed of hyphens. `Read Model`, `read_model` and `read  model` all fold to
/// `read-model`; a string with no letter or digit at all folds to the empty
/// string, which [`is_slug`] refuses.
#[must_use]
pub fn slugify(text: &str) -> String {
    let mut slug = String::with_capacity(text.len().min(MAX_SLUG));
    let mut pending = false;
    for character in text.chars() {
        if character.is_ascii_alphanumeric() {
            if pending && !slug.is_empty() && slug.len() < MAX_SLUG {
                slug.push('-');
            }
            pending = false;
            if slug.len() < MAX_SLUG {
                slug.push(character.to_ascii_lowercase());
            }
        } else {
            pending = true;
        }
    }
    while slug.ends_with('-') {
        slug.pop();
    }
    slug
}

/// A term's full name: `key/value`.
///
/// Exactly one slash, always. The key is one of [`Key::ALL`] and the value is a
/// slug, so `audience/public`, `category/retrieval` and `tag/retrieval-budget`
/// are all names of the same shape and a name is a string a query can carry.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Debug, Serialize, Deserialize)]
pub struct Name {
    pub(crate) key: Key,
    pub(crate) value: String,
}

impl Name {
    /// The name of `value` under `key`.
    ///
    /// # Errors
    ///
    /// [`LabelError::InvalidName`] when `value` is not a slug: lowercase ASCII
    /// letters, digits and hyphens, at most 64 characters, with no leading or
    /// trailing hyphen.
    pub fn new(key: Key, value: impl Into<String>) -> Result<Self, LabelError> {
        let value = value.into();
        if !is_slug(&value) {
            return Err(LabelError::InvalidName {
                found: value,
                reason: "a value is lowercase ASCII letters, digits and hyphens, at most 64 \
                         characters, with no leading or trailing hyphen",
            });
        }
        Ok(Self { key, value })
    }

    /// Read a name of the form `key/value`.
    ///
    /// # Errors
    ///
    /// [`LabelError::InvalidName`] when the text is not exactly one `key/value`
    /// pair or the value is not a slug, and [`LabelError::UnknownKey`] when the
    /// key is not one of [`Key::ALL`].
    pub fn parse(text: &str) -> Result<Self, LabelError> {
        let Some((key, value)) = text.split_once('/') else {
            return Err(LabelError::InvalidName {
                found: text.to_owned(),
                reason: "a name is `key/value`",
            });
        };
        if value.contains('/') {
            return Err(LabelError::InvalidName {
                found: text.to_owned(),
                reason: "a name has exactly one slash",
            });
        }
        Self::new(Key::parse(key)?, value)
    }

    /// The key.
    #[must_use]
    pub const fn key(&self) -> Key {
        self.key
    }

    /// The value, which is a slug.
    #[must_use]
    pub fn value(&self) -> &str {
        &self.value
    }

    /// Which layer the term belongs to.
    #[must_use]
    pub const fn layer(&self) -> Layer {
        self.key.layer()
    }
}

impl fmt::Display for Name {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}/{}", self.key, self.value)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_eight_facets_are_the_protected_ones() {
        assert_eq!(Facet::ALL.len(), 8);
        let protected: Vec<&str> = Facet::ALL.iter().map(|facet| facet.tag()).collect();
        assert_eq!(
            protected,
            [
                "kind",
                "audience",
                "doc_status",
                "language",
                "project",
                "origin",
                "confidence",
                "state"
            ]
        );
        for facet in Facet::ALL {
            assert_eq!(
                Key::parse(facet.tag()).ok().map(Key::layer),
                Some(Layer::Core)
            );
            assert!(!Key::Facet(*facet).is_model_writable());
            // No curated key spells a facet, so the curated layer cannot be
            // widened into the core one by a name.
            assert_eq!(CuratedKey::from_tag(facet.tag()), None);
        }
    }

    #[test]
    fn the_four_curated_keys_are_model_writable() {
        assert_eq!(CuratedKey::ALL.len(), 4);
        for curated in CuratedKey::ALL {
            let key = Key::Curated(*curated);
            assert_eq!(key.layer(), Layer::Curated);
            assert!(key.is_model_writable());
        }
        assert!(Key::Tag.is_model_writable());
        assert_eq!(Key::ALL.len(), 13);
    }

    #[test]
    fn a_name_has_one_slash_and_a_slug_value() {
        assert_eq!(
            Name::parse("audience/public")
                .ok()
                .map(|name| name.to_string()),
            Some(String::from("audience/public"))
        );
        assert_eq!(
            Name::parse("tag/retrieval-budget")
                .ok()
                .map(|name| name.key()),
            Some(Key::Tag)
        );
        for bad in [
            "audience",
            "audience/",
            "audience/Public",
            "nope/x",
            "a/b/c",
        ] {
            assert!(Name::parse(bad).is_err(), "{bad} was accepted");
        }
    }

    #[test]
    fn slugify_folds_a_spelling_and_never_a_meaning() {
        assert_eq!(slugify("Read Model"), "read-model");
        assert_eq!(slugify("read_model"), "read-model");
        assert_eq!(slugify("  read   model  "), "read-model");
        assert_eq!(slugify("READ-MODEL"), "read-model");
        assert_eq!(slugify("read-model"), "read-model");
        assert_eq!(slugify("!!!"), "");
        assert_eq!(slugify("cafe au lait"), "cafe-au-lait");
        assert!(is_slug(&slugify("Read Model")));
    }

    #[test]
    fn a_slug_is_bounded() {
        assert!(is_slug(&"a".repeat(MAX_SLUG)));
        assert!(!is_slug(&"a".repeat(MAX_SLUG + 1)));
        assert!(!is_slug(""));
        assert!(!is_slug("-a"));
        assert!(!is_slug("a-"));
        assert!(slugify(&"a".repeat(MAX_SLUG * 2)).len() <= MAX_SLUG);
    }
}
