# automata-knowledge

Retrieval: fusion, budgets and provenance.

[![crates.io](https://img.shields.io/crates/v/automata-knowledge.svg)](https://crates.io/crates/automata-knowledge)
[![docs.rs](https://img.shields.io/docsrs/automata-knowledge)](https://docs.rs/automata-knowledge)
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
cargo add automata-knowledge
```

## What it does

`automata-knowledge` answers retrieval questions over the derived graph and
over declared document corpora. It ranks candidate signals, applies a token
budget that reports what it dropped, and returns provenance with every item.

- `notes` is the full-text note leg, and `context` fuses note, decision,
  label, symbol, graph and code signals by reciprocal rank fusion, with filters
  and an answer envelope.
- `fusion` adds section-level coverage, freshness and one shared budget, and
  backs the `explain` and `explain_symbol` capabilities.
- `absorb_corpus`, `absorb_index`, `absorb_retrieve`, `absorb_graph` and
  `absorb_tools` implement the document corpus: declaration parsing, a
  content-hash index, budgeted retrieval with path/anchor/line provenance and
  staleness flags, the document graph, and the typed `DocumentTools`
  capability surface.
- `tools` is the `ai.knowledge` capability namespace, and `mcp` projects the
  same schema table to MCP clients so the two surfaces cannot answer
  differently.

Nothing here owns a source of truth. The vault, the code and the decision
records do, and the graph is derived from them.

## Example

Parse one document into sections and a content hash:

```rust
use automata_knowledge::absorb_corpus::{DocKind, parse_document};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let document = parse_document(
        "docs/guide.md",
        DocKind::Wiki,
        b"# Guide\n\nRetrieval ranks sections by coverage.\n",
    )?;
    assert_eq!(document.id, "docs/guide.md");
    let section = document.section("guide").ok_or("missing heading anchor")?;
    assert!(section.text.contains("Retrieval"));
    Ok(())
}
```

## Feature flags

This crate defines no optional feature flags.

## MSRV and platform

- Minimum supported Rust version: 1.100 (edition 2024).
- Platform: no OS-specific code. The workspace targets Linux.

## Documentation

- API reference: <https://docs.rs/automata-knowledge>
- Source repository: <https://github.com/Automata-Harness/automata-base>
- Knowledge absorption notes: [docs/migration/knowledge.md](../../docs/migration/knowledge.md)
- Extension and REPL-MCP configuration: [docs/extensions.md](../../docs/extensions.md)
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
