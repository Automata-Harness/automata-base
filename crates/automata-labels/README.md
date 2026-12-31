# automata-labels

The label registry and the semantic router.

[![crates.io](https://img.shields.io/crates/v/automata-labels.svg)](https://crates.io/crates/automata-labels)
[![docs.rs](https://img.shields.io/docsrs/automata-labels)](https://docs.rs/automata-labels)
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
cargo add automata-labels
```

## What it does

`automata-labels` maintains the controlled vocabulary that queries and model
annotations use. It registers terms with definitions, aliases, examples and
governance, tracks how a spelling resolves after proposals and merges, and
offers a semantic router that suggests terms without assigning them.

- Three layers separate who may write what: core facets are derived or set by
  a human, curated keys are selected from candidates and proposed by a model,
  and `tag/<slug>` terms are open to models. The model-facing types cannot
  name a core facet.
- `Registry` records proposals, promotes terms with a definition and at least
  two examples to canonical, turns duplicate proposals into aliases, and merges
  terms by retiring the old term with a `replaced_by` edge instead of deleting
  it.
- The registry takes timestamps as parameters and owns no clock or database, so
  replaying the same events produces the same registry.
- `Router` combines two retrieval legs over the same text by rank, reports a
  strength band and explanation per candidate, and returns no assignment.
- `format` reads and writes the workspace `labels.toml` manifest.

## Example

Define one open-layer term and resolve it by name:

```rust
use automata_labels::{Key, Name, Registry, TermSpec};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut registry = Registry::new();
    let name = Name::parse("tag/retrieval")?;
    let id = registry.define(
        TermSpec::new(name.clone()).with_definition("Retrieval of notes and symbols"),
    )?;
    assert!(registry.find(&name).is_some());
    assert_eq!(registry.lookup(Key::Tag, "retrieval"), Some(id));
    Ok(())
}
```

## Feature flags

This crate defines no optional feature flags.

## MSRV and platform

- Minimum supported Rust version: 1.100 (edition 2024).
- Platform: no OS-specific code. The workspace targets Linux.

## Documentation

- API reference: <https://docs.rs/automata-labels>
- Source repository: <https://github.com/Automata-Harness/automata-base>
- Configuration reference: [docs/configuration.md](../../../automata/docs/configuration.md)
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
