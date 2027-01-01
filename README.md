# replen-base

Headless engine and `replen-base` embedding facade for the Replen harness, including configuration, permissions, sessions, protocol/client, plugin and REPL-Tool hosts, and the CPython kernel runtime.

## Status

Pre-1.0. `dev` is the default integration branch and `main` is release-only. Feature and fix PRs target `dev` and are squash-merged; release PRs target `main` from `dev` with a merge commit. The 65 crates in this workspace are part of the crates.io publication set. GitHub Actions workflows are currently disabled; run the local gates.

## Install and build

Prerequisites are Rust 1.100, Python 3.14 and `uv`. From a checkout:

```sh
cargo check --workspace --locked
uv sync --frozen
uv run --frozen pytest python/tests
```

The full local gate runs formatting, clippy with warnings denied, rustdoc, Rust tests, Python lint/type checks and the Python test suite:

```sh
bash scripts/ci/gates.sh
```

## Crates

All 65 crates under `crates/` are published to crates.io. The main entry points are:

| Crate                                                                                       | Purpose                                                                                                            |
| ------------------------------------------------------------------------------------------- | ------------------------------------------------------------------------------------------------------------------ |
| `replen-base`                                                                               | Headless embedding facade; re-exports the engine crates and owns no UI, daemon, CLI or desktop dependency          |
| `replen-core`, `replen-config`, `replen-events`, `replen-session`, `replen-store`           | Shared identifiers, layered configuration, event vocabulary, session projection/resume and append-only event store |
| `replen-agent`, `replen-provider`, `replen-kernel`, `replen-tools`                          | Turn loop, provider adapters, CPython supervisor and native capabilities behind the `ai` bridge                    |
| `replen-permissions`, `replen-sandbox`, `replen-plugins`, `replen-repl-tools`, `replen-mcp` | Permission broker, sandbox profiles, plugin/REPL-Tool/MCP hosts                                                    |
| `replen-proto`, `replen-client`                                                             | Client protocol and reference daemon client                                                                        |
| `replen-ui`, `replen-app`, `replen-evals`                                                   | Shared UI model, desktop adapter and behavioural evals                                                             |
| Python runtime (`python/replen_runtime`, `python/replen`)                                   | CPython kernel runtime, REPL bridge and pre-bound `replen` package                                                 |

## Quickstart

Run the embedding example, which resolves configuration, resumes a session and runs a scripted provider turn through the `replen-base` facade only:

```sh
cargo run --manifest-path examples/embed/Cargo.toml --locked
```

Component checkouts share a checkout-local dev-build helper: running a replen
binary from its checkout target builds or updates a sibling checkout binary
(such as `replend` or `replen-sandbox-exec`) with the same debug/release
profile. Installed binaries never auto-build; set `REPLEN_NO_AUTOBUILD=1` to
disable this behavior.

## Documentation

- Install and extension setup: [docs/install.md](docs/install.md)
- Client protocol: [docs/protocol.md](docs/protocol.md)
- Permissions: [docs/permissions.md](docs/permissions.md)
- Extensions (Skills, REPL-Tools, Go plugins, REPL-MCP): [docs/extensions.md](docs/extensions.md)
- Canonical Python terminal API: [docs/repl-terminal-api.md](docs/repl-terminal-api.md)
- Providers and errors: [docs/providers.md](docs/providers.md), [docs/errors.md](docs/errors.md)
- Terminal model: [docs/terminal-state-machine.md](docs/terminal-state-machine.md), [docs/terminal-snapshots.md](docs/terminal-snapshots.md)
- Rust lint policy: [docs/clippy.md](docs/clippy.md)
- Umbrella docs: [architecture](../replen/docs/architecture.md), [install](../replen/docs/install.md), [plugin authoring](../replen/docs/plugin-authoring.md), [clients](../replen/docs/clients.md)

## Contributing

Use Angular commit messages with a DCO `Signed-off-by:` trailer (`git commit -s`), and open PRs against `dev`. See [CONTRIBUTING.md](CONTRIBUTING.md), [GOVERNANCE.md](GOVERNANCE.md) and [CODE_OF_CONDUCT.md](CODE_OF_CONDUCT.md).

Install hooks with `bash scripts/install-hooks.sh`. Run `bash scripts/ci/gates.sh` and `bash scripts/gates/config.sh` before review; a missing tool is exit 2, never green. GitHub Actions workflows are currently disabled.

## Security

Follow [SECURITY.md](SECURITY.md) to report vulnerabilities; do not open a public issue for an exploitable defect.

## License

Licensed under MIT OR Apache-2.0. See [LICENSE-MIT](LICENSE-MIT) and [LICENSE-APACHE](LICENSE-APACHE).
