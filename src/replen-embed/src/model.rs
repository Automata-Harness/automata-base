//! A local embedding model, pinned by identity, and the vector it produces.
//!
//! # Why the identity is three fields, not a name
//!
//! A vector is only meaningful next to the model that produced it. Two models
//! with the same name and different versions produce incompatible spaces; two
//! models with the same name and version and different dimensions produce
//! vectors that cannot even be compared index by index. [`ModelIdentity`]
//! therefore carries the id, the version *and* the dimension, and equality is
//! equality of all three.
//!
//! # The local model
//!
//! [`LocalEmbedder`] is a feature-hashing model: tokens and their character
//! trigrams are hashed into a fixed number of dimensions with a signed
//! contribution, then the vector is L2-normalised. It has no parameters that a
//! run could change, no state, and no network. It is not a transformer, and it
//! does not claim to be: it is the cheap, deterministic signal that makes the
//! router's second leg testable, and a heavier local model replaces it by
//! changing [`LOCAL_MODEL_ID`] and [`LOCAL_MODEL_VERSION`] in a reviewed diff,
//! which invalidates every cached vector by construction.
//!
//! The token hash is FNV-1a. A collision moves one token's contribution to
//! another bucket, which changes the vector slightly; it cannot confuse the
//! cache, because the cache keys on the content and checks it, not on a hash of
//! the vector.
//!
//! # What the model cannot do
//!
//! It cannot read a file, call a provider, or look at the clock. The embedding
//! of `text` is a pure function of `text` and the identity.

use core::fmt;

use crate::replen_embed::error::EmbedError;

/// The id of the local hashing model shipped with this build.
pub const LOCAL_MODEL_ID: &str = "replen-local-hash";

/// The version of the local hashing algorithm.
///
/// Bumping this is how a change to the tokenisation or the hashing is declared.
/// A vector computed under one version is never compared with a vector computed
/// under another: the cache drops the old ones and says how many.
pub const LOCAL_MODEL_VERSION: u32 = 1;

/// How many dimensions the local model produces.
pub const LOCAL_DIMENSIONS: usize = 256;

/// The longest model id, in bytes.
pub const MAX_MODEL_ID: usize = 64;

/// The most dimensions this build will allocate for one model.
///
/// A bound rather than a suggestion: a vector of a hundred million floats is a
/// typo, and allocating it would take the process down before any check ran.
pub const MAX_DIMENSIONS: usize = 8192;

/// The identity of an embedding model: id, version and dimension.
///
/// Ordered so a cache can use it as a map key and a test can compare two
/// identities exactly. The fields are private, and an identity built from text
/// is validated by [`ModelIdentity::new`]; the pinned local identity is a
/// constant whose three fields are fixed in this file.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub struct ModelIdentity {
    id: String,
    version: u32,
    dimensions: usize,
}

impl ModelIdentity {
    /// The identity of a model, with its id validated.
    ///
    /// # Errors
    ///
    /// [`EmbedError::EmptyModelId`] for a blank id,
    /// [`EmbedError::InvalidModelId`] for one longer than 64 bytes or carrying
    /// a byte outside ASCII letters, digits, `-`, `_` and `.`,
    /// [`EmbedError::ZeroDimensions`] for zero dimensions, and
    /// [`EmbedError::TooManyDimensions`] above [`MAX_DIMENSIONS`].
    pub fn new(id: impl Into<String>, version: u32, dimensions: usize) -> Result<Self, EmbedError> {
        let id = id.into();
        if id.trim().is_empty() {
            return Err(EmbedError::EmptyModelId);
        }
        if id.len() > MAX_MODEL_ID {
            return Err(EmbedError::InvalidModelId {
                id,
                reason: "a model id is at most 64 bytes",
            });
        }
        if !id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
        {
            return Err(EmbedError::InvalidModelId {
                id,
                reason: "a model id is ASCII letters, digits, `-`, `_` and `.`",
            });
        }
        if dimensions == 0 {
            return Err(EmbedError::ZeroDimensions { id });
        }
        if dimensions > MAX_DIMENSIONS {
            return Err(EmbedError::TooManyDimensions {
                id,
                found: dimensions,
                max: MAX_DIMENSIONS,
            });
        }
        Ok(Self {
            id,
            version,
            dimensions,
        })
    }

    /// The identity of the pinned local model.
    #[must_use]
    pub fn local() -> Self {
        Self {
            id: String::from(LOCAL_MODEL_ID),
            version: LOCAL_MODEL_VERSION,
            dimensions: LOCAL_DIMENSIONS,
        }
    }

    /// The model id.
    #[must_use]
    pub fn id(&self) -> &str {
        &self.id
    }

    /// The model version.
    #[must_use]
    pub const fn version(&self) -> u32 {
        self.version
    }

    /// The number of values in a vector this model produces.
    #[must_use]
    pub const fn dimensions(&self) -> usize {
        self.dimensions
    }

    /// The identity as one string, `id@version/dimension`, for a log or a diff.
    #[must_use]
    pub fn fingerprint(&self) -> String {
        format!("{}@{}/{}", self.id, self.version, self.dimensions)
    }
}

impl fmt::Display for ModelIdentity {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}@{}/{}", self.id, self.version, self.dimensions)
    }
}

/// A vector and the model that produced it.
///
/// The identity travels with the vector because a vector on its own is not
/// comparable: it could be from any model, and a cosine against a vector from
/// another space is a number with no meaning.
#[derive(Clone, PartialEq, Debug)]
pub struct Embedding {
    model: ModelIdentity,
    vector: Vec<f32>,
}

impl Embedding {
    /// A vector for `model`, checked against the model's dimension.
    ///
    /// # Errors
    ///
    /// [`EmbedError::DimensionMismatch`] when the vector's length is not the
    /// model's dimension, and [`EmbedError::NonFinite`] at the index of the
    /// first NaN or infinite value.
    pub fn new(model: ModelIdentity, vector: Vec<f32>) -> Result<Self, EmbedError> {
        if vector.len() != model.dimensions() {
            let expected = model.dimensions();
            return Err(EmbedError::DimensionMismatch {
                model,
                expected,
                found: vector.len(),
            });
        }
        if let Some(at) = vector.iter().position(|value| !value.is_finite()) {
            return Err(EmbedError::NonFinite { model, at });
        }
        Ok(Self { model, vector })
    }

    /// The model that produced the vector.
    #[must_use]
    pub const fn model(&self) -> &ModelIdentity {
        &self.model
    }

    /// The vector.
    #[must_use]
    pub fn vector(&self) -> &[f32] {
        &self.vector
    }

    /// The vector, consuming the embedding.
    #[must_use]
    pub fn into_vector(self) -> Vec<f32> {
        self.vector
    }

    /// Cosine similarity with `other`, which must be of the same model.
    ///
    /// A zero vector has no direction, so its similarity is defined as zero
    /// rather than as a division by zero. The model comparison is the point:
    /// two vectors of different models are refused even when their lengths
    /// happen to agree.
    ///
    /// # Errors
    ///
    /// [`EmbedError::ModelMismatch`] when the two vectors belong to different
    /// models, and [`EmbedError::DimensionMismatch`] when their lengths differ.
    pub fn cosine(&self, other: &Self) -> Result<f64, EmbedError> {
        if self.model != other.model {
            return Err(EmbedError::ModelMismatch {
                requested: self.model.clone(),
                produced: other.model.clone(),
            });
        }
        if self.vector.len() != other.vector.len() {
            return Err(EmbedError::DimensionMismatch {
                model: self.model.clone(),
                expected: self.vector.len(),
                found: other.vector.len(),
            });
        }
        let mut dot = 0.0f64;
        let mut left = 0.0f64;
        let mut right = 0.0f64;
        for (a, b) in self.vector.iter().zip(&other.vector) {
            let a = f64::from(*a);
            let b = f64::from(*b);
            dot = a.mul_add(b, dot);
            left = a.mul_add(a, left);
            right = b.mul_add(b, right);
        }
        if left == 0.0 || right == 0.0 {
            return Ok(0.0);
        }
        Ok(dot / (left.sqrt() * right.sqrt()))
    }
}

/// The local feature-hashing embedder.
///
/// One field, no state, and a pure `embed`. An instance can be cloned cheaply
/// and shared; two embeddings of the same text under the same identity are
/// equal.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct LocalEmbedder {
    model: ModelIdentity,
}

impl LocalEmbedder {
    /// The pinned local model.
    #[must_use]
    pub fn pinned() -> Self {
        Self {
            model: ModelIdentity::local(),
        }
    }

    /// The same algorithm under another identity, for a test that has to
    /// simulate a model change without editing the pinned constants.
    #[must_use]
    pub const fn with_model(model: ModelIdentity) -> Self {
        Self { model }
    }

    /// The identity this instance embeds under.
    #[must_use]
    pub const fn model(&self) -> &ModelIdentity {
        &self.model
    }

    /// Embed `text`.
    ///
    /// Deterministic: lowercased alphanumeric tokens are hashed into the
    /// vector's dimensions with a signed contribution, each token's character
    /// trigrams add a smaller contribution, and the result is L2-normalised. The
    /// order of accumulation is the order of the tokens, so two runs over the
    /// same text produce equal vectors.
    ///
    /// # Errors
    ///
    /// [`Embedding::new`]'s refusal when the accumulated vector is not finite.
    /// The vector is built at the model's own dimension, so a dimension
    /// mismatch cannot occur.
    pub fn embed(&self, text: &str) -> Result<Embedding, EmbedError> {
        let dimensions = self.model.dimensions();
        let mut vector = vec![0.0f32; dimensions];
        for token in tokens(text) {
            add_feature(&mut vector, 0x51ed_2701, &token, 1.0);
            for trigram in trigrams(&token) {
                add_feature(&mut vector, 0x2f8a_1c4b, &trigram, 0.35);
            }
        }
        normalise(&mut vector);
        Embedding::new(self.model.clone(), vector)
    }
}

/// The words of `text`, lowercased, split on anything that is not an ASCII
/// letter or digit.
fn tokens(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut current = String::new();
    for character in text.chars() {
        if character.is_ascii_alphanumeric() {
            current.push(character.to_ascii_lowercase());
        } else if !current.is_empty() {
            out.push(std::mem::take(&mut current));
        }
    }
    if !current.is_empty() {
        out.push(current);
    }
    out
}

/// The character trigrams of one token, in order.
fn trigrams(token: &str) -> Vec<String> {
    let characters: Vec<char> = token.chars().collect();
    if characters.len() < 3 {
        return Vec::new();
    }
    characters
        .windows(3)
        .map(|window| window.iter().collect())
        .collect()
}

/// Add `weight` to the bucket selected by `seed` and `feature`.
fn add_feature(vector: &mut [f32], seed: u64, feature: &str, weight: f32) {
    let hash = fnv1a(seed, feature.as_bytes());
    let dimensions = u64::try_from(vector.len()).unwrap_or(1).max(1);
    let index = usize::try_from(hash % dimensions).unwrap_or(0);
    let sign: f32 = if hash & 1 == 0 { 1.0 } else { -1.0 };
    vector[index] = sign.mul_add(weight, vector[index]);
}

/// L2-normalise in place. A zero vector stays zero.
///
/// The sum is accumulated in `f64` and the quotient is rounded back to `f32`:
/// the pinned model's vector space is version 1, and `LOCAL_MODEL_VERSION`
/// names the bit-exact vectors the router's `>= 0.30` floor was measured on.
/// The cast is the version, not an accident: an `f32` division moves component
/// 37 of the category/retrieval document text by 8.94e-8, which is enough to
/// cross a rank tie.
fn normalise(vector: &mut [f32]) {
    let mut norm = 0.0f64;
    for value in vector.iter() {
        let value = f64::from(*value);
        norm = value.mul_add(value, norm);
    }
    if norm == 0.0 {
        return;
    }
    let norm = norm.sqrt();
    for value in vector.iter_mut() {
        *value = rounded_quotient(*value, norm);
    }
}

/// The f64 quotient rounded back to `f32`, which is version 1's vector space.
///
/// An `f32` division moves component 37 of the category/retrieval document text
/// by 8.94e-8, which is enough to cross a rank tie.
fn rounded_quotient(value: f32, norm: f64) -> f32 {
    narrow(f64::from(value) / norm)
}

/// Round `value` to the nearest `f32`, ties to even.
///
/// This is the conversion `as f32` performs, written out in integer
/// arithmetic. `normalise` needs exactly that conversion, and
/// `cast_possible_truncation` cannot distinguish it from an accidental
/// narrowing, so the versioned vector space stays explicit here instead of
/// behind an allowance.
fn narrow(value: f64) -> f32 {
    let bits = value.to_bits();
    let sign = u32::from((bits >> 63) != 0) << 31;
    let raw_exponent = u32::try_from((bits >> 52) & 0x7ff).unwrap_or(0);
    let fraction = bits & 0x000f_ffff_ffff_ffff;
    if raw_exponent == 0x7ff {
        if fraction == 0 {
            return f32::from_bits(sign | 0x7f80_0000);
        }
        return f32::from_bits(sign | 0x7fc0_0000);
    }
    if raw_exponent == 0 {
        // Zero and f64 subnormals are below half of the smallest f32
        // subnormal, so they round to signed zero.
        return f32::from_bits(sign);
    }
    let exponent = i32::try_from(raw_exponent).unwrap_or(0) - 1023;
    if exponent > 127 {
        return f32::from_bits(sign | 0x7f80_0000);
    }
    let significand = (1_u64 << 52) | fraction;
    if exponent >= -126 {
        let kept = u32::try_from(significand >> 29).unwrap_or(0);
        let rest = significand & ((1_u64 << 29) - 1);
        let half = 1_u64 << 28;
        let mut kept = kept;
        if rest > half || (rest == half && kept & 1 == 1) {
            kept += 1;
        }
        let mut biased = u32::try_from(exponent + 127).unwrap_or(0);
        if kept == 1 << 24 {
            kept = 0;
            biased += 1;
        }
        if biased >= 0xff {
            return f32::from_bits(sign | 0x7f80_0000);
        }
        return f32::from_bits(sign | (biased << 23) | (kept & 0x007f_ffff));
    }
    // A subnormal f32, or zero below half of the smallest one.
    let shift = -exponent - 97;
    if shift >= 54 {
        return f32::from_bits(sign);
    }
    let kept = u32::try_from(significand >> shift).unwrap_or(0);
    let rest = significand & ((1_u64 << shift) - 1);
    let half = 1_u64 << (shift - 1);
    let kept = if rest > half || (rest == half && kept & 1 == 1) {
        kept + 1
    } else {
        kept
    };
    f32::from_bits(sign | kept)
}

/// FNV-1a over a seed and a feature.
fn fnv1a(seed: u64, bytes: &[u8]) -> u64 {
    let mut hash = seed ^ 0xcbf2_9ce4_8422_2325;
    for byte in bytes {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

#[cfg(test)]
mod tests {
    use super::*;

    fn norm(vector: &[f32]) -> f64 {
        vector
            .iter()
            .map(|value| f64::from(*value) * f64::from(*value))
            .sum::<f64>()
            .sqrt()
    }

    #[test]
    fn narrow_matches_ieee_rounding() -> Result<(), Box<dyn std::error::Error>> {
        let cases = [
            -1.0,
            0.0,
            -0.0,
            0.1,
            1.0 / 3.0,
            f64::from(f32::MAX),
            f64::MIN_POSITIVE,
            2.0f64.powi(-149),
            2.0f64.powi(-150) + 2.0f64.powi(-200),
        ];
        for value in cases {
            let expected: f32 = value.to_string().parse()?;
            assert_eq!(narrow(value).to_bits(), expected.to_bits(), "{value:e}");
        }
        // Exactly half the smallest subnormal is a tie; ties go to even zero.
        assert_eq!(narrow(2.0f64.powi(-150)).to_bits(), 0);
        assert_eq!(narrow(2.0f64.powi(-150) + 2.0f64.powi(-200)).to_bits(), 1);
        assert!(narrow(f64::NAN).is_nan());
        assert_eq!(narrow(f64::MAX), f32::INFINITY);
        Ok(())
    }

    #[test]
    fn the_local_model_is_pinned_by_id_version_and_dimension() -> Result<(), EmbedError> {
        let model = ModelIdentity::local();
        assert_eq!(model.id(), LOCAL_MODEL_ID);
        assert_eq!(model.version(), LOCAL_MODEL_VERSION);
        assert_eq!(model.dimensions(), LOCAL_DIMENSIONS);
        assert_eq!(model.fingerprint(), "replen-local-hash@1/256");
        // A different version is a different identity even with every other
        // field equal, which is what makes an invalidation visible.
        let next = ModelIdentity::new(LOCAL_MODEL_ID, LOCAL_MODEL_VERSION + 1, LOCAL_DIMENSIONS)?;
        assert_ne!(model, next);
        Ok(())
    }

    #[test]
    fn the_pinned_model_vector_is_bit_stable() -> Result<(), EmbedError> {
        // The category/retrieval document text the router embeds, joined the
        // way `document_text` joins the name, definition and examples.
        // Component 37 is where the f64 quotient and an f32 division disagree
        // in the last bit: 0xbe91930e against 0xbe91930b.
        let text = concat!(
            "category/retrieval Finding the notes and symbols that answer a question. ",
            "hybrid search over notes and symbols reranking a candidate set"
        );
        let vector = LocalEmbedder::pinned().embed(text)?;
        assert_eq!(vector.vector()[37].to_bits(), 0xbe91_930e);
        Ok(())
    }

    #[test]
    fn the_same_text_embeds_the_same_and_a_different_text_does_not() -> Result<(), EmbedError> {
        let embedder = LocalEmbedder::pinned();
        let first = embedder.embed("the label registry and its terms")?;
        let second = embedder.embed("the label registry and its terms")?;
        assert_eq!(first, second, "the same text produced different vectors");
        let other = embedder.embed("a gate script under scripts/gates")?;
        assert_ne!(first, other, "two different texts produced one vector");
        assert_eq!(first.model(), second.model());
        Ok(())
    }

    #[test]
    fn an_embedded_text_is_a_unit_vector() -> Result<(), EmbedError> {
        let embedder = LocalEmbedder::pinned();
        for text in [
            "a label with a definition and two examples",
            "read-model",
            "one",
            "!!!",
        ] {
            let vector = embedder.embed(text)?;
            let length = norm(vector.vector());
            if text
                .chars()
                .any(|character| character.is_ascii_alphanumeric())
            {
                assert!(
                    (length - 1.0).abs() < 1e-5,
                    "`{text}` produced a vector of length {length}"
                );
            } else {
                assert_eq!(length, 0.0, "`{text}` produced a direction from nothing");
            }
        }
        Ok(())
    }

    #[test]
    fn a_model_identity_is_validated() {
        assert!(matches!(
            ModelIdentity::new("", 1, 8),
            Err(EmbedError::EmptyModelId)
        ));
        assert!(matches!(
            ModelIdentity::new("a b", 1, 8),
            Err(EmbedError::InvalidModelId { .. })
        ));
        assert!(matches!(
            ModelIdentity::new("model", 1, 0),
            Err(EmbedError::ZeroDimensions { .. })
        ));
        assert!(matches!(
            ModelIdentity::new("model", 1, MAX_DIMENSIONS + 1),
            Err(EmbedError::TooManyDimensions { .. })
        ));
        assert!(ModelIdentity::new("model", 1, 8).is_ok());
    }

    #[test]
    fn a_vector_is_checked_against_its_model() -> Result<(), EmbedError> {
        let model = ModelIdentity::local();
        assert!(matches!(
            Embedding::new(model.clone(), vec![0.0; 3]),
            Err(EmbedError::DimensionMismatch { .. })
        ));
        assert!(matches!(
            Embedding::new(model.clone(), vec![f32::INFINITY; LOCAL_DIMENSIONS]),
            Err(EmbedError::NonFinite { .. })
        ));
        let zero = Embedding::new(model.clone(), vec![0.0; LOCAL_DIMENSIONS])?;
        let other = Embedding::new(model, vec![1.0; LOCAL_DIMENSIONS])?;
        // A zero vector has no direction; the cosine is defined as zero rather
        // than as a division that would produce NaN.
        assert_eq!(zero.cosine(&other)?, 0.0);
        Ok(())
    }

    #[test]
    fn a_cosine_across_models_is_refused() -> Result<(), EmbedError> {
        let first = Embedding::new(ModelIdentity::local(), vec![1.0; LOCAL_DIMENSIONS])?;
        let second = Embedding::new(
            ModelIdentity::new(LOCAL_MODEL_ID, LOCAL_MODEL_VERSION + 1, LOCAL_DIMENSIONS)?,
            vec![1.0; LOCAL_DIMENSIONS],
        )?;
        assert!(matches!(
            first.cosine(&second),
            Err(EmbedError::ModelMismatch { .. })
        ));
        Ok(())
    }

    #[test]
    fn the_vector_of_a_text_moved_between_dimensions_changes() -> Result<(), EmbedError> {
        let wide = ModelIdentity::new("replen-local-hash", 1, 64)?;
        let narrow = ModelIdentity::new("replen-local-hash", 1, 32)?;
        let first = LocalEmbedder::with_model(wide).embed("a label")?;
        let second = LocalEmbedder::with_model(narrow).embed("a label")?;
        assert_ne!(first.vector().len(), second.vector().len());
        Ok(())
    }
}
