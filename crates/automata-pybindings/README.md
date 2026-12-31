# automata-pybindings

Internal Rust extension bindings exposed behind Python REPL modules.

[![crates.io](https://img.shields.io/crates/v/automata-pybindings.svg)](https://crates.io/crates/automata-pybindings)
[![docs.rs](https://img.shields.io/docsrs/automata-pybindings)](https://docs.rs/automata-pybindings)
[![CI](https://github.com/Automata-Harness/automata-base/actions/workflows/ci.yml/badge.svg?branch=dev)](https://github.com/Automata-Harness/automata-base/actions/workflows/ci.yml)
[![license](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue.svg)](../../LICENSE-MIT)
[![MSRV](https://img.shields.io/badge/MSRV-1.100-blue.svg)](Cargo.toml)

## Status

`0.x`. Pre-1.0, so the public API may change between minor releases. This crate
is part of the published `automata-base` workspace; see the
[automata-base README](../../README.md) and the
[umbrella Automata repository](../../../automata/README.md). This is an
internal extension crate, not a general-purpose Python bindings library.

## Install

```sh
cargo add automata-pybindings
```

In the harness the extension is built as part of the workspace and imported as
an internal implementation detail by Python REPL modules.

## What it does

`automata-pybindings` builds a PyO3 extension module named `automata_native`
against the CPython stable ABI (`abi3-py310`). Public callers see Python
modules with typed Python entrypoints; a module may optionally import this
extension internally without changing its public Python API.

The crate produces both a `cdylib` and an `rlib`. The extension currently
exposes two functions:

- `echo(text)` returns the text with a deterministic `echo:` prefix;
- `add(left, right)` adds two 64-bit signed integers.

The Rust functions are private and reachable only through the Python module;
the crate has no public Rust API to call from Rust code.

## Example

```python
import automata_native

assert automata_native.echo("hello") == "echo:hello"
assert automata_native.add(2, 3) == 5
```

This is the Python API. There is no Rust example to compile because the
`#[pyfunction]` items are private and exported only through the
`#[pymodule]` entry point.

## Features, MSRV and platforms

No optional Cargo features. Minimum supported Rust version: 1.100 (edition
2024). The extension targets CPython 3.10 or newer via the stable ABI and uses
PyO3 0.30.1 with the `extension-module` and `abi3-py310` features.

## Documentation

- API reference: <https://docs.rs/automata-pybindings>
- Repository: <https://github.com/Automata-Harness/automata-base>
- Extensions and REPL-Tools: [docs/extensions.md](../../docs/extensions.md)
- Python terminal API: [docs/repl-terminal-api.md](../../docs/repl-terminal-api.md)
- Workspace overview: [README.md](../../README.md)
- Umbrella documentation: [architecture](../../../automata/docs/architecture.md)

## Contributing and security

See [CONTRIBUTING.md](../../CONTRIBUTING.md) for the Angular commit format,
DCO sign-off and gates, and [SECURITY.md](../../SECURITY.md) for private
vulnerability reporting.

## License

Licensed under MIT OR Apache-2.0. See [LICENSE-MIT](../../LICENSE-MIT) and
[LICENSE-APACHE](../../LICENSE-APACHE).
