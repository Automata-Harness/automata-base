//! Pinned local embeddings and their cache.
//!
//! Two things live here, and they are deliberately separate:
//!
//! - [`model`] is a local embedding model with a pinned identity. It runs on the
//!   machine, reads no network, and is reproducible: the same text produces the
//!   same vector, bit for bit, on every run.
//! - [`cache`] stores vectors under a key of content and model identity. It
//!   never returns a vector from a different model version, and it never trusts
//!   a hash on its own: the content is kept beside the vector, so a hash
//!   collision is a miss rather than a wrong answer.
//!
//! # A cache is a cache only if it cannot change the answer
//!
//! The failure this module is built to make impossible is the quiet one: a
//! vector computed for one text or one model coming back for another. Every
//! answer is therefore keyed twice - by the *content* that was embedded and by
//! the *model identity* that embedded it - and the content itself is compared
//! on a hit. A path is never part of the key: a note that moved is the same
//! note, and a note that changed under the same path is not.
//!
//! # The model is pinned, and a change says so
//!
//! [`model::LOCAL_MODEL_ID`] and [`model::LOCAL_MODEL_VERSION`] name the
//! algorithm. A vector is only comparable with another vector of the same
//! identity, and [`cache::EmbeddingCache::switch_model`] drops every vector of
//! the old model and reports how many it dropped. Changing the embedding
//! algorithm without bumping the version is a bug the identity exists to make
//! visible.
//!
//! # There is no clock and no randomness here
//!
//! Eviction order is a counter, token hashing is FNV-1a, and the cache's map is
//! ordered. A replay of the same calls produces the same cache, byte for byte.

pub mod cache;
pub mod error;
pub mod model;

pub use cache::{
    BatchReport, CacheStats, ContentHash, EmbeddingCache, Evicted, HashFn, Insert, Lookup,
    ModelChange,
};
pub use error::EmbedError;
pub use model::{
    Embedding, LOCAL_DIMENSIONS, LOCAL_MODEL_ID, LOCAL_MODEL_VERSION, LocalEmbedder, ModelIdentity,
};
