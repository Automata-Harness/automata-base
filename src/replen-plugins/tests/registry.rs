// SPDX-License-Identifier: MIT OR Apache-2.0
use std::fs;
use std::path::Path;

use replen_base::replen_plugins::PluginError;
use replen_base::replen_plugins::registry::{
    REGISTRY_SCHEMA, RegistryCompatibility, RegistryIndex, RegistryPackage, RegistryRequest,
    RegistryRevocations, RegistryVerifier, RegistryVersion, version_signing_payload,
};
use replen_base::replen_plugins::security::{PublisherTrust, hex_encode};
use ring::rand::SystemRandom;
use ring::signature::{Ed25519KeyPair, KeyPair};
use serde_json::json;

struct Fixture {
    root: replen_base::replen_testkit::TempDir,
    pair: Ed25519KeyPair,
}

fn fixture() -> Fixture {
    let rng = SystemRandom::new();
    let pkcs8 =
        Ed25519KeyPair::generate_pkcs8(&rng).unwrap_or_else(|error| panic!("{}: {error:?}", "key"));
    let pair = Ed25519KeyPair::from_pkcs8(pkcs8.as_ref())
        .unwrap_or_else(|error| panic!("{}: {error:?}", "pair"));
    Fixture {
        root: replen_base::replen_testkit::TempDir::new("registry-fixture")
            .unwrap_or_else(|error| panic!("{}: {error:?}", "temp")),
        pair,
    }
}

fn write_trust(root: &Path, pair: &Ed25519KeyPair, revoked: &str) -> std::path::PathBuf {
    let path = root.join("plugin-trust.toml");
    let text = format!(
        "version = 1\nrequire_signed = true\n[keys]\nacme = \"{}\"\n{revoked}",
        hex_encode(pair.public_key().as_ref())
    );
    fs::write(&path, text).unwrap_or_else(|error| panic!("{}: {error:?}", "trust"));
    path
}

fn signed_version(
    package: &RegistryPackage,
    pair: &Ed25519KeyPair,
    version: &str,
    artifact: &[u8],
    manifest_version: u32,
    schema_version: u32,
) -> RegistryVersion {
    let mut entry = RegistryVersion {
        version: version.to_owned(),
        digest: blake3::hash(artifact).to_hex().to_string(),
        signature: "00".repeat(64),
        artifact: None,
        manifest_version,
        schema_version,
        yanked: false,
        revoked: None,
    };
    let payload = version_signing_payload(package, &entry)
        .unwrap_or_else(|error| panic!("{}: {error:?}", "payload"));
    entry.signature = hex_encode(pair.sign(&payload).as_ref());
    entry
}

fn build_package(pair: &Ed25519KeyPair) -> (RegistryPackage, Vec<(&'static str, Vec<u8>)>) {
    let mut package = RegistryPackage {
        name: "acme/demo".to_owned(),
        publisher: "acme".to_owned(),
        description: "Signed local demo plugin".to_owned(),
        docs: "docs/plugins/demo.md".to_owned(),
        screenshots: vec!["screenshots/demo.png".to_owned()],
        capabilities: vec!["tool:register".to_owned()],
        compatibility: RegistryCompatibility {
            min_host_version: "0.1.0".to_owned(),
            max_host_version: Some("1.0.0".to_owned()),
            manifest_versions: vec![2],
            schema_versions: vec![1],
        },
        versions: Vec::new(),
    };
    let artifacts = vec![
        ("0.1.0", b"demo artifact 0.1.0".to_vec()),
        ("0.2.0", b"demo artifact 0.2.0".to_vec()),
    ];
    for (version, artifact) in &artifacts {
        let entry = signed_version(&package, pair, version, artifact, 2, 1);
        package.versions.push(entry);
    }
    (package, artifacts)
}

fn index(package: RegistryPackage) -> RegistryIndex {
    RegistryIndex {
        schema: REGISTRY_SCHEMA.to_owned(),
        packages: vec![package],
        revoked: RegistryRevocations::default(),
    }
}

const fn request<'a>(version: Option<&'a str>, artifact: Option<&'a [u8]>) -> RegistryRequest<'a> {
    RegistryRequest {
        package: "acme/demo",
        version,
        host_version: "0.5.0",
        manifest_version: 2,
        schema_version: 1,
        artifact,
    }
}

fn write_index(root: &Path, index: &RegistryIndex) -> std::path::PathBuf {
    let path = root.join("index.json");
    fs::write(
        &path,
        serde_json::to_string_pretty(index).unwrap_or_else(|error| panic!("json: {error:?}")),
    )
    .unwrap_or_else(|error| panic!("write: {error:?}"));
    path
}

fn trust_key(pair: &Ed25519KeyPair) -> String {
    hex_encode(pair.public_key().as_ref())
}

#[test]
fn signed_local_registry_fixture_verifies_newest_and_exact_version() {
    let fixture = fixture();
    let (package, artifacts) = build_package(&fixture.pair);
    let index = index(package);
    let index_path = write_index(fixture.root.path(), &index);
    let trust_path = write_trust(fixture.root.path(), &fixture.pair, "");
    let loaded =
        RegistryIndex::load(&index_path).unwrap_or_else(|error| panic!("loaded index: {error:?}"));
    let verifier = RegistryVerifier::from_trust_file(&trust_path)
        .unwrap_or_else(|error| panic!("trust: {error:?}"));
    let newest = verifier
        .verify(&loaded, &request(None, Some(&artifacts[1].1)))
        .unwrap_or_else(|error| panic!("newest verifies: {error:?}"));
    assert_eq!(newest.name, "acme/demo");
    assert_eq!(newest.publisher, "acme");
    assert_eq!(newest.version, "0.2.0");
    assert_eq!(
        newest.digest,
        blake3::hash(&artifacts[1].1).to_hex().to_string()
    );
    assert_eq!(newest.key_id.len(), 16);
    assert!(!newest.yanked);
    let exact = verifier
        .verify(&loaded, &request(Some("0.1.0"), Some(&artifacts[0].1)))
        .unwrap_or_else(|error| panic!("exact version verifies: {error:?}"));
    assert_eq!(exact.version, "0.1.0");
    assert_eq!(
        exact.digest,
        blake3::hash(&artifacts[0].1).to_hex().to_string()
    );
}

#[test]
fn tampered_metadata_digest_capability_and_signature_are_refused() {
    let fixture = fixture();
    let (package, _artifacts) = build_package(&fixture.pair);
    let original = index(package);
    let trust_path = write_trust(fixture.root.path(), &fixture.pair, "");
    let verifier = RegistryVerifier::from_trust_file(&trust_path)
        .unwrap_or_else(|error| panic!("trust: {error:?}"));

    let mut metadata = original.clone();
    metadata.packages[0].description = "Tampered description".to_owned();
    let error = verifier
        .verify(&metadata, &request(Some("0.2.0"), None))
        .err()
        .unwrap_or_else(|| panic!("metadata tamper refused"));
    assert!(matches!(error, PluginError::Signature(_)), "{error:?}");

    let mut capability = original.clone();
    capability.packages[0].capabilities = vec!["command:register".to_owned()];
    let error = verifier
        .verify(&capability, &request(Some("0.2.0"), None))
        .err()
        .unwrap_or_else(|| panic!("capability tamper refused"));
    assert!(matches!(error, PluginError::Signature(_)), "{error:?}");

    let mut digest = original.clone();
    digest.packages[0].versions[1].digest = "11".repeat(32);
    let error = verifier
        .verify(&digest, &request(Some("0.2.0"), None))
        .err()
        .unwrap_or_else(|| panic!("digest tamper refused"));
    assert!(matches!(error, PluginError::Signature(_)), "{error:?}");

    let error = verifier
        .verify(
            &original,
            &request(Some("0.2.0"), Some(b"different artifact")),
        )
        .err()
        .unwrap_or_else(|| panic!("artifact digest mismatch refused"));
    assert!(matches!(error, PluginError::Digest { .. }), "{error:?}");

    let mut signature = original.clone();
    let mut bytes = signature.packages[0].versions[1]
        .signature
        .clone()
        .into_bytes();
    bytes[0] = if bytes[0] == b'a' { b'b' } else { b'a' };
    signature.packages[0].versions[1].signature =
        String::from_utf8(bytes).unwrap_or_else(|error| panic!("ascii: {error:?}"));
    let error = verifier
        .verify(&signature, &request(Some("0.2.0"), None))
        .err()
        .unwrap_or_else(|| panic!("bad signature refused"));
    assert!(matches!(error, PluginError::Signature(_)), "{error:?}");

    let mut publisher = original.clone();
    publisher.packages[0].name = "unknown/demo".to_owned();
    publisher.packages[0].publisher = "unknown".to_owned();
    let error = verifier
        .verify(
            &publisher,
            &RegistryRequest {
                package: "unknown/demo",
                ..request(Some("0.2.0"), None)
            },
        )
        .err()
        .unwrap_or_else(|| panic!("unknown publisher refused"));
    assert!(matches!(error, PluginError::Signature(_)), "{error:?}");

    let mut escalation = original;
    escalation.packages[0].capabilities = vec!["fs:write:all".to_owned()];
    let error = escalation
        .validate()
        .err()
        .unwrap_or_else(|| panic!("unknown capability refused"));
    assert!(matches!(error, PluginError::Registry(_)), "{error:?}");
}

#[test]
fn revoked_publishers_keys_packages_and_versions_are_refused() {
    let fixture = fixture();
    let (package, artifacts) = build_package(&fixture.pair);
    let original = index(package);
    let trust_path = write_trust(fixture.root.path(), &fixture.pair, "");
    let verifier = RegistryVerifier::from_trust_file(&trust_path)
        .unwrap_or_else(|error| panic!("trust: {error:?}"));

    let mut revoked_publisher = original.clone();
    revoked_publisher
        .revoked
        .publishers
        .insert("acme".to_owned(), "compromised".to_owned());
    let error = verifier
        .verify(&revoked_publisher, &request(Some("0.2.0"), None))
        .err()
        .unwrap_or_else(|| panic!("revoked publisher refused"));
    assert!(matches!(error, PluginError::Revoked(_)), "{error:?}");

    let mut revoked_key = original.clone();
    revoked_key
        .revoked
        .keys
        .insert(trust_key(&fixture.pair), "rotated".to_owned());
    let error = verifier
        .verify(&revoked_key, &request(Some("0.2.0"), None))
        .err()
        .unwrap_or_else(|| panic!("revoked key refused"));
    assert!(matches!(error, PluginError::Revoked(_)), "{error:?}");

    let mut revoked_package = original.clone();
    revoked_package
        .revoked
        .packages
        .insert("acme/demo".to_owned(), "removed".to_owned());
    let error = verifier
        .verify(&revoked_package, &request(Some("0.2.0"), None))
        .err()
        .unwrap_or_else(|| panic!("revoked package refused"));
    assert!(matches!(error, PluginError::Revoked(_)), "{error:?}");

    let mut revoked_version = original.clone();
    revoked_version
        .revoked
        .versions
        .insert("acme/demo@0.2.0".to_owned(), "bad build".to_owned());
    let error = verifier
        .verify(&revoked_version, &request(Some("0.2.0"), None))
        .err()
        .unwrap_or_else(|| panic!("revoked version refused"));
    assert!(matches!(error, PluginError::Revoked(_)), "{error:?}");
    let fallback = verifier
        .verify(&revoked_version, &request(None, Some(&artifacts[0].1)))
        .unwrap_or_else(|error| panic!("revoked newest skipped: {error:?}"));
    assert_eq!(fallback.version, "0.1.0");

    let mut inline_revoked = original.clone();
    inline_revoked.packages[0].versions[1].revoked = Some("compromised".to_owned());
    let error = verifier
        .verify(&inline_revoked, &request(Some("0.2.0"), None))
        .err()
        .unwrap_or_else(|| panic!("inline revoked version refused"));
    assert!(matches!(error, PluginError::Revoked(_)), "{error:?}");

    let mut yanked = original.clone();
    yanked.packages[0].versions[1].yanked = true;
    let error = verifier
        .verify(&yanked, &request(Some("0.2.0"), None))
        .err()
        .unwrap_or_else(|| panic!("yanked version refused"));
    assert!(matches!(error, PluginError::Registry(_)), "{error:?}");
    let selected = verifier
        .verify(&yanked, &request(None, Some(&artifacts[0].1)))
        .unwrap_or_else(|error| panic!("yanked newest skipped: {error:?}"));
    assert_eq!(selected.version, "0.1.0");

    let revoked_trust = write_trust(
        fixture.root.path(),
        &fixture.pair,
        "[revoked]\nacme = \"key rotated\"\n",
    );
    let trust = PublisherTrust::load(&revoked_trust)
        .unwrap_or_else(|error| panic!("{}: {error:?}", "revoked trust"));
    let verifier = RegistryVerifier::new(trust);
    let error = verifier
        .verify(&original, &request(Some("0.2.0"), None))
        .err()
        .unwrap_or_else(|| panic!("{}", "trust-revoked publisher refused"));
    assert!(matches!(error, PluginError::Revoked(_)), "{error:?}");
}

#[test]
fn incompatible_host_manifest_schema_and_malformed_index_are_refused() {
    let fixture = fixture();
    let (package, _artifacts) = build_package(&fixture.pair);
    let original = index(package);
    let trust_path = write_trust(fixture.root.path(), &fixture.pair, "");
    let verifier = RegistryVerifier::from_trust_file(&trust_path)
        .unwrap_or_else(|error| panic!("{}: {error:?}", "trust"));

    for host in ["0.0.9", "2.0.0"] {
        let mut req = request(Some("0.2.0"), None);
        req.host_version = host;
        let error = verifier
            .verify(&original, &req)
            .err()
            .unwrap_or_else(|| panic!("{}", "incompatible host refused"));
        assert!(matches!(error, PluginError::Registry(_)), "{error:?}");
        assert!(
            error.to_string().contains("incompatible host version"),
            "{error}"
        );
    }
    let mut manifest = request(Some("0.2.0"), None);
    manifest.manifest_version = 99;
    let error = verifier
        .verify(&original, &manifest)
        .err()
        .unwrap_or_else(|| panic!("{}", "incompatible manifest refused"));
    assert!(matches!(error, PluginError::Registry(_)), "{error:?}");
    let mut schema = request(Some("0.2.0"), None);
    schema.schema_version = 2;
    let error = verifier
        .verify(&original, &schema)
        .err()
        .unwrap_or_else(|| panic!("{}", "incompatible schema refused"));
    assert!(matches!(error, PluginError::Registry(_)), "{error:?}");
    let error = verifier
        .verify(&original, &request(Some("9.9.9"), None))
        .err()
        .unwrap_or_else(|| panic!("{}", "unknown version refused"));
    assert!(matches!(error, PluginError::Registry(_)), "{error:?}");

    let bad_schema = json!({
        "schema": "replen.registry.v0",
        "packages": []
    });
    let error = RegistryIndex::parse(&bad_schema.to_string())
        .err()
        .unwrap_or_else(|| panic!("{}", "bad schema refused"));
    assert!(matches!(error, PluginError::Registry(_)), "{error:?}");
    let error = RegistryIndex::parse("{not json")
        .err()
        .unwrap_or_else(|| panic!("{}", "bad json refused"));
    assert!(matches!(error, PluginError::Registry(_)), "{error:?}");
    let mut short_digest = original.clone();
    short_digest.packages[0].versions[0].digest = "00".to_owned();
    assert!(short_digest.validate().is_err());
    let mut short_signature = original;
    short_signature.packages[0].versions[0].signature = "00".to_owned();
    assert!(short_signature.validate().is_err());
}

#[test]
fn namespaced_package_identity_prevents_squatting_and_unsafe_names() {
    let fixture = fixture();
    let (package, _artifacts) = build_package(&fixture.pair);
    for name in [
        "demo",
        "other/demo",
        "acme/demo/extra",
        "acme/../demo",
        "acme/Demo",
        "acme/",
        "/demo",
    ] {
        let mut candidate = package.clone();
        candidate.name = name.to_owned();
        assert!(
            index(candidate).validate().is_err(),
            "unsafe package name accepted: {name}"
        );
    }
    let mut publisher = package;
    publisher.publisher = "other".to_owned();
    assert!(index(publisher).validate().is_err());
}
