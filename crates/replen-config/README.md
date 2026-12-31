# replen-config

Layered configuration with provenance and `explain`.

[![crates.io](https://img.shields.io/crates/v/replen-config.svg)](https://crates.io/crates/replen-config)
[![docs.rs](https://img.shields.io/docsrs/replen-config.svg)](https://docs.rs/replen-config)
[![CI](https://github.com/Automata-Harness/replen-base/actions/workflows/ci.yml/badge.svg)](https://github.com/Automata-Harness/replen-base/actions/workflows/ci.yml)
[![License: MIT OR Apache-2.0](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue.svg)](../../LICENSE-MIT)
[![MSRV 1.100](https://img.shields.io/badge/MSRV-1.100-blue.svg)](https://github.com/Automata-Harness/replen-base)

## Status

Published `0.x` crate. The API is pre-1.0 and may change in minor releases until
`1.0`. See the [replen-base README](../../README.md) and the
[Replen umbrella](https://github.com/Automata-Harness/replen).

## Install

```sh
cargo add replen-config
```

## What it does

Configuration is data, in layers, later wins: built-in defaults, the global
configuration directory, workspace and ancestor markers, a project layer, a
managed policy layer, and session flags.

Three properties drive the crate:

- **Nothing is hardcoded.** Defaults are a TOML file compiled in and parsed into
  the schema types, so policy values are values an operator can override.
- **Every effective value has provenance.** `Resolved::explain` returns the
  value, the layer that set it and the values it overrode.
- **A malformed file names the file, the line and the key.** Unknown keys are
  typed refusals, never silently ignored defaults.

The public modules cover configuration documents and schema (`document`,
`schema`, `schema_export`), resolution and provenance (`resolve`), defaults and
migration bootstrap (`bootstrap`), writing config values (`write`), permission
policy assembly (`permission_policy`), provider templates (`providers`),
workspace sockets and run directories (`socket`), trust records (`trust`),
workflow layers (`workflow`), and file watching and reload tracking (`watch`).

## Example

```rust
use replen_config::{Layers, resolve};

fn main() -> Result<(), replen_config::ConfigError> {
    // Empty layers resolve only the built-in defaults; a real program
    // discovers the on-disk layers with Layers::discover.
    let resolved = resolve(&Layers::new())?;
    let explanation = resolved.explain("git.history")?;
    println!("{explanation:?}");
    Ok(())
}
```

## Feature flags and MSRV

This crate defines no optional feature flags. `[package.metadata.docs.rs]` builds
with `all-features = true`.

The minimum supported Rust version is `1.100` (Rust edition 2024).

Platform note: the socket and run-directory helpers use Unix file permission
modes, so this crate targets Unix-like systems.

## Documentation

- [API documentation](https://docs.rs/replen-config)
- [Repository](https://github.com/Automata-Harness/replen-base)
- [replen-base README](../../README.md)
- [Permissions](../../docs/permissions.md)
- [Providers](../../docs/providers.md)
- [Umbrella configuration](https://github.com/Automata-Harness/replen/blob/dev/docs/configuration.md)
- [Umbrella permissions](https://github.com/Automata-Harness/replen/blob/dev/docs/permissions.md)

## Contributing and security

See [CONTRIBUTING.md](../../CONTRIBUTING.md). Use Angular commit messages with a
DCO `Signed-off-by:` trailer, and open pull requests against `dev`.

Report vulnerabilities through the process in [SECURITY.md](../../SECURITY.md);
do not open a public issue for an exploitable defect.

## License

Licensed under MIT OR Apache-2.0. See [LICENSE-MIT](../../LICENSE-MIT) and
[LICENSE-APACHE](../../LICENSE-APACHE).
