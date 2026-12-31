# automata-tools

Native capabilities behind the `ai` bridge.

[![Crates.io](https://img.shields.io/crates/v/automata-tools.svg)](https://crates.io/crates/automata-tools)
[![docs.rs](https://docs.rs/automata-tools/badge.svg)](https://docs.rs/automata-tools)
[![CI](https://github.com/Automata-Harness/automata-base/actions/workflows/ci.yml/badge.svg?branch=dev)](https://github.com/Automata-Harness/automata-base/actions/workflows/ci.yml)
[![License: MIT OR Apache-2.0](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue.svg)](../../LICENSE-MIT)
[![MSRV: 1.100](https://img.shields.io/badge/MSRV-1.100-blue.svg)](Cargo.toml)

## Status

Pre-1.0 (0.x). The public API may change between minor releases. This crate is
part of the crates.io publication set; `dev` is the integration branch and
`main` is release-only. See the [Automata umbrella repository](../../../automata/README.md)
and the [automata-base workspace README](../../README.md).

## Install

```sh
cargo add automata-tools
```

This is a library crate and installs no binaries.

## What it does

A capability is something a caller asks for; a backend is the implementation
that does it. `Registry` resolves a `Capability` to a `Backend` by name, and
no capability names a concrete backend type, so switching a backend is a
configuration change in `<marker>/tools.toml` (`[tools.backends]`), not a
rebuild.

The closed capability list is `Search`, `Diff`, `Ast`, `Markdown` and
`GraphLayout`, with compiled-in defaults `ripgrep`, `imara`, `ast-grep`,
`pulldown-cmark` and `sugiyama`. An unknown backend name is a typed
`ToolError::UnknownBackend` carrying the configuration key, requested name,
alternatives and fallback; it is never replaced by a silent default.
`Registry::explain` reports the backend in force, its source, alternatives and
health. `Registry::load` reads a workspace's `tools.toml`; `Registry::builtin`
uses the compiled-in catalogue and defaults.

The crate also contains modules for workspace filesystem handling, git reads,
search and AST search, HTTP, MCP, process supervision, formatting and
post-write diagnostics.

Note: the backend implementations are not complete yet. Compiled-in catalogue
entries currently report `Health::Missing` and say why; the registry
resolution path and its refusal behavior are implemented and tested.

## Example

```rust
use automata_tools::{Capability, Registry, Source};

fn main() -> Result<(), automata_tools::ToolError> {
    let registry = Registry::builtin()?;
    let explanation = registry.explain(Capability::Search)?;

    assert_eq!(explanation.backend, "ripgrep");
    assert_eq!(explanation.source, Source::Default);
    assert_eq!(explanation.key, "tools.backends.search");
    println!("{explanation}");
    Ok(())
}
```

## Features and platform notes

This crate declares no Cargo features. It uses pure-Rust git access through
`gix` and bundled tree-sitter grammars; no external search or git binary is
needed to build the library.

MSRV: Rust 1.100 (edition 2024).

## Documentation

- API reference: <https://docs.rs/automata-tools>
- Source repository: <https://github.com/Automata-Harness/automata-base>
- Workspace README: [../../README.md](../../README.md)
- Umbrella architecture: [Architecture](../../../automata/docs/architecture.md)
- Umbrella configuration: [Configuration](../../../automata/docs/configuration.md)
- Client protocol: [docs/protocol.md](../../docs/protocol.md)
- Error catalog: [docs/errors.md](../../docs/errors.md)
- Security model: [docs/security.md](../../docs/security.md)

## Contributing

Use Angular commit messages with a DCO `Signed-off-by:` trailer
(`git commit -s`), and open pull requests against `dev`. See
[CONTRIBUTING.md](../../CONTRIBUTING.md).

## Security

Follow [SECURITY.md](../../SECURITY.md) to report vulnerabilities; do not open
a public issue for an exploitable defect.

## License

Licensed under MIT OR Apache-2.0. See [LICENSE-MIT](../../LICENSE-MIT) and
[LICENSE-APACHE](../../LICENSE-APACHE).
