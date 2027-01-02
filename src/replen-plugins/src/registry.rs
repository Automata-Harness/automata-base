// SPDX-License-Identifier: MIT OR Apache-2.0
//! Signed plugin/theme/automation registry index schema and verification.
//!
//! The index is a local, versioned JSON document. Each package version is
//! signed by its publisher over the package metadata, artifact digest,
//! capabilities and host/schema compatibility. Verification refuses unknown or
//! revoked publishers, revoked packages/versions, yanked versions, tampered
//! metadata/artifacts, incompatible hosts and unsigned entries.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;

use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::replen_plugins::security::{PublisherTrust, SIGNATURE_BYTES};
use crate::replen_plugins::{PluginError, RUNTIME_CAPABILITIES, UI_CAPABILITIES};

/// Current registry index schema identifier.
pub const REGISTRY_SCHEMA: &str = "replen.registry.v1";
/// Protocol tag included in each version signature payload.
pub const REGISTRY_SIGNATURE_PROTOCOL: &str = "replen-registry-signature-v1";

/// One local registry index document.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RegistryIndex {
    /// Schema identifier, always `REGISTRY_SCHEMA`.
    pub schema: String,
    /// Packages published in this index.
    pub packages: Vec<RegistryPackage>,
    /// Index-level revocations applied before trust checks.
    #[serde(default)]
    pub revoked: RegistryRevocations,
}

/// Revoked publishers, keys, packages or exact versions.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RegistryRevocations {
    /// Publisher name to revocation reason.
    #[serde(default)]
    pub publishers: BTreeMap<String, String>,
    /// Publisher public-key hex to revocation reason.
    #[serde(default)]
    pub keys: BTreeMap<String, String>,
    /// Package name to revocation reason.
    #[serde(default)]
    pub packages: BTreeMap<String, String>,
    /// Exact package version key name@version to revocation reason.
    #[serde(default)]
    pub versions: BTreeMap<String, String>,
}

/// One registry package with metadata, compatibility and signed versions.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RegistryPackage {
    /// Stable package name, e.g. acme/demo.
    pub name: String,
    /// Publisher identity matching the trust key name.
    pub publisher: String,
    /// Short package description shown before install.
    pub description: String,
    /// Relative or allowlisted documentation path/URL.
    pub docs: String,
    /// Optional screenshot paths/URLs.
    #[serde(default)]
    pub screenshots: Vec<String>,
    /// Declared runtime/UI capabilities (closed catalog).
    pub capabilities: Vec<String>,
    /// Host version and manifest/schema compatibility.
    pub compatibility: RegistryCompatibility,
    /// Available signed versions.
    pub versions: Vec<RegistryVersion>,
}

/// Host version range and manifest/schema versions a package accepts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RegistryCompatibility {
    /// Minimum host semantic version.
    pub min_host_version: String,
    /// Optional inclusive maximum host semantic version.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_host_version: Option<String>,
    /// Manifest schema versions this package can provide.
    pub manifest_versions: Vec<u32>,
    /// Host plugin/UI schema versions this package was built for.
    pub schema_versions: Vec<u32>,
}

/// One signed package version.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RegistryVersion {
    /// Semantic version string.
    pub version: String,
    /// BLAKE3 hex digest of the package artifact.
    pub digest: String,
    /// Hex Ed25519 signature by the publisher over the canonical payload.
    pub signature: String,
    /// Optional local artifact locator relative to the registry index.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub artifact: Option<String>,
    /// Manifest schema version for this artifact.
    pub manifest_version: u32,
    /// Plugin/UI schema version this artifact targets.
    pub schema_version: u32,
    /// Operator-visible yank marker.
    #[serde(default)]
    pub yanked: bool,
    /// Version-specific revocation reason.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revoked: Option<String>,
}

/// Verified package version selected from a registry index.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifiedRegistryVersion {
    /// Package name.
    pub name: String,
    /// Publisher identity.
    pub publisher: String,
    /// Selected version.
    pub version: String,
    /// Verified artifact digest.
    pub digest: String,
    /// Publisher key id (first 16 hex of BLAKE3 over public key).
    pub key_id: String,
    /// Whether the version was explicitly yanked (always false for selection).
    pub yanked: bool,
}

fn parse_version(text: &str) -> Result<(u64, u64, u64), PluginError> {
    let parts: Vec<&str> = text.split('.').collect();
    if parts.len() != 3 {
        return Err(PluginError::Registry(format!(
            "version {text:?} must be major.minor.patch"
        )));
    }
    let parse = |part: &str, label: &str| {
        part.parse::<u64>()
            .map_err(|_| PluginError::Registry(format!("version {text:?} has invalid {label}")))
    };
    Ok((
        parse(parts[0], "major")?,
        parse(parts[1], "minor")?,
        parse(parts[2], "patch")?,
    ))
}

fn is_hex_len(text: &str, bytes: usize) -> bool {
    text.len() == bytes * 2 && text.bytes().all(|byte| byte.is_ascii_hexdigit())
}

fn safe_namespace_segment(segment: &str) -> bool {
    !segment.is_empty()
        && segment.len() <= 64
        && !segment.starts_with('.')
        && segment.bytes().all(|byte| {
            byte.is_ascii_lowercase()
                || byte.is_ascii_digit()
                || byte == b'-'
                || byte == b'_'
                || byte == b'.'
        })
}

fn validate_metadata(package: &RegistryPackage) -> Result<(), PluginError> {
    if !safe_namespace_segment(&package.publisher) {
        return Err(PluginError::Registry(format!(
            "{}: publisher {:?} must be a lowercase namespace segment",
            package.name, package.publisher
        )));
    }
    let mut segments = package.name.split('/');
    let namespace = segments.next().unwrap_or_default();
    let slug = segments.next().unwrap_or_default();
    if segments.next().is_some()
        || !safe_namespace_segment(namespace)
        || !safe_namespace_segment(slug)
    {
        return Err(PluginError::Registry(format!(
            "{}: package name must be a publisher/slug namespace with safe lowercase segments",
            package.name
        )));
    }
    if namespace != package.publisher {
        return Err(PluginError::Registry(format!(
            "{}: package namespace {namespace:?} is not owned by publisher {:?}",
            package.name, package.publisher
        )));
    }
    if package.docs.trim().is_empty() {
        return Err(PluginError::Registry(format!(
            "{}: docs reference is required",
            package.name
        )));
    }
    if package.capabilities.is_empty() {
        return Err(PluginError::Registry(format!(
            "{}: capabilities must not be empty",
            package.name
        )));
    }
    let closed: BTreeSet<&str> = RUNTIME_CAPABILITIES
        .iter()
        .chain(UI_CAPABILITIES.iter())
        .copied()
        .collect();
    let mut seen = BTreeSet::new();
    for capability in &package.capabilities {
        if !closed.contains(capability.as_str()) {
            return Err(PluginError::Registry(format!(
                "{}: unknown capability {capability:?}",
                package.name
            )));
        }
        if !seen.insert(capability.as_str()) {
            return Err(PluginError::Registry(format!(
                "{}: duplicate capability {capability:?}",
                package.name
            )));
        }
    }
    let min = parse_version(&package.compatibility.min_host_version)?;
    if let Some(max_text) = &package.compatibility.max_host_version {
        let max = parse_version(max_text)?;
        if max < min {
            return Err(PluginError::Registry(format!(
                "{}: max host version is below min host version",
                package.name
            )));
        }
    }
    if package.compatibility.manifest_versions.is_empty()
        || package.compatibility.schema_versions.is_empty()
    {
        return Err(PluginError::Registry(format!(
            "{}: compatibility manifest_versions and schema_versions must not be empty",
            package.name
        )));
    }
    Ok(())
}

/// Caller request for selecting and verifying one registry package version.
#[derive(Debug, Clone, Copy)]
pub struct RegistryRequest<'a> {
    /// Package name to resolve.
    pub package: &'a str,
    /// Exact version to verify; None selects the newest installable version.
    pub version: Option<&'a str>,
    /// Running host semantic version.
    pub host_version: &'a str,
    /// Requested plugin manifest schema version.
    pub manifest_version: u32,
    /// Requested plugin/UI schema version.
    pub schema_version: u32,
    /// Optional artifact bytes to verify against the signed digest.
    pub artifact: Option<&'a [u8]>,
}

impl RegistryIndex {
    /// Read and validate a registry index JSON file.
    ///
    /// # Errors
    ///
    /// Returns a registry error for unreadable JSON or invalid metadata.
    pub fn load(path: &Path) -> Result<Self, PluginError> {
        let text = fs::read_to_string(path).map_err(|error| {
            PluginError::Registry(format!("cannot read {}: {error}", path.display()))
        })?;
        Self::parse(&text)
    }

    /// Parse and validate a registry index JSON document.
    ///
    /// # Errors
    ///
    /// Returns a registry error for malformed JSON or invalid metadata.
    pub fn parse(text: &str) -> Result<Self, PluginError> {
        let index: Self = serde_json::from_str(text).map_err(|error| {
            PluginError::Registry(format!("invalid registry index JSON: {error}"))
        })?;
        index.validate()?;
        Ok(index)
    }

    /// Validate schema, package metadata, duplicates and digest/signature shape.
    ///
    /// # Errors
    ///
    /// Returns a registry error naming the malformed package or version.
    pub fn validate(&self) -> Result<(), PluginError> {
        if self.schema != REGISTRY_SCHEMA {
            return Err(PluginError::Registry(format!(
                "unsupported registry schema {:?}; expected {REGISTRY_SCHEMA}",
                self.schema
            )));
        }
        let mut package_names = BTreeSet::new();
        for package in &self.packages {
            validate_metadata(package)?;
            if !package_names.insert(package.name.as_str()) {
                return Err(PluginError::Registry(format!(
                    "duplicate registry package {}",
                    package.name
                )));
            }
            if package.versions.is_empty() {
                return Err(PluginError::Registry(format!(
                    "{}: package has no versions",
                    package.name
                )));
            }
            let mut versions = BTreeSet::new();
            for version in &package.versions {
                parse_version(&version.version)?;
                if !versions.insert(version.version.as_str()) {
                    return Err(PluginError::Registry(format!(
                        "{}: duplicate version {}",
                        package.name, version.version
                    )));
                }
                if !is_hex_len(&version.digest, 32) {
                    return Err(PluginError::Registry(format!(
                        "{}@{}: digest must be 64 hex characters",
                        package.name, version.version
                    )));
                }
                if let Some(artifact) = &version.artifact
                    && (artifact.trim().is_empty() || artifact.chars().any(char::is_control))
                {
                    return Err(PluginError::Registry(format!(
                        "{}@{}: artifact locator is empty or contains a control character",
                        package.name, version.version
                    )));
                }
                if !is_hex_len(&version.signature, SIGNATURE_BYTES) {
                    return Err(PluginError::Registry(format!(
                        "{}@{}: signature must be 128 hex characters",
                        package.name, version.version
                    )));
                }
                if !package
                    .compatibility
                    .manifest_versions
                    .contains(&version.manifest_version)
                {
                    return Err(PluginError::Registry(format!(
                        "{}@{}: manifest_version {} is not declared compatible",
                        package.name, version.version, version.manifest_version
                    )));
                }
                if !package
                    .compatibility
                    .schema_versions
                    .contains(&version.schema_version)
                {
                    return Err(PluginError::Registry(format!(
                        "{}@{}: schema_version {} is not declared compatible",
                        package.name, version.version, version.schema_version
                    )));
                }
                if version
                    .revoked
                    .as_deref()
                    .is_some_and(|reason| reason.trim().is_empty())
                {
                    return Err(PluginError::Registry(format!(
                        "{}@{}: revocation reason must not be empty",
                        package.name, version.version
                    )));
                }
            }
        }
        Ok(())
    }

    /// Find one package by exact name.
    ///
    /// # Errors
    ///
    /// Returns a registry error when the package is absent.
    pub fn package(&self, name: &str) -> Result<&RegistryPackage, PluginError> {
        self.packages
            .iter()
            .find(|package| package.name == name)
            .ok_or_else(|| PluginError::Registry(format!("unknown registry package {name}")))
    }
}

/// Canonical bytes signed by a publisher for one package version.
///
/// The payload covers package identity, metadata, docs/screenshots,
/// capabilities, compatibility and artifact digest. Signature, yank and
/// revocation fields are excluded so revocation can be applied independently.
///
/// # Errors
///
/// Returns a registry error if the canonical JSON cannot be serialized.
pub fn version_signing_payload(
    package: &RegistryPackage,
    version: &RegistryVersion,
) -> Result<Vec<u8>, PluginError> {
    let value = json!({
        "protocol": REGISTRY_SIGNATURE_PROTOCOL,
        "schema": REGISTRY_SCHEMA,
        "name": package.name,
        "publisher": package.publisher,
        "description": package.description,
        "docs": package.docs,
        "screenshots": package.screenshots,
        "capabilities": package.capabilities,
        "compatibility": package.compatibility,
        "version": version.version,
        "digest": version.digest,
        "artifact": version.artifact,
        "manifest_version": version.manifest_version,
        "schema_version": version.schema_version,
    });
    serde_json::to_vec(&value)
        .map_err(|error| PluginError::Registry(format!("cannot encode registry payload: {error}")))
}

/// Registry verifier backed by operator publisher trust.
#[derive(Debug, Clone)]
pub struct RegistryVerifier {
    trust: PublisherTrust,
}

impl RegistryVerifier {
    /// Build a verifier from already-loaded publisher trust.
    #[must_use]
    pub const fn new(trust: PublisherTrust) -> Self {
        Self { trust }
    }

    /// Load operator publisher trust from a TOML trust file.
    ///
    /// # Errors
    ///
    /// Returns the same trust errors as `PublisherTrust::load`.
    pub fn from_trust_file(path: &Path) -> Result<Self, PluginError> {
        Ok(Self::new(PublisherTrust::load(path)?))
    }

    /// Verify a requested version, or select the newest installable version.
    ///
    /// # Errors
    ///
    /// Refuses missing packages/versions, unsigned or unknown publishers,
    /// revoked publishers/keys/packages/versions, yanked versions, incompatible
    /// host/manifest/schema versions, bad digests and tampered signatures.
    pub fn verify(
        &self,
        index: &RegistryIndex,
        request: &RegistryRequest<'_>,
    ) -> Result<VerifiedRegistryVersion, PluginError> {
        index.validate()?;
        let package = index.package(request.package)?;
        check_package_revoked(index, package)?;
        let version = match request.version {
            Some(version) => package
                .versions
                .iter()
                .find(|candidate| candidate.version == version)
                .ok_or_else(|| {
                    PluginError::Registry(format!(
                        "{} does not publish version {version}",
                        package.name
                    ))
                })?,
            None => newest_installable(index, package)?,
        };
        self.verify_one(index, package, version, request)
    }

    fn verify_one(
        &self,
        index: &RegistryIndex,
        package: &RegistryPackage,
        version: &RegistryVersion,
        request: &RegistryRequest<'_>,
    ) -> Result<VerifiedRegistryVersion, PluginError> {
        let key = format!("{}@{}", package.name, version.version);
        if let Some(reason) = index.revoked.versions.get(&key) {
            return Err(PluginError::Revoked(format!(
                "registry version {key} is revoked: {reason}"
            )));
        }
        if let Some(reason) = &version.revoked {
            return Err(PluginError::Revoked(format!(
                "registry version {key} is revoked: {reason}"
            )));
        }
        if version.yanked {
            return Err(PluginError::Registry(format!(
                "registry version {key} is yanked"
            )));
        }
        let Some(key_hex) = self.trust.publisher_key_hex(&package.publisher) else {
            return Err(PluginError::Signature(format!(
                "registry package {} names unknown publisher {}",
                package.name, package.publisher
            )));
        };
        if let Some(reason) = index.revoked.keys.get(&key_hex) {
            return Err(PluginError::Revoked(format!(
                "publisher key for {} is revoked: {reason}",
                package.publisher
            )));
        }
        check_compatibility(package, version, request)?;
        if let Some(artifact) = request.artifact {
            let actual = blake3::hash(artifact).to_hex().to_string();
            if actual != version.digest {
                return Err(PluginError::Digest {
                    expected: version.digest.clone(),
                    actual,
                });
            }
        }
        let payload = version_signing_payload(package, version)?;
        let key_id =
            self.trust
                .verify_detached(&package.publisher, &payload, &version.signature)?;
        Ok(VerifiedRegistryVersion {
            name: package.name.clone(),
            publisher: package.publisher.clone(),
            version: version.version.clone(),
            digest: version.digest.clone(),
            key_id,
            yanked: version.yanked,
        })
    }
}

fn check_package_revoked(
    index: &RegistryIndex,
    package: &RegistryPackage,
) -> Result<(), PluginError> {
    if let Some(reason) = index.revoked.packages.get(&package.name) {
        return Err(PluginError::Revoked(format!(
            "registry package {} is revoked: {reason}",
            package.name
        )));
    }
    if let Some(reason) = index.revoked.publishers.get(&package.publisher) {
        return Err(PluginError::Revoked(format!(
            "publisher {} is revoked: {reason}",
            package.publisher
        )));
    }
    Ok(())
}

fn newest_installable<'a>(
    index: &RegistryIndex,
    package: &'a RegistryPackage,
) -> Result<&'a RegistryVersion, PluginError> {
    let mut candidates: Vec<&RegistryVersion> = package
        .versions
        .iter()
        .filter(|version| !version.yanked && version.revoked.is_none())
        .filter(|version| {
            let key = format!("{}@{}", package.name, version.version);
            !index.revoked.versions.contains_key(&key)
        })
        .collect();
    candidates.sort_by(|left, right| {
        parse_version(&right.version)
            .ok()
            .cmp(&parse_version(&left.version).ok())
    });
    candidates.into_iter().next().ok_or_else(|| {
        PluginError::Registry(format!(
            "registry package {} has no installable versions",
            package.name
        ))
    })
}

fn check_compatibility(
    package: &RegistryPackage,
    version: &RegistryVersion,
    request: &RegistryRequest<'_>,
) -> Result<(), PluginError> {
    if version.manifest_version != request.manifest_version
        || !package
            .compatibility
            .manifest_versions
            .contains(&request.manifest_version)
    {
        return Err(PluginError::Registry(format!(
            "{}@{}: manifest version {} is incompatible (requested {}, supported {:?})",
            package.name,
            version.version,
            version.manifest_version,
            request.manifest_version,
            package.compatibility.manifest_versions
        )));
    }
    if version.schema_version != request.schema_version
        || !package
            .compatibility
            .schema_versions
            .contains(&request.schema_version)
    {
        return Err(PluginError::Registry(format!(
            "{}@{}: schema version {} is incompatible (requested {}, supported {:?})",
            package.name,
            version.version,
            version.schema_version,
            request.schema_version,
            package.compatibility.schema_versions
        )));
    }
    let host = parse_version(request.host_version)?;
    let min = parse_version(&package.compatibility.min_host_version)?;
    let max = package
        .compatibility
        .max_host_version
        .as_deref()
        .map(parse_version)
        .transpose()?;
    if host < min || max.is_some_and(|limit| host > limit) {
        let upper = package
            .compatibility
            .max_host_version
            .as_deref()
            .unwrap_or("any");
        return Err(PluginError::Registry(format!(
            "{}@{}: incompatible host version {} (requires {}..={})",
            package.name,
            version.version,
            request.host_version,
            package.compatibility.min_host_version,
            upper
        )));
    }
    Ok(())
}
