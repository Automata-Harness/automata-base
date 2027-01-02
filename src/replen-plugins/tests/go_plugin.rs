// Integration tests for the real Replen UI.
use std::path::PathBuf;
use std::process::Command;

use replen_base::replen_plugins::{PluginError, PluginHost, example_manifest_path};
use serde_json::json;
use std::time::Duration;

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn build_plugin() -> Result<PathBuf, String> {
    static BINARY: std::sync::OnceLock<Result<PathBuf, String>> = std::sync::OnceLock::new();
    BINARY
        .get_or_init(|| try_build_plugin().map_err(|error| error.to_string()))
        .clone()
}

fn try_build_plugin() -> Result<PathBuf, Box<dyn std::error::Error>> {
    let dir = PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/src/replen-plugins"))
        .join("../../plugins/replen-ui");
    let binary = dir.join("replen-plugin-ui-panels");
    let path = binary.to_str().ok_or("plugin binary path must be UTF-8")?;
    let status = Command::new("go")
        .env("GOWORK", "off")
        .args(["build", "-o", path, "."])
        .current_dir(&dir)
        .status()?;
    if !status.success() {
        return Err(format!("go build failed: {status}").into());
    }
    Ok(binary)
}

fn assert_plugin_registration(registration: &replen_base::replen_plugins::PluginRegistration) {
    assert_eq!(registration.name, "replen-ui");
    assert!(registration.tools.iter().any(|tool| tool.name == "echo"));
    assert!(registration.panes.iter().any(|pane| pane.id == "ui-panels"));
    assert!(
        registration
            .controls
            .iter()
            .any(|control| control.id == "tui")
    );
    assert_eq!(registration.keybindings.len(), 3);
    assert!(
        registration
            .keybindings
            .iter()
            .any(|binding| binding.id == "replen-ui.cycle-theme" && binding.keys == vec!["alt+g"])
    );
    assert!(
        registration
            .commands
            .iter()
            .any(|command| command.id == "replen-ui.status"
                && command.palette
                && command.slash.as_deref() == Some("/status")
                && command.keys == vec!["alt+y"])
    );
    assert!(registration.event_subscriptions.iter().any(|subscription| {
        subscription.topic == "session.finished"
            && subscription.delivery == replen_base::replen_plugins::EventDelivery::Ordered
    }));
}

fn assert_scene(scene: &serde_json::Value) {
    assert_eq!(scene["scene"]["nodes"][0]["role"], "region");
    assert!(
        scene["scene"]["nodes"][0]["name"]
            .as_str()
            .unwrap_or("")
            .contains("Replen UI")
    );
}

fn assert_control_catalog(control: &serde_json::Value) -> TestResult {
    assert_eq!(control["version"], 2);
    assert!(
        control["styles"]
            .as_array()
            .is_some_and(|items| !items.is_empty())
    );
    assert!(
        control["themes"]
            .as_array()
            .is_some_and(|items| !items.is_empty())
    );
    assert_eq!(control["default_style"], "ayu-slate");
    assert_eq!(control["default_theme"], "ayu-slate");
    assert_eq!(
        control["session_naming"]["template"],
        "{workspace} - {topic}"
    );
    assert!(
        control["sidebar"]
            .as_array()
            .is_some_and(|panels| panels.iter().any(|panel| panel["id"] == "subagents")),
        "plugin contributes the default subagents sidebar panel"
    );
    let style_names: Vec<&str> = control["styles"]
        .as_array()
        .ok_or("styles array")?
        .iter()
        .filter_map(|style| style["name"].as_str())
        .collect();
    let expected = [
        "ayu-slate",
        "paper-editorial",
        "phosphor-lab",
        "orchid-blueprint",
        "nord-fjord",
        "gruvbox-cabin",
        "solarized-daylight",
        "tokyo-signal",
        "mono-press",
        "ember-atelier",
        "cobalt-ledger",
        "rose-dusk",
        "verdant-field",
        "base16-tomorrow",
        "atrium",
        "foundry",
        "nocturne",
    ];
    assert_eq!(style_names, expected);
    let theme_names: Vec<&str> = control["themes"]
        .as_array()
        .ok_or("themes array")?
        .iter()
        .filter_map(|theme| theme["name"].as_str())
        .collect();
    let expected_themes = [
        "ayu-slate",
        "paper-editorial",
        "phosphor-lab",
        "orchid-blueprint",
        "nord-fjord",
        "gruvbox-cabin",
        "solarized-daylight",
        "tokyo-signal",
        "mono-press",
        "ember-atelier",
        "cobalt-ledger",
        "rose-dusk",
        "verdant-field",
        "base16-tomorrow",
        "catppuccin-latte",
        "ember",
        "rose-pine",
    ];
    assert_eq!(theme_names, expected_themes);
    let bundled: serde_json::Value = serde_json::from_str(include_str!("bundled_skins.json"))?;
    assert_eq!(
        control, &bundled,
        "bundled_skins.json drifted from the Go design catalogue; regenerate with go run ./cmd/emit"
    );
    Ok(())
}

fn assert_control_preview_and_apply(host: &mut PluginHost) -> TestResult {
    let preview = host.ui_control(json!({"type": "preview", "skin": "rose-dusk"}))?;
    assert_eq!(preview["skin"], "rose-dusk");
    assert!(
        preview["swatch"]
            .as_array()
            .is_some_and(|items| !items.is_empty())
    );
    assert!(
        preview["sample"]
            .as_array()
            .is_some_and(|items| !items.is_empty())
    );
    assert!(
        host.ui_control(json!({"type": "preview", "skin": "nope"}))
            .is_err()
    );
    let applied = host.ui_control(
        json!({"type": "apply", "style": "paper-editorial", "theme": "paper-editorial"}),
    )?;
    assert_eq!(applied["applied"]["style"], "paper-editorial");
    assert_eq!(applied["applied"]["theme"], "paper-editorial");
    Ok(())
}

fn assert_plugin_actions_and_hooks(host: &mut PluginHost) -> TestResult {
    let effects =
        host.invoke_keybinding("replen-ui.cycle-theme", json!({"tab": "conversation"}))?;
    assert!(
        matches!(
            effects.as_slice(),
            [replen_base::replen_plugins::HostEffect::ApplyTheme { theme }] if !theme.is_empty()
        ),
        "unexpected effects: {effects:?}"
    );
    let status_effects =
        host.invoke_keybinding("replen-ui.status", json!({"tab": "conversation"}))?;
    assert!(
        matches!(
            status_effects.as_slice(),
            [replen_base::replen_plugins::HostEffect::Notify { text }] if text.contains("replen-ui")
        ),
        "unexpected status effects: {status_effects:?}"
    );
    assert!(matches!(
        host.invoke_keybinding("replen-ui.missing", json!({})),
        Err(PluginError::CapabilityDenied(_))
    ));
    let command_effects =
        host.invoke_command("replen-ui.status", json!({"tab": "conversation"}))?;
    assert!(
        matches!(
            command_effects.as_slice(),
            [replen_base::replen_plugins::HostEffect::Notify { text }] if text.contains("replen-ui")
        ),
        "unexpected command effects: {command_effects:?}"
    );
    assert!(matches!(
        host.invoke_command("replen-ui.missing", json!({})),
        Err(PluginError::CapabilityDenied(_))
    ));
    let legacy_effects =
        host.invoke_keybinding("ui-panels.cycle-theme", json!({"tab": "conversation"}))?;
    assert!(
        matches!(
            legacy_effects.as_slice(),
            [replen_base::replen_plugins::HostEffect::ApplyTheme { theme }] if !theme.is_empty()
        ),
        "unexpected legacy effects: {legacy_effects:?}"
    );
    let hook = host.observe_hook("tool.after", json!({"tool": "echo", "ok": true}))?;
    assert_eq!(hook["observed"], "tool.after");
    assert!(matches!(
        host.call_tool("missing", json!({})),
        Err(PluginError::CapabilityDenied(_))
    ));
    Ok(())
}

#[test]
fn go_ui_plugin_registers_tools_panes_hooks_and_renders_scene() -> TestResult {
    let binary = build_plugin().unwrap_or_else(|error| panic!("{}: {error:?}", "plugin builds"));
    assert!(binary.is_file());
    let manifest = example_manifest_path();
    let mut host = PluginHost::spawn(&manifest)
        .unwrap_or_else(|error| panic!("{}: {error:?}", "plugin spawns"));
    let registration = host.registration().clone();
    assert_plugin_registration(&registration);
    let echoed = host
        .call_tool("echo", json!({"text": "hello from rust"}))
        .unwrap_or_else(|error| panic!("{}: {error:?}", "tool call"));
    assert_eq!(echoed["output"], "echo:hello from rust");
    let scene = host
        .pane_scene("ui-panels")
        .unwrap_or_else(|error| panic!("{}: {error:?}", "pane scene"));
    assert_scene(&scene);
    let control = host
        .ui_control(json!({"type": "describe"}))
        .unwrap_or_else(|error| panic!("{}: {error:?}", "control describe"));
    assert_control_catalog(&control)?;
    assert_control_preview_and_apply(&mut host)?;
    assert_plugin_actions_and_hooks(&mut host)?;
    host.shutdown();
    Ok(())
}

#[test]
fn manifest_capability_gating_refuses_undeclared_ui_panes() {
    let _binary = build_plugin().unwrap_or_else(|error| panic!("{}: {error:?}", "plugin builds"));
    let dir = std::path::PathBuf::from("/tmp/opencode")
        .join(format!("replen-plugin-cap-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap_or_else(|error| panic!("{error:?}"));
    let executable = PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/src/replen-plugins"))
        .join("../../plugins/replen-ui/replen-plugin-ui-panels");
    let manifest_path = dir.join("plugin.toml");
    let text = format!(
        "name = \"replen-ui\"\nversion = \"0.1.0\"\nentry = \"{}\"\nmanifest_version = 2\n[runtime]\ncapabilities = [\"tool:register\"]\n",
        executable.display()
    );
    std::fs::write(&manifest_path, text).unwrap_or_else(|error| panic!("{error:?}"));
    let result = PluginHost::spawn(&manifest_path);
    let _ = std::fs::remove_dir_all(&dir);
    assert!(
        matches!(result, Err(PluginError::CapabilityDenied(_))),
        "expected capability denial"
    );
}

#[test]
fn crashed_plugin_restarts_with_backoff_and_serves_again() {
    let _binary = build_plugin().unwrap_or_else(|error| panic!("{}: {error:?}", "plugin builds"));
    let manifest = example_manifest_path();
    let mut host = PluginHost::spawn_with_timeout(&manifest, 400)
        .unwrap_or_else(|error| panic!("{}: {error:?}", "plugin starts"));
    let first_pid = host.pid();
    let status = Command::new("kill")
        .args(["-9", &first_pid.to_string()])
        .status()
        .unwrap_or_else(|error| panic!("{}: {error:?}", "kill command"));
    assert!(status.success());
    std::thread::sleep(Duration::from_millis(80));
    let failed = host.call_tool("echo", json!({"text": "after crash"}));
    assert!(failed.is_err(), "crashed plugin fails before restart");
    host.restart_with_backoff()
        .unwrap_or_else(|error| panic!("{}: {error:?}", "restart with backoff"));
    assert_ne!(host.pid(), first_pid);
    let echoed = host
        .call_tool("echo", json!({"text": "after crash"}))
        .unwrap_or_else(|error| panic!("{}: {error:?}", "restarted plugin call"));
    assert_eq!(echoed["output"], "echo:after crash");
    host.shutdown();
}
