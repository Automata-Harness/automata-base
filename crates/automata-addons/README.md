# automata-addons

The addon registry, capabilities and hooks.

[![crates.io](https://img.shields.io/crates/v/automata-addons.svg)](https://crates.io/crates/automata-addons)
[![docs.rs](https://img.shields.io/docsrs/automata-addons.svg)](https://docs.rs/automata-addons)
[![CI](https://github.com/Automata-Harness/automata-base/actions/workflows/ci.yml/badge.svg?branch=dev)](https://github.com/Automata-Harness/automata-base/actions/workflows/ci.yml)
[![License: MIT OR Apache-2.0](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue.svg)](../../LICENSE-MIT)
[![MSRV 1.100](https://img.shields.io/badge/MSRV-1.100-blue.svg)](#msrv)

## Status

0.x (pre-1.0). The public API is unstable and may change in a minor release.
This crate is part of the `automata-base` workspace and the crates.io
publication set for the [Automata](../../../automata/README.md) project.

## Install

```sh
cargo add automata-addons
```

## What it does

`automata-addons` is the registry that decides which addons a workspace has
installed, what each one may ask for, and in which order they load. An addon is
a directory with an `addon.toml` manifest and the entry file that manifest
names. The registry loads and validates those manifests, pins every installed
addon by version and content digest in a reproducible lockfile, and refuses an
addon it cannot vouch for before any code runs.

The crate enforces these properties:

- An undeclared capability is refused at load. `Capability` is a closed set,
  and a manifest naming anything outside it fails with the file and key.
- A malformed manifest is refused by file and key instead of being defaulted.
- The lockfile renders pins in id order with no derived values, so the same
  registry renders byte-identical output.
- An addon cannot ask for ambient filesystem, network, secrets or process
  access, and neither file can name a remote; nothing is fetched at run time.

The three hook registries are `Tools`, `Commands` and `Renders`. Each
registration is gated on the capability the manifest declares, refuses a name
that is already taken instead of shadowing it, and records an `Audit` line.
A hook carries no code: it produces a `Call` naming one of the four worlds in
`World`, and the caller hands that call to a `HookHost` implementation. The
WebAssembly component host and code loading are not part of this crate.

## Example

```rust,no_run
// Reading the registry touches the workspace addons/ directory and lockfile,
// so this example is marked no_run and is not executed.
use automata_addons::Registry;
use std::path::Path;

fn main() -> Result<(), automata_addons::AddonError> {
    let registry = Registry::load(Path::new("."))?;
    for addon in registry.activation_order() {
        println!(
            "{} {} {}",
            addon.order().unwrap_or(0),
            addon.id(),
            addon.version()
        );
    }
    Ok(())
}
```

## Features and platform notes

This crate declares no Cargo features. It performs no network access, reads no
clock and opens no database; every operation is a pure reading of files plus a
write of one file. It targets desktop and server platforms with a standard
filesystem.

## MSRV

The minimum supported Rust version is 1.100 (edition 2024).

## Documentation

- API reference: [docs.rs/automata-addons](https://docs.rs/automata-addons)
- Repository: [Automata-Harness/automata-base](https://github.com/Automata-Harness/automata-base)
- Workspace README: [automata-base](../../README.md)
- Umbrella docs: [architecture](../../../automata/docs/architecture.md),
  [extensions](../../../automata/docs/extensions.md),
  [security](../../../automata/docs/security.md)
- Reference in this repository: [protocol](../../docs/protocol.md),
  [permissions](../../docs/permissions.md), [errors](../../docs/errors.md)

## License

Licensed under MIT OR Apache-2.0. See [LICENSE-MIT](../../LICENSE-MIT) and
[LICENSE-APACHE](../../LICENSE-APACHE).

## Contributing and security

Contributions follow [CONTRIBUTING.md](../../CONTRIBUTING.md) and
[GOVERNANCE.md](../../GOVERNANCE.md). Report vulnerabilities through
[SECURITY.md](../../SECURITY.md); do not open a public issue for an
exploitable defect.
