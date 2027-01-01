# Replen rename (0.1.0)

Replen was previously developed under the name `automata`. Before the first
public 0.1.0 release, the project, its repositories, packages and runtime
identifiers were renamed to the `replen` prefix. There are no compatibility
aliases: old names are not accepted by the 0.1.0 code or configuration.

| Area                              | Former name                                                                                   | New name                                                                                |
| --------------------------------- | --------------------------------------------------------------------------------------------- | --------------------------------------------------------------------------------------- |
| GitHub organization               | `Automata-Harness`                                                                            | `replen-harness`                                                                        |
| Umbrella repository               | `Automata-Harness/automata`                                                                   | `replen-harness/replen`                                                                 |
| Staging repository                | `Automata-Harness/automata-staging`                                                           | `replen-harness/replen-staging` (private)                                               |
| Component repositories            | `automata-base`, `automata-daemon`, `automata-tui`, `automata-gui`                            | `replen-base`, `replen-daemon`, `replen-tui`, `replen-gui`                              |
| Go plugin repositories            | `automata-plugin-*`                                                                           | `replen-plugin-*`                                                                       |
| REPL-Tool repositories            | `automata-repl-tool-*`                                                                        | `replen-tool-git`, `replen-tool-knowledge`, `replen-tool-todo`, `replen-tool-workspace` |
| Rust crates                       | `automata-*` (including `automata-core`, `automata-tools`)                                    | `replen-*` (`replen-core`, `replen-tools`)                                              |
| CLI binary                        | `automata`                                                                                    | `replen`                                                                                |
| Daemon binary                     | `automatad`                                                                                   | `replend`                                                                               |
| Other binaries                    | `automata-tui`, `automata-tui-mcp`, `automata-gui`, `automata-sandbox-exec`, `automata-coord` | `replen-tui`, `replen-tui-mcp`, `replen-gui`, `replen-sandbox-exec`, `replen-coord`     |
| Python runtime package            | `automata_runtime`                                                                            | `replen_runtime`                                                                        |
| Python helper package             | `automata`                                                                                    | `replen`                                                                                |
| Python REPL-Tool distributions    | `automata-repl-tool-*`                                                                        | `replen-tool-*`                                                                         |
| Go module paths                   | `github.com/Automata-Harness/automata-plugin-*`                                               | `github.com/replen-harness/replen-plugin-*`                                             |
| Environment variables             | `AUTOMATA_*` (for example `AUTOMATA_HOME`, `AUTOMATA_STATE_DIR`, `AUTOMATA_APP_ID`)           | `REPLEN_*` (`REPLEN_HOME`, `REPLEN_STATE_DIR`, `REPLEN_APP_ID`)                         |
| User configuration directory      | `~/.automata`                                                                                 | `~/.replen`                                                                             |
| Workspace configuration directory | `.automata`                                                                                   | `.replen`                                                                               |
| Derived workspace index           | `.automata/index/`                                                                            | `.replen/index/`                                                                        |

## Migrating a local setup

1. Move `~/.automata` to `~/.replen` and, in each workspace, move
   `.automata` to `.replen`. Review the two TOML files per layer
   (`config.toml` and `permissions.toml`) for any embedded paths.
2. Rename `AUTOMATA_*` environment variables to `REPLEN_*` in shell profiles,
   CI variables and service units. Use absolute values for `REPLEN_HOME`.
3. Replace imports from `automata_runtime` and `automata` with
   `replen_runtime` and `replen`, and install the `replen-tool-*`
   distributions instead of the old REPL-Tool names.
4. Replace invocations of `automata` and `automatad` with `replen` and
   `replend`.
5. Update Go modules, Cargo dependencies, GitHub remotes and clone URLs to the
   `replen-harness` organization and `replen-*` repositories.

See the [0.1.0 release notes](../../CHANGELOG.md#0-1-0) for the release-level
summary.
