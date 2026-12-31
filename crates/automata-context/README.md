# automata-context

The context compiler and its section budgets.

[![crates.io](https://img.shields.io/crates/v/automata-context.svg)](https://crates.io/crates/automata-context) [![docs.rs](https://img.shields.io/docsrs/automata-context)](https://docs.rs/automata-context) [![CI](https://github.com/Automata-Harness/automata-base/actions/workflows/ci.yml/badge.svg)](https://github.com/Automata-Harness/automata-base/actions/workflows/ci.yml) [![License](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue.svg)](../../LICENSE-MIT) [![MSRV](https://img.shields.io/badge/MSRV-1.100-blue.svg)](../../Cargo.toml)

## Status

0.x, pre-1.0. The crate is published to crates.io and its API may change in
minor releases. It is part of the [automata-base](../../README.md) workspace
and the [Automata harness](../../../automata/README.md).

## Install

```sh
cargo add automata-context
```

## What it does

A model request is not one string. It is instructions, a tool surface, REPL
module prompts, a skills catalog, a plan, retrieved code and prose, activated
skill bodies, a transcript, tool results, artifacts and context parts, all
competing for one token budget. `automata-context` decides what fits, in what
order, and reports what it had to leave out.

The compiler keeps three properties:

- **The budget is exact.** `CompileReport::used` is the sum of the sections and
  matches the meter's count of `Compiled::text`.
- **Compilation is deterministic.** The same input and limits produce the same
  bytes and report: no map iteration, clock, randomness or floating point.
- **Losses are visible.** Every section has a `SectionReport`, including the
  configured and applied overflow policy and what was withheld.

Sections are ordered for prompt caching: the stable prefix, the transcript and
a volatile tail, with cache boundaries after the system message, after the last
transcript message and, when needed, at older anchors inside the transcript.
Retrieved data is indented inside `<<<DATA` ... `DATA>>>` fences so a payload
line cannot open a section header or close the fence. Compaction lives in the
`compact` module; this crate refuses a request that cannot hold its required
sections rather than truncating them.

## Example

```rust
use automata_context::{Compiler, DataBlock, Input, Limits};

fn main() -> Result<(), automata_context::ContextError> {
    let compiler = Compiler::new(Limits::default())?;
    let input = Input::new()
        .with_system("You are the implementer for P1.6.")
        .with_plan("M1 / P1.6 / context compiler")
        .with_retrieval(vec![DataBlock::new(
            "core:src/store.rs#Store::open",
            "pub fn open(path: &Path) -> Result<Store>",
        )]);

    let compiled = compiler.compile(&input)?;
    assert!(compiled.report().fits());
    assert!(compiled.text().starts_with("automata-context/2\n--- system ---"));
    Ok(())
}
```

## Features, MSRV and platforms

No optional feature flags are defined. The crate uses edition 2024 and requires
Rust 1.100 or newer. It is pure Rust and has no platform-specific code.

## Documentation

- API reference: <https://docs.rs/automata-context>
- Repository: <https://github.com/Automata-Harness/automata-base>
- Umbrella architecture: [docs/architecture.md](../../../automata/docs/architecture.md)
- Usage budgets: [docs/budgets.md](../../../automata/docs/budgets.md)
- Workspace overview: [README.md](../../README.md)

## License and contributing

Licensed under MIT OR Apache-2.0. See [LICENSE-MIT](../../LICENSE-MIT) and
[LICENSE-APACHE](../../LICENSE-APACHE). Contributions follow
[CONTRIBUTING.md](../../CONTRIBUTING.md). Report vulnerabilities privately as
described in [SECURITY.md](../../SECURITY.md).
