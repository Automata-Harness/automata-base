# automata-scip

SCIP indexes, the precise tier.

[![crates.io](https://img.shields.io/crates/v/automata-scip.svg)](https://crates.io/crates/automata-scip)
[![docs.rs](https://img.shields.io/docsrs/automata-scip)](https://docs.rs/automata-scip)
[![CI](https://github.com/Automata-Harness/automata-base/actions/workflows/ci.yml/badge.svg?branch=dev)](https://github.com/Automata-Harness/automata-base/actions/workflows/ci.yml)
[![License: MIT OR Apache-2.0](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue.svg)](#license)
[![MSRV: 1.100](https://img.shields.io/badge/MSRV-1.100-blue.svg)](#msrv-and-platform)

## Status

Version 0.x, pre-1.0. The crate is published to crates.io and part of the
[Automata harness](https://github.com/Automata-Harness/automata). The API may
change before 1.0.

## Install

```sh
cargo add automata-scip
```

## What it does

`automata-scip` is the precise tier of the Automata code graph. Every `exact`
edge comes from a SCIP index: a compiler-backed record of which definition each
reference names, rather than a name match. The crate has three parts:

- `ScipIndex` decodes and validates an index through the `scip` binding,
  refusing truncated files, unknown protocol versions, invalid ranges and
  unconvertible columns.
- `Importer` turns an index into `symbols`, `occurrences` and `edges` rows and
  matches definitions to the approximate tier so one definition stays one row.
- `IndexerJob` runs an indexer with a working directory, output path, deadline
  and recorded version, and reports a missing tool as a typed degradation rather
  than an empty success.

It does not parse indexer text output, invent definitions for external symbols,
promote heuristic edges to exact, or treat dirty documents as precise.

## Example

```rust
use automata_scip::ScipSymbol;

fn main() -> Result<(), automata_scip::ScipError> {
    let symbol = ScipSymbol::parse("rust-analyzer cargo automata-graph 0.1.0 Store#open().")?;
    assert_eq!(symbol.name(), "open");
    assert_eq!(symbol.qualified("::"), "Store::open");
    assert!(!symbol.is_local());
    Ok(())
}
```

## MSRV and platform

- Minimum supported Rust version: 1.100 (edition 2024).
- No Cargo feature flags are defined; docs.rs builds with `all-features`.
- Unix-like targets only: the indexer job uses Unix process groups and
  permissions, and the crate imports `std::os::unix` unconditionally.

## Documentation

- API reference: <https://docs.rs/automata-scip>
- Repository: <https://github.com/Automata-Harness/automata-base>
- Umbrella architecture: <https://github.com/Automata-Harness/automata/blob/dev/docs/architecture.md>
- Crate documentation comments live in `src/lib.rs` and the module docs.

## Contributing and security

Angular commits with a DCO `Signed-off-by:` trailer, PRs against `dev`, and
the repository gates are described in [CONTRIBUTING.md](../../CONTRIBUTING.md).
Report vulnerabilities privately as described in [SECURITY.md](../../SECURITY.md);
do not open a public issue for an exploitable defect.

## License

Licensed under MIT OR Apache-2.0. See [LICENSE-MIT](../../LICENSE-MIT) and
[LICENSE-APACHE](../../LICENSE-APACHE).
