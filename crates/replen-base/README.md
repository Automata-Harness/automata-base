# replen-base

Headless embedding facade for the Replen harness.

[![crates.io](https://img.shields.io/crates/v/replen-base.svg)](https://crates.io/crates/replen-base)
[![docs.rs](https://img.shields.io/docsrs/replen-base.svg)](https://docs.rs/replen-base)
[![CI](https://github.com/Automata-Harness/replen-base/actions/workflows/ci.yml/badge.svg?branch=dev)](https://github.com/Automata-Harness/replen-base/actions/workflows/ci.yml)
[![License: MIT OR Apache-2.0](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue.svg)](../../LICENSE-MIT)
[![MSRV 1.100](https://img.shields.io/badge/MSRV-1.100-blue.svg)](#msrv)

## Status

0.x (pre-1.0). The public API is unstable and may change in a minor release.
This crate is part of the `replen-base` workspace and the crates.io
publication set for the [Replen](../../../replen/README.md) project.

## Install

```sh
cargo add replen-base
```

## What it does

`replen-base` is the supported entry point for embedding Replen in another
program. It re-exports the headless crates - configuration, permissions, events,
sessions, agents, kernels, providers, storage, tools, plugins, protocol and the
REPL host crates - and deliberately depends on no UI, daemon, web, CLI or
desktop adapter crate. `replen-ui`, `replen-app` and `replen-evals` live
in this repository for their own consumers and are not dependencies of this
facade.

The facade provides:

- `HarnessBuilder`: starts from the built-in, global, ancestor and workspace
  layers, optionally pins a workspace root with `with_root`, adds session-layer
  overrides with `set`, and resolves the effective configuration with
  `resolve`.
- `Harness`: holds the resolved effective configuration and its layers, and
  exposes `config`, `layers` and `resolve_for`.
- `RuntimeAssets`: locates installed runtime assets from an explicit library
  root and environment overrides. It never probes a source checkout layout.

The re-exported modules are `agent`, `budget`, `client`, `config`, `core`,
`errors`, `events`, `kernel`, `permissions`, `plugins`, `policy`, `proto`,
`provider`, `repl_mcp`, `repl_tools`, `sandbox`, `session`, `skills`,
`store`, `tools` and `workspace`.

## Example

```rust,no_run
// Resolving the harness discovers layered configuration from the host
// environment and filesystem, so this example is marked no_run and is not
// executed.
use replen_base::HarnessBuilder;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let builder = HarnessBuilder::new();
    let harness = builder.resolve()?;
    println!("{:?}", harness.config().workspace.name);
    Ok(())
}
```

## Features and platform notes

This crate declares no Cargo features. The headless facade uses only modules
that build without a UI, daemon, web server or desktop session. The REPL host
crates it re-exports manage Python processes, so running those parts needs the
runtime assets that `RuntimeAssets` locates.

## MSRV

The minimum supported Rust version is 1.100 (edition 2024).

## Documentation

- API reference: [docs.rs/replen-base](https://docs.rs/replen-base)
- Repository: [Automata-Harness/replen-base](https://github.com/Automata-Harness/replen-base)
- Workspace README: [replen-base](../../README.md)
- Umbrella docs: [architecture](../../../replen/docs/architecture.md),
  [install](../../../replen/docs/install.md),
  [extensions](../../../replen/docs/extensions.md),
  [clients](../../../replen/docs/clients.md)
- Reference in this repository: [install](../../docs/install.md),
  [protocol](../../docs/protocol.md), [extensions](../../docs/extensions.md),
  [permissions](../../docs/permissions.md), [providers](../../docs/providers.md),
  [security](../../docs/security.md)

## License

Licensed under MIT OR Apache-2.0. See [LICENSE-MIT](../../LICENSE-MIT) and
[LICENSE-APACHE](../../LICENSE-APACHE).

## Contributing and security

Contributions follow [CONTRIBUTING.md](../../CONTRIBUTING.md) and
[GOVERNANCE.md](../../GOVERNANCE.md). Report vulnerabilities through
[SECURITY.md](../../SECURITY.md); do not open a public issue for an
exploitable defect.
