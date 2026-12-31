# automata-index

Discovery, watching and incremental indexing.

[![crates.io](https://img.shields.io/crates/v/automata-index)](https://crates.io/crates/automata-index) [![docs.rs](https://img.shields.io/docsrs/automata-index)](https://docs.rs/automata-index) [![CI](https://github.com/Automata-Harness/automata-base/actions/workflows/ci.yml/badge.svg)](https://github.com/Automata-Harness/automata-base/actions/workflows/ci.yml) [![License: MIT OR Apache-2.0](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue.svg)](https://github.com/Automata-Harness/automata-base#license) [![MSRV](https://img.shields.io/badge/MSRV-1.100-blue.svg)](https://github.com/Automata-Harness/automata-base/blob/dev/Cargo.toml)

## Status

`0.x` (currently `0.1.0`): APIs may change before 1.0. This crate is part of the 65-crate `automata-base` crates.io publication set. `dev` is the default integration branch and `main` is release-only; see the [umbrella repository](https://github.com/Automata-Harness/automata). GitHub Actions workflows are currently disabled; run the local gates.

## Install

```sh
cargo add automata-index
```

The discovery, watcher and indexer APIs take a project registry from `automata-workspace`; add that crate directly when constructing a `Registry` in your own code:

```sh
cargo add automata-index automata-workspace
```

## What it does

This crate keeps the code graph within a bounded delay of the source tree. It does three things:

1. **Discovery** walks every project root with the `ignore` crate, honouring `.gitignore`, `.ignore` and `.git/info/exclude` as ripgrep does, plus workspace ignore patterns, binary detection, a size cap and the registry's nested-project ownership rule.
2. **Hashing** hashes file bytes with `blake3` and compares against the previous pass. An unchanged file costs one read and no parse; a watcher event is only a hint, and the hash is the fact.
3. **Incremental invalidation** re-parses changed files, writes their rows, marks importing files stale instead of re-parsing them, and prunes deleted files while marking claims on removed symbols orphaned.

Parsing goes through the `Extractor` seam, with `OutlineExtractor` as the production implementation over `automata-extract`. Writing goes through `GraphSink`, implemented for `automata_graph::Graph` as `write` plus `prune_file`. Cross-file resolution is intentionally absent here: unresolved names are recorded for the reader, never guessed.

Nothing polls. `Watcher` uses `notify` with `notify-debouncer-full` and a bounded `Coalescer`; callers wait with `Watcher::next_batch` and a deadline. `IndexState` is the indexer's disposable memory of file hashes, symbol keys, imports and stale files, and can be restored across restarts with `Indexer::restore`.

## Example

This example is `no_run` because it loads a workspace manifest (`.automata/projects.toml`) and walks real files on disk.

```rust no_run
use automata_index::{Discovery, DiscoverySettings};
use automata_workspace::Registry;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let registry = Registry::load(std::path::Path::new("."))?;
    let discovery = Discovery::new(&registry, DiscoverySettings::default());
    for file in discovery.discover()?.files {
        println!("{}:{}", file.key, file.language);
    }
    Ok(())
}
```

## Feature flags and platform notes

No optional Cargo features are declared. MSRV is Rust 1.100 (edition 2024).

`Watcher` uses the `notify` platform backend (inotify on Linux, FSEvents on macOS, `ReadDirectoryChangesW` on Windows). A platform limitation applies: a file created inside a directory created in the same instant can be missed by the recursive watch, and the next full pass discovers it. A dropped batch is recovered by hash on the next pass or by a full pass.

## Documentation

- API reference: [docs.rs/automata-index](https://docs.rs/automata-index)
- Source repository: [Automata-Harness/automata-base](https://github.com/Automata-Harness/automata-base)
- Local docs: [Rust lint policy](../../docs/clippy.md)
- Umbrella docs: [architecture](https://github.com/Automata-Harness/automata/blob/dev/docs/architecture.md), [Automata repository](https://github.com/Automata-Harness/automata)

## Contributing and security

Use Angular commit messages with a DCO `Signed-off-by:` trailer (`git commit -s`), and open PRs against `dev`. See [CONTRIBUTING.md](../../CONTRIBUTING.md). Install hooks with `bash scripts/install-hooks.sh`, and run the local gates with `bash scripts/ci/gates.sh`; a missing tool is exit 2, never green.

Report vulnerabilities through [SECURITY.md](../../SECURITY.md); do not open a public issue for an exploitable defect. Security design notes are in [docs/security.md](../../docs/security.md).

## License

Licensed under MIT OR Apache-2.0. See [LICENSE-MIT](../../LICENSE-MIT) and [LICENSE-APACHE](../../LICENSE-APACHE).
