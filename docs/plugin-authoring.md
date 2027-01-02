# Plugin authoring

This guide covers Go plugins using the plugin manifest format: typed registration,
declarative UI documents, commands, events, typed host effects, interceptors and
durable automations. The SDK repository is
`github.com/replen-harness/replen-plugin-sdk` (private during
pre-production).

## Quickstart

```go
package main

import (
    "fmt"

    sdk "github.com/replen-harness/replen-plugin-sdk"
)

func main() {
    manifest, err := sdk.NewManifest(
        "my-plugin", "0.1.0", "my-plugin",
        []string{"tool:register", "command:register", "hook:observe", "interceptor:register"},
        map[sdk.Target][]string{sdk.TargetTUI: {"ui:pane", "ui:block", "ui:keys"}},
    )
    if err != nil {
        panic(err)
    }
    document := sdk.NewDocument(sdk.NewNode(
        "root", "stack", "My plugin", "", "",
        sdk.NewNode("my.pane", "card", "Panel", "Hello", ""),
    ))
    command, err := sdk.NewCommand(manifest, "my-plugin.status", "Show status",
        []string{"global", "palette", "slash"}, []string{"tui"})
    if err != nil {
        panic(err)
    }
    automation, err := sdk.NewAutomation("my-review", "Daily review",
        sdk.AutomationTrigger{Type: "cron", Expression: "0 9 * * 1-5", Timezone: "Europe/Berlin"},
        sdk.AutomationAction{Type: "prompt", Text: "Review open work", Mode: "queue"},
    )
    if err != nil {
        panic(err)
    }
    fmt.Println(manifest.Name, document["schema_version"], command.ID, automation.ID)
}
```

The complete executable sample lives in
`replen-plugin-sdk/examples/command-plugin` and builds with `go build`.
Document examples live in `replen-plugin-sdk/examples/documents`
(sidebar panel, session tabs/hover override and custom-pane fallback) and are
validated by `go test ./conformance/...` in the SDK gate.

## Registration contract

A plugin executable answers line-delimited JSON-RPC on stdin/stdout. During
`plugin.register` it returns typed contributions: `tools`, `panes`,
`blocks`, `themes`, `controls`, `keybindings`, `commands`,
`event_subscriptions` and `interceptors`. The manifest separates
`[runtime]` capabilities (`tool:register`, `command:register`,
`hook:observe`, `automation:register`, `storage:use`,
`interceptor:register`) from per-surface `[ui.tui]`/`[ui.web]`/
`[ui.gui]` capability lists (`ui:pane`, `ui:block`, `ui:theme`,
`ui:control`, `ui:keys`). Registration is validated atomically against the
manifest.

Runtime methods:

- `tool.call` for registered tools;
- `command.invoke` returning validated host effects;
- `ui.control` and `ui.pane` for surface UI contributions;
- `hook.event` for observe-only subscriptions;
- `interceptor.invoke` for the closed non-security interception points;
- `plugin.shutdown` for orderly stop.

Host effects are a closed typed set (`notify`, `apply_style`,
`apply_theme`, `open_pane`, `palette_command`, `dispatch_command`,
`new_session`, `select_session`, `cancel`, `goal_action`) and unknown or
malformed effects refuse the whole response. Protected authority regions and
actions are never available to plugin documents; see `docs/extensions.md` and
`docs/security.md`.

## Conformance kit

The SDK `conformance` package provides:

- `NewMockHost(manifest, surface)`: validates the manifest and builds a
  deterministic fixture host with `FixtureSnapshot()`;
- `AppliesToSurface`, `RequireCapability`, `RegisterCommand`,
  `InvokeCommand`, `RegisterEventHandler`, `DispatchEvent`;
- `TimeoutNext` and `CrashNext` deterministic timeout/crash harness switches
  returning `ErrSimulatedTimeout` / `ErrSimulatedCrash`;
- `AssertDiagnostic(err, substring)` for negative-fixture assertions;
- document/automation/manifest fixture validation tests.

Run the kit with `cd replen-plugin-sdk && go test ./...`.

## Validator CLI

```sh
replen plugins validate --root <workspace> [--surface tui|web|gui]
replen extensions plugins validate --root <workspace>
replen plugins list --root <workspace> [--json]
replen plugins show <name> --root <workspace> --surface web
replen plugins schema
```

`replen plugins schema` prints the versioned schema matrix exported by the
Rust host: the manifest format, UI document and automation schema versions,
targets, runtime/UI capability catalogs, event topics, command contexts and
interception points. The Go SDK committed `schema.json` is generated from that
export with `cargo run --locked -p replen-plugins --example print_schema` and
checked by `go test ./...`. The SDK `helpers.go` constructors, `conformance`
mock host/surface simulator and example document fixtures are validated by
the SDK gate; umbrella CI parses and validates the documented automation
examples through `scripts/ci/check_docs_examples.py`.

The validator loads discovery layers and configuration overrides, prints
accepted/shadowed/refused plugins with exact diagnostics, and exits 1 when any
manifest is refused. Build source plugins into the ignored cache with
`replen plugins build [name]`.

## Automations

Automation schema v1 is available in Go via `Automation`,
`AutomationTrigger`, `AutomationAction`, `AutomationPolicy` and
`ValidateAutomation`. Sample definitions are in
`replen/examples/automations/` (`idle-summary.json`,
`ci-failure.json`, `daily-review.json`). The durable engine, approval gates,
quotas, catch-up policies and CLI/API management are documented in
`docs/automations.md`.

## Examples and custom panes

- `examples/documents/sidebar_panel.json`: sidebar/list region override.
- `examples/documents/session_tab_hover.json`: session tab strip + hover card.
- `examples/documents/custom_pane_fallback.json`: explicit fallback node for
  surfaces that cannot render a bespoke scene; sandboxed custom panes are owned
  by PP-12 and never run plugin scripts in host DOM.
- `examples/command-plugin/main.go`: typed manifest, command, tool and
  interceptor registration with command/hook RPC handlers.
- `replen-plugin-sdk/schema.json`: versioned schema matrix generated from
  the Rust host export and checked against the Go SDK catalogs.
- `replen/examples/automations/*.json`: documented durable automations
  validated by umbrella CI.

## Manifest format

- A plugin manifest declares tool/command/hook/automation/storage/interceptor
  capabilities under `[runtime]` and UI capabilities under explicit
  `[ui.tui]` / `[ui.web]` / `[ui.gui]` parts with `manifest_version = 2`.
- UI contributions are surface-filtered by declared surface and capability;
  a plugin with runtime-only capabilities stays active headlessly and on
  surfaces without UI contributions.
- Commands and event subscriptions are additive; keybindings and tools
  register through the same manifest contract. Interceptors must use only the
  closed non-security points.
- Schema versions: plugin manifest format (`manifest_version = 2`), UI
  document schema version 1, automation schema version 1, plugin protocol
  line-delimited JSON-RPC v1.

## Compatibility and safety rules

- All source is ASCII; new Go files pass gofmt and SDK gates.
- Never commit credentials; plugin entries are validated by digest/version and
  manifest trust pins. Go plugins are native processes and are not OS-sandboxed
  unless PF-08 containment is enabled.
- Capabilities are shown in plugin status projections with manifest digest,
  scope and consent state; disabling a plugin removes its contributions on
  reload.
