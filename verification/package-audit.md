# Package audit (P1)

Date: 2027-01-02
Environment: local Linux, offline cargo resolution, temporary target /tmp/opencode/package-audit-target.

## Metadata and publish flags

Command: bash /tmp/opencode/package_audit.sh > /tmp/opencode/package-audit.log 2>&1 (exit 0).

| Package             | Publish                      | Targets                                       |
| ------------------- | ---------------------------- | --------------------------------------------- |
| replen-base         | true (metadata publish=None) | lib replen_base                               |
| replen-daemon       | true (metadata publish=None) | lib replen_daemon, example specialized_daemon |
| replen-ui-web       | false                        | lib cdylib/rlib replen_ui_web                 |
| replen-tui-lib      | false                        | lib replen_tui_lib                            |
| replen-gui-lib      | false                        | lib replen_gui_lib                            |
| replen-cli          | false                        | bin replen                                    |
| replend             | false                        | bin replend                                   |
| replen-web          | false                        | bin replen-web                                |
| replen-tui          | false                        | bin replen-tui                                |
| replen-tui-mcp      | false                        | bin replen-tui-mcp                            |
| replen-gui          | false                        | bin replen-gui                                |
| replen-coord        | false                        | bin replen-coord                              |
| replen-bench        | false                        | bin replen-bench                              |
| replen-sandbox-exec | false                        | bin replen-sandbox-exec                       |

Each repository resolved as exactly one Cargo package with one root Cargo.toml.

## replen-base package contents

- cargo package --list --locked --offline: 1077 files (/tmp/opencode/package-base-list.txt).
- cargo package --no-verify --locked --offline: exit 0, 1077 files, 20.8 MiB unpacked, 5.0 MiB compressed.
- Top-level packaged content: Cargo.toml, Cargo.lock, README.md, LICENSE-MIT, LICENSE-APACHE, examples/embed.rs and 1069 files under src/ (the single-crate modules and tests).
- Excluded as intended: docs/, packaging/, python/, scripts/, submodule checkouts under components/, plugins/ and repl-tools/, target/, .git, generated wasm/JS assets, and runtime state. The include whitelist is /Cargo.toml, /README.md, /LICENSE-MIT, /LICENSE-APACHE, /src/\*\* and /examples/embed.rs.
- Cargo emits harmless yanked-lock warnings for pin-project-lite 0.2.18 and serde/serde_core/serde_derive 1.0.229; packaging exits 0.

## replen-daemon package contents

- cargo package --list --locked --offline --config patch.crates-io.replen-base.path=...: 98 files (/tmp/opencode/package-daemon-list.txt).
- cargo package --no-verify --locked --offline --config ...: exit 0, 98 files, 4.7 MiB unpacked, 1.0 MiB compressed.
- Packaged content: Cargo.toml, Cargo.lock, build.rs, README.md, licenses, src/ library modules, examples/specialized_daemon.rs and tests/embedding.rs.
- No docs/, submodule content, target/, wasm, logs or runtime state were packaged.
- The local patch config only substitutes the not-yet-published sibling replen-base path for this offline dry-run; replen-daemon's manifest keeps version = "0.1.0" for publication.

## Publication order and version policy

- Order: replen-base 0.1.0 first, then replen-daemon 0.1.0, which depends on replen-base = "0.1.0".
- A read-only crates.io API query on 2027-01-02 returned 404 for replen-base (crate does not exist), and replen-daemon was not previously published per the publication inventory, so 0.1.0 is not taken for either package at audit time. No version bump is required before P2; publish remains blocked until owner-approved credentials and publication action (see verification/crates-publish.md).

## Evidence

- /tmp/opencode/package-audit.log
- /tmp/opencode/package-base-list.txt
- /tmp/opencode/package-daemon-list.txt
- /tmp/opencode/crate-replen-base.json (404 response from crates.io API)
