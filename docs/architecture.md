# Architecture

Replen is a local-first, event-sourced harness split across public
repositories pinned by the umbrella. The model works in daemon-owned persistent Python and
program terminals; Python calls use the pre-bound `replen` package and the
canonical `replen.<module>.<tool>(...)` capability surface, with native
capabilities implemented in Rust behind Python proxies. A Chat Session owns its
terminals and is the security principal; there is no separate REPL Session
layer.

## Dependency direction

```text
replen-base (root/umbrella: single library package + docs, install.sh, pins, gates, Python runtime)
  +-- components/replen-daemon       library-first daemon, CLI/web/server modules, embed API
  +-- components/replen-ui-web       WASM frontend and assets (replen-base ui feature)
  +-- components/replen-tui-lib      TUI + TUI-MCP library (replen-base mcp feature)
  +-- components/replen-gui-lib      egui GUI library (replen-base ui feature)
  +-- components/replen-cli          binary replen (depends on replen-daemon)
  +-- components/replend             binary replend (depends on replen-daemon)
  +-- components/replen-web          binary replen-web (depends on replen-daemon)
  +-- components/replen-tui          binary replen-tui (depends on replen-tui-lib)
  +-- components/replen-tui-mcp      binary replen-tui-mcp (depends on replen-tui-lib)
  +-- components/replen-gui          binary replen-gui (depends on replen-gui-lib)
  +-- components/replen-coord        binary replen-coord (depends on replen-base)
  +-- components/replen-bench        binary replen-bench (depends on replen-base)
  +-- components/replen-sandbox-exec zero-runtime-dependency sandbox launcher
  +-- plugins/sdk, plugins/*         Go plugin SDK and plugins
  +-- repl-tools/*                   Python REPL-Tools
```

Each of the 14 Cargo repositories has exactly one package at its root and no
multi-crate workspace. `replen-base` merges the former base crates as modules
under `src/` and exposes features `ui` (minimal core + UI model for WASM/TUI/GUI),
`mcp` (UI plus MCP support) and `full` (default complete headless engine).
`replen-daemon` is a reusable library package; `replend` and the other binaries
are thin wrappers. Only `replen-base` and `replen-daemon` are published on
crates.io; the internal libraries and binaries ship through signed releases and
`install.sh`. During development packages resolve siblings under `../replen-*`
(or `components/replen-*` with the `components/replen-base` symlink), and
`scripts/ci/check_language_boundaries.py` enforces the layout.

## Embedding quickstart

```rust
use replen_base::HarnessBuilder;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let harness = HarnessBuilder::new()
        .with_root(".")
        .set("git.history", "squash")
        .resolve()?;
    println!("{}", harness.config().workspace.name);
    Ok(())
}
```

`replen_base::RuntimeAssets::locate(installed_root)` resolves the Python
runtime, bundled REPL-Tools and bundled plugins from explicit configuration,
environment overrides (`REPLEN_PYTHON_RUNTIME`, `REPLEN_BUNDLED_TOOLS`,
`REPLEN_BUNDLED_PLUGINS`) or an installed library root, never a source
checkout layout.

## Configuration, permissions and state

- Two TOML files per layer: `config.toml` (settings) and `permissions.toml`
  (policy). Defaults are compiled into `replen-config`; generated files are
  minimal skeletons carrying `schema_version`. Legacy split TOML files are
  migrated in place with backups under `.replen/state/backups/`.
- Layers: global `~/.replen` (`REPLEN_HOME` overrides), existing ancestor
  `.replen` directories, active workspace `.replen`, session overrides.
  Missing ancestor layers are never created.
- Permission policies compose by intersection across layers: a narrower layer
  can only deny/ask more, never widen. Manifest needs are declarations, never
  grants. Typed actions include `tool.call`, `plugin.call`, `provider.tool`.
- Tracked under `.replen`: config, permissions, tools, plugins, skills,
  registry files and generated `.gitignore`. Runtime state (`state/`,
  `sessions/`, caches, backups, plugin builds) is ignored.

## Plugin targets and client surfaces

`plugin.toml` declares a surface-independent `[runtime]` capability list
plus explicit `[ui.tui]` / `[ui.web]` / `[ui.gui]` contribution parts.
Clients announce their surface in the protocol `hello` handshake
(`ClientInfo.surface`). Configuration under
`[extensions.plugins.<name>]` may disable an extension or narrow its UI
targets, intersected with the manifest; targets are applicability, never
permission, and runtime ownership stays active whenever the plugin is enabled.

The daemon owns one PluginRuntime per workspace (created by replend serve and
shared with hosted clients). It supervises plugin processes with timeouts,
restart/backoff and last-good contributions, persists namespace-isolated
plugin KV under ignored workspace state, and publishes revisioned bounded
plugin_projections in snapshots. Render/input paths read cached projections;
only explicit actions lock plugin processes. Plugins may also register typed
commands and event subscriptions: commands project to palettes, slash input
and keybindings per surface; typed host effects are validated atomically before
execution; and event delivery runs asynchronously on a bounded queue with
cancellation, ordered replay cursors and secret-free audit records. Built-in
keys and user overrides keep precedence over plugin declarations. Bounded
interceptors may transform only the closed non-security points (session naming,
prompt augmentation, presentation policy, plugin command routing) with
deterministic priority/name/id ordering and declared fail-open/fail-closed
policies; security authority points are on a protected deny list.

## Terminal model

Every Chat Session starts with one idle Python terminal with reserved id `main`.
JSON tools (`terminal_create`, `terminal_run`, `terminal_start`, `terminal_read`,
`terminal_wait`, `terminal_notify`, `terminal_status`, `terminal_list`,
`terminal_interrupt`, `terminal_terminate`, `terminal_update`) and the matching
Python methods `replen.terminal.<method>` share identity, ordering, journal and
authorization. IDs are model-chosen slugs `[a-z][a-z0-9_-]{0,31}`, unique for the
Chat Session lifetime; retired ids become tombstones and are never reused.
Mutations emitted by one model output are processed in order, so create-then-run
and multiple creates in one output are valid without waiting for create results.

Python terminals are the only REPL execution unit. They have a private namespace,
no shell binaries, no workspace mount, no network route, no process creation and
no `execve`; seccomp is authoritative and AST/audit checks provide actionable
`replen.policy.shell_forbidden` refusals. Program terminals are a separate kind:
direct argv only, shell interpreters/scripts refused, no interactive stdin, cgroup
supervision, and an explicit `terminal_start`. Child tools may internally invoke a
shell; the harness never constructs or offers a shell command.

Model-visible output is bounded text (stdout, last expression, concise exception,
exit status and cursor); full output and artifacts stay daemon-side. Semantic UI
events (diff, table, markdown) are display metadata and never enter model context.
Waits and notifications are host/LLM-boundary operations: `terminal_wait` is
synchronous and cancellable, `terminal_notify` is a bounded one-shot subscription,
notifications carry status/cursor rather than full output, and pending sets
survive compaction and reload. Compaction injects a host-generated snapshot, never
a summarizer guess; on daemon restart live terminals become `interrupted`.

Journal and replay are daemon-owned and append-only. Exact review reconstructs
stored results without executing tools or mutating the original chat/workspace;
recorded fork replay uses fixed stored responses in new chat/terminal ids; live
re-execution restores an isolated snapshot and reports structured divergence rather
than claiming bit-exact heap replay. Missing or changed generation hashes are
reported explicitly. Observers have read-only snapshots and typed refusals; redaction
covers output, arguments, env, errors, snapshots, journal, notifications and
artifacts. See [repl-terminals.md](repl-terminals.md) and docs/security/terminal-\*.md.

## Binding invariants (D-01..D-12)

- **D-01:** Chat Session is the security principal and owner; Terminal is the only
  REPL execution unit and there is no REPL Session layer.
- **D-02:** Chat Session creation creates one default Python terminal `main`; more
  terminals are created by JSON tools or `replen.terminal.create(...)`.
- **D-03:** Terminal IDs are model-chosen slugs, required for creation, unique for
  the Chat Session lifetime, never reused; duplicate live ids return
  `terminal.id_exists`, retired ids return `terminal.terminated`.
- **D-04:** Terminal mutations execute in emitted order within one Chat Session, so
  create-then-run and multiple creates in one model output are valid.
- **D-05:** A Python terminal cannot create processes, see shell binaries, mount the
  workspace or open external network routes; seccomp is authoritative and
  AST/audit checks give clear errors.
- **D-06:** All capability use goes through `replen.<module>.<tool>(...)`; the
  package is pre-bound, there is no `tools.*` compatibility namespace, and caller
  identity is implicit.
- **D-07:** Model-visible output is bounded text; full output/artifacts stay in the
  daemon, and semantic UI events never inject text into model context.
- **D-08:** Waits/notifications are host/LLM-boundary operations; notifications
  carry status and cursor, not full output.
- **D-09:** Registry and journal are authoritative and daemon-owned; compaction
  injects a generated snapshot, and restart marks live terminals `interrupted`.
- **D-10:** Program terminals use explicit argv only, refuse shell interpreters or
  scripts, have no interactive stdin and run in their own cgroup; internal shell
  use by child tools is allowed, harness-constructed shells are not.
- **D-11:** Replay has exact review from stored outputs, recorded-tool fork replay
  and live re-execution with divergence report; original journals are immutable and
  review never re-runs mutating tools.
- **D-12:** Hot reload is two-phase and generationed: stage and validate, commit one
  atomic generation, drain in-flight calls on the old implementation, evaluate
  permissions/trust/sandbox against the current generation, and report missing or
  changed generations explicitly on replay.

## Generationed hot reload

The daemon snapshots config, permissions, providers, trust, extension config and
environment metadata into an immutable generation. A reload hashes inputs, stages
and validates changed files/transports/credentials/plugins/REPL-Tools/environments
without touching the serving generation, then atomically commits a new generation
and publishes typed events (`config.changed`, `permissions.changed`,
`providers.changed`, `config.diagnostic`, REPL-Tool and environment reload events).
Validation, trust-pin, build or health-check failures keep the previous generation
serving and report file/key/component diagnostics. Provider swaps keep active
streams on the old transport until drain; new turns use the new transport.
Permissions, trust checks and sandbox policy are always evaluated against the
current generation, even inside an old run, so tightening is immediate. Go plugin
swaps stage a new build/health check before commit and keep the old instance on
failure; REPL-Tool reload swaps immutable snapshots without restarting terminals;
environment profile changes apply to new terminals only and never mutate a running
terminal's environment. Startup-only keys (socket/bind/state paths) return an
explicit live-set refusal. Manifests record generation/hash metadata and replay
reports missing/changed generations instead of substituting current code. See
[hot-reload.md](hot-reload.md).
