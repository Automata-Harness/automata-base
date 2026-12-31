# automata-lsp

Language servers: sessions, backends, diagnostics.

[![crates.io](https://img.shields.io/crates/v/automata-lsp.svg)](https://crates.io/crates/automata-lsp)
[![docs.rs](https://img.shields.io/docsrs/automata-lsp)](https://docs.rs/automata-lsp)
[![CI](https://github.com/Automata-Harness/automata-base/actions/workflows/ci.yml/badge.svg?branch=dev)](https://github.com/Automata-Harness/automata-base/actions/workflows/ci.yml)
[![License: MIT OR Apache-2.0](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue.svg)](#license)
[![MSRV](https://img.shields.io/badge/MSRV-1.100-blue.svg)](#msrv-and-platform)

## Status

Pre-1.0 (`0.x`, currently `0.1.0`). The public API is unstable until `1.0`
and may change between minor releases. This crate is part of the
[automata-base](../../README.md) workspace and the
[Automata project](../../../automata/docs/architecture.md).

## Install

```sh
cargo add automata-lsp
```

## What it does

`automata-lsp` runs and queries language servers from Rust. It keeps the
JSON-RPC client, per-language sessions, diagnostics and lifecycle, and exposes
the same capability table through `ai.lsp` and an MCP projection.

- `registry` holds the built-in server table and loads workspace and global
  `lsp.toml` layers, recording where each entry came from.
- `selection` chooses a server per request and reports the winner, the layer,
  and why every losing candidate lost.
- `client`, `rpc`, `session` and `normalize` provide the JSON-RPC client,
  lazy per-`(workspace, language, server)` sessions, restart with document
  replay, bounded diagnostic settling, and 1-based public positions.
- `diagnose::after_write` asks the same client after a write and formats the
  result as settled, pending or unavailable.
- `binding` and `test_map` answer binding-usage and tests-for-file questions
  from the code graph, and `tidy` reports edit findings.
- `proposal` and `tools` support client-side server proposals and the
  capability surface; `mcp` projects the schema table for external clients.

A workspace `lsp.toml` entry is a command, so it must be trusted through
`automata-config` before use; see [permissions.md](../../docs/permissions.md)
and [security.md](../../docs/security.md).

## Example

Parse one workspace registry document:

```rust
use std::path::Path;

use automata_lsp::registry::parse_file;
use automata_lsp::Layer;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let text = r#"
[[server]]
name = "rust-analyzer"
command = "rust-analyzer"
languages = ["rust"]
roots = ["Cargo.toml"]
"#;
    let entries = parse_file(Path::new("lsp.toml"), text, Layer::Workspace)?;
    assert_eq!(entries.len(), 1);
    assert!(entries[0].serves("rust"));
    Ok(())
}
```

## Feature flags

This crate defines no optional feature flags.

## MSRV and platform

- Minimum supported Rust version: 1.100 (edition 2024).
- Platform: the workspace targets Linux; executable lookup and path checks in
  this crate use Unix APIs behind `#[cfg(unix)]`.

## Documentation

- API reference: <https://docs.rs/automata-lsp>
- Source repository: <https://github.com/Automata-Harness/automata-base>
- LSP absorption notes: [docs/migration/lsp.md](../../docs/migration/lsp.md)
- Permissions and trust: [docs/permissions.md](../../docs/permissions.md),
  [security.md](../../docs/security.md)
- Workspace documentation: [automata-base README](../../README.md)
- Umbrella documentation: [architecture](../../../automata/docs/architecture.md)
- Errors: [docs/errors.md](../../docs/errors.md)

## Contributing and security

Contributions follow [CONTRIBUTING.md](../../CONTRIBUTING.md): Angular commit
messages with DCO sign-off, and pull requests against `dev`. Report
vulnerabilities privately as described in [SECURITY.md](../../SECURITY.md); do
not open a public issue for an exploitable defect.

## License

Licensed under MIT OR Apache-2.0. See [LICENSE-MIT](../../LICENSE-MIT) and
[LICENSE-APACHE](../../LICENSE-APACHE).
