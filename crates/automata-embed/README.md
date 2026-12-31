# automata-embed

Pinned local embeddings and their cache.

[![crates.io](https://img.shields.io/crates/v/automata-embed.svg)](https://crates.io/crates/automata-embed)
[![docs.rs](https://img.shields.io/docsrs/automata-embed)](https://docs.rs/automata-embed)
[![CI](https://github.com/Automata-Harness/automata-base/actions/workflows/ci.yml/badge.svg?branch=dev)](https://github.com/Automata-Harness/automata-base/actions/workflows/ci.yml)
[![License](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue.svg)](../../LICENSE-MIT)
[![MSRV](https://img.shields.io/badge/MSRV-1.100-blue.svg)](../../Cargo.toml)

## Status

Pre-1.0 (`0.x`). The API may change between minor releases while the workspace
is stabilized. This crate is part of the crates.io publication set of
[`automata-base`](../../README.md); see the [umbrella architecture
docs](../../../automata/docs/architecture.md) for the surrounding system.

## Install

```sh
cargo add automata-embed
```

## What it does

`automata-embed` provides a deterministic local embedding model and a cache
that cannot silently return a vector for the wrong text or model.

- `model` defines `LocalEmbedder`, a feature-hashing model over tokens and
  character trigrams with L2 normalization, pinned by `LOCAL_MODEL_ID`,
  `LOCAL_MODEL_VERSION` and `LOCAL_DIMENSIONS`. It reads no network, holds no
  state, and produces the same vector bit for bit for the same text.
- `cache` provides `EmbeddingCache`, keyed by content and model identity. A
  hit compares the stored content, so a hash collision is a miss rather than a
  wrong answer; a path is never part of the key. `switch_model` drops vectors
  of another model and reports how many were removed.
- `error` defines the typed `EmbedError` refusals.

Eviction order is a counter and the cache map is ordered, so replaying the same
calls produces the same cache byte for byte.

## Example

```rust
use automata_embed::{EmbeddingCache, LocalEmbedder};

fn main() -> Result<(), automata_embed::EmbedError> {
    let embedder = LocalEmbedder::pinned();
    let mut cache = EmbeddingCache::new(256)?;
    let embedding = embedder.embed("the parser rejects tabs")?;
    cache.insert("the parser rejects tabs", embedding.clone())?;
    let hit = cache.get(embedder.model(), "the parser rejects tabs");
    assert_eq!(hit, Some(embedding));
    Ok(())
}
```

## Features and platform notes

No optional Cargo features are defined; the crate builds its default feature
set. The minimum supported Rust version is 1.100. The crate performs no network
or filesystem access and has no platform-specific code.

## Documentation

- API reference: <https://docs.rs/automata-embed>
- Repository: <https://github.com/Automata-Harness/automata-base>
- Workspace README: [../../README.md](../../README.md)
- Umbrella architecture: [../../../automata/docs/architecture.md](../../../automata/docs/architecture.md)
- Umbrella budgets and providers: [../../../automata/docs/budgets.md](../../../automata/docs/budgets.md)

## License

Licensed under MIT OR Apache-2.0. See [LICENSE-MIT](../../LICENSE-MIT) and
[LICENSE-APACHE](../../LICENSE-APACHE).

## Contributing and security

Contributions use Angular commit messages with a DCO `Signed-off-by:` trailer
and target `dev`; see [CONTRIBUTING.md](../../CONTRIBUTING.md). Report
vulnerabilities privately as described in [SECURITY.md](../../SECURITY.md) and
review the security claims in [docs/security.md](../../docs/security.md).
