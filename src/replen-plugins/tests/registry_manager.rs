// SPDX-License-Identifier: MIT OR Apache-2.0
use std::fs;
use std::path::{Path, PathBuf};

use replen_base::replen_plugins::manager::{
    RegistryManager, RegistryOptions, artifact_tree_digest,
};
use replen_base::replen_plugins::registry::{
    REGISTRY_SCHEMA, RegistryCompatibility, RegistryIndex, RegistryPackage, RegistryRevocations,
    RegistryVerifier, RegistryVersion, version_signing_payload,
};
use replen_base::replen_plugins::security::{PublisherTrust, hex_encode};
use replen_base::replen_plugins::{
    MANIFEST_VERSION, PluginError, PluginManifest, RuntimePart, all_targets,
};
use ring::rand::SystemRandom;
use ring::signature::{Ed25519KeyPair, KeyPair};

struct Fixture {
    temp: replen_base::replen_testkit::TempDir,
    workspace: PathBuf,
    index: PathBuf,
    trust: PathBuf,
    pair: Ed25519KeyPair,
}

fn fixture() -> Fixture {
    let rng = SystemRandom::new();
    let pkcs8 =
        Ed25519KeyPair::generate_pkcs8(&rng).unwrap_or_else(|error| panic!("{}: {error:?}", "key"));
    let pair = Ed25519KeyPair::from_pkcs8(pkcs8.as_ref())
        .unwrap_or_else(|error| panic!("{}: {error:?}", "pair"));
    let temp = replen_base::replen_testkit::TempDir::new("registry-manager")
        .unwrap_or_else(|error| panic!("{}: {error:?}", "temp"));
    let workspace = temp.path().join("workspace");
    fs::create_dir_all(workspace.join(".replen"))
        .unwrap_or_else(|error| panic!("{}: {error:?}", "workspace"));
    let index = temp.path().join("index.json");
    let trust = temp.path().join("plugin-trust.toml");
    let text = format!(
        "version = 1\nrequire_signed = true\n[keys]\nacme = \"{}\"\n",
        hex_encode(pair.public_key().as_ref())
    );
    fs::write(&trust, text).unwrap_or_else(|error| panic!("{}: {error:?}", "trust"));
    Fixture {
        temp,
        workspace,
        index,
        trust,
        pair,
    }
}

fn write_artifact(
    root: &Path,
    directory: &str,
    manifest_name: &str,
    version: &str,
    capabilities: &[&str],
) -> PathBuf {
    let dir = root.join(directory);
    fs::create_dir_all(&dir).unwrap_or_else(|error| panic!("{}: {error:?}", "artifact dir"));
    let manifest = PluginManifest {
        name: manifest_name.to_owned(),
        version: version.to_owned(),
        description: "Registry fixture plugin".to_owned(),
        entry: String::from("probe"),
        capabilities: Vec::new(),
        digest: None,
        targets: all_targets(),
        manifest_version: MANIFEST_VERSION,
        runtime: Some(RuntimePart {
            capabilities: capabilities.iter().map(|cap| (*cap).to_owned()).collect(),
        }),
        ui: None,
        publisher: None,
        signature: None,
        env: Vec::new(),
        require_sandbox: false,
    };
    fs::write(
        dir.join("plugin.toml"),
        toml::to_string(&manifest).unwrap_or_else(|error| panic!("{}: {error:?}", "manifest toml")),
    )
    .unwrap_or_else(|error| panic!("{}: {error:?}", "write manifest"));
    let probe = dir.join("probe");
    fs::write(
        &probe,
        format!("#!/bin/sh\necho {manifest_name} {version}\n"),
    )
    .unwrap_or_else(|error| panic!("{}: {error:?}", "probe"));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        fs::set_permissions(&probe, fs::Permissions::from_mode(0o755))
            .unwrap_or_else(|error| panic!("{}: {error:?}", "chmod"));
    }
    dir
}

fn package_with_caps(caps: &[&str]) -> RegistryPackage {
    RegistryPackage {
        name: "acme/demo".to_owned(),
        publisher: "acme".to_owned(),
        description: "Signed local demo plugin".to_owned(),
        docs: "docs/plugins/demo.md".to_owned(),
        screenshots: vec!["screenshots/demo.png".to_owned()],
        capabilities: caps.iter().map(|cap| (*cap).to_owned()).collect(),
        compatibility: RegistryCompatibility {
            min_host_version: "0.1.0".to_owned(),
            max_host_version: Some("1.0.0".to_owned()),
            manifest_versions: vec![2],
            schema_versions: vec![1],
        },
        versions: Vec::new(),
    }
}

fn signed_version(
    package: &RegistryPackage,
    pair: &Ed25519KeyPair,
    version: &str,
    artifact_locator: &str,
    artifact_dir: &Path,
) -> RegistryVersion {
    let mut entry = RegistryVersion {
        version: version.to_owned(),
        digest: artifact_tree_digest(artifact_dir)
            .unwrap_or_else(|error| panic!("{}: {error:?}", "digest")),
        signature: "00".repeat(64),
        artifact: Some(artifact_locator.to_owned()),
        manifest_version: 2,
        schema_version: 1,
        yanked: false,
        revoked: None,
    };
    let payload = version_signing_payload(package, &entry)
        .unwrap_or_else(|error| panic!("{}: {error:?}", "payload"));
    entry.signature = hex_encode(pair.sign(&payload).as_ref());
    entry
}

fn write_index(fixture: &Fixture, package: RegistryPackage) {
    let index = RegistryIndex {
        schema: REGISTRY_SCHEMA.to_owned(),
        packages: vec![package],
        revoked: RegistryRevocations::default(),
    };
    fs::write(
        &fixture.index,
        serde_json::to_string_pretty(&index)
            .unwrap_or_else(|error| panic!("{}: {error:?}", "json")),
    )
    .unwrap_or_else(|error| panic!("{}: {error:?}", "write index"));
}

fn two_version_fixture() -> Fixture {
    let fixture = fixture();
    let package = package_with_caps(&["tool:register"]);
    let dir1 = write_artifact(
        fixture.temp.path(),
        "artifacts/demo-0.1.0",
        "demo",
        "0.1.0",
        &["tool:register"],
    );
    let dir2 = write_artifact(
        fixture.temp.path(),
        "artifacts/demo-0.2.0",
        "demo",
        "0.2.0",
        &["tool:register"],
    );
    let mut package = package;
    package.versions.push(signed_version(
        &package,
        &fixture.pair,
        "0.1.0",
        "artifacts/demo-0.1.0",
        &dir1,
    ));
    package.versions.push(signed_version(
        &package,
        &fixture.pair,
        "0.2.0",
        "artifacts/demo-0.2.0",
        &dir2,
    ));
    write_index(&fixture, package);
    fixture
}

const fn options(version: Option<&str>) -> RegistryOptions<'_> {
    RegistryOptions {
        version,
        host_version: "0.5.0",
        manifest_version: 2,
        schema_version: 1,
    }
}

fn manager(fixture: &Fixture) -> RegistryManager {
    RegistryManager::new(&fixture.workspace, &fixture.index, &fixture.trust)
}

fn assert_config_preserved(workspace: &Path) {
    let config = workspace.join(".replen/config.toml");
    assert_eq!(
        fs::read_to_string(config)
            .unwrap_or_else(|error| panic!("{}: {error:?}", "config preserved")),
        "# custom operator configuration\n[extensions.plugins.demo]\nenabled = true\ntargets = [\"web\"]\n"
    );
}

fn install_then_update(manager: &RegistryManager, workspace: &Path) -> PathBuf {
    let plugin_dir = workspace.join(".replen/plugins/demo");
    let install = manager
        .install("acme/demo", options(Some("0.1.0")))
        .unwrap_or_else(|error| panic!("{}: {error:?}", "install"));
    assert_eq!(install.action, "install");
    assert_eq!(install.to_version.as_deref(), Some("0.1.0"));
    let manifest = PluginManifest::load(&plugin_dir.join("plugin.toml"))
        .unwrap_or_else(|error| panic!("{}: {error:?}", "manifest"));
    assert_eq!(manifest.version, "0.1.0");
    assert_eq!(
        manager
            .state()
            .unwrap_or_else(|error| panic!("{}: {error:?}", "state"))
            .packages["acme/demo"]
            .version,
        "0.1.0"
    );
    assert_config_preserved(workspace);
    let duplicate = manager
        .install("acme/demo", options(Some("0.1.0")))
        .err()
        .unwrap_or_else(|| panic!("{}", "duplicate refused"));
    assert!(
        matches!(duplicate, PluginError::Registry(_)),
        "{duplicate:?}"
    );

    let update = manager
        .update("acme/demo", options(None))
        .unwrap_or_else(|error| panic!("{}: {error:?}", "update"));
    assert_eq!(update.from_version.as_deref(), Some("0.1.0"));
    assert_eq!(update.to_version.as_deref(), Some("0.2.0"));
    let manifest = PluginManifest::load(&plugin_dir.join("plugin.toml"))
        .unwrap_or_else(|error| panic!("{}: {error:?}", "manifest"));
    assert_eq!(manifest.version, "0.2.0");
    let state = manager
        .state()
        .unwrap_or_else(|error| panic!("{}: {error:?}", "state"));
    assert_eq!(state.packages["acme/demo"].version, "0.2.0");
    assert_eq!(state.packages["acme/demo"].history.len(), 1);
    assert_eq!(state.packages["acme/demo"].history[0].version, "0.1.0");
    assert_config_preserved(workspace);
    let downgrade = manager
        .update("acme/demo", options(Some("0.1.0")))
        .err()
        .unwrap_or_else(|| panic!("{}", "downgrade refused"));
    assert!(
        matches!(downgrade, PluginError::Registry(_)),
        "{downgrade:?}"
    );
    assert_eq!(
        manager
            .state()
            .unwrap_or_else(|error| panic!("{}: {error:?}", "state"))
            .packages["acme/demo"]
            .version,
        "0.2.0"
    );
    plugin_dir
}

#[test]
fn install_update_disable_enable_and_rollback_preserve_config() {
    let fixture = two_version_fixture();
    let workspace = fixture.workspace.clone();
    fs::write(
        workspace.join(".replen/config.toml"),
        "# custom operator configuration\n[extensions.plugins.demo]\nenabled = true\ntargets = [\"web\"]\n",
    )
    .unwrap_or_else(|error| panic!("{}: {error:?}", "config"));
    let manager = manager(&fixture);
    let preview = manager
        .preview("acme/demo", options(None))
        .unwrap_or_else(|error| panic!("{}: {error:?}", "preview"));
    assert_eq!(preview.action, "install");
    assert_eq!(preview.to_version.as_deref(), Some("0.2.0"));
    assert!(preview.preview);
    assert!(!workspace.join(".replen/plugins/demo").exists());
    assert!(
        manager
            .state()
            .unwrap_or_else(|error| panic!("{}: {error:?}", "state"))
            .packages
            .is_empty()
    );

    let plugin_dir = install_then_update(&manager, &workspace);
    let disabled = manager
        .disable("acme/demo")
        .unwrap_or_else(|error| panic!("{}: {error:?}", "disable"));
    assert_eq!(disabled.action, "disable");
    assert!(!disabled.preview);
    assert!(!plugin_dir.exists());
    assert!(
        manager
            .state()
            .unwrap_or_else(|error| panic!("{}: {error:?}", "state"))
            .packages["acme/demo"]
            .disabled
    );
    assert_config_preserved(&workspace);
    let enabled = manager
        .enable("acme/demo")
        .unwrap_or_else(|error| panic!("{}: {error:?}", "enable"));
    assert_eq!(enabled.action, "enable");
    assert!(plugin_dir.join("plugin.toml").is_file());
    assert!(
        !manager
            .state()
            .unwrap_or_else(|error| panic!("{}: {error:?}", "state"))
            .packages["acme/demo"]
            .disabled
    );

    let rollback = manager
        .rollback("acme/demo", options(Some("0.2.0")))
        .unwrap_or_else(|error| panic!("{}: {error:?}", "rollback"));
    assert_eq!(rollback.from_version.as_deref(), Some("0.2.0"));
    assert_eq!(rollback.to_version.as_deref(), Some("0.1.0"));
    let manifest = PluginManifest::load(&plugin_dir.join("plugin.toml"))
        .unwrap_or_else(|error| panic!("{}: {error:?}", "manifest"));
    assert_eq!(manifest.version, "0.1.0");
    let state = manager
        .state()
        .unwrap_or_else(|error| panic!("{}: {error:?}", "state"));
    assert_eq!(state.packages["acme/demo"].version, "0.1.0");
    assert_eq!(state.packages["acme/demo"].history.len(), 0);
    assert_config_preserved(&workspace);
    let second = manager
        .rollback("acme/demo", options(Some("0.1.0")))
        .err()
        .unwrap_or_else(|| panic!("{}", "empty history refused"));
    assert!(matches!(second, PluginError::Registry(_)), "{second:?}");
}

fn assert_incompatible_and_revoked_refused(fixture: &Fixture, manager: &RegistryManager) {
    let incompatible = manager
        .install(
            "acme/demo",
            RegistryOptions {
                host_version: "0.0.1",
                ..options(None)
            },
        )
        .err()
        .unwrap_or_else(|| panic!("{}", "host refused"));
    assert!(
        matches!(incompatible, PluginError::Registry(_)),
        "{incompatible:?}"
    );

    let mut revoked_index = serde_json::from_str::<RegistryIndex>(
        &fs::read_to_string(&fixture.index)
            .unwrap_or_else(|error| panic!("{}: {error:?}", "index")),
    )
    .unwrap_or_else(|error| panic!("{}: {error:?}", "parse index"));
    revoked_index
        .revoked
        .publishers
        .insert("acme".to_owned(), "compromised".to_owned());
    fs::write(
        &fixture.index,
        serde_json::to_string_pretty(&revoked_index)
            .unwrap_or_else(|error| panic!("{}: {error:?}", "json")),
    )
    .unwrap_or_else(|error| panic!("{}: {error:?}", "revoked index"));
    let revoked = manager
        .update("acme/demo", options(Some("0.2.0")))
        .err()
        .unwrap_or_else(|| panic!("{}", "revoked refused"));
    assert!(matches!(revoked, PluginError::Revoked(_)), "{revoked:?}");
}

fn assert_escalation_and_trust_revocation_refused(fixture: &Fixture, workspace: &Path) {
    let escalation_root = fixture.temp.path().join("evil");
    fs::create_dir_all(&escalation_root).unwrap_or_else(|error| panic!("{}: {error:?}", "root"));
    let evil_dir = write_artifact(
        &escalation_root,
        "artifacts/demo-0.2.0",
        "demo",
        "0.2.0",
        &["command:register"],
    );
    let evil_package = package_with_caps(&["tool:register"]);
    let mut evil_package = evil_package;
    evil_package.versions.push(signed_version(
        &evil_package,
        &fixture.pair,
        "0.2.0",
        "artifacts/demo-0.2.0",
        &evil_dir,
    ));
    let evil_index = escalation_root.join("index.json");
    fs::write(
        &evil_index,
        serde_json::to_string_pretty(&RegistryIndex {
            schema: REGISTRY_SCHEMA.to_owned(),
            packages: vec![evil_package],
            revoked: RegistryRevocations::default(),
        })
        .unwrap_or_else(|error| panic!("{}: {error:?}", "json")),
    )
    .unwrap_or_else(|error| panic!("{}: {error:?}", "evil index"));
    let evil_workspace = escalation_root.join("workspace");
    fs::create_dir_all(&evil_workspace)
        .unwrap_or_else(|error| panic!("{}: {error:?}", "workspace"));
    let evil_manager = RegistryManager::new(&evil_workspace, &evil_index, &fixture.trust);
    let escalation = evil_manager
        .install("acme/demo", options(None))
        .err()
        .unwrap_or_else(|| panic!("{}", "capability escalation refused"));
    assert!(
        matches!(escalation, PluginError::Registry(_)),
        "{escalation:?}"
    );
    assert!(!evil_workspace.join(".replen/plugins/demo").exists());

    let bad_trust = fixture.temp.path().join("revoked-trust.toml");
    fs::write(
        &bad_trust,
        format!(
            "{}\n[revoked]\nacme = \"key rotated\"\n",
            fs::read_to_string(&fixture.trust)
                .unwrap_or_else(|error| panic!("{}: {error:?}", "trust"))
        ),
    )
    .unwrap_or_else(|error| panic!("{}: {error:?}", "trust"));
    let revoked_manager = RegistryManager::new(workspace, &fixture.index, &bad_trust);
    let trust_revoked = revoked_manager
        .update("acme/demo", options(Some("0.2.0")))
        .err()
        .unwrap_or_else(|| panic!("{}", "trust revoked refused"));
    assert!(
        matches!(trust_revoked, PluginError::Revoked(_)),
        "{trust_revoked:?}"
    );
}

#[test]
fn tampered_revoked_incompatible_and_escalated_packages_are_refused() {
    let fixture = two_version_fixture();
    let workspace = fixture.workspace.clone();
    let manager = manager(&fixture);
    manager
        .install("acme/demo", options(Some("0.1.0")))
        .unwrap_or_else(|error| panic!("{}: {error:?}", "initial install"));
    let artifact = fixture.temp.path().join("artifacts/demo-0.2.0/probe");
    let original = fs::read(&artifact).unwrap_or_else(|error| panic!("{}: {error:?}", "probe"));
    fs::write(
        &artifact,
        format!("{}\n# tampered\n", String::from_utf8_lossy(&original)),
    )
    .unwrap_or_else(|error| panic!("{}: {error:?}", "tamper"));
    let tampered = manager
        .update("acme/demo", options(None))
        .err()
        .unwrap_or_else(|| panic!("{}", "tampered artifact refused"));
    assert!(
        matches!(tampered, PluginError::Digest { .. }),
        "{tampered:?}"
    );
    assert_eq!(
        manager
            .state()
            .unwrap_or_else(|error| panic!("{}: {error:?}", "state"))
            .packages["acme/demo"]
            .version,
        "0.1.0"
    );
    assert_eq!(
        PluginManifest::load(&workspace.join(".replen/plugins/demo/plugin.toml"))
            .unwrap_or_else(|error| panic!("{}: {error:?}", "manifest"))
            .version,
        "0.1.0"
    );
    fs::write(&artifact, original).unwrap_or_else(|error| panic!("{}: {error:?}", "restore"));

    assert_incompatible_and_revoked_refused(&fixture, &manager);
    assert_escalation_and_trust_revocation_refused(&fixture, &workspace);
}

#[test]
fn preview_requires_verifiable_artifact_and_path_traversal_is_refused() {
    let fixture = two_version_fixture();
    let manager = manager(&fixture);
    let preview = manager
        .preview("acme/demo", options(Some("0.1.0")))
        .unwrap_or_else(|error| panic!("{}: {error:?}", "preview"));
    assert_eq!(preview.action, "install");
    assert!(
        !fixture
            .workspace
            .join(".replen/state/registry/state.json")
            .exists()
    );

    let mut index = serde_json::from_str::<RegistryIndex>(
        &fs::read_to_string(&fixture.index)
            .unwrap_or_else(|error| panic!("{}: {error:?}", "index")),
    )
    .unwrap_or_else(|error| panic!("{}: {error:?}", "parse"));
    index.packages[0].versions[0].artifact = Some(String::from("../outside"));
    let package = index.packages[0].clone();
    let payload = version_signing_payload(&package, &package.versions[0])
        .unwrap_or_else(|error| panic!("{}: {error:?}", "payload"));
    index.packages[0].versions[0].signature = hex_encode(fixture.pair.sign(&payload).as_ref());
    fs::write(
        &fixture.index,
        serde_json::to_string_pretty(&index)
            .unwrap_or_else(|error| panic!("{}: {error:?}", "json")),
    )
    .unwrap_or_else(|error| panic!("{}: {error:?}", "index"));
    let traversal = manager
        .preview("acme/demo", options(Some("0.1.0")))
        .err()
        .unwrap_or_else(|| panic!("{}", "traversal refused"));
    assert!(
        matches!(traversal, PluginError::Registry(_)),
        "{traversal:?}"
    );

    let revoked = RegistryVerifier::from_trust_file(&fixture.trust)
        .unwrap_or_else(|error| panic!("{}: {error:?}", "trust"));
    let loaded = RegistryIndex::load(&fixture.index)
        .unwrap_or_else(|error| panic!("{}: {error:?}", "loads metadata"));
    assert!(
        revoked
            .verify(
                &loaded,
                &replen_base::replen_plugins::registry::RegistryRequest {
                    package: "acme/demo",
                    version: Some("0.1.0"),
                    host_version: "0.5.0",
                    manifest_version: 2,
                    schema_version: 1,
                    artifact: None,
                }
            )
            .is_ok()
    );
    let _ = PublisherTrust::load(&fixture.trust)
        .unwrap_or_else(|error| panic!("{}: {error:?}", "trust"));
}

#[test]
fn offline_missing_index_fails_without_mutation_and_cache_enable_works() {
    let fixture = two_version_fixture();
    let workspace = fixture.workspace.clone();
    let manager = manager(&fixture);
    manager
        .install("acme/demo", options(Some("0.1.0")))
        .unwrap_or_else(|error| panic!("{}: {error:?}", "install"));
    let state = manager
        .state()
        .unwrap_or_else(|error| panic!("{}: {error:?}", "state"));
    assert_eq!(state.audit.len(), 1);
    assert_eq!(state.audit[0].action, "install");
    assert_eq!(state.audit[0].package, "acme/demo");
    assert_eq!(
        state.audit[0].capabilities,
        vec![String::from("tool:register")]
    );

    fs::remove_file(&fixture.index).unwrap_or_else(|error| panic!("{}: {error:?}", "remove index"));
    let unavailable = manager
        .update("acme/demo", options(Some("0.2.0")))
        .err()
        .unwrap_or_else(|| panic!("{}", "missing index refused"));
    assert!(
        matches!(unavailable, PluginError::Registry(_)),
        "{unavailable:?}"
    );
    assert_eq!(
        manager
            .state()
            .unwrap_or_else(|error| panic!("{}: {error:?}", "state"))
            .packages["acme/demo"]
            .version,
        "0.1.0"
    );
    assert_eq!(
        PluginManifest::load(&workspace.join(".replen/plugins/demo/plugin.toml"))
            .unwrap_or_else(|error| panic!("{}: {error:?}", "manifest"))
            .version,
        "0.1.0"
    );
    let preview = manager
        .preview("acme/demo", options(None))
        .err()
        .unwrap_or_else(|| panic!("{}", "missing index preview refused"));
    assert!(matches!(preview, PluginError::Registry(_)), "{preview:?}");

    manager
        .disable("acme/demo")
        .unwrap_or_else(|error| panic!("{}: {error:?}", "disable"));
    manager
        .enable("acme/demo")
        .unwrap_or_else(|error| panic!("{}: {error:?}", "enable from verified cache offline"));
    assert!(workspace.join(".replen/plugins/demo/plugin.toml").is_file());
    let state = manager
        .state()
        .unwrap_or_else(|error| panic!("{}: {error:?}", "state"));
    assert_eq!(
        state
            .audit
            .iter()
            .map(|entry| entry.action.as_str())
            .collect::<Vec<_>>(),
        vec!["install", "disable", "enable"]
    );
    assert_eq!(
        state
            .audit
            .last()
            .unwrap_or_else(|| panic!("{}", "last"))
            .to_version
            .as_deref(),
        Some("0.1.0")
    );
}

#[test]
fn manifest_name_mismatch_and_cross_namespace_collision_are_refused() {
    let fixture = fixture();
    let package = package_with_caps(&["tool:register"]);
    let bad_dir = write_artifact(
        fixture.temp.path(),
        "artifacts/bad-0.1.0",
        "other",
        "0.1.0",
        &["tool:register"],
    );
    let mut bad = package.clone();
    bad.versions.push(signed_version(
        &bad,
        &fixture.pair,
        "0.1.0",
        "artifacts/bad-0.1.0",
        &bad_dir,
    ));
    write_index(&fixture, bad);
    let preview_manager = manager(&fixture);
    let mismatch = preview_manager
        .preview("acme/demo", options(None))
        .err()
        .unwrap_or_else(|| panic!("{}", "manifest mismatch refused"));
    assert!(matches!(mismatch, PluginError::Registry(_)), "{mismatch:?}");

    let dir_a = write_artifact(
        fixture.temp.path(),
        "artifacts/demo-a-0.1.0",
        "demo",
        "0.1.0",
        &["tool:register"],
    );
    let dir_b = write_artifact(
        fixture.temp.path(),
        "artifacts/demo-b-0.1.0",
        "demo",
        "0.1.0",
        &["tool:register"],
    );
    let mut first = package;
    first.versions.push(signed_version(
        &first,
        &fixture.pair,
        "0.1.0",
        "artifacts/demo-a-0.1.0",
        &dir_a,
    ));
    let mut second = package_with_caps(&["tool:register"]);
    // Same manifest slug under a different publisher exercises collision
    // refusal while keeping package/manifest slug validation satisfied.
    second.name = "acme2/demo".to_owned();
    second.publisher = "acme2".to_owned();
    second.versions.push(signed_version(
        &second,
        &fixture.pair,
        "0.1.0",
        "artifacts/demo-b-0.1.0",
        &dir_b,
    ));
    let index = RegistryIndex {
        schema: REGISTRY_SCHEMA.to_owned(),
        packages: vec![first, second],
        revoked: RegistryRevocations::default(),
    };
    fs::write(
        &fixture.index,
        serde_json::to_string_pretty(&index)
            .unwrap_or_else(|error| panic!("{}: {error:?}", "json")),
    )
    .unwrap_or_else(|error| panic!("{}: {error:?}", "index"));
    let trust = format!(
        "{}\nacme2 = \"{}\"\n",
        fs::read_to_string(&fixture.trust).unwrap_or_else(|error| panic!("{}: {error:?}", "trust")),
        hex_encode(fixture.pair.public_key().as_ref())
    );
    fs::write(&fixture.trust, trust).unwrap_or_else(|error| panic!("{}: {error:?}", "trust"));
    let collision_manager = manager(&fixture);
    collision_manager
        .install("acme/demo", options(Some("0.1.0")))
        .unwrap_or_else(|error| panic!("{}: {error:?}", "first package"));
    let conflict = collision_manager
        .install("acme2/demo", options(Some("0.1.0")))
        .err()
        .unwrap_or_else(|| panic!("{}", "manifest collision refused"));
    assert!(
        conflict
            .to_string()
            .contains("conflicts with installed package"),
        "{conflict:?}"
    );
    let state = collision_manager
        .state()
        .unwrap_or_else(|error| panic!("{}: {error:?}", "state"));
    assert_eq!(state.packages.len(), 1);
    assert!(!state.packages.contains_key("acme2/demo"));
    let manifest =
        PluginManifest::load(&fixture.workspace.join(".replen/plugins/demo/plugin.toml"))
            .unwrap_or_else(|error| panic!("{}: {error:?}", "first manifest preserved"));
    assert_eq!(manifest.name, "demo");
}
