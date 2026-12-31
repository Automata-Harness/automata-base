# automata-canvas

JSON Canvas export of the graph.

[![crates.io](https://img.shields.io/crates/v/automata-canvas.svg)](https://crates.io/crates/automata-canvas)
[![docs.rs](https://img.shields.io/docsrs/automata-canvas.svg)](https://docs.rs/automata-canvas)
[![CI](https://github.com/Automata-Harness/automata-base/actions/workflows/ci.yml/badge.svg)](https://github.com/Automata-Harness/automata-base/actions/workflows/ci.yml)
[![License: MIT OR Apache-2.0](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue.svg)](../../LICENSE-MIT)
[![MSRV 1.100](https://img.shields.io/badge/MSRV-1.100-blue.svg)](https://github.com/Automata-Harness/automata-base)

## Status

Published `0.x` crate. The API is pre-1.0 and may change in minor releases until
`1.0`. See the [automata-base README](../../README.md) and the
[Automata umbrella](https://github.com/Automata-Harness/automata).

## Install

```sh
cargo add automata-canvas
```

## What it does

This crate turns a selected code-graph subgraph into a JSON Canvas 1.0 document
that Obsidian and other canvas readers can open. It is a lens over one
`automata_graph::api::Subgraph`: it never queries the graph again and never
invents a node the selection did not return.

`export` writes one group per category, one text node per symbol, one file node
per code file or note, and edges for `calls`, `imports` and `documents`
relations. Above `Options::max_nodes` (default `MAX_NODES`, 240) the export
aggregates each category into a group and a summary node. Node colours encode
coverage status through `coverage_color`; visibility is drawn as text and never
affects colour, edges or selection.

`Canvas` serializes and parses the 1.0 shape, and `Canvas::validate` checks the
rules the schema does not: unique non-empty ids, edges that name real nodes,
`subpath` values that start with `#`, and colours from the six presets or
`#rrggbb`. Exported ids are derived from logical identity, so exporting the same
subgraph twice produces the same bytes.

## Example

```rust
use automata_canvas::{Canvas, Edge, Node};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let first = Node::text(String::from("a"), 0, 0, 220, 110, String::from("first"));
    let second = Node::text(String::from("b"), 260, 0, 220, 110, String::from("second"));
    let edge = Edge::new(
        String::from("e"),
        String::from("a"),
        String::from("b"),
        String::from("calls"),
    );
    let canvas = Canvas {
        nodes: vec![first, second],
        edges: vec![edge],
    };
    let json = canvas.to_json()?;
    let parsed = Canvas::parse(&json)?;
    assert_eq!(parsed, canvas);
    Ok(())
}
```

## Feature flags and MSRV

This crate defines no optional feature flags. `[package.metadata.docs.rs]` builds
with `all-features = true`.

The minimum supported Rust version is `1.100` (Rust edition 2024). The crate is
platform-independent.

## Documentation

- [API documentation](https://docs.rs/automata-canvas)
- [Repository](https://github.com/Automata-Harness/automata-base)
- [automata-base README](../../README.md)
- [Client protocol and graph methods](../../docs/protocol.md)
- [Umbrella architecture](https://github.com/Automata-Harness/automata/blob/dev/docs/architecture.md)

## Contributing and security

See [CONTRIBUTING.md](../../CONTRIBUTING.md). Use Angular commit messages with a
DCO `Signed-off-by:` trailer, and open pull requests against `dev`.

Report vulnerabilities through the process in [SECURITY.md](../../SECURITY.md);
do not open a public issue for an exploitable defect.

## License

Licensed under MIT OR Apache-2.0. See [LICENSE-MIT](../../LICENSE-MIT) and
[LICENSE-APACHE](../../LICENSE-APACHE).
