// SPDX-License-Identifier: MIT OR Apache-2.0
use std::fs;
use std::time::{Duration, Instant};

use replen_base::replen_plugins::kv::{MAX_KEY_BYTES, MAX_VALUE_BYTES, PluginKvStore};
use std::sync::Arc;

use replen_base::replen_plugins::runtime::MAX_EVENTS_IN_FLIGHT;
use replen_base::replen_plugins::{
    PluginError, PluginRuntime, PluginStatus, RuntimeMetricsSnapshot,
};
use serde_json::json;

const FIXTURE_SCRIPT: &str = r#"#!/usr/bin/env python3
import json
import os
import sys
import time

def send(obj):
    print(json.dumps(obj), flush=True)

def behavior():
    try:
        import os
        base = os.environ.get("REPLEN_PLUGIN_DIR", ".")
        with open(os.path.join(base, "behavior")) as handle:
            return handle.read().strip()
    except OSError:
        return "ok"

def reply(ident, result):
    send({"jsonrpc": "2.0", "id": ident, "result": result})

def fail(ident, message):
    send({"jsonrpc": "2.0", "id": ident, "error": {"code": -1, "message": message}})

name = os.path.basename(os.getcwd())
for line in sys.stdin:
    line = line.strip()
    if not line:
        continue
    request = json.loads(line)
    ident = request.get("id")
    method = request.get("method")
    if method == "plugin.shutdown":
        reply(ident, {"bye": True})
        break
    mode = behavior()
    if method in ("tool.call", "ui.control", "ui.action", "ui.pane", "command.invoke", "hook.event", "interceptor.invoke"):
        if mode == "hang":
            time.sleep(30)
            continue
        if mode == "malformed":
            print("not-json", flush=True)
            continue
        if mode == "interceptor_hang" and method == "interceptor.invoke":
            time.sleep(30)
            continue
    if method == "plugin.register":
        if behavior() == "reject":
            fail(ident, "rejected")
            continue
        reply(ident, {
            "name": name,
            "version": "0.1.0",
            "tools": [{"name": "echo", "description": "Echo text"}],
            "panes": [{"id": "p", "title": "Pane"}],
            "controls": [{"id": "c", "label": "Control"}],
            "keybindings": [{"id": name + ".act", "label": "Act", "keys": ["alt+x"], "context": "global"}],
            "commands": [{
                "id": name + ".status",
                "title": "Fixture status",
                "description": "Run fixture status command",
                "contexts": ["global", "palette", "slash"],
                "surfaces": ["web"],
                "palette": True,
                "slash": "/status",
                "keys": ["alt+s"]
            }],
            "event_subscriptions": [{
                "topic": "session.finished",
                "filters": {"status": "complete"},
                "delivery": "ordered"
            }],
            "interceptors": [
                {"id": name + ".naming", "point": "session_naming", "priority": 5 if name == "gamma" else 10},
                {"id": name + ".prompt", "point": "prompt_augmentation", "priority": 10},
                {"id": name + ".present", "point": "presentation_policy", "priority": 10},
                {"id": name + ".route", "point": "plugin_command_routing", "priority": 10}
            ]
        })
    elif method == "tool.call":
        args = request.get("params", {}).get("arguments", {})
        reply(ident, {"output": "echo:" + str(args.get("text", ""))})
    elif method == "ui.control":
        reply(ident, {"version": 2, "label": name + " control", "styles": [], "themes": []})
    elif method == "ui.action":
        reply(ident, {"ok": True, "effects": [{"type": "notify", "text": "acted"}]})
    elif method == "command.invoke":
        if mode == "bad_effect":
            reply(ident, {"ok": True, "effects": [
                {"type": "notify", "text": "partial"},
                {"type": "unknown_effect", "path": "/tmp/escape"}
            ]})
        else:
            reply(ident, {"ok": True, "effects": [
                {"type": "notify", "text": "command ran"},
                {"type": "new_session"}
            ]})
    elif method == "hook.event":
        params = request.get("params", {})
        reply(ident, {"observed": params.get("event"), "accepted": True})
    elif method == "interceptor.invoke":
        params = request.get("params", {})
        point = params.get("point", "")
        payload = params.get("input", {})
        if mode == "interceptor_deny":
            reply(ident, {"decision": "deny", "reason": "fixture denied"})
        elif mode == "interceptor_bad":
            reply(ident, {"decision": "modify", "output": {"secret": "escape"}})
        elif mode == "interceptor_unknown":
            reply(ident, {"decision": "maybe"})
        elif point == "session_naming":
            reply(ident, {"decision": "modify", "output": {
                "template": str(payload.get("template", "")) + " :: " + name
            }})
        elif point == "prompt_augmentation":
            reply(ident, {"decision": "modify", "output": {
                "prompt": str(payload.get("prompt", "")) + " [" + name + "]"
            }})
        elif point == "presentation_policy":
            reply(ident, {"decision": "modify", "output": {"style": "folio"}})
        elif point == "plugin_command_routing":
            reply(ident, {"decision": "modify", "output": {"id": name + ".status"}})
        else:
            reply(ident, {"decision": "allow"})
    elif method == "ui.pane":
        reply(ident, {"scene": {"nodes": [{"id": "pane", "name": name}]}})
    else:
        fail(ident, "unknown method")
"#;

fn write_plugin(workspace: &std::path::Path, name: &str, manifest: &str) {
    let directory = workspace.join(".replen").join("plugins").join(name);
    fs::create_dir_all(&directory)
        .unwrap_or_else(|error| panic!("{}: {error:?}", "plugin directory"));
    let script = directory.join("fixture");
    fs::write(&script, FIXTURE_SCRIPT)
        .unwrap_or_else(|error| panic!("{}: {error:?}", "write fixture script"));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&script, fs::Permissions::from_mode(0o755))
            .unwrap_or_else(|error| panic!("{}: {error:?}", "chmod"));
    }
    fs::write(directory.join("plugin.toml"), manifest)
        .unwrap_or_else(|error| panic!("{}: {error:?}", "write manifest"));
}

fn fixture_manifest(name: &str) -> String {
    format!(
        "name = \"{name}\"\nversion = \"0.1.0\"\nentry = \"fixture\"\nmanifest_version = 2\n\n[runtime]\ncapabilities = [\"tool:register\", \"command:register\", \"hook:observe\", \"interceptor:register\"]\n\n[ui.web]\ncapabilities = [\"ui:pane\", \"ui:control\", \"ui:keys\"]\n"
    )
}

fn fixture_runtime() -> (replen_base::replen_testkit::TempDir, Arc<PluginRuntime>) {
    let dir = replen_base::replen_testkit::TempDir::new("plugin-runtime")
        .unwrap_or_else(|error| panic!("{}: {error:?}", "temp dir"));
    let workspace = dir.path().join("workspace");
    fs::create_dir_all(&workspace).unwrap_or_else(|error| panic!("{}: {error:?}", "workspace"));
    write_plugin(&workspace, "fixture", &fixture_manifest("fixture"));
    let state_root = workspace.join(".replen/state");
    let runtime = Arc::new(PluginRuntime::load_with_options(
        &workspace,
        Some(&state_root),
        250,
        None,
    ));
    (dir, runtime)
}

fn plugin_status(runtime: &PluginRuntime, name: &str) -> String {
    runtime.projection_json()["plugins"]
        .as_array()
        .unwrap_or_else(|| panic!("{}", "plugins"))
        .iter()
        .find(|item| item["name"] == name)
        .and_then(|item| item["status"].as_str())
        .unwrap_or("")
        .to_owned()
}

#[test]
fn kv_store_is_namespaced_bounded_atomic_and_private() {
    let dir = replen_base::replen_testkit::TempDir::new("plugin-kv")
        .unwrap_or_else(|error| panic!("{}: {error:?}", "temp dir"));
    let root = dir.path().join("kv");
    let store = PluginKvStore::new(root.clone());
    store
        .write("alpha", "profile", &json!({"name": "alpha", "count": 2}))
        .unwrap_or_else(|error| panic!("{}: {error:?}", "write alpha"));
    store
        .write("beta", "profile", &json!({"name": "beta"}))
        .unwrap_or_else(|error| panic!("{}: {error:?}", "write beta"));
    assert_eq!(
        store
            .read("alpha", "profile")
            .unwrap_or_else(|error| panic!("{}: {error:?}", "read alpha")),
        Some(json!({"name": "alpha", "count": 2}))
    );
    assert_eq!(
        store
            .read("beta", "profile")
            .unwrap_or_else(|error| panic!("{}: {error:?}", "read beta")),
        Some(json!({"name": "beta"}))
    );
    assert_eq!(
        store
            .read("alpha", "missing")
            .unwrap_or_else(|error| panic!("{}: {error:?}", "missing")),
        None
    );
    assert_eq!(
        store
            .list("alpha")
            .unwrap_or_else(|error| panic!("{}: {error:?}", "list alpha")),
        vec!["profile"]
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let file_mode = fs::metadata(root.join("alpha/profile.json"))
            .unwrap_or_else(|error| panic!("{}: {error:?}", "file"))
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(file_mode, 0o600);
        let dir_mode = fs::metadata(root.join("alpha"))
            .unwrap_or_else(|error| panic!("{}: {error:?}", "dir"))
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(dir_mode, 0o700);
    }
    let loaded = PluginKvStore::new(root);
    assert_eq!(
        loaded
            .read("alpha", "profile")
            .unwrap_or_else(|error| panic!("{}: {error:?}", "reload")),
        Some(json!({"name": "alpha", "count": 2}))
    );
    store
        .delete("alpha", "profile")
        .unwrap_or_else(|error| panic!("{}: {error:?}", "delete"));
    assert_eq!(
        store
            .read("alpha", "profile")
            .unwrap_or_else(|error| panic!("{}: {error:?}", "deleted")),
        None
    );

    assert!(matches!(
        store.write("../escape", "k", &json!(1)),
        Err(PluginError::Storage(_))
    ));
    assert!(matches!(
        store.write("alpha", "../k", &json!(1)),
        Err(PluginError::Storage(_))
    ));
    let long_key = "k".repeat(MAX_KEY_BYTES + 1);
    assert!(matches!(
        store.write("alpha", &long_key, &json!(1)),
        Err(PluginError::Storage(_))
    ));
    let large_value = json!({"text": "x".repeat(MAX_VALUE_BYTES + 1)});
    assert!(matches!(
        store.write("alpha", "large", &large_value),
        Err(PluginError::Storage(_))
    ));
    for index in 0..129 {
        let result = store.write("quota", &format!("k{index}"), &json!(index));
        if index < 128 {
            result.unwrap_or_else(|error| panic!("{}: {error:?}", "under quota"));
        } else {
            assert!(matches!(result, Err(PluginError::Storage(_))));
        }
    }
}

fn fixture_plugin_dir(runtime: &PluginRuntime) -> std::path::PathBuf {
    runtime
        .state_root()
        .parent()
        .and_then(std::path::Path::parent)
        .unwrap_or_else(|| panic!("{}", "workspace"))
        .join(".replen/plugins/fixture")
}

fn assert_cached_projection_and_tool_calls(runtime: &PluginRuntime) {
    assert_eq!(plugin_status(runtime, "fixture"), "running");
    let initial = runtime.projection_json();
    let fixture_entry = initial["plugins"]
        .as_array()
        .and_then(|plugins| plugins.iter().find(|plugin| plugin["name"] == "fixture"))
        .unwrap_or_else(|| panic!("{}", "fixture plugin projection"));
    assert_eq!(fixture_entry["control_available"], true);
    assert_eq!(fixture_entry["ui_targets"], json!(["web"]));
    let revision = runtime.revision();
    let control: Vec<_> = runtime
        .surface_plugins(replen_base::replen_plugins::PluginTarget::Web)
        .into_iter()
        .filter(|plugin| plugin.name == "fixture")
        .collect();
    assert_eq!(control.len(), 1, "{:?}", runtime.projection_json());
    assert_eq!(
        control[0]
            .control
            .as_ref()
            .unwrap_or_else(|| panic!("{}", "control"))["label"],
        "fixture control"
    );
    assert_eq!(control[0].keybindings.len(), 1);
    assert!(
        !runtime
            .surface_plugins(replen_base::replen_plugins::PluginTarget::Tui)
            .iter()
            .any(|plugin| plugin.name == "fixture")
    );

    let metrics_before = runtime.metrics();
    for _ in 0..40 {
        let _ = runtime.projection_json();
        let _ = runtime.surface_plugins(replen_base::replen_plugins::PluginTarget::Web);
    }
    assert_eq!(runtime.metrics(), metrics_before, "cached read made no RPC");
    assert_eq!(runtime.revision(), revision);

    let echoed = runtime
        .call_tool("fixture", "echo", json!({"text": "hello"}))
        .unwrap_or_else(|error| panic!("{}: {error:?}", "tool call"));
    assert_eq!(echoed["output"], "echo:hello");
    assert_eq!(runtime.metrics().rpc_calls, metrics_before.rpc_calls + 1);
    let acted = runtime
        .invoke_keybinding(
            "fixture",
            replen_base::replen_plugins::PluginTarget::Web,
            "fixture.act",
            json!({}),
        )
        .unwrap_or_else(|error| panic!("{}: {error:?}", "keybinding"));
    assert!(matches!(
        acted.as_slice(),
        [replen_base::replen_plugins::HostEffect::Notify { text }] if text == "acted"
    ));
    runtime
        .kv_write("fixture", "state", &json!({"ok": true}))
        .unwrap_or_else(|error| panic!("{}: {error:?}", "runtime kv write"));
    assert_eq!(
        runtime
            .kv_read("fixture", "state")
            .unwrap_or_else(|error| panic!("{}: {error:?}", "runtime kv read")),
        Some(json!({"ok": true}))
    );
    assert!(matches!(
        runtime.kv_write("unknown", "state", &json!(true)),
        Err(PluginError::Storage(_))
    ));
}

fn assert_timeout_and_last_good_recovery(runtime: &PluginRuntime) {
    // Hang: timeout is recorded, restart recovers, last-good control stays.
    let plugin_dir = runtime
        .state_root()
        .parent()
        .and_then(std::path::Path::parent)
        .unwrap_or_else(|| panic!("{}", "workspace"))
        .join(".replen/plugins/fixture");
    fs::write(plugin_dir.join("behavior"), "hang")
        .unwrap_or_else(|error| panic!("{}: {error:?}", "hang mode"));
    let before = Instant::now();
    let timed_out = runtime
        .call_tool("fixture", "echo", json!({"text": "slow"}))
        .err()
        .unwrap_or_else(|| panic!("{}", "hang must time out"));
    assert!(matches!(timed_out, PluginError::Timeout(250)));
    assert!(before.elapsed() < Duration::from_secs(3));
    let after_timeout = runtime.metrics();
    assert_eq!(after_timeout.timeouts, 1);
    assert!(after_timeout.restarts >= 1);
    let projection = runtime.projection_json();
    assert_eq!(projection["plugins"][0]["control_available"], true);
    assert_eq!(projection["plugins"][0]["status"], "running");
    assert!(
        runtime
            .surface_plugins(replen_base::replen_plugins::PluginTarget::Web)
            .iter()
            .find(|plugin| plugin.name == "fixture")
            .and_then(|plugin| plugin.control.as_ref())
            .is_some()
    );
}

fn assert_kill_restart_and_manifest_recovery(runtime: &PluginRuntime) {
    let plugin_dir = fixture_plugin_dir(runtime);
    // Reject registration after a kill: restart fails and last-good survives.
    fs::remove_file(plugin_dir.join("behavior"))
        .unwrap_or_else(|error| panic!("{}: {error:?}", "clear hang"));
    assert!(plugin_dir.join("plugin.toml").is_file());
    runtime.reload();
    assert_eq!(
        plugin_status(runtime, "fixture"),
        "running",
        "{:?}",
        runtime.projection_json()
    );
    let pid = {
        let guard = runtime
            .host_named("fixture")
            .unwrap_or_else(|| panic!("{}", "host"));
        let guard = guard
            .lock()
            .unwrap_or_else(|error| panic!("{}: {error:?}", "host lock"));
        guard.pid()
    };
    let _ = std::process::Command::new("kill")
        .args(["-9", &pid.to_string()])
        .status();
    fs::write(plugin_dir.join("behavior"), "reject")
        .unwrap_or_else(|error| panic!("{}: {error:?}", "reject mode"));
    let failed = runtime
        .call_tool("fixture", "echo", json!({"text": "after kill"}))
        .err()
        .unwrap_or_else(|| panic!("{}", "killed plugin fails"));
    assert!(matches!(
        failed,
        PluginError::Protocol(_) | PluginError::Io(_)
    ));
    assert_eq!(plugin_status(runtime, "fixture"), "failed");
    let projection = runtime.projection_json();
    assert_eq!(projection["plugins"][0]["control_available"], true);
    assert_eq!(projection["plugins"][0]["restarts"], 0);
    assert!(runtime.metrics().restarts >= 2);

    // A malformed manifest reload preserves the old cached contribution.
    let manifest = plugin_dir.join("plugin.toml");
    let valid_manifest = fixture_manifest("fixture");
    fs::write(
        &manifest,
        "name = \"fixture\"\nversion = \"0.1.0\"\nmanifest_version = 2\n",
    )
    .unwrap_or_else(|error| panic!("{}: {error:?}", "broken manifest"));
    runtime.reload();
    assert_eq!(plugin_status(runtime, "fixture"), "failed");
    assert!(
        runtime
            .surface_plugins(replen_base::replen_plugins::PluginTarget::Web)
            .iter()
            .find(|plugin| plugin.name == "fixture")
            .and_then(|plugin| plugin.control.as_ref())
            .is_some()
    );
    fs::write(&manifest, valid_manifest)
        .unwrap_or_else(|error| panic!("{}: {error:?}", "restore manifest"));
    fs::remove_file(plugin_dir.join("behavior"))
        .unwrap_or_else(|error| panic!("{}: {error:?}", "clear reject"));
    runtime.reload();
    assert_eq!(plugin_status(runtime, "fixture"), "running");
    let echoed = runtime
        .call_tool("fixture", "echo", json!({"text": "back"}))
        .unwrap_or_else(|error| panic!("{}: {error:?}", "recovered tool"));
    assert_eq!(echoed["output"], "echo:back");
}

#[test]
fn runtime_caches_projections_tools_and_preserves_last_good() {
    let (_dir, runtime) = fixture_runtime();
    assert_cached_projection_and_tool_calls(&runtime);
    assert_timeout_and_last_good_recovery(&runtime);
    assert_kill_restart_and_manifest_recovery(&runtime);
    let summary: RuntimeMetricsSnapshot = runtime.metrics();
    assert!(summary.rpc_calls > 1);
    let encoded = serde_json::to_string(&runtime.projection_json())
        .unwrap_or_else(|error| panic!("{}: {error:?}", "projection json"));
    assert!(encoded.len() <= replen_base::replen_plugins::runtime::MAX_PROJECTION_BYTES);
}

fn assert_command_and_audit_records(runtime: &Arc<PluginRuntime>) {
    let commands = runtime.command_projections(replen_base::replen_plugins::PluginTarget::Web);
    let command = commands
        .iter()
        .find(|command| command["id"] == "fixture.status")
        .unwrap_or_else(|| panic!("{}", "fixture command projected"));
    assert_eq!(command["plugin"], "fixture");
    assert_eq!(command["title"], "Fixture status");
    assert_eq!(command["palette"], true);
    assert_eq!(command["slash"], "/status");
    assert_eq!(command["keys"], json!(["alt+s"]));
    assert!(
        !runtime
            .command_projections(replen_base::replen_plugins::PluginTarget::Tui)
            .iter()
            .any(|command| command["plugin"] == "fixture")
    );
    let effects = runtime
        .invoke_command(
            "fixture",
            replen_base::replen_plugins::PluginTarget::Web,
            "fixture.status",
            json!({"context": "test"}),
        )
        .unwrap_or_else(|error| panic!("{}: {error:?}", "command effects"));
    assert!(effects.iter().any(
        |effect| matches!(effect, replen_base::replen_plugins::HostEffect::Notify { text } if text == "command ran")
    ));
    assert!(
        effects
            .iter()
            .any(|effect| matches!(effect, replen_base::replen_plugins::HostEffect::NewSession))
    );
    let (plugin, nested) = runtime
        .invoke_command_any(
            replen_base::replen_plugins::PluginTarget::Web,
            "fixture.status",
            json!({}),
        )
        .unwrap_or_else(|error| panic!("{}: {error:?}", "command any"));
    assert_eq!(plugin, "fixture");
    assert_eq!(nested.len(), 2);
    assert!(
        runtime
            .invoke_command(
                "fixture",
                replen_base::replen_plugins::PluginTarget::Tui,
                "fixture.status",
                json!({})
            )
            .is_err()
    );
    assert!(
        runtime
            .invoke_command_any(
                replen_base::replen_plugins::PluginTarget::Web,
                "fixture.missing",
                json!({})
            )
            .is_err()
    );
    let audit = runtime.audit_records();
    assert!(audit.iter().any(|record| {
        record.kind == "action"
            && record.plugin.as_deref() == Some("fixture")
            && record.action == "fixture.status"
            && record.decision == "ok"
    }));
}

fn assert_event_delivery_cursor_and_redaction(runtime: &Arc<PluginRuntime>) {
    let first = runtime
        .dispatch_event(
            "session.finished",
            json!({"status": "complete", "token": "sk-secret-value"}),
        )
        .unwrap_or_else(|error| panic!("{}: {error:?}", "dispatch event"));
    let first_sequence = first.sequence();
    let first_result = first.wait();
    assert!(!first_result.cancelled);
    assert_eq!(first_result.sequence, first_sequence);
    assert!(
        first_result
            .deliveries
            .iter()
            .any(|delivery| delivery.plugin == "fixture" && delivery.decision == "observed")
    );
    assert_eq!(runtime.event_cursor(), first_sequence);
    let replay = runtime.events_since(first_sequence - 1);
    assert_eq!(replay[0].sequence, first_sequence);
    let audit_json = serde_json::to_string(&runtime.audit_records())
        .unwrap_or_else(|error| panic!("{}: {error:?}", "audit json"));
    assert!(!audit_json.contains("sk-secret-value"));
    assert!(!audit_json.contains("secret"));

    let filtered = runtime
        .dispatch_event("session.finished", json!({"status": "error"}))
        .unwrap_or_else(|error| panic!("{}: {error:?}", "filtered event"))
        .wait();
    assert_ne!(filtered.sequence, first_sequence);
    assert!(
        !filtered
            .deliveries
            .iter()
            .any(|delivery| delivery.plugin == "fixture")
    );
    assert!(runtime.event_cursor() >= filtered.sequence);

    let second_a = runtime
        .dispatch_event("session.finished", json!({"status": "complete"}))
        .unwrap_or_else(|error| panic!("{}: {error:?}", "event a"))
        .wait();
    let second_b = runtime
        .dispatch_event("session.finished", json!({"status": "complete"}))
        .unwrap_or_else(|error| panic!("{}: {error:?}", "event b"))
        .wait();
    let sequences: Vec<u64> = runtime
        .events_since(0)
        .into_iter()
        .map(|event| event.sequence)
        .collect();
    assert!(sequences.windows(2).all(|pair| pair[0] < pair[1]));
    assert!(sequences.contains(&second_a.sequence));
    assert!(sequences.contains(&second_b.sequence));
}

fn assert_cancellation_and_bounded_queue(runtime: &Arc<PluginRuntime>) {
    // Cancellation while a worker waits on a locked host skips remaining work.
    let host = runtime
        .host_named("fixture")
        .unwrap_or_else(|| panic!("{}", "host"));
    let guard = host
        .lock()
        .unwrap_or_else(|error| panic!("{}: {error:?}", "host lock"));
    let cancelled_handle = runtime
        .dispatch_event("session.finished", json!({"status": "complete"}))
        .unwrap_or_else(|error| panic!("{}: {error:?}", "cancel event"));
    cancelled_handle.cancel();
    drop(guard);
    let cancelled = cancelled_handle.wait();
    assert!(cancelled.cancelled);
    assert_eq!(
        runtime
            .audit_records()
            .last()
            .map(|record| record.decision.as_str()),
        Some("cancelled")
    );

    // Slow event delivery is bounded and does not block dispatch/cached reads.
    let plugin_dir = runtime
        .state_root()
        .parent()
        .and_then(std::path::Path::parent)
        .unwrap_or_else(|| panic!("{}", "workspace"))
        .join(".replen/plugins/fixture");
    fs::write(plugin_dir.join("behavior"), "hang")
        .unwrap_or_else(|error| panic!("{}: {error:?}", "hang mode"));
    let started = Instant::now();
    let slow = runtime
        .dispatch_event("session.finished", json!({"status": "complete"}))
        .unwrap_or_else(|error| panic!("{}: {error:?}", "slow event"));
    assert!(started.elapsed() < Duration::from_millis(50));
    let cached_start = Instant::now();
    let _ = runtime.projection_json();
    assert!(cached_start.elapsed() < Duration::from_millis(50));
    let slow_result = slow.wait();
    assert!(
        slow_result
            .deliveries
            .iter()
            .any(|delivery| delivery.plugin == "fixture" && delivery.decision == "failed:timeout")
    );
    assert!(runtime.metrics().timeouts >= 1);
    assert!(started.elapsed() < Duration::from_secs(3));

    fs::remove_file(plugin_dir.join("behavior"))
        .unwrap_or_else(|error| panic!("{}: {error:?}", "clear hang"));
    runtime.reload();
    let host = runtime
        .host_named("fixture")
        .unwrap_or_else(|| panic!("{}", "recovered host"));
    let guard = host
        .lock()
        .unwrap_or_else(|error| panic!("{}: {error:?}", "host lock"));
    let mut queued = Vec::new();
    for _ in 0..MAX_EVENTS_IN_FLIGHT {
        queued.push(
            runtime
                .dispatch_event("session.finished", json!({"status": "complete"}))
                .unwrap_or_else(|error| panic!("{}: {error:?}", "queued event")),
        );
    }
    let full = runtime.dispatch_event("session.finished", json!({"status": "complete"}));
    assert!(matches!(full, Err(PluginError::Protocol(_))));
    for handle in &queued {
        handle.cancel();
    }
    drop(guard);
    for handle in queued {
        let _ = handle.wait();
    }
    assert!(
        runtime
            .audit_records()
            .iter()
            .any(|record| record.decision == "queue_full")
    );
}

#[test]
fn runtime_commands_events_cursor_audit_and_bounded_queue() {
    let (_dir, runtime) = fixture_runtime();
    assert_command_and_audit_records(&runtime);
    assert_event_delivery_cursor_and_redaction(&runtime);
    assert_cancellation_and_bounded_queue(&runtime);
}

#[test]
fn runtime_refuses_invalid_command_effects_and_invalid_events_atomically() {
    let (_dir, runtime) = fixture_runtime();
    let plugin_dir = runtime
        .state_root()
        .parent()
        .and_then(std::path::Path::parent)
        .unwrap_or_else(|| panic!("{}", "workspace"))
        .join(".replen/plugins/fixture");
    fs::write(plugin_dir.join("behavior"), "bad_effect")
        .unwrap_or_else(|error| panic!("{}: {error:?}", "bad effect mode"));
    let error = runtime
        .invoke_command(
            "fixture",
            replen_base::replen_plugins::PluginTarget::Web,
            "fixture.status",
            json!({"secret": "sk-command-secret"}),
        )
        .err()
        .unwrap_or_else(|| panic!("{}", "unknown effect must refuse atomically"));
    assert!(matches!(error, PluginError::Protocol(_)), "{error:?}");
    let audit = runtime.audit_records();
    assert!(audit.iter().any(|record| {
        record.kind == "action"
            && record.plugin.as_deref() == Some("fixture")
            && record.action == "fixture.status"
            && record.decision == "protocol"
    }));
    let audit_json =
        serde_json::to_string(&audit).unwrap_or_else(|error| panic!("{}: {error:?}", "audit json"));
    assert!(!audit_json.contains("sk-command-secret"));
    assert!(!audit_json.contains("partial"));
    assert!(!audit_json.contains("/tmp/escape"));

    assert!(matches!(
        runtime.dispatch_event("unknown.topic", json!({"secret": "sk-event-secret"})),
        Err(PluginError::Protocol(_))
    ));
    assert!(matches!(
        runtime.dispatch_event("session.finished", json!({"blob": "x".repeat(20_000)})),
        Err(PluginError::Protocol(_))
    ));
    let audit_json = serde_json::to_string(&runtime.audit_records())
        .unwrap_or_else(|error| panic!("{}: {error:?}", "audit json"));
    assert!(!audit_json.contains("sk-event-secret"));

    fs::remove_file(plugin_dir.join("behavior"))
        .unwrap_or_else(|error| panic!("{}: {error:?}", "clear bad effect"));
    runtime.reload();
    let effects = runtime
        .invoke_command(
            "fixture",
            replen_base::replen_plugins::PluginTarget::Web,
            "fixture.status",
            json!({}),
        )
        .unwrap_or_else(|error| panic!("{}: {error:?}", "recovered command"));
    assert!(effects.iter().any(|effect| matches!(
        effect,
        replen_base::replen_plugins::HostEffect::Notify { text } if text == "command ran"
    )));
}

#[test]
fn runtime_filters_ui_contributions_per_surface_capabilities() {
    let dir = replen_base::replen_testkit::TempDir::new("plugin-surface-caps")
        .unwrap_or_else(|error| panic!("{}: {error:?}", "temp dir"));
    let workspace = dir.path().join("workspace");
    fs::create_dir_all(&workspace).unwrap_or_else(|error| panic!("{}: {error:?}", "workspace"));
    let manifest = r#"name = "replen-ui"
version = "0.1.0"
entry = "fixture"
manifest_version = 2

[runtime]
capabilities = ["tool:register", "command:register", "hook:observe", "interceptor:register"]

[ui.tui]
capabilities = ["ui:block"]

[ui.web]
capabilities = ["ui:pane", "ui:control", "ui:keys"]
"#;
    write_plugin(&workspace, "replen-ui", manifest);
    let state_root = workspace.join(".replen/state");
    let runtime = PluginRuntime::load_with_options(&workspace, Some(&state_root), 250, None);
    let web = runtime
        .surface_plugins(replen_base::replen_plugins::PluginTarget::Web)
        .into_iter()
        .find(|plugin| plugin.name == "replen-ui")
        .unwrap_or_else(|| panic!("{}", "web surface plugin"));
    assert!(web.control.is_some());
    assert_ne!(web.keybindings.len(), 0);
    let tui = runtime
        .surface_plugins(replen_base::replen_plugins::PluginTarget::Tui)
        .into_iter()
        .find(|plugin| plugin.name == "replen-ui")
        .unwrap_or_else(|| panic!("{}", "tui surface entry still visible for declared target"));
    assert!(tui.pane.is_none());
    assert!(tui.control.is_none());
    assert_eq!(tui.keybindings.len(), 0);
    assert!(
        runtime
            .invoke_keybinding(
                "fixture",
                replen_base::replen_plugins::PluginTarget::Tui,
                "fixture.act",
                json!({})
            )
            .is_err()
    );
    assert!(
        runtime
            .ui_control(
                "fixture",
                replen_base::replen_plugins::PluginTarget::Tui,
                json!({"type": "describe"})
            )
            .is_err()
    );
    assert!(
        runtime
            .command_projections(replen_base::replen_plugins::PluginTarget::Web)
            .iter()
            .any(|command| command["id"] == "replen-ui.status")
    );
    assert_eq!(
        runtime
            .command_projections(replen_base::replen_plugins::PluginTarget::Tui)
            .len(),
        0
    );
}

#[test]
fn runtime_records_capability_denied_and_surface_isolation() {
    let dir = replen_base::replen_testkit::TempDir::new("plugin-denied")
        .unwrap_or_else(|error| panic!("{}: {error:?}", "temp dir"));
    let workspace = dir.path().join("workspace");
    fs::create_dir_all(&workspace).unwrap_or_else(|error| panic!("{}: {error:?}", "workspace"));
    write_plugin(&workspace, "fixture", &fixture_manifest("fixture"));
    write_plugin(
        &workspace,
        "denied",
        "name = \"denied\"\nversion = \"0.1.0\"\nentry = \"fixture\"\nmanifest_version = 2\n\n[runtime]\ncapabilities = [\"tool:register\"]\n",
    );
    let runtime = PluginRuntime::load_with_options(
        &workspace,
        Some(&workspace.join(".replen/state")),
        250,
        None,
    );
    assert_eq!(plugin_status(&runtime, "fixture"), "running");
    assert_eq!(plugin_status(&runtime, "denied"), "capability_denied");
    let projections = runtime.projection_json();
    let denied = projections["plugins"]
        .as_array()
        .unwrap_or_else(|| panic!("{}", "plugins"))
        .iter()
        .find(|item| item["name"] == "denied")
        .unwrap_or_else(|| panic!("{}", "denied entry"));
    assert_eq!(denied["status"], "capability_denied");
    assert_eq!(denied["control_available"], false);
    assert!(
        runtime
            .ui_control(
                "fixture",
                replen_base::replen_plugins::PluginTarget::Tui,
                json!({"type": "describe"})
            )
            .is_err()
    );
    assert!(
        !runtime
            .surface_plugins(replen_base::replen_plugins::PluginTarget::Tui)
            .iter()
            .any(|plugin| plugin.name == "fixture")
    );
    assert_eq!(PluginStatus::Running.as_str(), "running");
}

#[test]
fn runtime_interceptors_allow_transform_audit_and_metrics() {
    let (_dir, runtime) = fixture_runtime();
    let naming = runtime
        .intercept(
            "session_naming",
            json!({"workspace": "/ws", "topic": "topic", "template": "{workspace} :: {topic}"}),
        )
        .unwrap_or_else(|error| panic!("{}: {error:?}", "naming interceptor"));
    assert_eq!(
        naming.output["template"],
        "{workspace} :: {topic} :: fixture"
    );
    assert_eq!(naming.traces.len(), 1);
    assert_eq!(naming.traces[0].plugin, "fixture");
    assert_eq!(naming.traces[0].interceptor, "fixture.naming");
    assert_eq!(naming.traces[0].decision, "modify");

    let prompt = runtime
        .intercept(
            "prompt_augmentation",
            json!({"session": "sess", "prompt": "hello", "mode": "queue", "surface": "web"}),
        )
        .unwrap_or_else(|error| panic!("{}: {error:?}", "prompt interceptor"));
    assert_eq!(prompt.output["prompt"], "hello [fixture]");

    let present = runtime
        .intercept(
            "presentation_policy",
            json!({"style": "loom", "theme": "ayu-dark", "surface": "web"}),
        )
        .unwrap_or_else(|error| panic!("{}: {error:?}", "presentation interceptor"));
    assert_eq!(present.output["style"], "folio");
    assert_eq!(present.output["theme"], "ayu-dark");

    let route = runtime
        .intercept(
            "plugin_command_routing",
            json!({"id": "fixture.missing", "surface": "web", "context": {"tab": "conversation"}}),
        )
        .unwrap_or_else(|error| panic!("{}: {error:?}", "routing interceptor"));
    assert_eq!(route.output["id"], "fixture.status");

    let metrics = runtime.interceptor_metrics();
    assert!(metrics.total >= 4);
    assert!(metrics.modified >= 4);
    assert_eq!(metrics.denied, 0);
    assert_eq!(metrics.failed, 0);
    assert!(metrics.p50_us <= metrics.p95_us);
    let registry = runtime.interceptor_registry(Some("session_naming"));
    assert_eq!(registry.len(), 1);
    assert_eq!(registry[0]["plugin"], "fixture");
    assert_eq!(registry[0]["order"], 1);
    assert_eq!(registry[0]["conflict"], false);
    assert_eq!(registry[0]["failure_policy"], "fail_open");
    let audit = runtime.audit_records();
    assert!(audit.iter().any(|record| {
        record.kind == "interceptor"
            && record.plugin.as_deref() == Some("fixture")
            && record.action == "session_naming:fixture.naming"
            && record.decision == "modify"
    }));
    let audit_json =
        serde_json::to_string(&audit).unwrap_or_else(|error| panic!("{}: {error:?}", "audit json"));
    assert!(!audit_json.contains("hello"));
}

#[test]
fn runtime_refuses_protected_and_invalid_interceptor_points() {
    let (_dir, runtime) = fixture_runtime();
    let before = runtime.metrics().rpc_calls;
    for protected in replen_base::replen_plugins::PROTECTED_INTERCEPTION_POINTS {
        let error = runtime
            .intercept(protected, json!({"secret": "protected-payload"}))
            .err()
            .unwrap_or_else(|| panic!("{}", "protected point must be refused"));
        assert!(
            matches!(error, PluginError::CapabilityDenied(_)),
            "{error:?}"
        );
    }
    assert_eq!(
        runtime.metrics().rpc_calls,
        before,
        "protected points never contact a plugin"
    );
    assert!(
        runtime
            .audit_records()
            .iter()
            .any(|record| record.decision == "protected_refused")
    );
    assert!(matches!(
        runtime.intercept("unknown_point", json!({})),
        Err(PluginError::Protocol(_))
    ));
    assert!(matches!(
        runtime.intercept(
            "prompt_augmentation",
            json!({"session": "s", "prompt": "p", "mode": "q"})
        ),
        Err(PluginError::Protocol(_))
    ));
    assert!(
        runtime
            .audit_records()
            .iter()
            .any(|record| record.decision == "invalid_input")
    );
    let audit_json = serde_json::to_string(&runtime.audit_records())
        .unwrap_or_else(|error| panic!("{}: {error:?}", "audit json"));
    assert!(!audit_json.contains("protected-payload"));
}

#[test]
fn runtime_interceptor_failure_policies_and_malformed_responses() {
    let (_dir, runtime) = fixture_runtime();
    let plugin_dir = runtime
        .state_root()
        .parent()
        .and_then(std::path::Path::parent)
        .unwrap_or_else(|| panic!("{}", "workspace"))
        .join(".replen/plugins/fixture");
    let naming_input =
        json!({"workspace": "/ws", "topic": "topic", "template": concat!("{", "workspace}")});
    let prompt_input =
        json!({"session": "sess", "prompt": "hello", "mode": "queue", "surface": "web"});
    let present_input = json!({"style": "loom", "theme": "ayu-dark", "surface": "web"});

    fs::write(plugin_dir.join("behavior"), "interceptor_deny")
        .unwrap_or_else(|error| panic!("{}: {error:?}", "deny mode"));
    let denied = runtime
        .intercept("session_naming", naming_input.clone())
        .err()
        .unwrap_or_else(|| panic!("{}", "explicit deny blocks"));
    assert!(
        matches!(denied, PluginError::CapabilityDenied(_)),
        "{denied:?}"
    );
    assert!(runtime.interceptor_metrics().denied >= 1);
    assert!(
        runtime
            .audit_records()
            .iter()
            .any(|record| record.decision == "deny")
    );

    fs::write(plugin_dir.join("behavior"), "interceptor_bad")
        .unwrap_or_else(|error| panic!("{}: {error:?}", "bad mode"));
    let closed = runtime
        .intercept("prompt_augmentation", prompt_input.clone())
        .err()
        .unwrap_or_else(|| panic!("{}", "malformed output fails closed"));
    assert!(matches!(closed, PluginError::Protocol(_)), "{closed:?}");
    assert!(
        runtime
            .audit_records()
            .iter()
            .any(|record| record.decision == "failed:protocol")
    );
    let opened = runtime
        .intercept("presentation_policy", present_input.clone())
        .unwrap_or_else(|error| {
            panic!(
                "{}: {error:?}",
                "malformed output fails open for presentation"
            )
        });
    assert_eq!(opened.output, present_input);
    assert!(
        opened
            .traces
            .iter()
            .all(|trace| trace.decision.starts_with("failed_open:"))
    );
    assert!(runtime.interceptor_metrics().fail_open >= 1);

    fs::write(plugin_dir.join("behavior"), "hang")
        .unwrap_or_else(|error| panic!("{}: {error:?}", "hang mode"));
    let timed_open = runtime
        .intercept("session_naming", naming_input.clone())
        .unwrap_or_else(|error| panic!("{}: {error:?}", "timeout fails open for naming"));
    assert_eq!(timed_open.output, naming_input);
    assert_eq!(timed_open.traces[0].decision, "failed_open:timeout");
    assert!(runtime.interceptor_metrics().timeouts >= 1);

    fs::remove_file(plugin_dir.join("behavior"))
        .unwrap_or_else(|error| panic!("{}: {error:?}", "clear hang"));
    runtime.reload();
    fs::write(plugin_dir.join("behavior"), "hang")
        .unwrap_or_else(|error| panic!("{}: {error:?}", "hang mode again"));
    let timed_closed = runtime
        .intercept("prompt_augmentation", prompt_input)
        .err()
        .unwrap_or_else(|| panic!("{}", "timeout fails closed for prompt"));
    assert!(
        matches!(timed_closed, PluginError::Timeout(250)),
        "{timed_closed:?}"
    );
    assert!(
        runtime
            .audit_records()
            .iter()
            .any(|record| record.decision == "failed:timeout")
    );
    assert!(runtime.interceptor_metrics().timeouts >= 2);
}

#[test]
fn runtime_interceptors_deterministic_order_and_conflicts() {
    let dir = replen_base::replen_testkit::TempDir::new("plugin-interceptors")
        .unwrap_or_else(|error| panic!("{}: {error:?}", "temp dir"));
    let workspace = dir.path().join("workspace");
    fs::create_dir_all(&workspace).unwrap_or_else(|error| panic!("{}: {error:?}", "workspace"));
    for name in ["alpha", "beta", "gamma"] {
        write_plugin(&workspace, name, &fixture_manifest(name));
    }
    let state_root = workspace.join(".replen/state");
    let runtime = Arc::new(PluginRuntime::load_with_options(
        &workspace,
        Some(&state_root),
        250,
        None,
    ));
    let registry = runtime.interceptor_registry(Some("session_naming"));
    assert_eq!(registry.len(), 3);
    let order: Vec<&str> = registry
        .iter()
        .filter_map(|item| item["plugin"].as_str())
        .collect();
    assert_eq!(order, ["alpha", "beta", "gamma"]);
    assert_eq!(registry[0]["conflict"], true);
    assert_eq!(registry[1]["conflict"], true);
    assert_eq!(registry[2]["conflict"], false);
    assert_eq!(registry[0]["priority"], 10);
    assert_eq!(registry[2]["priority"], 5);
    let run = runtime
        .intercept(
            "session_naming",
            json!({"workspace": "/ws", "topic": "t", "template": concat!("{", "workspace}")}),
        )
        .unwrap_or_else(|error| panic!("{}: {error:?}", "deterministic chain"));
    assert_eq!(
        run.output["template"],
        concat!("{", "workspace} :: alpha :: beta :: gamma")
    );
    let trace_plugins: Vec<&str> = run
        .traces
        .iter()
        .map(|trace| trace.plugin.as_str())
        .collect();
    assert_eq!(trace_plugins, ["alpha", "beta", "gamma"]);
}

fn percentile(mut samples: Vec<u64>, per_mille: usize) -> u64 {
    samples.sort_unstable();
    if samples.is_empty() {
        return 0;
    }
    let index = (samples.len() * per_mille)
        .div_ceil(1_000)
        .saturating_sub(1)
        .min(samples.len() - 1);
    samples[index]
}

#[test]
fn interceptor_latency_benchmark_vs_baseline() {
    let empty_dir = replen_base::replen_testkit::TempDir::new("interceptor-baseline")
        .unwrap_or_else(|error| panic!("{}: {error:?}", "temp dir"));
    let empty_workspace = empty_dir.path().join("workspace");
    fs::create_dir_all(&empty_workspace)
        .unwrap_or_else(|error| panic!("{}: {error:?}", "workspace"));
    let baseline_runtime = Arc::new(PluginRuntime::load_with_options(
        &empty_workspace,
        Some(&empty_workspace.join(".replen/state")),
        250,
        None,
    ));
    let input = json!({"session": "sess", "prompt": "bench", "mode": "queue", "surface": "web"});
    let mut baseline = Vec::new();
    for _ in 0..500 {
        let started = Instant::now();
        let run = baseline_runtime
            .intercept("prompt_augmentation", input.clone())
            .unwrap_or_else(|error| panic!("{}: {error:?}", "baseline intercept"));
        assert_eq!(run.output, input);
        baseline.push(u64::try_from(started.elapsed().as_micros()).unwrap_or(u64::MAX));
    }
    let (_dir, runtime) = fixture_runtime();
    let mut intercepted = Vec::new();
    for _ in 0..32 {
        let started = Instant::now();
        let run = runtime
            .intercept("prompt_augmentation", input.clone())
            .unwrap_or_else(|error| panic!("{}: {error:?}", "intercepted run"));
        assert_eq!(run.output["prompt"], "bench [fixture]");
        intercepted.push(u64::try_from(started.elapsed().as_micros()).unwrap_or(u64::MAX));
    }
    let baseline_p50 = percentile(baseline.clone(), 500);
    let baseline_p95 = percentile(baseline, 950);
    let intercepted_p50 = percentile(intercepted.clone(), 500);
    let intercepted_p95 = percentile(intercepted, 950);
    println!(
        "interceptor benchmark: baseline p50={baseline_p50}us p95={baseline_p95}us;          interceptor p50={intercepted_p50}us p95={intercepted_p95}us; budget=100000us"
    );
    assert!(
        intercepted_p95 <= 100_000,
        "interceptor p95 {intercepted_p95}us exceeds 100000us budget"
    );
    let metrics = runtime.interceptor_metrics();
    assert_eq!(metrics.total, 32);
    assert!(metrics.p50_us <= metrics.p95_us);
    assert!(metrics.p95_us <= 100_000);
}

#[test]
fn runtime_status_reports_capabilities_consent_and_disable_removes_contributions() {
    let dir = replen_base::replen_testkit::TempDir::new("plugin-status-consent")
        .unwrap_or_else(|error| panic!("{}: {error:?}", "temp dir"));
    let workspace = dir.path().join("workspace");
    fs::create_dir_all(&workspace).unwrap_or_else(|error| panic!("{}: {error:?}", "workspace"));
    write_plugin(&workspace, "fixture", &fixture_manifest("fixture"));
    let state_root = workspace.join(".replen/state");
    let runtime = PluginRuntime::load_with_options(&workspace, Some(&state_root), 250, None);
    let projection = runtime.projection_json();
    let entry = projection["plugins"]
        .as_array()
        .unwrap_or_else(|| panic!("{}", "plugins"))
        .iter()
        .find(|item| item["name"] == "fixture")
        .unwrap_or_else(|| panic!("{}", "fixture projection"));
    assert_eq!(entry["scope"], "project");
    assert_eq!(entry["consent"], "project");
    assert_eq!(entry["version"], "0.1.0");
    assert_eq!(entry["manifest_digest"].as_str().map(str::len), Some(64));
    assert!(
        entry["declared_capabilities"]
            .as_array()
            .is_some_and(|caps| caps.iter().any(|cap| cap == "interceptor:register"))
    );
    assert!(
        entry["runtime_capabilities"]
            .as_array()
            .is_some_and(|caps| caps.iter().any(|cap| cap == "tool:register"))
    );
    assert!(
        entry["ui_capabilities"]["web"]
            .as_array()
            .is_some_and(|caps| caps.iter().any(|cap| cap == "ui:pane"))
    );
    assert!(
        entry["ui_capabilities"]["tui"]
            .as_array()
            .is_some_and(Vec::is_empty)
    );
    assert_ne!(
        runtime
            .surface_plugins(replen_base::replen_plugins::PluginTarget::Web)
            .len(),
        0
    );
    let old_digest = entry["manifest_digest"].clone();

    let config = workspace.join(".replen/config.toml");
    fs::write(
        &config,
        "schema_version = 1

[extensions.plugins.fixture]
enabled = false
",
    )
    .unwrap_or_else(|error| panic!("{}: {error:?}", "write config"));
    runtime.reload();
    assert!(
        !runtime
            .surface_plugins(replen_base::replen_plugins::PluginTarget::Web)
            .iter()
            .any(|item| item.name == "fixture"),
        "disabled plugin contributions are removed atomically"
    );
    assert!(
        !runtime
            .command_projections(replen_base::replen_plugins::PluginTarget::Web)
            .iter()
            .any(|command| command["plugin"] == "fixture")
    );
    assert!(
        !runtime.projection_json()["plugins"]
            .as_array()
            .unwrap_or_else(|| panic!("{}", "plugins"))
            .iter()
            .any(|item| item["name"] == "fixture")
    );

    fs::remove_file(&config).unwrap_or_else(|error| panic!("{}: {error:?}", "clear config"));
    let manifest_path = workspace.join(".replen/plugins/fixture/plugin.toml");
    let mut manifest = fixture_manifest("fixture");
    manifest = manifest.replace("version = \"0.1.0\"", "version = \"0.2.0\"");
    fs::write(&manifest_path, manifest)
        .unwrap_or_else(|error| panic!("{}: {error:?}", "update manifest"));
    runtime.reload();
    let updated = runtime.projection_json();
    let entry = updated["plugins"]
        .as_array()
        .unwrap_or_else(|| panic!("{}", "plugins"))
        .iter()
        .find(|item| item["name"] == "fixture")
        .unwrap_or_else(|| panic!("{}", "fixture projection after update"));
    assert_eq!(entry["version"], "0.2.0");
    assert_ne!(entry["manifest_digest"], old_digest);
}

#[test]
fn managed_policy_blocks_plugin_and_interceptors() {
    let dir = replen_base::replen_testkit::TempDir::new("plugin-managed")
        .unwrap_or_else(|error| panic!("{}: {error:?}", "temp dir"));
    let workspace = dir.path().join("workspace");
    std::fs::create_dir_all(&workspace)
        .unwrap_or_else(|error| panic!("{}: {error:?}", "workspace"));
    write_plugin(&workspace, "fixture", &fixture_manifest("fixture"));
    let managed = dir.path().join("managed");
    std::fs::create_dir_all(&managed)
        .unwrap_or_else(|error| panic!("{}: {error:?}", "managed dir"));
    let managed_file = managed.join("config.toml");
    std::fs::write(&managed_file, "[managed]\nallowed_plugins = [\"other\"]\n")
        .unwrap_or_else(|error| panic!("{}: {error:?}", "managed plugin deny"));
    let layers =
        replen_base::replen_config::Layers::discover(&workspace, None).with_managed(&managed);
    let state_root = workspace.join(".replen/state");
    let runtime =
        PluginRuntime::load_with_layers(&workspace, Some(&state_root), 250, None, layers.clone());
    assert!(
        runtime.projection_json()["plugins"]
            .as_array()
            .is_some_and(Vec::is_empty),
        "a disallowed plugin must not load even when the workspace declares it"
    );
    std::fs::write(
    &managed_file,
    "[managed]\nallowed_plugins = [\"fixture\"]\nblocked_interceptors = [\"fixture.naming\", \"prompt_augmentation\"]\n",
)
.unwrap_or_else(|error| panic!("{}: {error:?}", "managed interceptor block"));
    let runtime = PluginRuntime::load_with_layers(&workspace, Some(&state_root), 250, None, layers);
    let projection = runtime.projection_json();
    assert!(
        projection["plugins"]
            .as_array()
            .is_some_and(|plugins| plugins.iter().any(|item| item["name"] == "fixture")),
        "an allowed plugin loads"
    );
    let registry = runtime.interceptor_registry(None);
    assert!(
        !registry.iter().any(|item| {
            item["id"] == "fixture.naming" || item["point"] == "prompt_augmentation"
        }),
        "blocked interceptor id and point are absent: {registry:?}"
    );
    assert!(
        registry.iter().any(|item| item["id"] == "fixture.present"),
        "unblocked interceptors remain registered"
    );
}
