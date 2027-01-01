# replen

Replen is a local-first agent harness for a repository: one daemon owns durable sessions, permissions, sandboxed tools and the protocol, and the CLI, TUI, Web and GUI clients share the same session and event log.

## Status

Pre-1.0 public source. `dev` is the default integration branch and `main` is release-only. Feature and fix PRs target `dev` and are squash-merged; release PRs target `main` from `dev` with a merge commit.

The crates.io publication set is `replen-base` and `replen-daemon` (two shared libraries). The other 12 Cargo packages are `publish = false` and ship through signed releases and `install.sh`; Go plugins and Python REPL-Tools are source-only. The 67 superseded crates.io names are retired after publication verification.

## Migrating from the `automata` name

Before 0.1.0 the project was named `automata`. Repositories, crates, binaries,
Python modules, configuration directories and environment variables now use the
`replen` prefix with no aliases: the CLI is `replen`, the daemon is
`replend`, configuration lives under `~/.replen` and `.replen`, and
`AUTOMATA_*` variables become `REPLEN_*`. The old-to-new mapping and local
migration steps are in [docs/migration/replen-rename.md](docs/migration/replen-rename.md).

## Install and build

Prerequisites are Rust 1.100, Python 3.14 and `uv`; Go 1.22 is optional for the bundled Go plugins. Full prerequisites, prefix layout and extension setup are in [docs/install.md](docs/install.md).

From a checkout:

```sh
git clone https://github.com/replen-harness/replen-base.git
cd replen-base
bash scripts/ci/checkout-submodules.sh
bash scripts/bootstrap-dev.sh
./install.sh --prefix "$HOME/.local"
export PATH="$HOME/.local/bin:$PATH"
```

`install.sh` builds and installs the `replen` CLI, `replend`, `replen-web`, `replen-tui`, `replen-tui-mcp`, `replen-gui`, `replen-coord`, `replen-bench` and `replen-sandbox-exec`, together with the Python runtime, bundled REPL-Tools, bundled Go plugins (when Go is available), licenses and the install manifest. The signed one-line installer verifies a release before calling the same prefix installer.

Inside any component checkout, plain `cargo run --release --bin replen*` or
`--bin replend` builds the local path crates and any required sibling checkout
binary (such as `replend`, `replen-sandbox-exec` or `replen-tui`) with the same
profile, and refreshes generated web, Go plugin and Python runtime artifacts
from sibling checkouts when their toolchains are available. Installed binaries
never auto-build; set `REPLEN_NO_AUTOBUILD=1` to disable checkout auto-build.

## Repository and package map

There are 14 single-package repositories. `replen-base` is the root umbrella and the
single shared headless/UI library; the other 13 Cargo packages are submodules under
`components/replen-*` (or sibling checkouts `../replen-*` during development).

| Repository                                                                                 | Kind and contents                                                                                   | Distribution                              |
| ------------------------------------------------------------------------------------------ | --------------------------------------------------------------------------------------------------- | ----------------------------------------- |
| `replen-base`                                                                              | Root/umbrella; headless engine, protocol, config, permissions, plugins, UI model and Python runtime | `replen-base` on crates.io                |
| `replen-daemon`                                                                            | Library-first daemon framework, embeddable API, web backend and CLI server logic                    | `replen-daemon` on crates.io              |
| `replen-ui-web`                                                                            | Rust/WASM web frontend and static assets                                                            | `publish = false`, release/install bundle |
| `replen-tui-lib`                                                                           | TUI rendering, session and TUI-MCP library logic                                                    | `publish = false`, release/install bundle |
| `replen-gui-lib`                                                                           | Pure-Rust egui GUI library                                                                          | `publish = false`, release/install bundle |
| `replen-cli`                                                                               | Single binary `replen`                                                                              | `publish = false`, signed release         |
| `replend`                                                                                  | Single binary `replend`                                                                             | `publish = false`, signed release         |
| `replen-web`                                                                               | Single binary `replen-web`                                                                          | `publish = false`, signed release         |
| `replen-tui`                                                                               | Single binary `replen-tui`                                                                          | `publish = false`, signed release         |
| `replen-tui-mcp`                                                                           | Single binary `replen-tui-mcp`                                                                      | `publish = false`, signed release         |
| `replen-gui`                                                                               | Single binary `replen-gui`                                                                          | `publish = false`, signed release         |
| `replen-coord`                                                                             | Single binary `replen-coord` graph/test selection bridge                                            | `publish = false`, signed release         |
| `replen-bench`                                                                             | Single binary `replen-bench` benchmark runner                                                       | `publish = false`, signed release         |
| `replen-sandbox-exec`                                                                      | Zero-runtime-dependency sandbox launcher binary                                                     | `publish = false`, signed release         |
| `replen-plugin-sdk`, `replen-plugin-goal`, `replen-plugin-todo`, `replen-plugin-ui-panels` | Go plugin SDK and UI plugins                                                                        | Source-only                               |
| `replen-tool-git`, `replen-tool-knowledge`, `replen-tool-todo`, `replen-tool-workspace`    | Python REPL-Tools                                                                                   | Source-only                               |

### Embedding the daemon

Specialized products (for example an automated issue/MR/work-item kanban) depend on
`replen-base` and `replen-daemon` and compose their own daemon:

```rust
use replen_daemon::{DaemonBuilder, DaemonConfig, Transport};

let mut builder = DaemonBuilder::new(DaemonConfig::new("."));
builder
    .transport(Transport::InMemory)
    .register_action("items.move", |params| Ok(params))
    .register_automation_action("items.close", |params| Ok(params))
    .register_http_route("POST", "/webhooks/items", |request| {
        Ok(replen_daemon::HttpResponse::text(request.body.clone()))
    });
let handle = builder.start()?;
let result = handle.call_action("items.move", serde_json::json!({"id": 1}))?;
println!("{result}");
handle.shutdown();
# Ok::<(), replen_daemon::DaemonError>(())
```

The daemon supports in-memory, Unix-socket, HTTP and TLS transports, custom
actions/protocol methods, automation actions, HTTP routes, event hooks,
typed extensions and graceful shutdown. The default `replend` binary is a thin
composition over the same library.

## Quickstart

```sh
git init -q ~/project
replen init --root ~/project
replen config check --root ~/project
replen run "say hi" --provider mock --root ~/project
```

The mock provider needs no credentials. Continue with the screenshot-guided [docs/tutorial.md](docs/tutorial.md); common issues and limits are in [docs/troubleshooting.md](docs/troubleshooting.md) and [docs/faq.md](docs/faq.md).

## Documentation

- Getting started: [docs/install.md](docs/install.md), [docs/tutorial.md](docs/tutorial.md), [docs/configuration.md](docs/configuration.md)
- Architecture and runtime: [docs/architecture.md](docs/architecture.md), [docs/permissions.md](docs/permissions.md), [docs/repl-terminals.md](docs/repl-terminals.md), [docs/hot-reload.md](docs/hot-reload.md), [docs/tui.md](docs/tui.md)
- Extensions and clients: [docs/extensions.md](docs/extensions.md), [docs/plugin-authoring.md](docs/plugin-authoring.md), [docs/clients.md](docs/clients.md), [docs/protocol.md](docs/protocol.md), [docs/automations.md](docs/automations.md)
- Security and operations: [docs/security.md](docs/security.md), [docs/registry.md](docs/registry.md), [docs/integrations.md](docs/integrations.md)
- Community: [GOVERNANCE.md](GOVERNANCE.md), [SUPPORT.md](SUPPORT.md), [MAINTAINERS.md](MAINTAINERS.md), [ROADMAP.md](ROADMAP.md), [docs/contributing/README.md](docs/contributing/README.md)

## Contributing

Use Angular commit messages (`type(scope): lowercase imperative description`) with a DCO `Signed-off-by:` trailer (`git commit -s`), and open PRs against `dev`. See [CONTRIBUTING.md](CONTRIBUTING.md), [GOVERNANCE.md](GOVERNANCE.md), [CODE_OF_CONDUCT.md](CODE_OF_CONDUCT.md) and [docs/contributing/README.md](docs/contributing/README.md).

Install the commit hook with `bash scripts/install-hooks.sh`. Run the local gates before review: `bash scripts/ci/gates.sh`, `bash scripts/gates/config.sh`, `bash scripts/ci/integration_gate.sh` and `bash packaging/install_smoke_test.sh`. Gate exit codes are 0 clean, 1 violation and 2 cannot-run; a missing tool is never green.

## Security

Follow [SECURITY.md](SECURITY.md) to report vulnerabilities; do not open a public issue for an exploitable defect.

## License

Licensed under MIT OR Apache-2.0. See [LICENSE-MIT](LICENSE-MIT) and [LICENSE-APACHE](LICENSE-APACHE).
