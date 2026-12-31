# automata-core

Identifiers, versions and the shared vocabulary.

[![crates.io](https://img.shields.io/crates/v/automata-core.svg)](https://crates.io/crates/automata-core) [![docs.rs](https://img.shields.io/docsrs/automata-core)](https://docs.rs/automata-core) [![CI](https://github.com/Automata-Harness/automata-base/actions/workflows/ci.yml/badge.svg)](https://github.com/Automata-Harness/automata-base/actions/workflows/ci.yml) [![License](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue.svg)](../../LICENSE-MIT) [![MSRV](https://img.shields.io/badge/MSRV-1.100-blue.svg)](../../Cargo.toml)

## Status

0.x, pre-1.0. The crate is published to crates.io and its API may change in
minor releases. It is part of the [automata-base](../../README.md) workspace
and the [Automata harness](../../../automata/README.md).

## Install

```sh
cargo add automata-core
```

## What it does

`automata-core` is the leaf of the dependency graph: it depends on `serde` and
on no other workspace crate, so every crate that names a shared concept names
it here.

- `id`: the eight prefixed, ordered 128-bit identifiers
  (`AddonId`, `EventId`, `ItemId`, `NodeId`, `PlanId`, `RunId`,
  `SessionId` and `SkillId`) and their generator. Identifiers sort in
  creation order and are readable, stable and short; they are not secrets.
- `version`: the protocol and schema versions (`PROTOCOL`, `SCHEMA`,
  `DAEMON_API`), the `Version` type and the typed `VersionMismatch`
  refusal for data reads and peer handshakes.
- Workspace vocabulary: `WORKSPACE_MARKER`, `workspace_marker_path`,
  `is_workspace_root`, the extension layer helpers, `Surface`,
  `CLI_NAME`, the `USER_SHELL_ENV` allowlist, `cli_version_line` and the
  installed library root helpers.

## Example

```rust
use automata_core::{PROTOCOL, SessionId, Version};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let session = SessionId::generate();
    assert!(session.to_string().starts_with("sess_"));

    // A peer must speak the exact protocol minor this build speaks.
    Version::parse("1.1")?.check_peer(PROTOCOL)?;
    Ok(())
}
```

## Features, MSRV and platforms

No optional feature flags are defined. The crate uses edition 2024 and requires
Rust 1.100 or newer. It is pure Rust and has no platform-specific code.

## Documentation

- API reference: <https://docs.rs/automata-core>
- Repository: <https://github.com/Automata-Harness/automata-base>
- Umbrella architecture: [docs/architecture.md](../../../automata/docs/architecture.md)
- Protocol and schema reference: [docs/references/schemas.md](../../../automata/docs/references/schemas.md)
- Workspace overview: [README.md](../../README.md)

## License and contributing

Licensed under MIT OR Apache-2.0. See [LICENSE-MIT](../../LICENSE-MIT) and
[LICENSE-APACHE](../../LICENSE-APACHE). Contributions follow
[CONTRIBUTING.md](../../CONTRIBUTING.md). Report vulnerabilities privately as
described in [SECURITY.md](../../SECURITY.md).
