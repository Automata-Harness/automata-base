// SPDX-License-Identifier: MIT OR Apache-2.0
//! T-27 staged plugin reload, drain, rollback and backoff tests.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use replen_base::replen_plugins::PluginRuntime;
use serde_json::json;

const SCRIPT: &str = r#"#!/usr/bin/env python3
import json
import os
import pathlib
import sys
import time

def send(obj):
    print(json.dumps(obj), flush=True)

def reply(ident, result):
    send({"jsonrpc": "2.0", "id": ident, "result": result})

def fail(ident, message):
    send({"jsonrpc": "2.0", "id": ident, "error": {"code": -1, "message": message}})

plugin_dir = pathlib.Path(os.environ.get("REPLEN_PLUGIN_DIR", "."))
state_home = pathlib.Path(os.environ.get("XDG_STATE_HOME", str(plugin_dir / "state")))
state_home.mkdir(parents=True, exist_ok=True)
state_file = state_home / "fixture-state"
log_file = state_home / "lifecycle.log"

def log(line):
    with open(log_file, "a") as handle:
        handle.write(line + "\n")

def read_mode():
    try:
        return (plugin_dir / "mode").read_text().strip()
    except OSError:
        return "ok"

def read_version():
    try:
        for line in (plugin_dir / "plugin.toml").read_text().splitlines():
            if line.startswith("version ="):
                return line.split('"')[1]
    except OSError:
        pass
    return "0"

try:
    start_count = int(state_file.read_text().strip()) + 1
except Exception:
    start_count = 1
state_file.write_text(str(start_count))
version = read_version()
log(f"start:{os.getpid()}:v{version}:count={start_count}")

for line in sys.stdin:
    line = line.strip()
    if not line:
        continue
    request = json.loads(line)
    ident = request.get("id")
    method = request.get("method")
    params = request.get("params", {})
    mode = read_mode()
    if method == "plugin.shutdown":
        log(f"shutdown:{os.getpid()}")
        reply(ident, {"bye": True})
        break
    if method == "plugin.register":
        if mode == "crash":
            sys.exit(1)
        if mode == "hang_register":
            time.sleep(30)
            continue
        if mode == "reject":
            fail(ident, "rejected")
            continue
        tools = [{"name": "echo", "description": "Echo text"}]
        if version != "0.1.0":
            tools.append({"name": "added", "description": "Added in v2"})
        log(f"register:{os.getpid()}:v{version}")
        reply(ident, {
            "name": "fixture",
            "version": version,
            "tools": tools,
            "panes": [{"id": "p", "title": "Pane"}],
            "controls": [{"id": "c", "label": "Control"}],
            "keybindings": [],
            "commands": [],
            "event_subscriptions": [],
            "interceptors": []
        })
    elif method == "tool.call":
        tool = params.get("tool", "")
        args = params.get("arguments", {})
        if mode == "stuck":
            log(f"stuck-start:{os.getpid()}")
            time.sleep(30)
            continue
        if args.get("slow"):
            log(f"slow-start:{os.getpid()}")
            time.sleep(0.25)
            reply(ident, {"output": f"{version}:slow:{os.getpid()}"})
        elif tool == "added":
            reply(ident, {"output": f"added:{version}:{os.getpid()}"})
        else:
            reply(ident, {"output": f"{version}:{args.get('text', '')}:{os.getpid()}"})
    elif method == "ui.control":
        reply(ident, {"version": 2, "label": f"control-{version}", "styles": [], "themes": []})
    elif method == "ui.pane":
        reply(ident, {"scene": {"nodes": [{"id": "p", "name": f"pane-{version}"}]}})
    else:
        fail(ident, "unknown method")
"#;

fn manifest(version: &str, entry: &str) -> String {
    format!(
        "name = \"fixture\"\nversion = \"{version}\"\nentry = \"{entry}\"\nmanifest_version = 2\n\n[runtime]\ncapabilities = [\"tool:register\"]\n\n[ui.web]\ncapabilities = [\"ui:pane\", \"ui:control\"]\n"
    )
}

fn write_script(directory: &Path) {
    let script = directory.join("fixture");
    fs::write(&script, SCRIPT)
        .unwrap_or_else(|error| panic!("{}: {error:?}", "write fixture script"));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&script, fs::Permissions::from_mode(0o755))
            .unwrap_or_else(|error| panic!("{}: {error:?}", "chmod"));
    }
}

fn write_manifest(directory: &Path, version: &str, entry: &str) {
    fs::write(directory.join("plugin.toml"), manifest(version, entry))
        .unwrap_or_else(|error| panic!("{}: {error:?}", "write manifest"));
}

fn write_plugin(workspace: &Path, version: &str) {
    let directory = workspace.join(".replen/plugins/fixture");
    fs::create_dir_all(&directory).unwrap_or_else(|error| panic!("{}: {error:?}", "plugin dir"));
    write_script(&directory);
    write_manifest(&directory, version, "fixture");
}

fn fixture(
    version: &str,
) -> (
    replen_base::replen_testkit::TempDir,
    PathBuf,
    Arc<PluginRuntime>,
) {
    fixture_with_timeout(version, 300)
}

fn fixture_with_timeout(
    version: &str,
    timeout_ms: u64,
) -> (
    replen_base::replen_testkit::TempDir,
    PathBuf,
    Arc<PluginRuntime>,
) {
    let dir = replen_base::replen_testkit::TempDir::new("plugin-staged")
        .unwrap_or_else(|error| panic!("{}: {error:?}", "temp dir"));
    let workspace = dir.path().join("workspace");
    fs::create_dir_all(&workspace).unwrap_or_else(|error| panic!("{}: {error:?}", "workspace"));
    write_plugin(&workspace, version);
    let state_root = workspace.join(".replen/state");
    let runtime = Arc::new(PluginRuntime::load_with_options(
        &workspace,
        Some(&state_root),
        timeout_ms,
        None,
    ));
    (dir, workspace, runtime)
}

fn plugin_dir(workspace: &Path) -> PathBuf {
    workspace.join(".replen/plugins/fixture")
}

fn lifecycle(workspace: &Path) -> Vec<String> {
    fs::read_to_string(workspace.join(".replen/state/plugins/runtime/fixture/state/lifecycle.log"))
        .unwrap_or_default()
        .lines()
        .map(str::to_owned)
        .collect()
}

fn wait_for_log(workspace: &Path, prefix: &str) -> String {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if let Some(line) = lifecycle(workspace)
            .into_iter()
            .find(|line| line.starts_with(prefix))
        {
            return line;
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for lifecycle prefix {prefix}"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn plugin_generation(runtime: &PluginRuntime, name: &str) -> u64 {
    runtime.projection_json()["plugins"]
        .as_array()
        .unwrap_or_else(|| panic!("{}", "plugins"))
        .iter()
        .find(|item| item["name"] == name)
        .and_then(|item| item["generation"].as_u64())
        .unwrap_or(0)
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
fn live_swap_updates_tools_ui_and_keeps_inflight_call_on_old_process() {
    let (_dir, workspace, runtime) = fixture("0.1.0");
    assert_eq!(runtime.generation(), 1);
    assert_eq!(plugin_generation(&runtime, "fixture"), 1);
    let first = runtime
        .call_tool("fixture", "echo", json!({"text": "hello"}))
        .unwrap_or_else(|error| panic!("{}: {error:?}", "initial tool"));
    let first_output = first["output"]
        .as_str()
        .unwrap_or_else(|| panic!("{}", "output"));
    assert!(first_output.starts_with("0.1.0:hello:"), "{first_output}");
    let old_pid = first_output
        .rsplit(':')
        .next()
        .unwrap_or_else(|| panic!("{}", "pid"))
        .to_owned();
    assert!(
        runtime.call_tool("fixture", "added", json!({})).is_err(),
        "v1 does not register the added tool"
    );
    let control_before = runtime
        .surface_plugins(replen_base::replen_plugins::PluginTarget::Web)
        .into_iter()
        .find(|plugin| plugin.name == "fixture")
        .and_then(|plugin| plugin.control)
        .unwrap_or_else(|| panic!("{}", "control v1"));
    assert_eq!(control_before["label"], "control-0.1.0");

    let slow_runtime = Arc::clone(&runtime);
    let slow = std::thread::spawn(move || {
        slow_runtime.call_tool("fixture", "echo", json!({"slow": true, "text": "slow"}))
    });
    wait_for_log(&workspace, "slow-start:");

    let directory = plugin_dir(&workspace);
    let script = directory.join("fixture");
    fs::write(&script, format!("{SCRIPT}\n# v2\n"))
        .unwrap_or_else(|error| panic!("{}: {error:?}", "update script bytes"));
    write_manifest(&directory, "0.2.0", "fixture");
    let report = runtime.reload_staged(2, Duration::from_millis(500));
    assert_eq!(report.generation, 2);
    assert_eq!(report.reloaded, vec![String::from("fixture")]);
    assert!(
        !report.unchanged.contains(&String::from("fixture")),
        "{report:?}"
    );
    assert!(report.failed.is_empty(), "{report:?}");
    assert_eq!(plugin_generation(&runtime, "fixture"), 2);

    let added = runtime
        .call_tool("fixture", "added", json!({}))
        .unwrap_or_else(|error| panic!("{}: {error:?}", "new tool"));
    let added_output = added["output"]
        .as_str()
        .unwrap_or_else(|| panic!("{}", "output"));
    assert!(added_output.starts_with("added:0.2.0:"), "{added_output}");
    assert_ne!(added_output.rsplit(':').next().unwrap_or(""), old_pid);
    let control_after = runtime
        .surface_plugins(replen_base::replen_plugins::PluginTarget::Web)
        .into_iter()
        .find(|plugin| plugin.name == "fixture")
        .and_then(|plugin| plugin.control)
        .unwrap_or_else(|| panic!("{}", "control v2"));
    assert_eq!(control_after["label"], "control-0.2.0");

    let old_result = slow
        .join()
        .unwrap_or_else(|error| panic!("{}: {error:?}", "slow call thread"))
        .unwrap_or_else(|error| panic!("{}: {error:?}", "old call completes"));
    let old_output = old_result["output"]
        .as_str()
        .unwrap_or_else(|| panic!("{}", "old output"));
    assert!(
        old_output.starts_with("0.1.0:slow:"),
        "in-flight call must finish on the old process: {old_output}"
    );
    assert!(runtime.wait_for_drains(Duration::from_secs(3)));
    let drains = runtime.drain_records();
    let drain = drains
        .iter()
        .find(|record| record.plugin == "fixture" && record.generation == 2)
        .unwrap_or_else(|| panic!("{}", "drain record"));
    assert_eq!(drain.outcome, "graceful");
    assert!(
        lifecycle(&workspace)
            .iter()
            .any(|line| line == &format!("shutdown:{old_pid}")),
        "graceful shutdown hook ran for old process"
    );
    let projection = runtime.projection_json();
    assert_eq!(projection["generation"], 2);
    let audit = runtime.audit_records();
    assert!(audit.iter().any(|record| {
        record.kind == "reload" && record.action == "generation=2" && record.decision == "ok"
    }));
    assert!(
        projection["plugins"][0]["manifest_digest"]
            .as_str()
            .is_some_and(|digest| digest.len() == 64)
    );
}

fn assert_crash_loop_backoff(directory: &Path, workspace: &Path, runtime: &PluginRuntime) {
    // Crash-loop backoff: repeated reloads of the same failing key skip spawning.
    write_manifest(directory, "0.6.0", "fixture");
    fs::write(directory.join("mode"), "reject").unwrap_or_else(|error| panic!("{error:?}"));
    let first = runtime.reload_staged(9, Duration::from_millis(50));
    assert_eq!(first.failed.len(), 1, "{first:?}");
    let starts_after_first = lifecycle(workspace)
        .iter()
        .filter(|line| line.starts_with("start:"))
        .count();
    for generation in 10..13 {
        let skipped = runtime.reload_staged(generation, Duration::from_millis(50));
        assert!(
            skipped.skipped_backoff.contains(&String::from("fixture")),
            "expected backoff skip at generation {generation}: {skipped:?}"
        );
    }
    let starts_after_skips = lifecycle(workspace)
        .iter()
        .filter(|line| line.starts_with("start:"))
        .count();
    assert_eq!(
        starts_after_first, starts_after_skips,
        "backoff must stop restart storms"
    );
    fs::remove_file(directory.join("mode")).unwrap_or_else(|error| panic!("{error:?}"));
    write_manifest(directory, "0.7.0", "fixture");
    let recovered = runtime.reload_staged(13, Duration::from_millis(50));
    assert_eq!(
        recovered.reloaded,
        vec![String::from("fixture")],
        "{recovered:?}"
    );
    assert!(
        runtime
            .call_tool("fixture", "echo", json!({"text": "old"}))
            .unwrap_or_else(|error| panic!("{}: {error:?}", "old plugin stays callable"))["output"]
            .as_str()
            .is_some_and(|text| text.starts_with("0.7.0:old:"))
    );
}

#[test]
fn failure_matrix_keeps_old_plugin_callable_and_cleans_staged_processes() {
    let (_dir, workspace, runtime) = fixture("0.1.0");
    let directory = plugin_dir(&workspace);
    let original_manifest = manifest("0.1.0", "fixture");
    let echo = |runtime: &PluginRuntime| {
        runtime
            .call_tool("fixture", "echo", json!({"text": "old"}))
            .unwrap_or_else(|error| panic!("{}: {error:?}", "old plugin stays callable"))
    };
    assert!(
        echo(&runtime)["output"]
            .as_str()
            .is_some_and(|text| text.starts_with("0.1.0:old:"))
    );

    // Invalid manifest TOML.
    fs::write(
        directory.join("plugin.toml"),
        "name = \"fixture\"\n[broken\n",
    )
    .unwrap_or_else(|error| panic!("{error:?}"));
    let report = runtime.reload_staged(2, Duration::from_millis(50));
    assert_eq!(report.failed.len(), 1, "{report:?}");
    assert_eq!(report.failed[0].plugin, "fixture");
    assert!(report.failed[0].kept_old);
    assert_eq!(report.failed[0].generation, 2);
    assert_eq!(plugin_status(&runtime, "fixture"), "failed");
    assert_eq!(
        runtime.projection_json()["plugins"][0]["control_available"],
        true
    );
    assert!(
        echo(&runtime)["output"]
            .as_str()
            .is_some_and(|text| text.starts_with("0.1.0:old:"))
    );

    // Unsupported manifest/SDK version and invalid targets.
    for (generation, broken) in [
        (
            3_u64,
            manifest("0.1.0", "fixture").replace("manifest_version = 2", "manifest_version = 99"),
        ),
        (
            4_u64,
            manifest("0.1.0", "fixture").replace("[ui.web]", "[ui.web]\ntargets = []"),
        ),
    ] {
        fs::write(directory.join("plugin.toml"), broken)
            .unwrap_or_else(|error| panic!("{error:?}"));
        let report = runtime.reload_staged(generation, Duration::from_millis(50));
        assert!(!report.failed.is_empty(), "{report:?}");
        assert!(report.failed[0].kept_old);
        assert!(
            echo(&runtime)["output"]
                .as_str()
                .is_some_and(|text| text.starts_with("0.1.0:old:"))
        );
    }

    // Build error: missing prebuilt executable.
    write_manifest(&directory, "0.2.0", "missing-binary");
    let report = runtime.reload_staged(5, Duration::from_millis(50));
    assert!(!report.failed.is_empty(), "{report:?}");
    assert!(report.failed[0].kept_old);
    assert!(
        echo(&runtime)["output"]
            .as_str()
            .is_some_and(|t| t.starts_with("0.1.0:old:"))
    );

    // Start crash, failed health/registration handshake and startup timeout.
    for (generation, version, mode) in [
        (6_u64, "0.3.0", "crash"),
        (7_u64, "0.4.0", "reject"),
        (8_u64, "0.5.0", "hang_register"),
    ] {
        write_manifest(&directory, version, "fixture");
        fs::write(directory.join("mode"), mode).unwrap_or_else(|error| panic!("{error:?}"));
        let report = runtime.reload_staged(generation, Duration::from_millis(50));
        assert_eq!(report.failed.len(), 1, "{mode}: {report:?}");
        assert!(report.failed[0].kept_old, "{mode}: {report:?}");
        assert!(
            echo(&runtime)["output"]
                .as_str()
                .is_some_and(|text| text.starts_with("0.1.0:old:")),
            "{mode} lost the old plugin"
        );
        fs::remove_file(directory.join("mode")).unwrap_or_else(|error| panic!("{error:?}"));
    }

    assert_crash_loop_backoff(&directory, &workspace, &runtime);
    let _ = original_manifest;
}

#[test]
fn drain_kills_stuck_call_and_repeated_swaps_leave_no_old_process() {
    let (_dir, workspace, runtime) = fixture_with_timeout("0.1.0", 2_000);
    let directory = plugin_dir(&workspace);
    runtime
        .kv_write("fixture", "persisted", &json!({"count": 7}))
        .unwrap_or_else(|error| panic!("{}: {error:?}", "kv write"));

    // Graceful swap: persistent KV and plugin state file survive.
    let script = directory.join("fixture");
    fs::write(&script, format!("{SCRIPT}\n# swap 1\n")).unwrap_or_else(|error| panic!("{error:?}"));
    write_manifest(&directory, "0.2.0", "fixture");
    let report = runtime.reload_staged(2, Duration::from_millis(80));
    assert_eq!(report.reloaded, vec![String::from("fixture")]);
    assert!(runtime.wait_for_drains(Duration::from_secs(3)));
    assert_eq!(
        runtime
            .kv_read("fixture", "persisted")
            .unwrap_or_else(|error| panic!("{}: {error:?}", "kv read")),
        Some(json!({"count": 7}))
    );
    assert!(
        lifecycle(&workspace)
            .iter()
            .any(|line| line.contains("v0.2.0:count=2")),
        "plugin state file survived restart"
    );

    // Repeated swaps: old pids are reaped and drain records recorded.
    let mut pids: Vec<String> = lifecycle(&workspace)
        .iter()
        .filter_map(|line| line.split(':').nth(1).map(str::to_owned))
        .collect();
    for (index, version) in ["0.3.0", "0.4.0", "0.5.0"].into_iter().enumerate() {
        fs::write(&script, format!("{SCRIPT}\n# swap {}\n", index + 2))
            .unwrap_or_else(|error| panic!("{error:?}"));
        write_manifest(&directory, version, "fixture");
        let report = runtime.reload_staged(3 + index as u64, Duration::from_millis(60));
        assert_eq!(report.reloaded, vec![String::from("fixture")], "{report:?}");
        assert!(runtime.wait_for_drains(Duration::from_secs(3)));
        pids = lifecycle(&workspace)
            .iter()
            .filter_map(|line| line.split(':').nth(1).map(str::to_owned))
            .collect();
    }
    let live_pid = runtime
        .call_tool("fixture", "echo", json!({"text": "live"}))
        .unwrap_or_else(|error| panic!("{}: {error:?}", "live tool"))["output"]
        .as_str()
        .unwrap_or_default()
        .rsplit(':')
        .next()
        .unwrap_or_default()
        .to_owned();
    for pid in &pids {
        if *pid == live_pid {
            continue;
        }
        assert!(
            !Path::new("/proc").join(pid).exists(),
            "old plugin process {pid} still exists"
        );
    }
    assert!(runtime.drain_records().len() >= 4);

    // Stuck call: forced kill after grace with typed drain record.
    fs::write(directory.join("mode"), "stuck").unwrap_or_else(|error| panic!("{error:?}"));
    let stuck_runtime = Arc::clone(&runtime);
    let started = Instant::now();
    let stuck = std::thread::spawn(move || {
        stuck_runtime.call_tool("fixture", "echo", json!({"slow": true}))
    });
    wait_for_log(&workspace, "stuck-start:");
    fs::write(&script, format!("{SCRIPT}\n# swap stuck\n"))
        .unwrap_or_else(|error| panic!("{error:?}"));
    write_manifest(&directory, "0.6.0", "fixture");
    let report = runtime.reload_staged(7, Duration::from_millis(100));
    assert_eq!(report.reloaded, vec![String::from("fixture")], "{report:?}");
    assert!(runtime.wait_for_drains(Duration::from_secs(3)));
    let forced = runtime
        .drain_records()
        .into_iter()
        .find(|record| record.generation == 7)
        .unwrap_or_else(|| panic!("{}", "forced drain record"));
    assert_eq!(forced.outcome, "forced");
    let stuck_result = stuck
        .join()
        .unwrap_or_else(|error| panic!("{}: {error:?}", "stuck thread"));
    assert!(
        stuck_result.is_err(),
        "stuck call must fail after force kill"
    );
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "forced drain took too long: {:?}",
        started.elapsed()
    );
    assert_eq!(plugin_status(&runtime, "fixture"), "running");
}

#[test]
fn changed_untrusted_plugin_bytes_refused_until_trust_accept() {
    let dir = replen_base::replen_testkit::TempDir::new("plugin-trust-staged")
        .unwrap_or_else(|error| panic!("{}: {error:?}", "temp dir"));
    let workspace = dir.path().join("workspace");
    fs::create_dir_all(&workspace).unwrap_or_else(|error| panic!("{}: {error:?}", "workspace"));
    let directory = workspace.join(".replen/plugins/fixture");
    fs::create_dir_all(&directory).unwrap_or_else(|error| panic!("{}: {error:?}", "plugin dir"));
    write_script(&directory);
    let script_path = directory.join("fixture");
    let absolute = script_path.to_string_lossy().to_string();
    write_manifest(&directory, "0.1.0", &absolute);
    let record = replen_base::replen_testkit::TempDir::new("plugin-trust-record")
        .unwrap_or_else(|error| panic!("{}: {error:?}", "trust dir"));
    let trust_path = record.path().join("trust.toml");
    let state_root = workspace.join(".replen/state");
    let runtime =
        PluginRuntime::load_with_options(&workspace, Some(&state_root), 300, Some(&trust_path));
    assert_eq!(plugin_status(&runtime, "fixture"), "capability_denied");
    assert!(
        runtime
            .call_tool("fixture", "echo", json!({"text": "no"}))
            .is_err()
    );

    let mut gate = replen_base::replen_config::TrustGate::new(&workspace, &trust_path)
        .unwrap_or_else(|error| panic!("{}: {error:?}", "gate"));
    for artifact in replen_base::replen_config::inventory(&workspace)
        .unwrap_or_else(|error| panic!("{}: {error:?}", "inventory"))
    {
        gate.accept(&artifact, "2026-12-25T00:00:00Z")
            .unwrap_or_else(|error| panic!("{}: {error:?}", "accept"));
    }
    let accepted = runtime.reload_staged(2, Duration::from_millis(50));
    assert_eq!(
        accepted.reloaded,
        vec![String::from("fixture")],
        "{accepted:?}"
    );
    assert_eq!(plugin_status(&runtime, "fixture"), "running");
    let trusted = runtime
        .call_tool("fixture", "echo", json!({"text": "trusted"}))
        .unwrap_or_else(|error| panic!("{}: {error:?}", "trusted tool"));
    assert!(
        trusted["output"]
            .as_str()
            .is_some_and(|text| text.starts_with("0.1.0:trusted:"))
    );

    write_manifest(&directory, "0.2.0", &absolute);
    let refused = runtime.reload_staged(3, Duration::from_millis(50));
    assert_eq!(refused.failed.len(), 1, "{refused:?}");
    assert!(refused.failed[0].kept_old, "{refused:?}");
    assert!(
        refused.failed[0].cause.contains("trust"),
        "{}",
        refused.failed[0].cause
    );
    let still_old = runtime
        .call_tool("fixture", "echo", json!({"text": "still"}))
        .unwrap_or_else(|error| panic!("{}: {error:?}", "old trusted plugin callable"));
    assert!(
        still_old["output"]
            .as_str()
            .is_some_and(|text| text.starts_with("0.1.0:still:"))
    );

    let mut gate = replen_base::replen_config::TrustGate::new(&workspace, &trust_path)
        .unwrap_or_else(|error| panic!("{}: {error:?}", "gate"));
    for artifact in replen_base::replen_config::inventory(&workspace)
        .unwrap_or_else(|error| panic!("{}: {error:?}", "inventory"))
    {
        gate.accept(&artifact, "2026-12-25T00:00:01Z")
            .unwrap_or_else(|error| panic!("{}: {error:?}", "accept new"));
    }
    let accepted = runtime.reload_staged(4, Duration::from_millis(50));
    assert_eq!(
        accepted.reloaded,
        vec![String::from("fixture")],
        "{accepted:?}"
    );
    let updated = runtime
        .call_tool("fixture", "echo", json!({"text": "new"}))
        .unwrap_or_else(|error| panic!("{}: {error:?}", "new trusted tool"));
    assert!(
        updated["output"]
            .as_str()
            .is_some_and(|text| text.starts_with("0.2.0:new:"))
    );
    let projection = runtime.projection_json();
    let entry = projection["plugins"]
        .as_array()
        .unwrap_or_else(|| panic!("{}", "plugins"))
        .iter()
        .find(|item| item["name"] == "fixture")
        .unwrap_or_else(|| panic!("{}", "fixture"));
    assert_eq!(entry["consent"], "trusted_pin");
    assert_eq!(entry["generation"], 4);
    assert!(
        entry["manifest_digest"]
            .as_str()
            .is_some_and(|digest| digest.len() == 64)
    );
}
