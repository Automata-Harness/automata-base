//! The typed refusals the embedding model and its cache produce.
//!
//! Every variant names what was refused and which model was involved. A
//! refusal is never a bare string: the model identity is the one piece of
//! context a caller cannot reconstruct after the fact, because by then the
//! embedder that produced the vector is gone.
//!
//! `Display` and `Error` are written out rather than derived, following
//! `replen-graph` and `replen-index`: this crate carries no derive macro for seven
//! variants.

use core::fmt;

use crate::replen_embed::model::ModelIdentity;

/// Why an embedding was refused or a cache operation did not run.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum EmbedError {
    /// A model id is empty.
    EmptyModelId,
    /// A model id is too long or carries a character an id cannot.
    InvalidModelId {
        /// The id as written.
        id: String,
        /// Why it was refused, in one clause.
        reason: &'static str,
    },
    /// A model declares no dimension, so no vector can carry its identity.
    ZeroDimensions {
        /// The model id.
        id: String,
    },
    /// A model declares more dimensions than this build will allocate.
    TooManyDimensions {
        /// The model id.
        id: String,
        /// How many it declared.
        found: usize,
        /// The most a model may declare.
        max: usize,
    },
    /// A cache was asked to hold nothing, which is not a cache.
    ZeroCapacity,
    /// A vector was produced by a different model than the one requested.
    ///
    /// This is the refusal that keeps a warm cache from answering for a model
    /// it was not warmed for. The two identities are carried so the message can
    /// name both versions.
    ModelMismatch {
        /// The model the caller asked for.
        requested: ModelIdentity,
        /// The model that produced the vector.
        produced: ModelIdentity,
    },
    /// A vector's length does not match its model's dimension.
    DimensionMismatch {
        /// The model the vector claims.
        model: ModelIdentity,
        /// The dimension the model declares.
        expected: usize,
        /// The number of values the vector holds.
        found: usize,
    },
    /// A vector holds a value that is not finite.
    NonFinite {
        /// The model the vector claims.
        model: ModelIdentity,
        /// The index of the first non-finite value.
        at: usize,
    },
}

impl EmbedError {
    /// The family this refusal belongs to.
    ///
    /// `docs/errors.md` has no row for it yet: `R2.10` owns the taxonomy, and
    /// the boundary does not emit a code the document has not accepted. The
    /// spelling names the family that refused; it is not a documented code.
    #[must_use]
    pub const fn code(&self) -> &'static str {
        "embedding.invalid"
    }

    /// The error class. Every variant is terminal: the same input produces the
    /// same refusal.
    #[must_use]
    pub const fn class(&self) -> &'static str {
        "terminal"
    }
}

impl fmt::Display for EmbedError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::EmptyModelId => f.write_str("an embedding model needs a non-empty id"),
            Self::InvalidModelId { id, reason } => {
                write!(f, "`{id}` is not a model id: {reason}")
            }
            Self::ZeroDimensions { id } => write!(
                f,
                "model `{id}` declares no dimension, so no vector can carry its identity"
            ),
            Self::TooManyDimensions { id, found, max } => write!(
                f,
                "model `{id}` declares {found} dimensions; this build allocates at most {max}"
            ),
            Self::ZeroCapacity => {
                f.write_str("an embedding cache needs a capacity of at least one entry")
            }
            Self::ModelMismatch {
                requested,
                produced,
            } => write!(
                f,
                "the cache was asked for `{requested}` and the embedder produced `{produced}`: a \
                 vector is only comparable with a vector of the same model identity"
            ),
            Self::DimensionMismatch {
                model,
                expected,
                found,
            } => write!(
                f,
                "a vector for `{model}` holds {found} values; the model declares {expected}"
            ),
            Self::NonFinite { model, at } => write!(
                f,
                "a vector for `{model}` has a non-finite value at index {at}: a vector is a \
                 point, and an infinity is not a point"
            ),
        }
    }
}

impl std::error::Error for EmbedError {}
