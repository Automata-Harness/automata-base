//! The embedding cache: content keys, model identity beside every vector, a
//! bounded size, and an eviction that is stated rather than implied.
//!
//! # What makes the key sufficient
//!
//! A cache is a cache only if it cannot change an answer. Three things could
//! make this one wrong, and each is closed:
//!
//! - **The path.** A path is not part of the key and never was. The only input
//!   to [`EmbeddingCache::get_or_embed`] is the text, so a note that moved is a
//!   hit and a file rewritten under the same name is a miss. An index that
//!   keyed on `(path, mtime)` would fail both ways.
//! - **The hash.** [`ContentHash`] is FNV-1a, which is fast and is *not*
//!   collision-free. So the hash is an index and not the truth: every slot keeps
//!   its content, and a hit compares the content. Two different texts that hash
//!   to the same value occupy two slots and never share a vector. The test
//!   `cache_two_texts_cannot_share_a_slot_through_a_hash_collision` forces the
//!   collision, which is the only way to prove it.
//! - **The model.** [`ModelIdentity`] is part of the key, and a vector's model
//!   is checked on the way in and on the way out. [`EmbeddingCache::switch_model`]
//!   drops every vector of another model and reports what it dropped, so a
//!   model change is an invalidation rather than a silent cross-version hit.
//!
//! # Bounded, and how it evicts
//!
//! The capacity is the number of *slots*, not of buckets: two texts that share a
//! hash are two slots. When a slot is added over the capacity, the least
//! recently used slot is removed - least recent by a monotonic counter that only
//! `get` and `insert` advance. Ties go to the slot that comes first in (model,
//! hash) order, and within one bucket to the slot inserted first, so two runs
//! that make the same calls evict the same slot.
//!
//! # No clock
//!
//! The recency counter is an integer the cache owns. A replay of the same calls
//! produces the same contents and the same eviction order.

use core::fmt;
use std::collections::BTreeMap;

use crate::replen_embed::error::EmbedError;
use crate::replen_embed::model::{Embedding, ModelIdentity};

/// The hash of a text, used as the cache's index.
pub type ContentHash = u64;

/// The function that hashes a text. A test replaces it to force a collision.
pub type HashFn = fn(&str) -> ContentHash;

/// The default number of slots a cache holds.
pub const DEFAULT_CAPACITY: usize = 1024;

/// One keyed slot of the cache.
#[derive(Clone, PartialEq, Debug)]
struct Slot {
    /// The text that was embedded. Kept because the hash is not trusted: a hit
    /// compares this, so a collision is a miss, not a wrong vector.
    content: String,
    embedding: Embedding,
    stamp: u64,
}

/// What a key is: the model and the hash. The content is inside the slot.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Debug)]
struct CacheKey {
    model: ModelIdentity,
    hash: ContentHash,
}

/// How a cache has been used.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct CacheStats {
    /// Lookups that found their content.
    pub hits: usize,
    /// Lookups that did not.
    pub misses: usize,
    /// Slots removed because the cache was full.
    pub evictions: usize,
    /// Times the active model changed.
    pub invalidations: usize,
    /// Slots dropped because their model was replaced.
    pub invalidated_entries: usize,
}

/// A model change the cache observed.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct ModelChange {
    from: ModelIdentity,
    to: ModelIdentity,
    removed: usize,
}

impl ModelChange {
    /// The model the cache held.
    #[must_use]
    pub const fn from(&self) -> &ModelIdentity {
        &self.from
    }

    /// The model the cache now holds.
    #[must_use]
    pub const fn to(&self) -> &ModelIdentity {
        &self.to
    }

    /// How many vectors were dropped.
    #[must_use]
    pub const fn removed(&self) -> usize {
        self.removed
    }
}

impl fmt::Display for ModelChange {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "the embedding model changed from `{}` to `{}`; {} cached vector(s) dropped, \
             so no vector is served from the old model",
            self.from, self.to, self.removed
        )
    }
}

/// What one `get_or_embed` did.
#[derive(Clone, PartialEq, Debug)]
pub struct Lookup {
    embedding: Embedding,
    hit: bool,
    change: Option<ModelChange>,
}

impl Lookup {
    /// The vector, with its model identity.
    #[must_use]
    pub const fn embedding(&self) -> &Embedding {
        &self.embedding
    }

    /// Whether the vector came from the cache.
    #[must_use]
    pub const fn hit(&self) -> bool {
        self.hit
    }

    /// The model change this lookup caused, when it caused one.
    #[must_use]
    pub const fn change(&self) -> Option<&ModelChange> {
        self.change.as_ref()
    }
}

/// What one insertion did.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Evicted {
    model: ModelIdentity,
    content_hash: ContentHash,
    content_len: usize,
}

impl Evicted {
    /// The model the evicted vector belonged to.
    #[must_use]
    pub const fn model(&self) -> &ModelIdentity {
        &self.model
    }

    /// The hash of the evicted content.
    #[must_use]
    pub const fn content_hash(&self) -> ContentHash {
        self.content_hash
    }

    /// How long the evicted content was, in bytes.
    #[must_use]
    pub const fn content_len(&self) -> usize {
        self.content_len
    }
}

/// The result of inserting one vector.
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct Insert {
    evicted: Option<Evicted>,
}

impl Insert {
    /// The slot this insertion displaced, when the cache was full.
    #[must_use]
    pub const fn evicted(&self) -> Option<&Evicted> {
        self.evicted.as_ref()
    }
}

/// What a batch of documents did.
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct BatchReport {
    /// How many texts were requested.
    pub requested: usize,
    /// How many were embedded.
    pub embedded: usize,
    /// How many were served from the cache.
    pub reused: usize,
    /// How many insertions displaced another slot.
    pub evicted: usize,
    /// The model change, when the batch caused one.
    pub model_changed: Option<ModelChange>,
}

impl BatchReport {
    /// Whether every requested text was served from the cache.
    #[must_use]
    pub const fn all_reused(&self) -> bool {
        self.requested == self.reused
    }
}

/// A content-addressed cache of embeddings.
#[derive(Clone, Debug)]
pub struct EmbeddingCache {
    capacity: usize,
    hash: HashFn,
    current: Option<ModelIdentity>,
    buckets: BTreeMap<CacheKey, Vec<Slot>>,
    count: usize,
    clock: u64,
    stats: CacheStats,
}

impl EmbeddingCache {
    /// A cache of `capacity` slots, hashing content with FNV-1a.
    ///
    /// # Errors
    ///
    /// [`EmbedError::ZeroCapacity`] when `capacity` is zero.
    pub fn new(capacity: usize) -> Result<Self, EmbedError> {
        Self::with_hasher(capacity, content_hash)
    }

    /// A cache with a caller-supplied hash, for a test that has to force a
    /// collision.
    ///
    /// The hash is an index only; a hit still compares the content, so a bad
    /// hash costs a lookup and never a wrong vector.
    ///
    /// # Errors
    ///
    /// [`EmbedError::ZeroCapacity`] when `capacity` is zero.
    pub fn with_hasher(capacity: usize, hash: HashFn) -> Result<Self, EmbedError> {
        if capacity == 0 {
            return Err(EmbedError::ZeroCapacity);
        }
        Ok(Self {
            capacity,
            hash,
            current: None,
            buckets: BTreeMap::new(),
            count: 0,
            clock: 0,
            stats: CacheStats::default(),
        })
    }

    /// How many slots the cache can hold.
    #[must_use]
    pub const fn capacity(&self) -> usize {
        self.capacity
    }

    /// Raise the capacity to at least `capacity` slots, keeping every slot.
    ///
    /// A batch may be larger than the cache was built for, and a batch that
    /// evicted one of its own vectors could not read it back after the pass.
    /// The caller reserves the size of the document set before
    /// [`EmbeddingCache::embed_all`]. Capacity only ever grows here: a smaller
    /// index does not discard a vector that a later refresh could reuse.
    pub fn reserve(&mut self, capacity: usize) {
        self.capacity = self.capacity.max(capacity);
    }

    /// How many slots the cache holds.
    #[must_use]
    pub const fn len(&self) -> usize {
        self.count
    }

    /// Whether the cache holds no slot.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.count == 0
    }

    /// The model whose vectors the cache currently holds.
    #[must_use]
    pub const fn model(&self) -> Option<&ModelIdentity> {
        self.current.as_ref()
    }

    /// How the cache has been used.
    #[must_use]
    pub const fn stats(&self) -> CacheStats {
        self.stats
    }

    /// The vector for `text` under `model`, when a slot holds exactly that
    /// content and model.
    ///
    /// A hit advances the slot's recency. A lookup under a different model than
    /// the cache holds is a miss, not a hit: the key includes the model, so the
    /// bucket cannot be found.
    pub fn get(&mut self, model: &ModelIdentity, text: &str) -> Option<Embedding> {
        let hash = (self.hash)(text);
        let key = CacheKey {
            model: model.clone(),
            hash,
        };
        self.clock = self.clock.saturating_add(1);
        if let Some(slots) = self.buckets.get_mut(&key)
            && let Some(slot) = slots.iter_mut().find(|slot| slot.content == text)
        {
            slot.stamp = self.clock;
            self.stats.hits += 1;
            return Some(slot.embedding.clone());
        }
        self.stats.misses += 1;
        None
    }

    /// Store `embedding` under `text`.
    ///
    /// The vector must belong to the cache's active model. The first insertion
    /// fixes the model; a later vector from another model is refused rather
    /// than stored, because a cache that mixes identities has no key it can
    /// trust.
    ///
    /// # Errors
    ///
    /// [`EmbedError::ModelMismatch`] when the cache already holds vectors of a
    /// model other than `embedding`'s.
    pub fn insert(&mut self, text: &str, embedding: Embedding) -> Result<Insert, EmbedError> {
        match &self.current {
            Some(current) if current != embedding.model() => {
                return Err(EmbedError::ModelMismatch {
                    requested: current.clone(),
                    produced: embedding.model().clone(),
                });
            }
            Some(_) => {}
            None => {
                self.current = Some(embedding.model().clone());
            }
        }
        let hash = (self.hash)(text);
        let key = CacheKey {
            model: embedding.model().clone(),
            hash,
        };
        self.clock = self.clock.saturating_add(1);
        if let Some(slots) = self.buckets.get_mut(&key)
            && let Some(slot) = slots.iter_mut().find(|slot| slot.content == text)
        {
            // The same content embedded again replaces the vector and keeps one
            // slot: an idempotent insert is not a leak.
            slot.embedding = embedding;
            slot.stamp = self.clock;
            return Ok(Insert::default());
        }
        self.buckets.entry(key).or_default().push(Slot {
            content: text.to_owned(),
            embedding,
            stamp: self.clock,
        });
        self.count += 1;
        let evicted = if self.count > self.capacity {
            self.evict_one()
        } else {
            None
        };
        Ok(Insert { evicted })
    }

    /// Make `model` the active model, dropping every vector of another model.
    ///
    /// Returns what was dropped, or `None` when there was nothing to do. The
    /// first call only records the model: nothing was held, so nothing was
    /// invalidated.
    pub fn switch_model(&mut self, model: &ModelIdentity) -> Option<ModelChange> {
        match &self.current {
            Some(current) if current == model => None,
            Some(current) => {
                let from = current.clone();
                let mut removed = 0;
                self.buckets.retain(|key, slots| {
                    let keep = &key.model == model;
                    if !keep {
                        removed += slots.len();
                    }
                    keep
                });
                self.count = self.count.saturating_sub(removed);
                self.stats.invalidations += 1;
                self.stats.invalidated_entries += removed;
                self.current = Some(model.clone());
                Some(ModelChange {
                    from,
                    to: model.clone(),
                    removed,
                })
            }
            None => {
                self.current = Some(model.clone());
                None
            }
        }
    }

    /// The vector for `text`, computed by `embed` on a miss.
    ///
    /// A model change is applied first, so the vector returned always belongs
    /// to `model` and the change is reported on the result.
    ///
    /// # Errors
    ///
    /// The `embed` closure's error unchanged, and [`EmbedError::ModelMismatch`]
    /// when the vector it returns belongs to another model than `model`.
    pub fn get_or_embed<F>(
        &mut self,
        model: &ModelIdentity,
        text: &str,
        embed: F,
    ) -> Result<Lookup, EmbedError>
    where
        F: FnOnce(&str) -> Result<Embedding, EmbedError>,
    {
        let change = self.switch_model(model);
        if let Some(embedding) = self.get(model, text) {
            return Ok(Lookup {
                embedding,
                hit: true,
                change,
            });
        }
        let embedding = embed(text)?;
        if embedding.model() != model {
            return Err(EmbedError::ModelMismatch {
                requested: model.clone(),
                produced: embedding.model().clone(),
            });
        }
        self.insert(text, embedding.clone())?;
        Ok(Lookup {
            embedding,
            hit: false,
            change,
        })
    }

    /// Embed a batch, reusing every text the cache already holds.
    ///
    /// This is what makes a reindex incremental: an unchanged label or note has
    /// the same content and is served from the cache, and only a changed one
    /// reaches the embedder. The label router's `refresh` is the caller: it
    /// passes the whole palette on every pass and keeps the vectors whose text
    /// did not change, so a reordered registry is a full reuse. A removed
    /// document is not a cache event - its slot stays until eviction - because
    /// the cache is content-addressed and does not own the document set.
    ///
    /// # Errors
    ///
    /// The `embed` closure's error unchanged, and [`EmbedError::ModelMismatch`]
    /// when a vector belongs to another model than `model`.
    pub fn embed_all<'a, I, F>(
        &mut self,
        model: &ModelIdentity,
        texts: I,
        mut embed: F,
    ) -> Result<BatchReport, EmbedError>
    where
        I: IntoIterator<Item = &'a str>,
        F: FnMut(&str) -> Result<Embedding, EmbedError>,
    {
        let model_changed = self.switch_model(model);
        let mut report = BatchReport {
            model_changed,
            ..BatchReport::default()
        };
        for text in texts {
            report.requested += 1;
            if self.get(model, text).is_some() {
                report.reused += 1;
                continue;
            }
            let embedding = embed(text)?;
            if embedding.model() != model {
                return Err(EmbedError::ModelMismatch {
                    requested: model.clone(),
                    produced: embedding.model().clone(),
                });
            }
            if self.insert(text, embedding)?.evicted().is_some() {
                report.evicted += 1;
            }
            report.embedded += 1;
        }
        Ok(report)
    }

    /// Remove the least recently used slot.
    ///
    /// The first slot in (model, hash) order wins a tie, and within one bucket
    /// the first stored slot wins, so the choice is a function of the cache's
    /// contents and not of a hash map's mood.
    fn evict_one(&mut self) -> Option<Evicted> {
        let mut victim: Option<(CacheKey, usize, u64)> = None;
        for (key, slots) in &self.buckets {
            for (index, slot) in slots.iter().enumerate() {
                let better = match &victim {
                    Some((_, _, stamp)) => slot.stamp < *stamp,
                    None => true,
                };
                if better {
                    victim = Some((key.clone(), index, slot.stamp));
                }
            }
        }
        let (key, index, _) = victim?;
        let slots = self.buckets.get_mut(&key)?;
        let slot = slots.remove(index);
        if slots.is_empty() {
            self.buckets.remove(&key);
        }
        self.count -= 1;
        self.stats.evictions += 1;
        Some(Evicted {
            model: key.model,
            content_hash: key.hash,
            content_len: slot.content.len(),
        })
    }
}

/// Two caches are equal when they hold the same slots under the same model and
/// capacity, with the same usage counters.
///
/// The hash function is deliberately not compared: it is an index, and two
/// hashers over the same slots answer the same lookups. Comparing function
/// pointers would be comparing addresses, which is not a property of the cache.
impl PartialEq for EmbeddingCache {
    fn eq(&self, other: &Self) -> bool {
        self.capacity == other.capacity
            && self.current == other.current
            && self.buckets == other.buckets
            && self.count == other.count
            && self.clock == other.clock
            && self.stats == other.stats
    }
}

/// The cache the router holds: [`DEFAULT_CAPACITY`] slots, FNV-1a content keys.
impl Default for EmbeddingCache {
    fn default() -> Self {
        Self {
            capacity: DEFAULT_CAPACITY,
            hash: content_hash,
            current: None,
            buckets: BTreeMap::new(),
            count: 0,
            clock: 0,
            stats: CacheStats::default(),
        }
    }
}

/// FNV-1a: the cache's index hash.
///
/// It is not a cryptographic digest, and it does not have to be. A collision is
/// resolved by comparing the content, so the worst a collision costs is one
/// bucket with two slots in it.
#[must_use]
pub fn content_hash(text: &str) -> ContentHash {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in text.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::replen_embed::model::{
        LOCAL_DIMENSIONS, LOCAL_MODEL_ID, LOCAL_MODEL_VERSION, LocalEmbedder,
    };

    fn v2() -> Result<ModelIdentity, EmbedError> {
        ModelIdentity::new(LOCAL_MODEL_ID, LOCAL_MODEL_VERSION + 1, LOCAL_DIMENSIONS)
    }

    fn vector(model: &ModelIdentity, seed: f32) -> Result<Embedding, EmbedError> {
        Embedding::new(model.clone(), vec![seed; model.dimensions()])
    }

    /// A counting embedder: the test can see whether a hit reached the model.
    fn counted<'a>(
        model: &ModelIdentity,
        calls: &'a mut usize,
    ) -> impl FnMut(&str) -> Result<Embedding, EmbedError> + 'a {
        let model = model.clone();
        move |_text| {
            *calls += 1;
            vector(&model, 1.0)
        }
    }

    #[test]
    fn cache_a_warm_hit_never_calls_the_embedder() -> Result<(), EmbedError> {
        let model = ModelIdentity::local();
        let mut cache = EmbeddingCache::new(4)?;
        let mut calls = 0;
        let first = cache.get_or_embed(&model, "a label", counted(&model, &mut calls))?;
        assert!(!first.hit());
        assert_eq!(calls, 1);

        let second = cache.get_or_embed(&model, "a label", counted(&model, &mut calls))?;
        assert!(second.hit(), "the second lookup was a miss");
        assert_eq!(calls, 1, "a warm hit reached the embedder");
        assert_eq!(first.embedding(), second.embedding());
        assert_eq!(cache.stats().hits, 1);
        assert_eq!(cache.stats().misses, 1);
        Ok(())
    }

    #[test]
    fn cache_distinct_contents_are_distinct_slots() -> Result<(), EmbedError> {
        let model = ModelIdentity::local();
        let mut cache = EmbeddingCache::new(8)?;
        // The same length, the same prefix, one character apart: the kind of
        // pair a path- or size-keyed cache would confuse.
        cache.insert("alpha", vector(&model, 1.0)?)?;
        cache.insert("alphb", vector(&model, 2.0)?)?;
        assert_eq!(cache.len(), 2);
        let first = cache.get(&model, "alpha");
        let second = cache.get(&model, "alphb");
        assert_ne!(first, second, "two contents shared one vector");
        Ok(())
    }

    #[test]
    fn cache_equal_contents_share_one_slot() -> Result<(), EmbedError> {
        let model = ModelIdentity::local();
        let mut cache = EmbeddingCache::new(8)?;
        cache.insert("the same text", vector(&model, 1.0)?)?;
        cache.insert("the same text", vector(&model, 1.0)?)?;
        assert_eq!(cache.len(), 1, "an idempotent insert leaked a slot");
        Ok(())
    }

    #[test]
    fn cache_two_texts_cannot_share_a_slot_through_a_hash_collision() -> Result<(), EmbedError> {
        // The hash is forced to one value, so the hash alone cannot tell the
        // two texts apart. If the cache trusted it, the second lookup would
        // return the first text's vector; the content is what decides.
        let model = ModelIdentity::local();
        let mut cache = EmbeddingCache::with_hasher(4, |_| 7)?;
        cache.insert("alpha", vector(&model, 1.0)?)?;
        assert_eq!(cache.len(), 1);

        let beta = cache.get(&model, "beta");
        assert!(
            beta.is_none(),
            "a colliding hash served a vector for another text"
        );
        cache.insert("beta", vector(&model, 2.0)?)?;
        assert_eq!(cache.len(), 2, "a colliding hash merged two slots");
        assert_eq!(cache.get(&model, "alpha").map(|e| e.vector()[0]), Some(1.0));
        assert_eq!(cache.get(&model, "beta").map(|e| e.vector()[0]), Some(2.0));
        Ok(())
    }

    #[test]
    fn cache_a_model_change_invalidates_and_reports() -> Result<(), EmbedError> {
        let first = ModelIdentity::local();
        let second = v2()?;
        let mut cache = EmbeddingCache::new(4)?;
        let mut calls = 0;
        cache.get_or_embed(&first, "a label", counted(&first, &mut calls))?;
        assert_eq!(cache.len(), 1);

        let lookup = cache.get_or_embed(&second, "a label", counted(&second, &mut calls))?;
        assert!(!lookup.hit(), "the vector of another model was a hit");
        assert_ne!(lookup.embedding().model(), &first);
        let Some(change) = lookup.change() else {
            panic!("a model change was not reported to the caller");
        };
        assert_eq!(change.from(), &first);
        assert_eq!(change.to(), &second);
        assert_eq!(change.removed(), 1);
        let message = change.to_string();
        assert!(message.contains(&first.to_string()));
        assert!(message.contains(&second.to_string()));
        assert_eq!(cache.stats().invalidated_entries, 1);
        // Nothing survives under the old model, so the old lookup is a miss
        // rather than a stale hit.
        assert!(cache.get(&first, "a label").is_none());
        Ok(())
    }

    #[test]
    fn cache_the_key_includes_the_model_identity_not_just_the_content() -> Result<(), EmbedError> {
        // The failure this closes is a model swap serving a stale vector: if
        // the key were the content hash alone, the same text under two models
        // would be one slot, and the second model would read a vector from a
        // space it does not share. The lookup below is the proof, and it does
        // not go through `switch_model`: a `get` under another identity misses
        // while the slot is still held under the first, so the miss is the key
        // and not an eviction.
        let first = ModelIdentity::local();
        let second = v2()?;
        let mut cache = EmbeddingCache::new(4)?;
        cache.insert("a label", vector(&first, 1.0)?)?;

        let key = |model: &ModelIdentity| CacheKey {
            model: model.clone(),
            hash: content_hash("a label"),
        };
        assert_ne!(
            key(&first),
            key(&second),
            "two models share a cache key for one text"
        );

        assert!(
            cache.get(&second, "a label").is_none(),
            "the cache served a vector to a model that did not produce it"
        );
        assert_eq!(
            cache
                .get(&first, "a label")
                .map(|embedding| embedding.vector()[0]),
            Some(1.0),
            "the miss above was an eviction, not the key"
        );
        assert_eq!(cache.len(), 1);
        assert_eq!(cache.stats().misses, 1);
        assert_eq!(cache.stats().hits, 1);
        Ok(())
    }

    #[test]
    fn cache_never_serves_a_vector_from_another_model_version() -> Result<(), EmbedError> {
        let first = ModelIdentity::local();
        let second = v2()?;
        let mut cache = EmbeddingCache::new(4)?;
        cache.insert("a label", vector(&first, 1.0)?)?;

        // Asking under the new version is a miss, and the returned vector
        // carries the requested identity.
        let mut calls = 0;
        let lookup = cache.get_or_embed(&second, "a label", counted(&second, &mut calls))?;
        assert!(!lookup.hit());
        assert_eq!(lookup.embedding().model(), &second);
        assert_eq!(calls, 1);

        // An insertion from the old model is refused by name rather than
        // stored beside the new one.
        let error = cache.insert("a label", vector(&first, 1.0)?);
        assert!(
            matches!(
                &error,
                Err(EmbedError::ModelMismatch {
                    requested,
                    produced,
                }) if requested == &second && produced == &first
            ),
            "an old-model insert was not refused: {error:?}"
        );
        Ok(())
    }

    #[test]
    fn cache_is_bounded_and_evicts_the_least_recently_used() -> Result<(), EmbedError> {
        let model = ModelIdentity::local();
        let mut cache = EmbeddingCache::new(2)?;
        cache.insert("alpha", vector(&model, 1.0)?)?;
        cache.insert("beta", vector(&model, 2.0)?)?;
        // Touch alpha so beta becomes the least recently used.
        assert!(cache.get(&model, "alpha").is_some());

        let insert = cache.insert("gamma", vector(&model, 3.0)?)?;
        let Some(evicted) = insert.evicted() else {
            panic!("a full cache inserted over its capacity without evicting");
        };
        assert_eq!(evicted.content_len(), "beta".len());
        assert_eq!(cache.len(), 2);
        assert_eq!(cache.stats().evictions, 1);
        assert!(cache.get(&model, "alpha").is_some());
        assert!(cache.get(&model, "beta").is_none());
        assert!(cache.get(&model, "gamma").is_some());
        Ok(())
    }

    #[test]
    fn cache_a_reindex_reembeds_only_changed_documents() -> Result<(), EmbedError> {
        let model = ModelIdentity::local();
        let mut cache = EmbeddingCache::new(8)?;
        let mut calls = 0;
        let unchanged = ["the first label", "the second label", "the third label"];

        let first = cache.embed_all(&model, unchanged, counted(&model, &mut calls))?;
        assert_eq!(first.requested, 3);
        assert_eq!(first.embedded, 3);
        assert_eq!(first.reused, 0);
        assert_eq!(calls, 3);

        let second = cache.embed_all(&model, unchanged, counted(&model, &mut calls))?;
        assert!(second.all_reused(), "an unchanged reindex re-embedded");
        assert_eq!(second.embedded, 0);
        assert_eq!(calls, 3);

        let changed = [
            "the first label",
            "the second label, edited",
            "the third label",
        ];
        let third = cache.embed_all(&model, changed, counted(&model, &mut calls))?;
        assert_eq!(third.requested, 3);
        assert_eq!(third.embedded, 1, "a reindex embedded more than the change");
        assert_eq!(third.reused, 2);
        assert_eq!(calls, 4);
        Ok(())
    }

    #[test]
    fn cache_a_batch_reports_the_model_change_it_caused() -> Result<(), EmbedError> {
        let first = ModelIdentity::local();
        let second = v2()?;
        let mut cache = EmbeddingCache::new(8)?;
        let mut calls = 0;
        cache.embed_all(&first, ["a label"], counted(&first, &mut calls))?;
        let report = cache.embed_all(&second, ["a label"], counted(&second, &mut calls))?;
        let Some(change) = report.model_changed.as_ref() else {
            panic!("a batch that replaced the model did not report the change");
        };
        assert_eq!(change.removed(), 1);
        assert_eq!(report.embedded, 1);
        assert_eq!(report.reused, 0);
        Ok(())
    }

    #[test]
    fn cache_capacity_zero_is_refused() {
        assert!(matches!(
            EmbeddingCache::new(0),
            Err(EmbedError::ZeroCapacity)
        ));
    }

    #[test]
    fn cache_reserve_only_grows_the_capacity() -> Result<(), EmbedError> {
        let model = ModelIdentity::local();
        let mut cache = EmbeddingCache::new(2)?;
        cache.reserve(5);
        assert_eq!(cache.capacity(), 5);
        cache.reserve(3);
        assert_eq!(cache.capacity(), 5, "a reserve shrank the cache");
        for text in ["alpha", "beta", "gamma", "delta", "epsilon"] {
            cache.insert(text, vector(&model, 1.0)?)?;
        }
        // The five inserts fit because the reserve happened before them; a
        // capacity of two would have evicted the first three.
        assert_eq!(cache.len(), 5);
        assert!(cache.get(&model, "alpha").is_some());
        Ok(())
    }

    #[test]
    fn cache_default_holds_a_whole_small_index() {
        let cache = EmbeddingCache::default();
        assert_eq!(cache.capacity(), DEFAULT_CAPACITY);
        assert!(cache.is_empty());
        assert!(cache.model().is_none());
    }

    #[test]
    fn cache_content_hash_is_stable_and_distinguishes_edits() {
        assert_eq!(content_hash("a label"), content_hash("a label"));
        assert_ne!(content_hash("a label"), content_hash("a labe"));
        assert_ne!(content_hash(""), content_hash(" "));
    }

    #[test]
    fn a_local_embedding_can_be_cached_and_read_back() -> Result<(), EmbedError> {
        let embedder = LocalEmbedder::pinned();
        let model = embedder.model().clone();
        let mut cache = EmbeddingCache::new(4)?;
        let first =
            cache.get_or_embed(&model, "the label registry", |text| embedder.embed(text))?;
        let second =
            cache.get_or_embed(&model, "the label registry", |text| embedder.embed(text))?;
        assert!(second.hit());
        assert_eq!(first.embedding(), second.embedding());
        Ok(())
    }
}
