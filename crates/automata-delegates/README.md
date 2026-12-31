# automata-delegates

Child runs, their kernels and their briefs.

[![crates.io](https://img.shields.io/crates/v/automata-delegates.svg)](https://crates.io/crates/automata-delegates) [![docs.rs](https://img.shields.io/docsrs/automata-delegates)](https://docs.rs/automata-delegates) [![CI](https://github.com/Automata-Harness/automata-base/actions/workflows/ci.yml/badge.svg)](https://github.com/Automata-Harness/automata-base/actions/workflows/ci.yml) [![License](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue.svg)](../../LICENSE-MIT) [![MSRV](https://img.shields.io/badge/MSRV-1.100-blue.svg)](../../Cargo.toml)

## Status

0.x, pre-1.0. The crate is published to crates.io and its API may change in
minor releases. It is part of the [automata-base](../../README.md) workspace
and the [Automata harness](../../../automata/README.md).

## Install

```sh
cargo add automata-delegates
```

## What it does

A delegate is a child agent run with its own session, kernel, context and a
narrow brief. The parent receives a summary and a session id, never the child's
variables. This crate is the runtime half of that contract; `automata-roles`
owns the role authority it dispatches under and `automata-kernel` owns the
process group and orphan journal it reuses.

- `Brief` is what the parent hands over: task, scope, acceptance commands,
  skills and named context. It is rendered to the child's stdin below a pipe
  capacity (`BRIEF_MAX_BYTES`), and `Brief::from_task` derives it from the same
  task the implementer loop runs.
- `DelegateRuntime::admit` checks at dispatch time that the parent role admits
  `agent.spawn`; implementer and reviewer roles are refused there.
- `DelegateRuntime::start` takes the `Admitted` and `Subagent` proofs, mints
  the child's `SessionId`, records the child in a `SubagentTable` and starts a
  process in its own group.
- `ChildRun` is the handle: `cancel` signals the group, `state` moves the
  run's row, `settle` records tokens and cost, and `wait` reaps the process,
  removes the row and returns a `Handoff` or a typed failure. `RunRecord`
  carries the prompt version and fingerprint.
- `ChildSpec` wraps the kernel `SpawnSpec`, so the sandbox launcher and
  environment allowlist match a kernel process.

This crate does not sandbox the child, run the model loop or store events. A
dropped, cancelled or timed-out child is killed as a process group and removed
from the orphan journal.

## Example

```rust
use automata_delegates::{Brief, BRIEF_MAX_BYTES};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let brief = Brief::new("run the acceptance commands")?
        .with_scope(["crates/automata-delegates/"])
        .with_acceptance(["cargo test -p automata-delegates --locked"])
        .with_skills(["agent-loop"]);
    let text = brief.render()?;
    assert!(text.contains("# Task"));
    assert!(text.len() <= BRIEF_MAX_BYTES);
    Ok(())
}
```

## Features, MSRV and platforms

No optional feature flags are defined. The crate uses edition 2024 and requires
Rust 1.100 or newer. Child supervision uses Unix signals and process groups, so
it targets Unix-like platforms.

## Documentation

- API reference: <https://docs.rs/automata-delegates>
- Repository: <https://github.com/Automata-Harness/automata-base>
- Delegation guide: [docs/delegation.md](../../../automata/docs/delegation.md)
- Umbrella architecture: [docs/architecture.md](../../../automata/docs/architecture.md)
- Workspace overview: [README.md](../../README.md)

## License and contributing

Licensed under MIT or Apache-2.0. See [LICENSE-MIT](../../LICENSE-MIT) and
[LICENSE-APACHE](../../LICENSE-APACHE). Contributions follow
[CONTRIBUTING.md](../../CONTRIBUTING.md). Report vulnerabilities privately as
described in [SECURITY.md](../../SECURITY.md).
