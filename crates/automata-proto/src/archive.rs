// SPDX-License-Identifier: MIT OR Apache-2.0
//! Versioned session archives with redaction, integrity, optional Ed25519
//! signatures and optional AES-256-GCM encryption.
//!
//! An archive is self-contained JSON: a schema version, the session's canonical
//! events (redacted by default), attachment metadata and optional base64 bytes,
//! a deterministic BLAKE3 integrity digest and optional signature and encryption
//! envelopes. Secrets are removed before sealing and plaintext is never written
//! when encryption is requested.

use std::fmt;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as B64;
use ring::aead::{AES_256_GCM, Aad, LessSafeKey, Nonce, UnboundKey};
use ring::pbkdf2;
use ring::rand::{SecureRandom, SystemRandom};
use ring::signature::{ED25519, Ed25519KeyPair, KeyPair as _, UnparsedPublicKey};
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Archive schema version written by this build.
pub const ARCHIVE_SCHEMA_VERSION: u32 = 1;
/// Integrity algorithm name.
const INTEGRITY_ALGORITHM: &str = "blake3-256";
/// Signature algorithm name.
const SIGNATURE_ALGORITHM: &str = "ed25519";
/// Encryption algorithm name.
const ENCRYPTION_ALGORITHM: &str = "aes-256-gcm";
/// Key derivation function name.
const KDF_ALGORITHM: &str = "pbkdf2-hmac-sha256";
/// PBKDF2 work factor for passphrase-derived archive keys.
const PBKDF2_ITERATIONS: u32 = 100_000;
/// Associated data bound into every encrypted archive.
const ARCHIVE_AAD: &[u8] = b"automata.session.archive.v1";

/// A refused archive operation with a stable code.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ArchiveError {
    /// The archive bytes or JSON shape are malformed.
    Invalid(String),
    /// The archive names a schema version this build does not read.
    UnsupportedVersion(u32),
    /// The integrity digest does not match the archive body.
    Integrity(String),
    /// The archive is encrypted and requires a passphrase.
    Encrypted,
    /// The passphrase could not decrypt the archive.
    Passphrase,
    /// The signature is missing, malformed or does not verify.
    Signature(String),
    /// A cryptographic operation failed.
    Crypto(String),
    /// Serialization failed.
    Serialization(String),
}

impl ArchiveError {
    /// Stable machine-readable refusal code.
    #[must_use]
    pub const fn code(&self) -> &'static str {
        match self {
            Self::Invalid(_) => "archive.invalid",
            Self::UnsupportedVersion(_) => "archive.unsupported_version",
            Self::Integrity(_) => "archive.integrity",
            Self::Encrypted => "archive.encrypted",
            Self::Passphrase => "archive.passphrase",
            Self::Signature(_) => "archive.signature",
            Self::Crypto(_) => "archive.crypto",
            Self::Serialization(_) => "archive.serialization",
        }
    }
}

impl fmt::Display for ArchiveError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Invalid(message) => write!(f, "invalid session archive: {message}"),
            Self::UnsupportedVersion(version) => write!(
                f,
                "unsupported session archive schema version {version}; this build reads {ARCHIVE_SCHEMA_VERSION}"
            ),
            Self::Integrity(detail) => {
                write!(f, "session archive integrity check failed: {detail}")
            }
            Self::Encrypted => {
                write!(
                    f,
                    "session archive is encrypted; supply a passphrase to open it"
                )
            }
            Self::Passphrase => write!(
                f,
                "session archive could not be decrypted: wrong passphrase or corrupted ciphertext"
            ),
            Self::Signature(detail) => {
                write!(f, "session archive signature check failed: {detail}")
            }
            Self::Crypto(detail) => write!(f, "session archive cryptography failed: {detail}"),
            Self::Serialization(detail) => {
                write!(f, "session archive serialization failed: {detail}")
            }
        }
    }
}

impl std::error::Error for ArchiveError {}

/// Redaction and attachment policy embedded in each archive.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RedactionPolicy {
    /// Remove secrets from event bodies before sealing. Defaults to true.
    #[serde(default = "default_true")]
    pub redact_secrets: bool,
    /// Include attachment bytes in the archive. Metadata is always included.
    #[serde(default)]
    pub include_attachments: bool,
}

const fn default_true() -> bool {
    true
}

impl Default for RedactionPolicy {
    fn default() -> Self {
        Self {
            redact_secrets: true,
            include_attachments: false,
        }
    }
}

/// Counts of what redaction changed while building an archive.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RedactionReport {
    /// Number of secret-shaped values or sensitive object members redacted.
    #[serde(default)]
    pub redacted_fields: u64,
    /// Number of attachment payloads omitted because the policy excluded bytes.
    #[serde(default)]
    pub omitted_attachments: u64,
}

/// Session identity recorded in an archive.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ArchiveSession {
    /// Session id as spelled by the workspace store.
    pub id: String,
    /// Session title.
    pub title: String,
    /// Number of events in the archive.
    pub event_count: u64,
}

/// One canonical event in an archive.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ArchiveEvent {
    /// Original dense sequence number.
    pub seq: u64,
    /// Timestamp in milliseconds since the Unix epoch.
    pub ts_ms: i64,
    /// Actor wire form: user, system, daemon, `model:<id>` or `tool:<name>`.
    pub actor: String,
    /// Event payload kind.
    pub kind: String,
    /// Canonical payload body (redacted when the policy requires it).
    pub body: String,
}

/// Attachment metadata and optional bytes in an archive.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ArchiveAttachment {
    /// Content-addressed digest id.
    pub id: String,
    /// Display filename.
    pub name: String,
    /// Sniffed MIME type.
    pub mime: String,
    /// Broad kind: image, video, text or file.
    pub kind: String,
    /// Byte length.
    pub bytes: u64,
    /// Image width in pixels, when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub width: Option<u32>,
    /// Image height in pixels, when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub height: Option<u32>,
    /// Video duration in milliseconds, when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<u64>,
    /// Creation time in milliseconds since the Unix epoch.
    #[serde(default)]
    pub created_at_ms: i64,
    /// Base64 payload when the policy includes attachment bytes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data_base64: Option<String>,
}

/// Mandatory integrity digest.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ArchiveIntegrity {
    /// Digest algorithm name.
    pub algorithm: String,
    /// Lowercase hex digest.
    pub digest: String,
}

/// Optional Ed25519 signature over the integrity digest.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ArchiveSignature {
    /// Signature algorithm name.
    pub algorithm: String,
    /// Base64 Ed25519 public key.
    pub public_key: String,
    /// Base64 Ed25519 signature over the digest string bytes.
    pub signature: String,
}

/// One exported memory entry scoped to the archived workspace/session.
///
/// Global-scope entries are intentionally excluded by archive export; import
/// re-binds workspace/session entries to the target workspace and refuses
/// cross-workspace escalation.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ArchiveMemoryEntry {
    /// Stable memory entry id.
    pub id: String,
    /// Memory scope: session, workspace or global (global export is excluded).
    pub scope: String,
    /// Originating workspace label.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace: Option<String>,
    /// Originating session id for session scope.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    /// Memory text, redacted before sealing.
    pub text: String,
    /// Optional tags.
    #[serde(default)]
    pub tags: Vec<String>,
    /// Provenance session id.
    pub provenance_session: String,
    /// Provenance event sequence.
    pub provenance_seq: u64,
    /// Creation timestamp in milliseconds.
    pub created_at_ms: u64,
    /// Confidence 0..=100.
    pub confidence: u8,
    /// Whether the entry text was redacted.
    #[serde(default)]
    pub redacted: bool,
}

/// Plaintext session archive.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SessionArchive {
    /// Schema version of this archive.
    pub schema_version: u32,
    /// Export time in milliseconds since the Unix epoch.
    pub exported_at_ms: i64,
    /// Session identity.
    pub session: ArchiveSession,
    /// Redaction and attachment policy used during export.
    pub policy: RedactionPolicy,
    /// Counts of redacted fields and omitted attachments.
    pub redaction: RedactionReport,
    /// Canonical events in sequence order.
    pub events: Vec<ArchiveEvent>,
    /// Attachment metadata and optional bytes.
    pub attachments: Vec<ArchiveAttachment>,
    /// Scoped memory entries exported from the source workspace/session.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub memory: Vec<ArchiveMemoryEntry>,
    /// Integrity digest, present once sealed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub integrity: Option<ArchiveIntegrity>,
    /// Optional signature over the integrity digest.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signature: Option<ArchiveSignature>,
}

/// Encryption header for an encrypted archive file.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ArchiveEncryption {
    /// Cipher name.
    pub algorithm: String,
    /// Key derivation function name.
    pub kdf: String,
    /// PBKDF2 iteration count.
    pub iterations: u32,
    /// Base64 random salt.
    pub salt: String,
    /// Base64 96-bit nonce.
    pub nonce: String,
    /// Base64 ciphertext plus GCM tag.
    pub ciphertext: String,
}

/// Archived file envelope: plaintext or encrypted.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "envelope", rename_all = "snake_case", deny_unknown_fields)]
pub enum ArchiveFile {
    /// A plaintext session archive.
    Plain {
        /// Archive schema version duplicated on the envelope for strict readers.
        schema_version: u32,
        /// The sealed archive.
        archive: SessionArchive,
    },
    /// An encrypted archive payload.
    Encrypted {
        /// Archive schema version duplicated on the envelope for strict readers.
        schema_version: u32,
        /// Encryption metadata and ciphertext.
        encryption: ArchiveEncryption,
    },
}

/// Prefixes of bearer/API tokens that are always redacted even inside text.
const SECRET_PREFIXES: &[&str] = &[
    "atm_",
    "pair_",
    "sk-",
    "sk_",
    "ghp_",
    "gho_",
    "github_pat_",
    "xoxb-",
    "AKIA",
    "Bearer ",
    "Basic ",
];

/// Redact secret-shaped members and token prefixes from a JSON value.
///
/// Returns the number of fields or strings changed. The policy flag gates the
/// walk; a disabled policy changes nothing.
pub fn redact_value(value: &mut Value, policy: &RedactionPolicy) -> u64 {
    if !policy.redact_secrets {
        return 0;
    }
    let mut count = 0;
    redact_value_inner(value, &mut count);
    count
}

fn redact_value_inner(value: &mut Value, count: &mut u64) {
    match value {
        Value::Object(map) => {
            for (key, item) in map.iter_mut() {
                if !sensitive_key(key) || item.is_null() {
                    redact_value_inner(item, count);
                } else if item.as_str() != Some("[REDACTED]") {
                    *item = Value::String(String::from("[REDACTED]"));
                    *count = count.saturating_add(1);
                }
            }
        }
        Value::Array(items) => {
            for item in items {
                redact_value_inner(item, count);
            }
        }
        Value::String(text) if contains_secret_prefix(text) && text != "[REDACTED]" => {
            *text = String::from("[REDACTED]");
            *count = count.saturating_add(1);
        }
        _ => {}
    }
}

fn sensitive_key(key: &str) -> bool {
    let lower = key.to_ascii_lowercase();
    matches!(
        lower.as_str(),
        "token"
            | "password"
            | "passphrase"
            | "secret"
            | "api_key"
            | "apikey"
            | "authorization"
            | "cookie"
            | "credential"
            | "credentials"
            | "private_key"
            | "access_key"
            | "bearer"
            | "auth"
    ) || lower.ends_with("_token")
        || lower.ends_with("_secret")
        || lower.ends_with("_password")
        || lower.ends_with("_passphrase")
        || lower.ends_with("_api_key")
        || lower.ends_with("_apikey")
        || lower.ends_with("_credential")
        || lower.ends_with("_credentials")
        || lower.ends_with("_private_key")
        || lower.ends_with("_access_key")
        || lower.ends_with("_authorization")
}

fn contains_secret_prefix(text: &str) -> bool {
    SECRET_PREFIXES.iter().any(|prefix| text.contains(prefix))
}

/// Redact one event body according to the policy and count changes in report.
///
/// Valid JSON bodies are walked as values. A malformed body is kept only when
/// no token prefix appears in it; a body carrying a token prefix is replaced by
/// a redaction marker rather than risking a leak.
pub fn redact_event_body(
    body: &str,
    policy: &RedactionPolicy,
    report: &mut RedactionReport,
) -> String {
    if !policy.redact_secrets {
        return body.to_owned();
    }
    match serde_json::from_str::<Value>(body) {
        Ok(mut value) => {
            let changed = redact_value(&mut value, policy);
            report.redacted_fields = report.redacted_fields.saturating_add(changed);
            serde_json::to_string(&value).unwrap_or_else(|_| String::from("{}"))
        }
        Err(_) => {
            if contains_secret_prefix(body) {
                report.redacted_fields = report.redacted_fields.saturating_add(1);
                String::from("[REDACTED]")
            } else {
                body.to_owned()
            }
        }
    }
}

impl SessionArchive {
    /// Build an archive shell from already-redacted events and attachments.
    #[must_use]
    pub fn new(
        session_id: impl Into<String>,
        title: impl Into<String>,
        exported_at_ms: i64,
        policy: RedactionPolicy,
        events: Vec<ArchiveEvent>,
        attachments: Vec<ArchiveAttachment>,
        redaction: RedactionReport,
    ) -> Self {
        let event_count = events.len() as u64;
        Self {
            schema_version: ARCHIVE_SCHEMA_VERSION,
            exported_at_ms,
            session: ArchiveSession {
                id: session_id.into(),
                title: title.into(),
                event_count,
            },
            policy,
            redaction,
            events,
            attachments,
            memory: Vec::new(),
            integrity: None,
            signature: None,
        }
    }

    /// Attach scoped memory entries before sealing the archive.
    #[must_use]
    pub fn with_memory(mut self, memory: Vec<ArchiveMemoryEntry>) -> Self {
        self.memory = memory;
        self
    }

    /// Check that this archive names the schema version this build understands.
    ///
    /// # Errors
    ///
    /// Returns unsupported-version or invalid when the version or event count
    /// disagrees with the body.
    pub fn check_schema(&self) -> Result<(), ArchiveError> {
        if self.schema_version != ARCHIVE_SCHEMA_VERSION {
            return Err(ArchiveError::UnsupportedVersion(self.schema_version));
        }
        if self.session.event_count != self.events.len() as u64 {
            return Err(ArchiveError::Invalid(String::from(
                "session event_count does not match archive events",
            )));
        }
        for entry in &self.memory {
            if entry.id.trim().is_empty() || entry.text.trim().is_empty() {
                return Err(ArchiveError::Invalid(String::from(
                    "archive memory entry id and text are required",
                )));
            }
            if !matches!(entry.scope.as_str(), "session" | "workspace") {
                return Err(ArchiveError::Invalid(format!(
                    "archive memory scope {:?} is not exportable",
                    entry.scope
                )));
            }
            if entry.confidence > 100 {
                return Err(ArchiveError::Invalid(String::from(
                    "archive memory confidence must be 0..=100",
                )));
            }
        }
        Ok(())
    }

    /// Compute the deterministic BLAKE3 digest over the archive without
    /// integrity or signature fields.
    ///
    /// # Errors
    ///
    /// Returns schema or serialization errors.
    pub fn digest(&self) -> Result<String, ArchiveError> {
        self.check_schema()?;
        let mut copy = self.clone();
        copy.integrity = None;
        copy.signature = None;
        let bytes = serde_json::to_vec(&copy)
            .map_err(|error| ArchiveError::Serialization(error.to_string()))?;
        Ok(blake3::hash(&bytes).to_hex().to_string())
    }

    /// Set or refresh the integrity digest and clear any prior signature.
    ///
    /// # Errors
    ///
    /// Returns schema or serialization errors.
    pub fn seal(&mut self) -> Result<(), ArchiveError> {
        let digest = self.digest()?;
        self.integrity = Some(ArchiveIntegrity {
            algorithm: String::from(INTEGRITY_ALGORITHM),
            digest,
        });
        self.signature = None;
        Ok(())
    }

    /// Verify the integrity digest against the archive body.
    ///
    /// # Errors
    ///
    /// Returns integrity or invalid errors when the digest is absent, uses an
    /// unknown algorithm or does not match.
    pub fn verify_integrity(&self) -> Result<(), ArchiveError> {
        self.check_schema()?;
        let Some(integrity) = &self.integrity else {
            return Err(ArchiveError::Integrity(String::from(
                "archive has no integrity digest",
            )));
        };
        if integrity.algorithm != INTEGRITY_ALGORITHM {
            return Err(ArchiveError::Integrity(format!(
                "unsupported integrity algorithm {}",
                integrity.algorithm
            )));
        }
        let expected = self.digest()?;
        if integrity.digest != expected {
            return Err(ArchiveError::Integrity(String::from(
                "archive digest does not match body",
            )));
        }
        Ok(())
    }

    /// Sign the integrity digest with an Ed25519 32-byte seed.
    ///
    /// # Errors
    ///
    /// Returns integrity, schema or crypto errors. The archive is sealed first
    /// when no integrity digest is present.
    pub fn sign(&mut self, seed: &[u8; 32]) -> Result<(), ArchiveError> {
        if self.integrity.is_none() {
            self.seal()?;
        }
        self.verify_integrity()?;
        let key_pair = Ed25519KeyPair::from_seed_unchecked(seed.as_slice())
            .map_err(|error| ArchiveError::Crypto(error.to_string()))?;
        let digest = self.digest()?;
        let signature = key_pair.sign(digest.as_bytes());
        let public_key = key_pair.public_key().as_ref();
        self.signature = Some(ArchiveSignature {
            algorithm: String::from(SIGNATURE_ALGORITHM),
            public_key: B64.encode(public_key),
            signature: B64.encode(signature.as_ref()),
        });
        Ok(())
    }

    /// Derive the base64 Ed25519 public key for a seed.
    ///
    /// # Errors
    ///
    /// Returns crypto when the seed cannot form a key pair.
    pub fn public_key_for_seed(seed: &[u8; 32]) -> Result<String, ArchiveError> {
        let key_pair = Ed25519KeyPair::from_seed_unchecked(seed.as_slice())
            .map_err(|error| ArchiveError::Crypto(error.to_string()))?;
        Ok(B64.encode(key_pair.public_key().as_ref()))
    }

    /// Verify the embedded signature, when one is present.
    ///
    /// # Errors
    ///
    /// Returns integrity, signature or invalid errors.
    pub fn verify_signature(&self) -> Result<(), ArchiveError> {
        self.verify_integrity()?;
        let Some(signature) = &self.signature else {
            return Ok(());
        };
        if signature.algorithm != SIGNATURE_ALGORITHM {
            return Err(ArchiveError::Signature(format!(
                "unsupported signature algorithm {}",
                signature.algorithm
            )));
        }
        let public_key = B64
            .decode(signature.public_key.as_bytes())
            .map_err(|_| ArchiveError::Signature(String::from("malformed public key")))?;
        let signature_bytes = B64
            .decode(signature.signature.as_bytes())
            .map_err(|_| ArchiveError::Signature(String::from("malformed signature")))?;
        self.verify_signature_with_public_key(&public_key, &signature_bytes)
    }

    /// Verify the embedded signature against an expected public key.
    ///
    /// # Errors
    ///
    /// Returns signature or integrity errors.
    pub fn verify_with_public_key(&self, expected_public_key: &[u8]) -> Result<(), ArchiveError> {
        self.verify_integrity()?;
        let Some(signature) = &self.signature else {
            return Err(ArchiveError::Signature(String::from(
                "archive has no signature",
            )));
        };
        if signature.algorithm != SIGNATURE_ALGORITHM {
            return Err(ArchiveError::Signature(format!(
                "unsupported signature algorithm {}",
                signature.algorithm
            )));
        }
        let embedded = B64
            .decode(signature.public_key.as_bytes())
            .map_err(|_| ArchiveError::Signature(String::from("malformed public key")))?;
        if embedded != expected_public_key {
            return Err(ArchiveError::Signature(String::from(
                "archive public key does not match the pinned key",
            )));
        }
        let signature_bytes = B64
            .decode(signature.signature.as_bytes())
            .map_err(|_| ArchiveError::Signature(String::from("malformed signature")))?;
        self.verify_signature_with_public_key(expected_public_key, &signature_bytes)
    }

    fn verify_signature_with_public_key(
        &self,
        public_key: &[u8],
        signature: &[u8],
    ) -> Result<(), ArchiveError> {
        let digest = self.digest()?;
        UnparsedPublicKey::new(&ED25519, public_key)
            .verify(digest.as_bytes(), signature)
            .map_err(|_| ArchiveError::Signature(String::from("signature does not verify")))
    }
}

impl ArchiveFile {
    /// Wrap a sealed or unsealed plaintext archive in a file envelope.
    ///
    /// # Errors
    ///
    /// Returns schema or integrity errors.
    pub fn plain(archive: SessionArchive) -> Result<Self, ArchiveError> {
        archive.check_schema()?;
        Ok(Self::Plain {
            schema_version: archive.schema_version,
            archive,
        })
    }

    /// Seal and encrypt an archive with a passphrase-derived AES-256-GCM key.
    ///
    /// # Errors
    ///
    /// Returns invalid, integrity, schema or crypto errors.
    pub fn encrypt(mut archive: SessionArchive, passphrase: &str) -> Result<Self, ArchiveError> {
        if passphrase.is_empty() {
            return Err(ArchiveError::Invalid(String::from(
                "passphrase must not be empty",
            )));
        }
        if archive.integrity.is_none() {
            archive.seal()?;
        }
        archive.verify_integrity()?;
        if archive.signature.is_some() {
            archive.verify_signature()?;
        }
        let schema_version = archive.schema_version;
        let mut plaintext = serde_json::to_vec(&archive)
            .map_err(|error| ArchiveError::Serialization(error.to_string()))?;
        let random = SystemRandom::new();
        let mut salt = [0u8; 16];
        random.fill(&mut salt).map_err(|_| {
            ArchiveError::Crypto(String::from("cannot read OS randomness for salt"))
        })?;
        let mut nonce_bytes = [0u8; 12];
        random.fill(&mut nonce_bytes).map_err(|_| {
            ArchiveError::Crypto(String::from("cannot read OS randomness for nonce"))
        })?;
        let Some(iterations) = std::num::NonZeroU32::new(PBKDF2_ITERATIONS) else {
            return Err(ArchiveError::Crypto(String::from(
                "invalid PBKDF2 iteration count",
            )));
        };
        let mut key = [0u8; 32];
        pbkdf2::derive(
            pbkdf2::PBKDF2_HMAC_SHA256,
            iterations,
            &salt,
            passphrase.as_bytes(),
            &mut key,
        );
        let unbound = UnboundKey::new(&AES_256_GCM, &key)
            .map_err(|_| ArchiveError::Crypto(String::from("cannot build AES-256-GCM key")))?;
        let key = LessSafeKey::new(unbound);
        key.seal_in_place_append_tag(
            Nonce::assume_unique_for_key(nonce_bytes),
            Aad::from(ARCHIVE_AAD),
            &mut plaintext,
        )
        .map_err(|_| ArchiveError::Crypto(String::from("AES-256-GCM encryption failed")))?;
        Ok(Self::Encrypted {
            schema_version,
            encryption: ArchiveEncryption {
                algorithm: String::from(ENCRYPTION_ALGORITHM),
                kdf: String::from(KDF_ALGORITHM),
                iterations: PBKDF2_ITERATIONS,
                salt: B64.encode(salt),
                nonce: B64.encode(nonce_bytes),
                ciphertext: B64.encode(plaintext),
            },
        })
    }

    /// Decrypt an encrypted archive payload.
    ///
    /// # Errors
    ///
    /// Returns encrypted, unsupported-version, crypto, passphrase, serialization
    /// or invalid errors.
    pub fn decrypt(&self, passphrase: &str) -> Result<SessionArchive, ArchiveError> {
        let Self::Encrypted {
            schema_version,
            encryption,
        } = self
        else {
            return Err(ArchiveError::Invalid(String::from(
                "archive is not encrypted",
            )));
        };
        if *schema_version != ARCHIVE_SCHEMA_VERSION {
            return Err(ArchiveError::UnsupportedVersion(*schema_version));
        }
        if encryption.algorithm != ENCRYPTION_ALGORITHM || encryption.kdf != KDF_ALGORITHM {
            return Err(ArchiveError::Crypto(format!(
                "unsupported archive encryption {} / {}",
                encryption.algorithm, encryption.kdf
            )));
        }
        let salt = B64
            .decode(encryption.salt.as_bytes())
            .map_err(|_| ArchiveError::Crypto(String::from("malformed salt")))?;
        let nonce = B64
            .decode(encryption.nonce.as_bytes())
            .map_err(|_| ArchiveError::Crypto(String::from("malformed nonce")))?;
        let nonce: [u8; 12] = nonce
            .try_into()
            .map_err(|_| ArchiveError::Crypto(String::from("nonce must be 12 bytes")))?;
        let mut ciphertext = B64
            .decode(encryption.ciphertext.as_bytes())
            .map_err(|_| ArchiveError::Crypto(String::from("malformed ciphertext")))?;
        let Some(iterations) = std::num::NonZeroU32::new(encryption.iterations) else {
            return Err(ArchiveError::Crypto(String::from(
                "PBKDF2 iterations must be greater than zero",
            )));
        };
        let mut key = [0u8; 32];
        pbkdf2::derive(
            pbkdf2::PBKDF2_HMAC_SHA256,
            iterations,
            &salt,
            passphrase.as_bytes(),
            &mut key,
        );
        let unbound = UnboundKey::new(&AES_256_GCM, &key)
            .map_err(|_| ArchiveError::Crypto(String::from("cannot build AES-256-GCM key")))?;
        let key = LessSafeKey::new(unbound);
        let plaintext = key
            .open_in_place(
                Nonce::assume_unique_for_key(nonce),
                Aad::from(ARCHIVE_AAD),
                &mut ciphertext,
            )
            .map_err(|_| ArchiveError::Passphrase)?;
        let archive: SessionArchive = serde_json::from_slice(plaintext)
            .map_err(|error| ArchiveError::Invalid(error.to_string()))?;
        archive.check_schema()?;
        Ok(archive)
    }

    /// Open either a plaintext or encrypted archive and verify its integrity and
    /// signature when present.
    ///
    /// # Errors
    ///
    /// Returns the union of decrypt, integrity and signature refusals.
    pub fn open(&self, passphrase: Option<&str>) -> Result<SessionArchive, ArchiveError> {
        match self {
            Self::Plain {
                schema_version,
                archive,
            } => {
                if *schema_version != ARCHIVE_SCHEMA_VERSION {
                    return Err(ArchiveError::UnsupportedVersion(*schema_version));
                }
                archive.verify_integrity()?;
                archive.verify_signature()?;
                Ok(archive.clone())
            }
            Self::Encrypted { .. } => {
                let Some(passphrase) = passphrase else {
                    return Err(ArchiveError::Encrypted);
                };
                let archive = self.decrypt(passphrase)?;
                archive.verify_integrity()?;
                archive.verify_signature()?;
                Ok(archive)
            }
        }
    }

    /// Serialize the envelope as pretty JSON with one trailing newline.
    ///
    /// # Errors
    ///
    /// Returns serialization errors.
    pub fn to_bytes(&self) -> Result<Vec<u8>, ArchiveError> {
        let mut bytes = serde_json::to_vec_pretty(self)
            .map_err(|error| ArchiveError::Serialization(error.to_string()))?;
        bytes.push(b'\n');
        Ok(bytes)
    }

    /// Parse an archive envelope from bytes and check its envelope schema.
    ///
    /// # Errors
    ///
    /// Returns invalid or unsupported-version errors.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, ArchiveError> {
        let value: Value = serde_json::from_slice(bytes)
            .map_err(|error| ArchiveError::Invalid(error.to_string()))?;
        let version = value
            .get("schema_version")
            .and_then(Value::as_u64)
            .and_then(|value| u32::try_from(value).ok())
            .ok_or_else(|| ArchiveError::Invalid(String::from("schema_version is required")))?;
        if version != ARCHIVE_SCHEMA_VERSION {
            return Err(ArchiveError::UnsupportedVersion(version));
        }
        serde_json::from_value(value).map_err(|error| ArchiveError::Invalid(error.to_string()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_archive() -> SessionArchive {
        let mut report = RedactionReport::default();
        let policy = RedactionPolicy::default();
        let body = r#"{"session":"sess_test","text":"use sk-canary-secret value","token":"atm_live_secret"}"#;
        let redacted = redact_event_body(body, &policy, &mut report);
        SessionArchive::new(
            "sess_test",
            "Archive fixture",
            1_700_000_000_000,
            policy,
            vec![ArchiveEvent {
                seq: 1,
                ts_ms: 1_700_000_000_000,
                actor: String::from("user"),
                kind: String::from("prompt.submitted"),
                body: redacted,
            }],
            vec![ArchiveAttachment {
                id: String::from("att-1"),
                name: String::from("note.txt"),
                mime: String::from("text/plain"),
                kind: String::from("text"),
                bytes: 5,
                width: None,
                height: None,
                duration_ms: None,
                created_at_ms: 1_700_000_000_000,
                data_base64: Some(String::from("aGVsbG8=")),
            }],
            report,
        )
    }

    #[test]
    fn redaction_removes_secrets_and_keeps_non_secret_budget_keys()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut report = RedactionReport::default();
        let policy = RedactionPolicy::default();
        let body = r#"{"token_budget":100,"token":"atm_secret","nested":{"password":"pw","note":"Bearer abc"}}"#;
        let redacted = redact_event_body(body, &policy, &mut report);
        assert!(!redacted.contains("atm_secret"), "{redacted}");
        assert!(!redacted.contains("Bearer abc"), "{redacted}");
        assert!(report.redacted_fields >= 3, "{report:?}");
        let value: Value = serde_json::from_str(&redacted)?;
        assert_eq!(value["token_budget"], 100);
        assert_eq!(value["token"], "[REDACTED]");
        assert_eq!(value["nested"]["password"], "[REDACTED]");
        Ok(())
    }

    #[test]
    fn seal_and_tamper_refusal_have_stable_codes() -> Result<(), Box<dyn std::error::Error>> {
        let mut archive = sample_archive();
        let digest = archive.digest()?;
        assert_eq!(digest.len(), 64);
        archive.seal()?;
        archive.verify_integrity()?;
        let mut tampered = archive.clone();
        tampered.events[0].body.push_str(" changed");
        let err = tampered
            .verify_integrity()
            .err()
            .ok_or("tamper must fail")?;
        assert_eq!(err.code(), "archive.integrity");
        let mut missing = archive.clone();
        missing.integrity = None;
        assert_eq!(
            missing
                .verify_integrity()
                .err()
                .ok_or("missing digest")?
                .code(),
            "archive.integrity"
        );
        let file = ArchiveFile::plain(archive)?;
        let bytes = file.to_bytes()?;
        let parsed = ArchiveFile::from_bytes(&bytes)?;
        parsed.open(None)?;
        Ok(())
    }

    #[test]
    fn signature_verifies_with_pinned_key_and_refuses_wrong_key()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut archive = sample_archive();
        let seed = [7u8; 32];
        archive.sign(&seed)?;
        archive.verify_signature()?;
        let public_key = B64.decode(SessionArchive::public_key_for_seed(&seed)?)?;
        archive.verify_with_public_key(&public_key)?;
        let wrong = [9u8; 32];
        let wrong_key = B64.decode(SessionArchive::public_key_for_seed(&wrong)?)?;
        let err = archive
            .verify_with_public_key(&wrong_key)
            .err()
            .ok_or("wrong key must fail")?;
        assert_eq!(err.code(), "archive.signature");
        let mut tampered = archive.clone();
        tampered.session.title = String::from("changed");
        assert_eq!(
            tampered.verify_signature().err().ok_or("tamper")?.code(),
            "archive.integrity"
        );
        Ok(())
    }

    #[test]
    fn encryption_round_trip_and_wrong_passphrase_refusal() -> Result<(), Box<dyn std::error::Error>>
    {
        let mut archive = sample_archive();
        archive.seal()?;
        let file = ArchiveFile::encrypt(archive.clone(), "correct horse battery")?;
        let bytes = file.to_bytes()?;
        let text = String::from_utf8(bytes.clone())?;
        assert!(!text.contains("canary"), "plaintext leaked into ciphertext");
        assert!(!text.contains("hello"), "attachment plaintext leaked");
        let parsed = ArchiveFile::from_bytes(&bytes)?;
        assert_eq!(
            parsed.open(None).err().ok_or("passphrase required")?.code(),
            "archive.encrypted"
        );
        assert_eq!(
            parsed
                .open(Some("wrong passphrase"))
                .err()
                .ok_or("wrong passphrase")?
                .code(),
            "archive.passphrase"
        );
        let opened = parsed.open(Some("correct horse battery"))?;
        assert_eq!(opened, archive);
        let mut damaged = parsed;
        if let ArchiveFile::Encrypted { encryption, .. } = &mut damaged {
            let last = encryption.ciphertext.pop().unwrap_or('A');
            encryption
                .ciphertext
                .push(if last == 'A' { 'B' } else { 'A' });
        }
        assert_eq!(
            damaged
                .open(Some("correct horse battery"))
                .err()
                .ok_or("tampered ciphertext")?
                .code(),
            "archive.passphrase"
        );
        Ok(())
    }

    #[test]
    fn unsupported_version_and_invalid_envelope_are_refused()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut archive = sample_archive();
        archive.schema_version = 99;
        assert_eq!(
            archive.check_schema().err().ok_or("version")?.code(),
            "archive.unsupported_version"
        );
        let raw = r#"{"envelope":"plain","schema_version":9,"archive":{}}"#;
        assert_eq!(
            ArchiveFile::from_bytes(raw.as_bytes())
                .err()
                .ok_or("version")?
                .code(),
            "archive.unsupported_version"
        );
        let bad = r#"{"envelope":"plain","schema_version":1,"archive":{"schema_version":1}}"#;
        assert_eq!(
            ArchiveFile::from_bytes(bad.as_bytes())
                .err()
                .ok_or("invalid")?
                .code(),
            "archive.invalid"
        );
        let bad_enc = r#"{"envelope":"encrypted","schema_version":1,"encryption":{"algorithm":"aes-256-gcm","kdf":"pbkdf2-hmac-sha256","iterations":0,"salt":"AA==","nonce":"AAAAAAAAAAAAAAAA","ciphertext":"AA=="}}"#;
        let parsed = ArchiveFile::from_bytes(bad_enc.as_bytes())?;
        assert_eq!(
            parsed.open(Some("x")).err().ok_or("iterations")?.code(),
            "archive.crypto"
        );
        Ok(())
    }
}
