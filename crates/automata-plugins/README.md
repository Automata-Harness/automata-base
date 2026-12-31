# automata-plugins

Out-of-process Go plugin host for Automata.

[![crates.io](https://img.shields.io/crates/v/automata-plugins.svg)](https://crates.io/crates/automata-plugins)
[![docs.rs](https://img.shields.io/docsrs/automata-plugins)](https://docs.rs/automata-plugins)
[![CI](https://github.com/Automata-Harness/automata-base/actions/workflows/ci.yml/badge.svg?branch=dev)](https://github.com/Automata-Harness/automata-base/actions/workflows/ci.yml)
[![license](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue.svg)](../../LICENSE-MIT)
[![MSRV](https://img.shields.io/badge/MSRV-1.100-blue.svg)](Cargo.toml)

## Status

`0.x`. Pre-1.0, so the public API may change between minor releases. This crate
is part of the published `automata-base` workspace; see the
[automata-base README](../../README.md) and the
[umbrella Automata repository](../../../automata/README.md).

## Install

```sh
cargo add automata-plugins
```

## What it does

`automata-plugins` runs Go plugins as child processes instead of linking them
into the Rust process. A plugin is a standalone executable described by a
`plugin.toml` manifest. The host validates the manifest, starts the process,
performs a line-delimited JSON handshake and exposes the declared capabilities
through typed host interfaces. A crashed or malformed plugin stays behind the
host boundary and becomes a typed `PluginError`.

- **Discovery and manifests**: `Discovery` and `Catalog` load layered plugin
  roots in precedence order. `PluginManifest` validates manifest versions,
  capability sets, target surfaces (`tui`, `web`, `gui`), environment
  allowlists and publisher signatures.
- **Host process**: `PluginHost` spawns a plugin with a timeout, validates its
  registration against the manifest, and provides typed tools, UI panes,
  blocks, themes, controls, keybindings, commands, observer hooks and
  interceptors. It supports bounded restarts with backoff.
- **Registry and builds**: `RegistryManager` installs, updates, enables,
  disables and rolls back plugin packages with an audit history.
  `PluginBuildCache` builds Go source plugins and records verified artifacts.
- **Trust and security**: publisher trust assessment and Ed25519 signature
  checks gate launch, and secret-shaped environment variables are stripped
  from the plugin environment. A manifest may require a sandbox before launch.

## Example

```rust
use automata_plugins::{Catalog, Discovery, PluginScope};

fn main() {
    let discovery = Discovery::new().with_root(PluginScope::Project, ".automata/plugins");
    let catalog = Catalog::load(&discovery);
    for plugin in catalog.list() {
        println!("{} ({})", plugin.name(), plugin.label());
    }
}
```

The example discovers plugins under the workspace `.automata/plugins` layer
and prints what was found. Starting a plugin uses `PluginHost::spawn` with the
path to a `plugin.toml`.

## Features, MSRV and platforms

No optional Cargo features. Minimum supported Rust version: 1.100 (edition
2024). The host uses Unix process APIs through `nix`, so it targets Unix-like
platforms. Building source plugins through `PluginBuildCache` requires a Go
toolchain on `PATH`.

## Documentation

- API reference: <https://docs.rs/automata-plugins>
- Repository: <https://github.com/Automata-Harness/automata-base>
- Extensions and plugin layers: [docs/extensions.md](../../docs/extensions.md)
- Plugin authoring: [plugin-authoring.md](../../../automata/docs/plugin-authoring.md)
- Security claims: [docs/security.md](../../docs/security.md)
- Workspace overview: [README.md](../../README.md)
- Umbrella documentation: [architecture](../../../automata/docs/architecture.md)

## Contributing and security

See [CONTRIBUTING.md](../../CONTRIBUTING.md) for the Angular commit format,
DCO sign-off and gates, and [SECURITY.md](../../SECURITY.md) for private
vulnerability reporting.

## License

Licensed under MIT OR Apache-2.0. See [LICENSE-MIT](../../LICENSE-MIT) and
[LICENSE-APACHE](../../LICENSE-APACHE).
