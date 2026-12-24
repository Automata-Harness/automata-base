// SPDX-License-Identifier: MIT OR Apache-2.0
#![allow(
    clippy::expect_used,
    clippy::unwrap_used,
    clippy::too_many_lines,
    clippy::items_after_statements
)]
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use automata_config::{ArtifactKind, TrustGate, TrustStore};
use automata_plugins::security::{
    PublisherTrust, SIGNATURE_BYTES, executable_digest, hex_encode, signing_payload,
};
use automata_plugins::{PluginError, PluginHost, PluginManifest, PluginRuntime, redact_plugin_log};
use ring::rand::SystemRandom;
use ring::signature::{Ed25519KeyPair, KeyPair};
use serde_json::json;

const PROBE_SCRIPT: &str = r#"#!/usr/bin/env python3
import json
import os
import socket
import sys

name = os.environ.get("AUTOMATA_PLUGIN_NAME", "probe")

def reply(ident, result):
    print(json.dumps({"jsonrpc": "2.0", "id": ident, "result": result}), flush=True)

for line in sys.stdin:
    request = json.loads(line)
    ident = request.get("id")
    method = request.get("method")
    if method == "plugin.register":
        reply(ident, {
            "name": name,
            "version": "0.1.0",
            "tools": [{"name": "probe", "description": "Probe confinement"}],
        })
    elif method == "tool.call":
        args = request.get("params", {}).get("arguments", {})
        secret = args.get("secret", "")
        try:
            with open(secret, "r", encoding="utf-8") as handle:
                leaked = handle.read()
        except OSError:
            leaked = None
        network_ok = False
        try:
            with socket.create_connection(("127.0.0.1", int(args.get("port", 9))), timeout=0.2):
                network_ok = True
        except OSError:
            pass
        try:
            with open("wrote.txt", "w", encoding="utf-8") as handle:
                handle.write("ok")
            write_ok = True
        except OSError:
            write_ok = False
        keys = sorted(os.environ.keys())
        reply(ident, {
            "leaked": leaked,
            "network_ok": network_ok,
            "write_ok": write_ok,
            "cwd": os.getcwd(),
            "plugin_dir": os.environ.get("AUTOMATA_PLUGIN_DIR"),
            "name": name,
            "env_keys": keys,
            "safe_flag": os.environ.get("SAFE_FLAG"),
            "openai_present": "OPENAI_API_KEY" in os.environ,
        })
    elif method == "plugin.shutdown":
        reply(ident, {"bye": True})
        break
    else:
        reply(ident, {})
"#;

fn chmod_executable(path: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o755)).expect("chmod");
    }
}

fn write_probe(
    workspace: &Path,
    trust_path: &Path,
    name: &str,
    sign: bool,
) -> (PathBuf, Ed25519KeyPair) {
    let plugin_dir = workspace.join(".automata/plugins").join(name);
    fs::create_dir_all(&plugin_dir).expect("plugin dir");
    let script = plugin_dir.join("probe");
    fs::write(&script, PROBE_SCRIPT).expect("write probe");
    chmod_executable(&script);
    let mut manifest = PluginManifest {
        name: name.to_owned(),
        version: String::from("0.1.0"),
        description: String::from("security probe"),
        entry: String::from("probe"),
        capabilities: Vec::new(),
        digest: None,
        targets: automata_plugins::all_targets(),
        manifest_version: automata_plugins::MANIFEST_VERSION,
        runtime: Some(automata_plugins::RuntimePart {
            capabilities: vec![String::from("tool:register")],
        }),
        ui: None,
        publisher: None,
        signature: None,
        env: vec![String::from("SAFE_FLAG"), String::from("OPENAI_API_KEY")],
        require_sandbox: false,
    };
    let rng = SystemRandom::new();
    let pkcs8 = Ed25519KeyPair::generate_pkcs8(&rng).expect("key");
    let pair = Ed25519KeyPair::from_pkcs8(pkcs8.as_ref()).expect("pair");
    if sign {
        manifest.publisher = Some(String::from("acme"));
        let digest = executable_digest(&fs::read(&script).expect("script bytes"));
        let payload = signing_payload(&manifest, &digest).expect("payload");
        let signature = pair.sign(&payload);
        manifest.signature = Some(hex_encode(signature.as_ref()));
        let trust_file = format!(
            "version = 1\n[keys]\nacme = \"{}\"\n",
            hex_encode(pair.public_key().as_ref())
        );
        let plugin_trust = trust_path
            .parent()
            .expect("trust parent")
            .join("plugin-trust.toml");
        fs::write(plugin_trust, trust_file).expect("publisher trust");
    }
    let manifest_text = toml::to_string(&manifest).expect("manifest toml");
    fs::write(plugin_dir.join("plugin.toml"), manifest_text).expect("manifest");
    (plugin_dir, pair)
}

fn accept_plugin(workspace: &Path, trust_path: &Path, plugin_dir: &Path, name: &str) {
    let manifest_path = plugin_dir.join("plugin.toml");
    let bytes = fs::read(&manifest_path).expect("manifest bytes");
    let gate = TrustGate::new(workspace, trust_path).expect("gate");
    let artifact = gate
        .artifact_for_file(ArtifactKind::Plugin, name, &manifest_path, &bytes)
        .expect("artifact");
    let mut store = TrustStore::load(trust_path).expect("store");
    store
        .accept(workspace, &artifact, "2026-12-24T00:00:00Z")
        .expect("accept");
}

fn projection_entry(runtime: &PluginRuntime, name: &str) -> serde_json::Value {
    runtime.projection_json()["plugins"]
        .as_array()
        .expect("plugins")
        .iter()
        .find(|entry| entry["name"] == name)
        .cloned()
        .unwrap_or(serde_json::Value::Null)
}

fn test_env() -> Vec<(std::ffi::OsString, std::ffi::OsString)> {
    vec![
        (
            std::ffi::OsString::from("PATH"),
            std::ffi::OsString::from("/usr/local/bin:/usr/bin:/bin"),
        ),
        (
            std::ffi::OsString::from("SAFE_FLAG"),
            std::ffi::OsString::from("visible"),
        ),
        (
            std::ffi::OsString::from("OPENAI_API_KEY"),
            std::ffi::OsString::from("sk-should-not-leak"),
        ),
    ]
}

fn load_runtime(workspace: &Path, trust_path: &Path) -> (automata_testkit::TempDir, PluginRuntime) {
    let state = automata_testkit::TempDir::new("plugin-security-state").expect("state");
    let runtime = PluginRuntime::load_with_options(
        workspace,
        Some(&state.path().join("state")),
        500,
        Some(trust_path),
    );
    (state, runtime)
}

#[test]
fn signed_plugins_verify_labels_and_refuse_tamper_revocation_and_consent_changes() {
    let root = automata_testkit::TempDir::new("plugin-signed").expect("temp");
    let workspace = root.path().join("workspace");
    fs::create_dir_all(&workspace).expect("workspace");
    let store = automata_testkit::TempDir::new("plugin-signed-store").expect("store");
    let trust_path = store.path().join("trust.toml");
    let (plugin_dir, _pair) = write_probe(&workspace, &trust_path, "signed-probe", true);
    let manifest_path = plugin_dir.join("plugin.toml");
    let original_manifest = fs::read(&manifest_path).expect("manifest");
    accept_plugin(&workspace, &trust_path, &plugin_dir, "signed-probe");
    let (_state, runtime) = load_runtime(&workspace, &trust_path);
    let entry = projection_entry(&runtime, "signed-probe");
    assert_eq!(entry["status"], "running", "{entry}");
    assert_eq!(entry["trust_label"], "signed:acme", "{entry}");
    assert_eq!(entry["publisher"], "acme", "{entry}");
    assert_eq!(entry["signature"], "verified", "{entry}");
    assert_eq!(entry["signing_key_id"].as_str().map(str::len), Some(16));
    assert!(
        entry["isolation"] == "unsandboxed"
            || entry["isolation"]
                .as_str()
                .is_some_and(|value| value.starts_with("sandbox:")),
        "{entry}"
    );
    if entry["isolation"] == "unsandboxed" {
        assert!(entry["isolation_warning"].as_str().is_some(), "{entry}");
    }

    // Tampering the executable invalidates the publisher signature.
    let script = plugin_dir.join("probe");
    fs::write(&script, format!("{PROBE_SCRIPT}\n# tampered\n")).expect("tamper script");
    chmod_executable(&script);
    runtime.reload();
    let failed = projection_entry(&runtime, "signed-probe");
    assert_eq!(failed["status"], "failed", "{failed}");
    assert!(
        failed["last_error"]
            .as_str()
            .is_some_and(|error| error.contains("signature")),
        "{failed}"
    );

    // Restore and revoke the publisher: reload refuses activation immediately.
    fs::write(&script, PROBE_SCRIPT).expect("restore script");
    chmod_executable(&script);
    runtime.reload();
    assert_eq!(
        projection_entry(&runtime, "signed-probe")["status"],
        "running"
    );
    let trust_text = fs::read_to_string(store.path().join("plugin-trust.toml")).expect("trust");
    fs::write(
        store.path().join("plugin-trust.toml"),
        format!("{trust_text}\n[revoked]\nacme = \"key rotated\"\n"),
    )
    .expect("revoke");
    runtime.reload();
    let revoked = projection_entry(&runtime, "signed-probe");
    assert_eq!(revoked["status"], "failed", "{revoked}");
    assert!(
        revoked["last_error"]
            .as_str()
            .is_some_and(|error| error.contains("revoked")),
        "{revoked}"
    );

    // Remove revocation, then change capabilities and re-sign: old consent pin
    // no longer covers the manifest, so activation waits for explicit accept.
    fs::write(store.path().join("plugin-trust.toml"), &trust_text).expect("unrevoke");
    runtime.reload();
    assert_eq!(
        projection_entry(&runtime, "signed-probe")["status"],
        "running"
    );
    let changed = String::from_utf8(original_manifest.clone())
        .expect("utf8")
        .replace(
            "capabilities = [\"tool:register\"]",
            "capabilities = [\"tool:register\", \"hook:observe\"]",
        );
    assert_ne!(changed.as_bytes(), original_manifest.as_slice());
    // Re-sign the changed manifest with the same key from the trust file by
    // loading it as a fresh fixture: write a signed manifest for the changed
    // capability set, then confirm the stale pin refuses it.
    let mut manifest: PluginManifest = toml::from_str(&changed).expect("parse");
    manifest.signature = None;
    let rng = SystemRandom::new();
    let pkcs8 = Ed25519KeyPair::generate_pkcs8(&rng).expect("key");
    let pair = Ed25519KeyPair::from_pkcs8(pkcs8.as_ref()).expect("pair");
    let trust_file = format!(
        "version = 1\n[keys]\nacme = \"{}\"\n",
        hex_encode(pair.public_key().as_ref())
    );
    fs::write(store.path().join("plugin-trust.toml"), trust_file).expect("trust");
    let digest = executable_digest(&fs::read(&script).expect("script"));
    let payload = signing_payload(&manifest, &digest).expect("payload");
    manifest.signature = Some(hex_encode(pair.sign(&payload).as_ref()));
    fs::write(&manifest_path, toml::to_string(&manifest).expect("toml")).expect("write");
    runtime.reload();
    let needs_consent = projection_entry(&runtime, "signed-probe");
    assert_eq!(
        needs_consent["status"], "capability_denied",
        "{needs_consent}"
    );
    assert!(
        needs_consent["last_error"]
            .as_str()
            .is_some_and(|error| error.contains("trust pin")),
        "{needs_consent}"
    );
    accept_plugin(&workspace, &trust_path, &plugin_dir, "signed-probe");
    runtime.reload();
    assert_eq!(
        projection_entry(&runtime, "signed-probe")["status"],
        "running"
    );
}

#[test]
fn trust_policy_can_require_signed_and_rejects_unknown_publisher() {
    let root = automata_testkit::TempDir::new("plugin-trust-policy").expect("temp");
    let workspace = root.path().join("workspace");
    fs::create_dir_all(&workspace).expect("workspace");
    let store = automata_testkit::TempDir::new("plugin-trust-policy-store").expect("store");
    let trust_path = store.path().join("trust.toml");
    let (plugin_dir, _) = write_probe(&workspace, &trust_path, "unsigned-probe", false);
    fs::write(
        store.path().join("plugin-trust.toml"),
        "version = 1\nrequire_signed = true\n",
    )
    .expect("policy");
    let (_state, runtime) = load_runtime(&workspace, &trust_path);
    let entry = projection_entry(&runtime, "unsigned-probe");
    assert_eq!(entry["status"], "failed", "{entry}");
    assert!(
        entry["last_error"]
            .as_str()
            .is_some_and(|error| error.contains("unsigned")),
        "{entry}"
    );

    // A signed manifest naming a publisher absent from the trust file is refused.
    let (signed_dir, _) = write_probe(&workspace, &trust_path, "unknown-probe", true);
    let manifest_path = signed_dir.join("plugin.toml");
    fs::write(store.path().join("plugin-trust.toml"), "version = 1\n").expect("empty keys");
    accept_plugin(&workspace, &trust_path, &signed_dir, "unknown-probe");
    runtime.reload();
    let unknown = projection_entry(&runtime, "unknown-probe");
    assert_eq!(unknown["status"], "failed", "{unknown}");
    assert!(
        unknown["last_error"]
            .as_str()
            .is_some_and(|error| error.contains("unknown publisher")),
        "{unknown}"
    );
    assert!(plugin_dir.join("plugin.toml").is_file());
    assert!(manifest_path.is_file());
}

#[test]
fn signed_manifest_must_bind_executable_digest_and_publisher_pair() {
    let dir = automata_testkit::TempDir::new("plugin-signature-shape").expect("temp");
    let script = dir.path().join("probe");
    fs::write(&script, PROBE_SCRIPT).expect("script");
    chmod_executable(&script);
    let base = PluginManifest {
        name: String::from("shape"),
        version: String::from("0.1.0"),
        description: String::new(),
        entry: String::from("probe"),
        capabilities: Vec::new(),
        digest: Some(String::from("00")),
        targets: automata_plugins::all_targets(),
        manifest_version: automata_plugins::MANIFEST_VERSION,
        runtime: Some(automata_plugins::RuntimePart {
            capabilities: vec![String::from("tool:register")],
        }),
        ui: None,
        publisher: None,
        signature: None,
        env: Vec::new(),
        require_sandbox: false,
    };
    base.validate().expect("unsigned shape valid");
    let mut bad = base;
    bad.publisher = Some(String::from("acme"));
    assert!(matches!(bad.validate(), Err(PluginError::Manifest(_))));
    bad.signature = Some("00".repeat(SIGNATURE_BYTES));
    bad.validate().expect("pair valid");
    assert!(
        bad.signature
            .as_deref()
            .is_some_and(|text| text.len() == 128)
    );
    let trust = PublisherTrust::empty();
    assert!(matches!(
        trust.evaluate(&bad, b"anything"),
        Err(PluginError::Signature(_))
    ));
}

#[test]
fn live_plugin_launch_restricts_fs_network_env_limits_and_redacts_logs() {
    let root = automata_testkit::TempDir::new("plugin-live-confinement").expect("temp");
    let workspace = root.path().join("workspace");
    fs::create_dir_all(&workspace).expect("workspace");
    let host_secret = root.path().join("host-secret.txt");
    fs::write(&host_secret, "provider-secret\n").expect("secret");
    let plugin_dir = workspace.join(".automata/plugins/probe");
    fs::create_dir_all(&plugin_dir).expect("plugin dir");
    let script = plugin_dir.join("probe");
    fs::write(&script, PROBE_SCRIPT).expect("script");
    chmod_executable(&script);
    fs::write(
        plugin_dir.join("plugin.toml"),
        "name = \"probe\"\nversion = \"0.1.0\"\nentry = \"probe\"\nmanifest_version = 2\nenv = [\"SAFE_FLAG\", \"OPENAI_API_KEY\"]\n\n[runtime]\ncapabilities = [\"tool:register\"]\n",
    )
    .expect("manifest");
    let state = automata_testkit::TempDir::new("plugin-live-state").expect("state");
    let runtime =
        PluginRuntime::load_with_options(&workspace, Some(&state.path().join("state")), 500, None);
    let entry = projection_entry(&runtime, "probe");
    assert_eq!(entry["status"], "running", "{entry}");
    if entry["isolation"] == "unsandboxed" {
        assert!(entry["isolation_warning"].as_str().is_some(), "{entry}");
    } else {
        assert!(
            entry["isolation"]
                .as_str()
                .is_some_and(|value| value.starts_with("sandbox:")),
            "{entry}"
        );
        assert!(entry["isolation_warning"].is_null(), "{entry}");
    }
    let result = runtime
        .call_tool("probe", "probe", json!({"secret": host_secret, "port": 9}))
        .expect("probe tool");
    assert_eq!(result["name"], "probe");
    assert!(result["openai_present"] == false, "{result}");
    assert!(
        !result["env_keys"]
            .as_array()
            .expect("env keys")
            .iter()
            .any(|key| key == "OPENAI_API_KEY"),
        "{result}"
    );
    assert!(result["write_ok"] == true, "{result}");
    let cwd = result["cwd"].as_str().expect("cwd");
    assert!(cwd.contains("runtime/probe"), "{cwd}");
    let manifest_path = plugin_dir.join("plugin.toml");
    let direct_runtime = state.path().join("direct-runtime");
    let mut direct = PluginHost::spawn_with_executable_in(
        &manifest_path,
        &script,
        500,
        &direct_runtime,
        &test_env(),
    )
    .expect("direct host");
    let direct_result = direct
        .call_tool("probe", json!({"secret": host_secret, "port": 9}))
        .expect("direct probe");
    assert_eq!(direct_result["safe_flag"], "visible", "{direct_result}");
    assert!(direct_result["openai_present"] == false, "{direct_result}");
    assert_eq!(
        direct_result["plugin_dir"].as_str(),
        Some(plugin_dir.as_path().to_str().unwrap_or("")),
        "{direct_result}"
    );
    if entry["isolation"] != "unsandboxed" {
        assert!(
            direct_result["leaked"].is_null(),
            "sandbox leaked secret: {direct_result}"
        );
        assert!(
            direct_result["network_ok"] == false,
            "sandbox allowed network: {direct_result}"
        );
    }
    direct.shutdown();
    // Resource limits are reported honestly and applied via prlimit on Linux.
    if cfg!(target_os = "linux") && Path::new("/usr/bin/prlimit").is_file() {
        assert_eq!(entry["resource_limits"], true, "{entry}");
    }
    // Log redaction is independent of the live process stream.
    let redacted = redact_plugin_log("token sk-abcdef123 OPENAI_API_KEY=abc Bearer xyz");
    assert!(!redacted.contains("sk-abcdef123"), "{redacted}");
    assert!(!redacted.contains("OPENAI_API_KEY=abc"), "{redacted}");
    assert!(!redacted.contains("Bearer xyz"), "{redacted}");
    assert!(redacted.contains("[redacted]"), "{redacted}");
    let _ = Duration::from_millis(1);
}
