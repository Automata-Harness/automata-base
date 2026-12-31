# automata-bridge

The typed RPC between Python and Rust.

[![crates.io](https://img.shields.io/crates/v/automata-bridge.svg)](https://crates.io/crates/automata-bridge)
[![docs.rs](https://img.shields.io/docsrs/automata-bridge.svg)](https://docs.rs/automata-bridge)
[![CI](https://github.com/Automata-Harness/automata-base/actions/workflows/ci.yml/badge.svg)](https://github.com/Automata-Harness/automata-base/actions/workflows/ci.yml)
[![License: MIT OR Apache-2.0](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue.svg)](../../LICENSE-MIT)
[![MSRV 1.100](https://img.shields.io/badge/MSRV-1.100-blue.svg)](https://github.com/Automata-Harness/automata-base)

## Status

Published `0.x` crate. The API is pre-1.0 and may change in minor releases until
`1.0`. See the [automata-base README](../../README.md) and the
[Automata umbrella](https://github.com/Automata-Harness/automata).

## Install

```sh
cargo add automata-bridge
```

## What it does

The model gets one tool, `repl`, and writes Python. The work it reaches is
Rust, behind Python namespaces. This crate is the seam between the two: a call
written in a cell arrives in Rust, is typed on both sides, passes through the
determinism check, and returns as a value or as a refusal the model can act on.

The public modules cover the four parts of that seam:

- `schema` is the single source of truth for a capability. One declaration
  produces the kernel descriptor, the argument check and the generated Python
  stub.
- `bridge` is the one door. `Bridge` owns the capability registry, and
  `Bridge::call` is the only path that invokes a native handler.
- `error` is the refusal envelope with a closed code set and a class-derived
  `retryable` flag.
- `capabilities` declares the small set of capabilities this crate ships with
  so the whole route can be exercised.
- `stub` regenerates the Python stubs from the schema declarations.

## Example

```rust
use automata_bridge::Bridge;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let bridge = Bridge::new()?;
    for schema in bridge.schemas() {
        println!("{}: {}", schema.name, schema.summary);
    }
    Ok(())
}
```

## Feature flags and MSRV

This crate defines no optional feature flags. `[package.metadata.docs.rs]` builds
with `all-features = true`.

The minimum supported Rust version is `1.100` (Rust edition 2024). The crate
itself is platform-independent; it is used alongside the workspace CPython
runtime under `python/`.

## Documentation

- [API documentation](https://docs.rs/automata-bridge)
- [Repository](https://github.com/Automata-Harness/automata-base)
- [automata-base README](../../README.md)
- [Error envelope](../../docs/errors.md)
- [Extensions and REPL-Tools](../../docs/extensions.md)
- [Umbrella architecture](https://github.com/Automata-Harness/automata/blob/dev/docs/architecture.md)

## Contributing and security

See [CONTRIBUTING.md](../../CONTRIBUTING.md). Use Angular commit messages with a
DCO `Signed-off-by:` trailer, and open pull requests against `dev`.

Report vulnerabilities through the process in [SECURITY.md](../../SECURITY.md);
do not open a public issue for an exploitable defect.

## License

Licensed under MIT OR Apache-2.0. See [LICENSE-MIT](../../LICENSE-MIT) and
[LICENSE-APACHE](../../LICENSE-APACHE).
