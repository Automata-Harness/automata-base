# automata-repl-mcp

REPL-MCP configuration: session-scoped MCP servers without skill coupling.

[![crates.io](https://img.shields.io/crates/v/automata-repl-mcp.svg)](https://crates.io/crates/automata-repl-mcp)
[![docs.rs](https://docs.rs/automata-repl-mcp/badge.svg)](https://docs.rs/automata-repl-mcp)
[![CI](https://github.com/Automata-Harness/automata-base/actions/workflows/ci.yml/badge.svg?branch=dev)](https://github.com/Automata-Harness/automata-base/actions/workflows/ci.yml)
[![license](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue.svg)](#license)
[![MSRV](https://img.shields.io/badge/MSRV-1.100-blue.svg)](#msrv)

## Status

0.x (currently 0.1.0). The API is pre-1.0 and may change between minor
releases. This crate is part of the published `automata-base` crate set; see
the [umbrella docs](https://github.com/Automata-Harness/automata/tree/dev/docs)
for the wider architecture.

## Install

```sh
cargo add automata-repl-mcp
```

## What it does

`automata-repl-mcp` reads and validates the MCP server declarations for one
session REPL. REPL-MCP is independent of Skills and REPL-Tools.

- **Canonical and legacy files.** A server is declared under
  `[mcp.servers.<name>]` in a layer's `config.toml`, or under
  `[servers.<name>]` in the legacy `repl-mcp.toml`. When a layer defines
  `[mcp.servers]` in `config.toml`, its legacy file is ignored with a warning
  and the sources are never merged silently.
- **Layered discovery.** `Discovery::for_workspace` walks workspace, ancestor
  and user layers. `Config::load` merges per server name so the nearest layer
  wins, records every shadowed declaration, and isolates a malformed file from
  healthy ones.
- **Validated declarations.** STDIO servers require `command` and list
  environment variable names in `env` (never values, never `*`). HTTP servers
  require `url`, name a broker key in `credential` (never a token), and refuse
  a credential over cleartext HTTP. URLs refuse userinfo and credential-looking
  query parameters; tool allowlists are optional and unique.
- **Capability hints.** `Server::capability` maps STDIO to `subprocess` and
  HTTP to `network` for the permission layer.

Only configuration and validation live here; the MCP protocol client and
permission gate remain in `automata-mcp` and `automata-tools`.

## Example

```rust
use std::path::Path;

use automata_repl_mcp::{Scope, Transport, parse_text};

let config = r#"
[servers.notes]
transport = "stdio"
command = "notes-mcp"
args = ["--vault", "notes"]
env = ["HOME"]
tools = ["search", "read_note"]
"#;

let servers = parse_text(config, Path::new("repl-mcp.toml"), Scope::Project)?;
assert_eq!(servers.len(), 1);
let server = &servers[0];
assert_eq!(server.name(), "notes");
assert_eq!(server.transport(), Transport::Stdio);
assert_eq!(server.capability(), "subprocess");

Ok::<(), Box<dyn std::error::Error>>(())
```

The example is compiled as a documentation test during validation. Loading
files from disk uses `parse_file` or `Config::load` with a `Discovery`.

## Feature flags and platform notes

No feature flags are defined. The crate is pure Rust and has no
platform-specific requirements.

## MSRV

Rust 1.100, edition 2024.

## Documentation

- API reference: [docs.rs/automata-repl-mcp](https://docs.rs/automata-repl-mcp)
- Repository: [Automata-Harness/automata-base](https://github.com/Automata-Harness/automata-base)
- Umbrella docs: [automata/docs](https://github.com/Automata-Harness/automata/tree/dev/docs)
- Extension formats and precedence: [docs/extensions.md](../../docs/extensions.md)
- Permissions: [docs/permissions.md](../../docs/permissions.md)

## Contributing

Use Angular commit messages with a DCO `Signed-off-by:` trailer, open PRs
against `dev`, and run `bash scripts/ci/gates.sh` before review. See
[CONTRIBUTING.md](../../CONTRIBUTING.md).

## Security

Report vulnerabilities through the process in [SECURITY.md](../../SECURITY.md).
Do not open a public issue for an exploitable defect.

## License

Licensed under MIT OR Apache-2.0. See [LICENSE-MIT](../../LICENSE-MIT) and
[LICENSE-APACHE](../../LICENSE-APACHE).
