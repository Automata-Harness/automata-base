# replen-orchestrator

The transition table and the stuck detector.

[![crates.io](https://img.shields.io/crates/v/replen-orchestrator.svg)](https://crates.io/crates/replen-orchestrator)
[![docs.rs](https://img.shields.io/docsrs/replen-orchestrator)](https://docs.rs/replen-orchestrator)
[![CI](https://github.com/Automata-Harness/replen-base/actions/workflows/ci.yml/badge.svg?branch=dev)](https://github.com/Automata-Harness/replen-base/actions/workflows/ci.yml)
[![license](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue.svg)](../../LICENSE-MIT)
[![MSRV](https://img.shields.io/badge/MSRV-1.100-blue.svg)](Cargo.toml)

## Status

`0.x`. Pre-1.0, so the public API may change between minor releases. This crate
is part of the published `replen-base` workspace; see the
[replen-base README](../../README.md) and the
[umbrella Replen repository](../../../replen/README.md).

## Install

```sh
cargo add replen-orchestrator
```

The example below also names types from `replen-core` and `replen-plan`;
add them directly if your crate uses them:

```sh
cargo add replen-core replen-plan
```

## What it does

`replen-orchestrator` holds the orchestrator's policy: given a work item and
an event, which transition applies, which effects follow and which store
command must be applied. The decision is computed by functions, not by a
model; a model is asked only where no function can answer, and its answer is
validated against a closed set before use.

- `transition` is the table of state, event, guard, next state and effect, plus
  the `replen-plan` command it produces. Three transitions (merge, close,
  reopen) are sealed and cannot be extended.
- `stuck` reports a graph that cannot progress, with a reason per item.
- `decision` owns the closed decision set, request validation and record.
- `gate` stops the orchestrator from applying a person's decision on its own
  authority.
- `workflow` is the typed node and edge graph.

Every transition is pure: no clock, file, socket, environment or generator.
The crate produces `replen-plan` commands; the plan store validates and
applies them.

## Example

```rust
use replen_core::ItemId;
use replen_orchestrator::{Event, Situation, step};
use replen_plan::{BranchName, ItemState, Readiness, WorkItem, WorktreePath};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let id = ItemId::parse("item_0000000000000000000000000a")?;
    let plan = replen_core::PlanId::parse("plan_0000000000000000000000000a")?;
    let item = WorkItem::new(id, plan, "the first item");
    let event = Event::Start {
        worktree: WorktreePath::parse(format!(
            "{}/worktrees/A6.4",
            replen_core::WORKSPACE_MARKER
        ))?,
        branch: BranchName::parse("ai/dev-A6.4")?,
    };

    let situation = Situation::open(Readiness::Ready);
    let command = step(&item, &event, &situation)?;
    assert_eq!(
        replen_orchestrator::row(event.trigger(), item.state)?.to,
        ItemState::InProgress
    );
    assert!(matches!(command, replen_plan::Command::Start { .. }));
    Ok(())
}
```

## Features, MSRV and platforms

No optional Cargo features. Minimum supported Rust version: 1.100 (edition
2024). The crate is pure and has no platform-specific code.

## Documentation

- API reference: <https://docs.rs/replen-orchestrator>
- Repository: <https://github.com/Automata-Harness/replen-base>
- Coordinator runbook: [docs/runbook-coordinator.md](../../docs/runbook-coordinator.md)
- Workspace overview: [README.md](../../README.md)
- Umbrella documentation: [architecture](../../../replen/docs/architecture.md)

## Contributing and security

See [CONTRIBUTING.md](../../CONTRIBUTING.md) for the Angular commit format,
DCO sign-off and gates, and [SECURITY.md](../../SECURITY.md) for private
vulnerability reporting.

## License

Licensed under MIT OR Apache-2.0. See [LICENSE-MIT](../../LICENSE-MIT) and
[LICENSE-APACHE](../../LICENSE-APACHE).
