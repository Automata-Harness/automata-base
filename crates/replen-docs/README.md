# replen-docs

Dependency documentation: lockfile, ingester, staleness.

[![crates.io](https://img.shields.io/crates/v/replen-docs.svg)](https://crates.io/crates/replen-docs)
[![docs.rs](https://img.shields.io/docsrs/replen-docs)](https://docs.rs/replen-docs)
[![CI](https://github.com/Automata-Harness/replen-base/actions/workflows/ci.yml/badge.svg?branch=dev)](https://github.com/Automata-Harness/replen-base/actions/workflows/ci.yml)
[![License](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue.svg)](../../LICENSE-MIT)
[![MSRV](https://img.shields.io/badge/MSRV-1.100-blue.svg)](../../Cargo.toml)

## Status

Pre-1.0 (`0.x`). The API may change between minor releases while the workspace
is stabilized. This crate is part of the crates.io publication set of
[`replen-base`](../../README.md); see the [umbrella architecture
docs](../../../replen/docs/architecture.md) for the surrounding system.

## Install

```sh
cargo add replen-docs
```

## What it does

`replen-docs` derives documentation for external dependencies from their
pinned versions and records how current each document is. External
documentation is derived and disposable: it lives under the workspace marker's
`index/`, is fetched at the version the lockfile pins, used, and thrown away.

- `lockfile` reads `Cargo.lock` formats 3 and 4 into a graph of resolved
  packages and dependency edges.
- `document` and `source` model rustdoc JSON documents and the docs.rs fetch
  seam; `net` carries bytes over `replen-net`.
- `ingest` walks every package in the lockfile once and records each as
  documented, unavailable with a reason, or skipped with a typed reason.
- `status` and `usage` classify versioned staleness (`current`,
  `version-mismatch`, `symbol-absent`) and read use sites from the code graph
  through `UsageLookup`.
- `index` persists and reloads the workspace document index.

The design rule is deterministic: a cached document is reused only at the
exact pinned identity, and a document that claims another version is refused
rather than served as current. No modification time is read.

## Example

```rust
use replen_docs::{CargoLock, LockfileReader};

fn main() -> Result<(), replen_docs::LockError> {
    let lock = CargoLock.read(
        "version = 4\n\n[[package]]\nname = \"app\"\nversion = \"0.1.0\"\n",
    )?;
    assert!(lock.direct().is_empty());
    println!("{} packages, all local", lock.len());
    Ok(())
}
```

## Features and platform notes

No optional Cargo features are defined; the crate builds its default feature
set. The minimum supported Rust version is 1.100. The crate has no
platform-specific code; SQLite is linked through `rusqlite` with its bundled
feature from the workspace dependency configuration.

## Documentation

- API reference: <https://docs.rs/replen-docs>
- Repository: <https://github.com/Automata-Harness/replen-base>
- Workspace README: [../../README.md](../../README.md)
- Umbrella architecture: [../../../replen/docs/architecture.md](../../../replen/docs/architecture.md)
- Protocol and reference docs: [../../docs/protocol.md](../../docs/protocol.md)

## License

Licensed under MIT OR Apache-2.0. See [LICENSE-MIT](../../LICENSE-MIT) and
[LICENSE-APACHE](../../LICENSE-APACHE).

## Contributing and security

Contributions use Angular commit messages with a DCO `Signed-off-by:` trailer
and target `dev`; see [CONTRIBUTING.md](../../CONTRIBUTING.md). Report
vulnerabilities privately as described in [SECURITY.md](../../SECURITY.md) and
review the security claims in [docs/security.md](../../docs/security.md).
