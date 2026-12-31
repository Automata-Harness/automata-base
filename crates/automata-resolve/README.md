# automata-resolve

Name resolution, confidence and ambiguity.

[![crates.io](https://img.shields.io/crates/v/automata-resolve.svg)](https://crates.io/crates/automata-resolve)
[![docs.rs](https://docs.rs/automata-resolve/badge.svg)](https://docs.rs/automata-resolve)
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
cargo add automata-resolve automata-graph
```

`automata-resolve` is added directly; `automata-graph` is added alongside it
because the resolver takes graph types such as `ProjectKey`, `Range` and
`EdgeKind` as its input.

## What it does

`automata-resolve` turns raw references from the approximate tier into graph
edges under one rule: a guess never masquerades as a fact.

- **Confidence only moves down.** The crate holds only
  `automata_graph::ApproximateConfidence`, which has no `exact` variant. Every
  resolution is capped by its producer's ceiling and combined with
  `confidence::meet`, so no rule can raise a claim.
- **Declared dependencies only.** Cross-project resolution follows a declared
  dependency collected in `Declared`; a bare name match across undeclared
  projects never resolves.
- **Ambiguity is recorded.** More than one candidate produces
  `Resolution::Ambiguous` with the candidate list and no edge, rather than an
  arbitrary pick.
- **Deterministic output.** Collections are ordered maps and sorted vectors;
  `Resolved::sort` defines the canonical order.
- **Data in, edges out.** `Definition`, `Reference`, `Declared` and `Imports`
  arrive as values, so the crate depends on core, graph and errors only.
  `merge()` reconciles precise and approximate definitions, keeping an
  approximate one only where no precise definition covers it.

The crate does not read package versions, does not answer reverse-dependency
staleness, and does not write to the graph: it produces `automata_graph::Edge`
values for the caller to store.

## Example

```rust
use automata_graph::{EdgeKind, ProjectKey, Range, SymbolKind};
use automata_resolve::{Declared, Definition, Imports, Reference, Resolver, Scope, Table};

let core = ProjectKey::parse("core")?;
let caller = Definition::new(
    &core,
    "src/a.rs#run",
    "run",
    SymbolKind::Function,
    "src/a.rs",
    Range::point(0, 3),
)?;
let callee = Definition::new(
    &core,
    "src/a.rs#open",
    "open",
    SymbolKind::Function,
    "src/a.rs",
    Range::point(2, 3),
)?;
let target = callee.symbol_ref().clone();
let table = Table::new([caller.clone(), callee]);
let declared = Declared::default();
let imports = Imports::default();
let resolver = Resolver::new(&table, &declared, &imports);
let reference = Reference::new(caller.symbol_ref().clone(), "open", EdgeKind::Calls, "src/a.rs", 1)?;
let resolution = resolver.resolve(&reference);
assert_eq!(resolution.scope(), Some(Scope::SameFile));
assert_eq!(resolution.target(), Some(&target));

Ok::<(), Box<dyn std::error::Error>>(())
```

The example is compiled as a documentation test during validation. It resolves
a same-file call between two definitions and checks the resolved scope and
target.

## Feature flags and platform notes

No feature flags are defined. The crate is pure Rust and has no
platform-specific requirements.

## MSRV

Rust 1.100, edition 2024.

## Documentation

- API reference: [docs.rs/automata-resolve](https://docs.rs/automata-resolve)
- Repository: [Automata-Harness/automata-base](https://github.com/Automata-Harness/automata-base)
- Umbrella docs: [automata/docs](https://github.com/Automata-Harness/automata/tree/dev/docs)
- Client protocol: [docs/protocol.md](../../docs/protocol.md)
- Architecture: [docs/architecture.md](https://github.com/Automata-Harness/automata/blob/dev/docs/architecture.md)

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
