// SPDX-License-Identifier: MIT OR Apache-2.0
//! Publisher signing, trust keys, revocation and manifest verification.
//!
//! A plugin manifest may carry a `publisher` and an Ed25519 `signature`
//! over the canonical signing payload of the manifest and its executable
//! BLAKE3 digest. Operator trust lives in
//! `$XDG_CONFIG_HOME/replen/plugin-trust.toml` (or the sibling of the
//! configured trust record), outside any workspace checkout:
//!
//! ```toml
//! version = 1
//! require_signed = false
//!
//! [keys]
//! acme = "<64 hex chars: raw Ed25519 public key>"
//!
//! [revoked]
//! old-publisher = "key rotated"
//! ```
//!
//! Unknown publishers, bad signatures, revoked keys and unsigned plugins under
//! `require_signed = true` are typed refusals; no plugin process starts unless
//! the assessment succeeds.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use ring::signature::{ED25519, UnparsedPublicKey};
use serde::Deserialize;
use serde_json::json;

use crate::replen_plugins::{PluginError, PluginManifest};

/// Protocol tag included in the canonical signature payload.
pub const SIGNATURE_PROTOCOL: &str = "replen-plugin-signature-v1";
/// Public key bytes for Ed25519.
pub const PUBLIC_KEY_BYTES: usize = 32;
/// Signature bytes for Ed25519.
pub const SIGNATURE_BYTES: usize = 64;

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct TrustFile {
    #[serde(default = "default_version")]
    version: u32,
    #[serde(default)]
    require_signed: bool,
    #[serde(default)]
    keys: BTreeMap<String, String>,
    #[serde(default)]
    revoked: BTreeMap<String, String>,
}

const fn default_version() -> u32 {
    1
}

/// Operator trust configuration for plugin publishers.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PublisherTrust {
    keys: BTreeMap<String, Vec<u8>>,
    revoked: BTreeMap<String, String>,
    require_signed: bool,
    source: Option<PathBuf>,
}

/// Result of checking one manifest and executable against publisher trust.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrustAssessment {
    /// Short label for CLI and UI surfaces (`signed:<publisher>` or `unsigned`).
    pub label: String,
    /// Whether the manifest carried a verified publisher signature.
    pub signed: bool,
    /// Publisher name when signed.
    pub publisher: Option<String>,
    /// Stable signature state: `verified` or `unsigned`.
    pub signature: String,
    /// Short key id (first 16 hex of BLAKE3 over the public key), when signed.
    pub key_id: Option<String>,
    /// Warning shown for unsigned plugins or dry policy.
    pub warning: Option<String>,
}

/// Path of the operator plugin publisher trust file beside the trust record.
///
/// The file is always outside the workspace: it is the global
/// `trust.toml` sibling (or the sibling of an explicitly supplied trust
/// record path in tests and embedding).
#[must_use]
pub fn publisher_trust_path_beside(trust_path: &Path) -> PathBuf {
    trust_path.parent().map_or_else(
        || PathBuf::from("plugin-trust.toml"),
        |parent| parent.join("plugin-trust.toml"),
    )
}

/// Default operator publisher trust file path, when a global directory exists.
#[must_use]
pub fn default_publisher_trust_path() -> Option<PathBuf> {
    crate::replen_config::default_trust_path().map(|path| publisher_trust_path_beside(&path))
}

fn decode_hex(text: &str) -> Option<Vec<u8>> {
    let trimmed = text.trim();
    if !trimmed.len().is_multiple_of(2) || !trimmed.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return None;
    }
    let mut bytes = Vec::with_capacity(trimmed.len() / 2);
    let raw = trimmed.as_bytes();
    let mut index = 0;
    while index < raw.len() {
        let high = (raw[index] as char).to_digit(16)?;
        let low = (raw[index + 1] as char).to_digit(16)?;
        bytes.push(u8::try_from((high << 4) | low).ok()?);
        index += 2;
    }
    Some(bytes)
}

impl PublisherTrust {
    /// Empty trust: no trusted keys, no revocation, signatures optional.
    #[must_use]
    pub fn empty() -> Self {
        Self::default()
    }

    /// Load the operator trust file, treating a missing file as empty trust.
    ///
    /// # Errors
    ///
    /// Returns `PluginError::Trust` when the file exists but cannot be read,
    /// is malformed TOML, has an unsupported version or contains a key that is
    /// not a 32-byte Ed25519 public key.
    pub fn load(path: &Path) -> Result<Self, PluginError> {
        let text = match fs::read_to_string(path) {
            Ok(text) => text,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Self::empty()),
            Err(error) => {
                return Err(PluginError::Trust(format!(
                    "cannot read plugin publisher trust {}: {error}",
                    path.display()
                )));
            }
        };
        let file: TrustFile = toml::from_str(&text).map_err(|error| {
            PluginError::Trust(format!(
                "plugin publisher trust {} is invalid: {error}",
                path.display()
            ))
        })?;
        if file.version != 1 {
            return Err(PluginError::Trust(format!(
                "plugin publisher trust {} has unsupported version {}; expected 1",
                path.display(),
                file.version
            )));
        }
        let mut keys = BTreeMap::new();
        for (publisher, hex_key) in file.keys {
            if publisher.trim().is_empty() || publisher.chars().any(char::is_control) {
                return Err(PluginError::Trust(format!(
                    "plugin publisher trust {} has an empty or control-character publisher",
                    path.display()
                )));
            }
            let bytes = decode_hex(&hex_key).filter(|bytes| bytes.len() == PUBLIC_KEY_BYTES);
            let Some(bytes) = bytes else {
                return Err(PluginError::Trust(format!(
                    "plugin publisher trust {}: key for {publisher:?} is not a {}-byte hex Ed25519 public key",
                    path.display(),
                    PUBLIC_KEY_BYTES
                )));
            };
            keys.insert(publisher, bytes);
        }
        Ok(Self {
            keys,
            revoked: file.revoked,
            require_signed: file.require_signed,
            source: Some(path.to_path_buf()),
        })
    }

    /// Whether the policy requires every plugin manifest to be signed.
    #[must_use]
    pub const fn require_signed(&self) -> bool {
        self.require_signed
    }

    /// Configured trusted publishers.
    #[must_use]
    pub fn publishers(&self) -> Vec<&str> {
        self.keys.keys().map(String::as_str).collect()
    }

    /// Hex public key for a trusted publisher, when configured.
    #[must_use]
    pub fn publisher_key_hex(&self, publisher: &str) -> Option<String> {
        self.keys.get(publisher).map(|key| encode_hex(key))
    }

    /// Verify a detached Ed25519 signature from a trusted publisher.
    ///
    /// # Errors
    ///
    /// Refuses an unknown publisher, a revoked publisher/key, a malformed
    /// signature, or a signature that does not match the payload.
    pub fn verify_detached(
        &self,
        publisher: &str,
        payload: &[u8],
        signature_hex: &str,
    ) -> Result<String, PluginError> {
        let Some(key_bytes) = self.keys.get(publisher) else {
            return Err(PluginError::Signature(format!(
                "unknown publisher {publisher}"
            )));
        };
        let key_hex = encode_hex(key_bytes);
        if let Some(reason) = self.revoked_reason(publisher, &key_hex) {
            return Err(PluginError::Revoked(format!(
                "publisher {publisher} is revoked: {reason}"
            )));
        }
        let Some(signature) = decode_hex(signature_hex).filter(|sig| sig.len() == SIGNATURE_BYTES)
        else {
            return Err(PluginError::Signature(format!(
                "signature is not {SIGNATURE_BYTES}-byte hex Ed25519"
            )));
        };
        let valid = UnparsedPublicKey::new(&ED25519, key_bytes)
            .verify(payload, &signature)
            .is_ok();
        if !valid {
            return Err(PluginError::Signature(format!(
                "signature from publisher {publisher} does not match payload"
            )));
        }
        let digest = blake3::hash(key_bytes).to_hex().to_string();
        Ok(digest.chars().take(16).collect())
    }

    /// Revocation reason for a publisher or key hex, when revoked.
    #[must_use]
    pub fn revoked_reason(&self, publisher: &str, key_hex: &str) -> Option<&str> {
        self.revoked
            .get(publisher)
            .or_else(|| self.revoked.get(key_hex))
            .map(String::as_str)
    }

    /// Source file the trust configuration was loaded from.
    #[must_use]
    pub fn source(&self) -> Option<&Path> {
        self.source.as_deref()
    }

    /// Verify one manifest against the executable bytes it would launch.
    ///
    /// # Errors
    ///
    /// Refuses an unsigned plugin when the operator policy requires signatures,
    /// an unknown publisher, a malformed signature or digest, a bad Ed25519
    /// signature, and a revoked publisher/key.
    pub fn evaluate(
        &self,
        manifest: &PluginManifest,
        executable: &[u8],
    ) -> Result<TrustAssessment, PluginError> {
        let executable_digest = blake3::hash(executable).to_hex().to_string();
        let (Some(publisher), Some(signature_hex)) =
            (manifest.publisher.as_deref(), manifest.signature.as_deref())
        else {
            if self.require_signed {
                return Err(PluginError::Signature(format!(
                    "plugin {} is unsigned and the operator trust policy requires signatures",
                    manifest.name
                )));
            }
            return Ok(TrustAssessment {
                label: String::from("unsigned"),
                signed: false,
                publisher: None,
                signature: String::from("unsigned"),
                key_id: None,
                warning: Some(String::from(
                    "unsigned plugin: publisher identity is unverified",
                )),
            });
        };
        if publisher.trim().is_empty() || publisher.chars().any(char::is_control) {
            return Err(PluginError::Signature(String::from(
                "plugin publisher name is empty or contains a control character",
            )));
        }
        let Some(key_bytes) = self.keys.get(publisher) else {
            return Err(PluginError::Signature(format!(
                "plugin {} names unknown publisher {publisher}",
                manifest.name
            )));
        };
        let key_hex = encode_hex(key_bytes);
        if let Some(reason) = self.revoked_reason(publisher, &key_hex) {
            return Err(PluginError::Revoked(format!(
                "plugin publisher {publisher} is revoked: {reason}"
            )));
        }
        let Some(signature) = decode_hex(signature_hex).filter(|sig| sig.len() == SIGNATURE_BYTES)
        else {
            return Err(PluginError::Signature(format!(
                "plugin {} signature is not {}-byte hex Ed25519",
                manifest.name, SIGNATURE_BYTES
            )));
        };
        let payload = signing_payload(manifest, &executable_digest)?;
        let valid = UnparsedPublicKey::new(&ED25519, key_bytes)
            .verify(&payload, &signature)
            .is_ok();
        if !valid {
            return Err(PluginError::Signature(format!(
                "plugin {} signature from publisher {publisher} does not match its manifest and executable digest",
                manifest.name
            )));
        }
        let digest = blake3::hash(key_bytes).to_hex().to_string();
        let key_id = digest.chars().take(16).collect();
        Ok(TrustAssessment {
            label: format!("signed:{publisher}"),
            signed: true,
            publisher: Some(String::from(publisher)),
            signature: String::from("verified"),
            key_id: Some(key_id),
            warning: None,
        })
    }
}

fn encode_hex(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push(char::from(HEX[usize::from(byte >> 4)]));
        out.push(char::from(HEX[usize::from(byte & 0x0f)]));
    }
    out
}

/// Load the operator trust file at the default global location, or empty.
///
/// # Errors
///
/// Returns the same errors as `PublisherTrust::load` when the configured
/// global trust file exists and is malformed.
pub fn load_operator_trust() -> Result<PublisherTrust, PluginError> {
    default_publisher_trust_path().map_or_else(
        || Ok(PublisherTrust::empty()),
        |path| PublisherTrust::load(&path),
    )
}

/// Assess one manifest file and the executable it resolves to.
///
/// # Errors
///
/// Returns filesystem, manifest, trust, signature or revocation errors from
/// resolving the executable and evaluating publisher trust.
pub fn assess_path(
    manifest: &PluginManifest,
    manifest_path: &Path,
    trust: &PublisherTrust,
) -> Result<TrustAssessment, PluginError> {
    let executable = manifest.executable(manifest_path);
    let bytes = fs::read(&executable)?;
    trust.evaluate(manifest, &bytes)
}

/// Canonical bytes a publisher signs for one manifest and executable digest.
///
/// The payload is the compact JSON object of the manifest fields below with
/// sorted keys, including the actual executable BLAKE3 digest; the
/// `signature` field itself is excluded so it can carry the signature. Any
/// change to capabilities, targets, publisher, entry, environment allowlist,
/// sandbox requirement or executable digest changes the payload.
///
/// # Errors
///
/// Returns `PluginError::Signature` only if the JSON value cannot be
/// serialized (it always can for a JSON value).
pub fn signing_payload(
    manifest: &PluginManifest,
    executable_digest: &str,
) -> Result<Vec<u8>, PluginError> {
    let ui: BTreeMap<&str, Vec<String>> = manifest
        .ui_targets()
        .into_iter()
        .map(|target| (target.as_str(), manifest.ui_capabilities(target)))
        .collect();
    let value = json!({
        "protocol": SIGNATURE_PROTOCOL,
        "manifest_version": manifest.manifest_version,
        "name": manifest.name,
        "version": manifest.version,
        "description": manifest.description,
        "entry": manifest.entry,
        "publisher": manifest.publisher,
        "digest": manifest.digest,
        "executable_digest": executable_digest,
        "targets": manifest.ui_targets().iter().map(|target| target.as_str()).collect::<Vec<_>>(),
        "declared_capabilities": manifest.declared_capabilities(),
        "runtime_capabilities": manifest.runtime_capabilities(),
        "ui_capabilities": ui,
        "env": manifest.env,
        "require_sandbox": manifest.require_sandbox,
    });
    serde_json::to_vec(&value)
        .map_err(|error| PluginError::Signature(format!("cannot encode signing payload: {error}")))
}

/// BLAKE3 hex digest used as the executable subject of a signature.
#[must_use]
pub fn executable_digest(executable: &[u8]) -> String {
    blake3::hash(executable).to_hex().to_string()
}

/// Encode a raw signature or key for test fixtures and CLI output.
#[must_use]
pub fn hex_encode(bytes: &[u8]) -> String {
    encode_hex(bytes)
}

/// Decode hex bytes, exposed for signature tooling and tests.
#[must_use]
pub fn hex_decode(text: &str) -> Option<Vec<u8>> {
    decode_hex(text)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ring::rand::SystemRandom;
    use ring::signature::{Ed25519KeyPair, KeyPair};

    fn manifest() -> PluginManifest {
        PluginManifest {
            name: String::from("signed-demo"),
            version: String::from("0.1.0"),
            description: String::from("demo"),
            entry: String::from("demo"),
            capabilities: Vec::new(),
            digest: None,
            targets: crate::replen_plugins::all_targets(),
            manifest_version: crate::replen_plugins::MANIFEST_VERSION,
            runtime: Some(crate::replen_plugins::RuntimePart {
                capabilities: vec![String::from("tool:register")],
            }),
            ui: None,
            publisher: Some(String::from("acme")),
            signature: None,
            env: vec![String::from("SAFE_FLAG")],
            require_sandbox: false,
        }
    }

    #[test]
    fn signed_manifest_verifies_payload_and_rejects_tampering() {
        let executable = b"fixture executable";
        let rng = SystemRandom::new();
        let pkcs8 = Ed25519KeyPair::generate_pkcs8(&rng)
            .unwrap_or_else(|error| panic!("generate key: {error:?}"));
        let pair = Ed25519KeyPair::from_pkcs8(pkcs8.as_ref())
            .unwrap_or_else(|error| panic!("key pair: {error:?}"));
        let mut manifest = manifest();
        let digest = executable_digest(executable);
        let payload = signing_payload(&manifest, &digest)
            .unwrap_or_else(|error| panic!("payload: {error:?}"));
        let signature = pair.sign(&payload);
        manifest.signature = Some(encode_hex(signature.as_ref()));
        let trust = PublisherTrust {
            keys: BTreeMap::from([(String::from("acme"), pair.public_key().as_ref().to_vec())]),
            revoked: BTreeMap::new(),
            require_signed: true,
            source: None,
        };
        let assessment = trust
            .evaluate(&manifest, executable)
            .unwrap_or_else(|error| panic!("verified: {error:?}"));
        assert_eq!(assessment.label, "signed:acme");
        assert!(assessment.signed);
        assert_eq!(assessment.signature, "verified");
        let mut changed = manifest.clone();
        changed.version = String::from("0.2.0");
        assert!(matches!(
            trust.evaluate(&changed, executable),
            Err(PluginError::Signature(_))
        ));
        assert!(matches!(
            trust.evaluate(&manifest, b"different executable"),
            Err(PluginError::Signature(_))
        ));
    }

    #[test]
    fn trust_file_parses_keys_and_revocation_and_refuses_malformed() {
        let dir = crate::replen_testkit::TempDir::new("plugin-trust-file")
            .unwrap_or_else(|error| panic!("tempdir: {error:?}"));
        let path = dir.path().join("plugin-trust.toml");
        let rng = SystemRandom::new();
        let pkcs8 = Ed25519KeyPair::generate_pkcs8(&rng)
            .unwrap_or_else(|error| panic!("generate key: {error:?}"));
        let pair = Ed25519KeyPair::from_pkcs8(pkcs8.as_ref())
            .unwrap_or_else(|error| panic!("key pair: {error:?}"));
        fs::write(
            &path,
            format!(
                "version = 1\nrequire_signed = true\n[keys]\nacme = \"{}\"\n[revoked]\nold = \"retired\"\n",
                encode_hex(pair.public_key().as_ref())
            ),
        )
        .unwrap_or_else(|error| panic!("{}: {error:?}", "trust file"));
        let trust =
            PublisherTrust::load(&path).unwrap_or_else(|error| panic!("{}: {error:?}", "load"));
        assert!(trust.require_signed());
        assert_eq!(trust.publishers(), vec!["acme"]);
        assert_eq!(trust.revoked_reason("old", ""), Some("retired"));
        fs::write(&path, "version = 2\n").unwrap_or_else(|error| panic!("{}: {error:?}", "write"));
        assert!(matches!(
            PublisherTrust::load(&path),
            Err(PluginError::Trust(_))
        ));
    }

    #[test]
    fn unsigned_plugins_refused_when_signed_required_or_revoked() {
        let mut manifest = manifest();
        manifest.publisher = None;
        manifest.signature = None;
        let empty = PublisherTrust::empty();
        let okay = empty
            .evaluate(&manifest, b"x")
            .unwrap_or_else(|error| panic!("unsigned allowed: {error:?}"));
        assert_eq!(okay.label, "unsigned");
        assert!(okay.warning.is_some());
        let required = PublisherTrust {
            require_signed: true,
            ..PublisherTrust::empty()
        };
        assert!(matches!(
            required.evaluate(&manifest, b"x"),
            Err(PluginError::Signature(_))
        ));
        let mut signed = manifest;
        signed.publisher = Some(String::from("acme"));
        signed.signature = Some("00".repeat(SIGNATURE_BYTES));
        let revoked = PublisherTrust {
            keys: BTreeMap::from([(String::from("acme"), vec![1; PUBLIC_KEY_BYTES])]),
            revoked: BTreeMap::from([(String::from("acme"), String::from("compromised"))]),
            require_signed: false,
            source: None,
        };
        assert!(matches!(
            revoked.evaluate(&signed, b"x"),
            Err(PluginError::Revoked(_))
        ));
    }
}
