# automata-vault-tools

The `ai.vault` annotation capabilities, over the vault's disk store.

[![crates.io](https://img.shields.io/crates/v/automata-vault-tools.svg)](https://crates.io/crates/automata-vault-tools) [![docs.rs](https://docs.rs/automata-vault-tools/badge.svg)](https://docs.rs/automata-vault-tools) [![CI](https://github.com/Automata-Harness/automata-base/actions/workflows/ci.yml/badge.svg?branch=dev)](https://github.com/Automata-Harness/automata-base/actions/workflows/ci.yml) [![License: MIT OR Apache-2.0](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue.svg)](../../LICENSE-MIT) [![MSRV: 1.100](https://img.shields.io/badge/rust-1.100-orange.svg)](https://www.rust-lang.org/)

## Status

0.x (currently 0.1.0). The API may change before 1.0. The crate is part of
[automata-base](../../README.md) and the crates.io publication set. `dev` is
the integration branch and `main` is release-only.

## Install

```sh
cargo add automata-vault-tools
```

## What it does

This crate is the adapter between a capability's JSON argument object and the
`automata-vault` tool surface, and the place that surface is declared on an
`automata-bridge` `Bridge`. It keeps no policy of its own: `BrokerAuthority`
asks the permission broker for `vault.read` before a read and `vault.write`
before a mutation, and a move asks for both paths before the store is touched.

- `declare_at` declares every `vault.*` capability on a bridge over the vault
  at an explicit root.
- `declare_workspace` discovers `.automata/vault` under a workspace root and
  declares the same surface. A workspace with no vault declares nothing, and
  `vault.*` calls answer `tool.unknown`.
- The nine capabilities are `vault.note_read`, `vault.note_create`,
  `vault.note_update`, `vault.section_update`,
  `vault.frontmatter_update`, `vault.note_link`, `vault.note_unlink`,
  `vault.note_move` and `vault.note_delete`. All are declared
  nondeterministic because each reads or writes a file.
- Writes carry the hash returned by `vault.note_read`; a stale hash is refused
  with `state.conflict`. A missing note is `path.not_found`, a denied action
  is `permission.denied` naming the action and note path, and malformed paths
  are `path.invalid`.
- Handlers pass source and body bytes through unchanged; the tool layer
  computes the bytes and `DiskStore` writes exactly those. The crate also
  declares the `ai.vault` namespace prompt.

The crate exists separately so a vault handle can be per workspace and per run
without linking `automata-vault` into every `automata-bridge` consumer or
linking `automata-bridge` into the parse and index crate.

## Example

Declare the vault capabilities for a workspace. This example is `no_run`
because it needs a workspace initialized with `.automata/vault/`. The
`automata-bridge` and `automata-permissions` types are dependencies of this
crate, so add them alongside it:

```rust,no_run
use std::path::Path;

use automata_bridge::Bridge;
use automata_permissions::Broker;
use automata_vault_tools::declare_workspace;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let root = Path::new(".");
    let broker = Broker::new(root)?;
    let mut bridge = Bridge::new()?;
    declare_workspace(&mut bridge, root, &broker)?;
    Ok(())
}
```

## Features

This crate defines no optional Cargo features; it builds with its default
dependencies only.

## MSRV and platform

Minimum supported Rust version: **1.100** (edition 2024). The workspace targets
Linux, like the rest of Automata.

## Documentation

- API reference: [docs.rs/automata-vault-tools](https://docs.rs/automata-vault-tools)
- Source: [Automata-Harness/automata-base](https://github.com/Automata-Harness/automata-base)
- Workspace overview: [automata-base README](../../README.md)
- Umbrella architecture: [architecture.md](../../../automata/docs/architecture.md)
- Permissions and actions: [permissions.md](../../docs/permissions.md)
- Error codes: [errors.md](../../docs/errors.md)
- Extension and capability layers: [extensions.md](../../docs/extensions.md)

## Contributing and security

Use Angular commit messages with a DCO `Signed-off-by:` trailer and open PRs
against `dev`. See [CONTRIBUTING.md](../../CONTRIBUTING.md) and run
`bash scripts/ci/gates.sh` before review. Report vulnerabilities privately as
described in [SECURITY.md](../../SECURITY.md).

## License

Licensed under MIT OR Apache-2.0. See [LICENSE-MIT](../../LICENSE-MIT) and
[LICENSE-APACHE](../../LICENSE-APACHE).
