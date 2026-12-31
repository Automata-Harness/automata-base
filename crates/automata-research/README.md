# automata-research

Keyless paper and citation lookup.

[![crates.io](https://img.shields.io/crates/v/automata-research.svg)](https://crates.io/crates/automata-research)
[![docs.rs](https://docs.rs/automata-research/badge.svg)](https://docs.rs/automata-research)
[![CI](https://github.com/Automata-Harness/automata-base/actions/workflows/ci.yml/badge.svg?branch=dev)](https://github.com/Automata-Harness/automata-base/actions/workflows/ci.yml)
[![license](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue.svg)](#license)
[![MSRV](https://img.shields.io/badge/MSRV-1.100-blue.svg)](#msrv)

## Status

0.x (currently 0.1.0). The API is pre-1.0 and may change between minor
releases. This crate is part of the published `automata-base` crate set; see
the [umbrella docs](https://github.com/Automata-Harness/automata/tree/dev/docs)
for the wider architecture.

## Install

```sh
cargo add automata-research
```

## What it does

`automata-research` answers paper and citation lookups from keyless live
sources and keeps only what a caller deliberately asks to keep.

- **Three keyless sources.** `Sources` queries Crossref, OpenAlex and arXiv,
  merges answers onto one normalised `Work` record, and reports partial failures
  in `SearchOutcome::degraded`. Only a failure of every selected source is a
  refusal. The arXiv request window is enforced by declining to send rather than
  sleeping.
- **Identifier parsing and citations.** `Identifier::parse` accepts DOI, arXiv
  and OpenAlex forms (bare, prefixed or URL). `Work` carries the canonical id,
  the RFC 3339 `accessed_at` timestamp and a one-line `Work::citation`.
- **A deliberate store.** `Store` is append-only JSON Lines, capped and
  rooted in the workspace. An empty library means nothing was kept, not that no
  paper exists.
- **The `ai.research` surface.** `Research` exposes `search`, `get`,
  `citations` and `library` under `tools::NAMESPACE`, with budget envelopes
  estimated at four bytes per token. `tools::declare` registers them on the
  `automata-bridge`, and `mcp` projects the same schema table for external MCP
  clients.
- **Shared transport.** `NetFetcher` uses the `automata-net` client with its
  host policy, SSRF check, response cap and redaction, and requests only the
  three source hosts over `GET`.

## Example

```rust
use automata_research::{Identifier, Work};

let id = Identifier::parse("https://doi.org/10.1145/2461912.2461949")?;
assert_eq!(id.canonical(), "doi:10.1145/2461912.2461949");

let work = Work {
    id: id.canonical(),
    title: "Example paper".to_owned(),
    authors: vec!["Ada Lovelace".to_owned()],
    year: Some(2024),
    ..Work::default()
};
assert!(work.citation().contains("doi:10.1145/2461912.2461949"));

Ok::<(), Box<dyn std::error::Error>>(())
```

The example is compiled as a documentation test during validation and makes no
network request. Live lookups construct `Research::open` with a network mode
from `automata-net`; `Research::declared` builds a surface in offline mode.

## Feature flags and platform notes

No feature flags are defined. The crate makes network requests only through
`automata-net` and has no other platform-specific requirements.

## MSRV

Rust 1.100, edition 2024.

## Documentation

- API reference: [docs.rs/automata-research](https://docs.rs/automata-research)
- Repository: [Automata-Harness/automata-base](https://github.com/Automata-Harness/automata-base)
- Umbrella docs: [automata/docs](https://github.com/Automata-Harness/automata/tree/dev/docs)
- Client protocol: [docs/protocol.md](../../docs/protocol.md)
- Permissions and network policy: [docs/permissions.md](../../docs/permissions.md)

## Contributing

Use Angular commit messages with a DCO `Signed-off-by:` trailer, open PRs
against `dev`, and run `bash scripts/ci/gates.sh` before review. See
[CONTRIBUTING.md](../../CONTRIBUTING.md).

## Security

Report vulnerabilities through the process in [SECURITY.md](../../SECURITY.md).
Do not open a public issue for an exploitable defect.

## License

Licensed under MIT OR Apache-2.0. See [LICENSE-MIT](../../LICENSE-MIT) and
[LICENSE-APACHE](../../LICENSE-APACHE).
