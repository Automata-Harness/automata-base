# automata-graph

The derived code graph: schema, queries, labels.

[![crates.io](https://img.shields.io/crates/v/automata-graph)](https://crates.io/crates/automata-graph) [![docs.rs](https://img.shields.io/docsrs/automata-graph)](https://docs.rs/automata-graph) [![CI](https://github.com/Automata-Harness/automata-base/actions/workflows/ci.yml/badge.svg)](https://github.com/Automata-Harness/automata-base/actions/workflows/ci.yml) [![License: MIT OR Apache-2.0](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue.svg)](https://github.com/Automata-Harness/automata-base#license) [![MSRV](https://img.shields.io/badge/MSRV-1.100-blue.svg)](https://github.com/Automata-Harness/automata-base/blob/dev/Cargo.toml)

## Status

`0.x` (currently `0.1.0`): APIs may change before 1.0. This crate is part of the 65-crate `automata-base` crates.io publication set. `dev` is the default integration branch and `main` is release-only; see the [umbrella repository](https://github.com/Automata-Harness/automata). GitHub Actions workflows are currently disabled; run the local gates.

## Install

```sh
cargo add automata-graph
```

## What it does

This crate owns the workspace's derived code graph: one SQLite database at `<workspace>/<marker>/index/graph.db` holding projects, files, symbols, occurrences, edges, notes, note links, labels and coverage claims. The graph is disposable: the source tree and vault are the truth, and a schema this build cannot migrate has one legitimate answer, a rebuild.

`Graph` opens or creates the database, applies versioned migrations, writes a `Snapshot` batch atomically, prunes the rows one file contributed, records unresolved names, and provides a canonical dump and fingerprint so "logically identical" is a fact about rows rather than a byte comparison. `Edge` cannot claim `exact` confidence without a `ScipOccurrence`; approximate extractors use the labelled confidence and provenance variants, and the schema enforces the same rule.

The `queries` module answers ten bounded questions about one symbol: `definition`, `referrers`, `callers`, `callees`, `contained`, `imports`, `implementers`, `impact`, `path` and `neighbourhood`. Walks carry depth and row budgets, a truncation envelope and the weakest edge's confidence and provenance. The `api` module provides `GraphQuery` and `subgraph` for the shared filter model used by UI surfaces, and `projection` turns labels and facts into graph labels. `Graph::search_symbols` and `Graph::search_notes` use SQLite FTS5.

## Example

```rust
use automata_graph::{Graph, ProjectKey, ProjectSpec, Snapshot};

fn main() -> Result<(), automata_graph::GraphError> {
    let project = ProjectKey::parse("core")?;
    let mut batch = Snapshot::new();
    batch.project(ProjectSpec::new(project, "Core", "crates/core")?);
    let mut graph = Graph::open_in_memory()?;
    graph.write(&batch)?;
    Ok(())
}
```

## Feature flags and platform notes

No optional Cargo features are declared. MSRV is Rust 1.100 (edition 2024).

The crate uses `rusqlite` with bundled SQLite, so a C compiler is needed at build time. SQLite FTS5 must be available; graph opening fails with `GraphError::Fts5Unavailable` rather than half-migrating a database without it. A file-backed graph uses WAL so readers can answer while indexing runs. The schema is versioned independently from the event store and records a digest per migration.

## Documentation

- API reference: [docs.rs/automata-graph](https://docs.rs/automata-graph)
- Source repository: [Automata-Harness/automata-base](https://github.com/Automata-Harness/automata-base)
- Local docs: [Rust lint policy](../../docs/clippy.md)
- Umbrella docs: [architecture](https://github.com/Automata-Harness/automata/blob/dev/docs/architecture.md), [Automata repository](https://github.com/Automata-Harness/automata)

## Contributing and security

Use Angular commit messages with a DCO `Signed-off-by:` trailer (`git commit -s`), and open PRs against `dev`. See [CONTRIBUTING.md](../../CONTRIBUTING.md). Install hooks with `bash scripts/install-hooks.sh`, and run the local gates with `bash scripts/ci/gates.sh`; a missing tool is exit 2, never green.

Report vulnerabilities through [SECURITY.md](../../SECURITY.md); do not open a public issue for an exploitable defect. Security design notes are in [docs/security.md](../../docs/security.md).

## License

Licensed under MIT OR Apache-2.0. See [LICENSE-MIT](../../LICENSE-MIT) and [LICENSE-APACHE](../../LICENSE-APACHE).
