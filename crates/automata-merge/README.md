# automata-merge

The merge queue and its conflict handling.

[![crates.io](https://img.shields.io/crates/v/automata-merge.svg)](https://crates.io/crates/automata-merge)
[![docs.rs](https://img.shields.io/docsrs/automata-merge)](https://docs.rs/automata-merge)
[![CI](https://github.com/Automata-Harness/automata-base/actions/workflows/ci.yml/badge.svg?branch=dev)](https://github.com/Automata-Harness/automata-base/actions/workflows/ci.yml)
[![license](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue.svg)](../../LICENSE-MIT)
[![MSRV](https://img.shields.io/badge/MSRV-1.100-blue.svg)](Cargo.toml)

## Status

`0.x`. Pre-1.0, so the public API may change between minor releases. This crate
is part of the published `automata-base` workspace; see the
[automata-base README](../../README.md) and the
[umbrella Automata repository](../../../automata/README.md).

## Install

```sh
cargo add automata-merge
```

## What it does

`automata-merge` decides the part of landing work that is a function rather
than a model call. A `Queue` holds reviewed `Candidate` commits with their
dependencies and focused gates. `Queue::drain` computes the dependency order,
syncs ready lanes, lands one change at a time through a `Lander`, runs the
shared gate on the integrated tree, and records a completion or reopens the
work when the gate is red.

The crate also owns the conflict policy: mechanical paths have a regeneration
rule, semantic conflicts are escalated rather than silently resolved, and a
destructive resolution is sent to a human. It never pushes, force-pushes,
rebases or resets. Gate exit codes follow the project contract: `0` green,
`1` violation, `2` could not run, and a skip is not a pass.

## Example

```rust
use automata_merge::{Candidate, ConflictPolicy, Gate, LaneName, Queue};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let candidate = Candidate::new(
        LaneName::new("A6.9")?,
        "Merge queue, gates, conflict handling",
        "0123456789abcdef0123456789abcdef01234567",
    )?
    .with_focused([Gate::new("true")]);

    let queue = Queue::of(
        [candidate],
        [Gate::labelled("offline", "true")],
        ConflictPolicy::merge(),
    )?;

    assert_eq!(queue.shared().len(), 1);
    Ok(())
}
```

## Features, MSRV and platforms

No optional Cargo features. Minimum supported Rust version: 1.100 (edition
2024). The crate spawns gate processes and has no platform-specific code of
its own.

## Documentation

- API reference: <https://docs.rs/automata-merge>
- Repository: <https://github.com/Automata-Harness/automata-base>
- Coordinator runbook: [docs/runbook-coordinator.md](../../docs/runbook-coordinator.md)
- Workspace overview: [README.md](../../README.md)
- Umbrella documentation: [architecture](../../../automata/docs/architecture.md)

## Contributing and security

See [CONTRIBUTING.md](../../CONTRIBUTING.md) for the Angular commit format,
DCO sign-off and gates, and [SECURITY.md](../../SECURITY.md) for private
vulnerability reporting.

## License

Licensed under MIT OR Apache-2.0. See [LICENSE-MIT](../../LICENSE-MIT) and
[LICENSE-APACHE](../../LICENSE-APACHE).
