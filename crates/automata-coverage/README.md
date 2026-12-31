# automata-coverage

Claims, semantic hashes, statuses and the lockfile.

[![crates.io](https://img.shields.io/crates/v/automata-coverage.svg)](https://crates.io/crates/automata-coverage) [![docs.rs](https://img.shields.io/docsrs/automata-coverage)](https://docs.rs/automata-coverage) [![CI](https://github.com/Automata-Harness/automata-base/actions/workflows/ci.yml/badge.svg)](https://github.com/Automata-Harness/automata-base/actions/workflows/ci.yml) [![License](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue.svg)](../../LICENSE-MIT) [![MSRV](https://img.shields.io/badge/MSRV-1.100-blue.svg)](../../Cargo.toml)

## Status

0.x, pre-1.0. The crate is published to crates.io and its API may change in
minor releases. It is part of the [automata-base](../../README.md) workspace
and the [Automata harness](../../../automata/README.md).

## Install

```sh
cargo add automata-coverage
```

## What it does

Coverage as a compiler: a vault note says which code it describes, and this
crate answers deterministically whether that claim still holds. It resolves
each claim against the code catalog, hashes what the claim names, compares the
hashes against the git-tracked lockfile and emits a status. No model, prose
similarity or timestamp is involved.

The work is split across modules:

- `hash`: canonical symbol and fence hashes (`signature`, `body`, `deps`,
  `api`) and aggregate claim fingerprints.
- `resolve`: claim resolution and the compile statuses (`fresh`,
  `stale:*`, `uncovered`, `orphaned`, `unknown`, `draft`).
- `lock`: the durable `coverage.lock.json` and reviewed fingerprints.
- `policy`, `manifest`, `gaps`, `gaps_draft`, `metrics`, `report`: target
  policy, public-API manifests, gap reports and drafts, coverage metrics and
  generated vault cards.
- `claims`: the unified claim vocabulary over `ai.covers:` and top-level
  `claims:`.

Source parsing, retrieval, graph wiring and note writing are outside this
crate. A claim with no reviewed row is `draft`; only
`Compiler::review` produces the value that records a review.

## Example

```rust
use automata_coverage::lock::Lockfile;
use automata_coverage::resolve::{Compiler, MemorySources, NoteDocument};
use automata_graph::{ProjectKey, Range, SymbolRef};
use automata_vault::{CodeSymbol, NotePath, Vocabulary};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let project = ProjectKey::parse("kernel")?;
    let id = SymbolRef::new(&project, "src/lib.rs#spawn")?;
    let symbol = CodeSymbol::new(id, "spawn", "src/lib.rs", Range::new(0, 0, 0, 18)?)?;
    let mut sources = MemorySources::new();
    sources.insert("src/lib.rs", "pub fn spawn() {}\n".to_owned());
    let compiler = Compiler::new(vec![symbol], Box::new(sources))
        .with_vocabulary(Vocabulary::new().with_projects(["kernel"]));
    let note = NoteDocument::new(
        NotePath::parse("public/spawn.md")?,
        "---\nai:\n  covers:\n    - symbol: kernel::spawn\n---\n# Spawn\n".to_owned(),
    );
    let report = compiler.compile(&[note], &Lockfile::new());
    assert_eq!(report.claims().len(), 1);
    assert_eq!(report.claims()[0].status().as_str(), "draft");
    Ok(())
}
```

## Features, MSRV and platforms

No optional feature flags are defined. The crate uses edition 2024 and requires
Rust 1.100 or newer. It is pure Rust and has no platform-specific code.

## Documentation

- API reference: <https://docs.rs/automata-coverage>
- Repository: <https://github.com/Automata-Harness/automata-base>
- Umbrella architecture: [docs/architecture.md](../../../automata/docs/architecture.md)
- Workspace overview: [README.md](../../README.md)

## License and contributing

Licensed under MIT OR Apache-2.0. See [LICENSE-MIT](../../LICENSE-MIT) and
[LICENSE-APACHE](../../LICENSE-APACHE). Contributions follow
[CONTRIBUTING.md](../../CONTRIBUTING.md). Report vulnerabilities privately as
described in [SECURITY.md](../../SECURITY.md).
