# automata-plan

The plan store, its schema and validation.

[![crates.io](https://img.shields.io/crates/v/automata-plan.svg)](https://crates.io/crates/automata-plan)
[![docs.rs](https://img.shields.io/docsrs/automata-plan)](https://docs.rs/automata-plan)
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
cargo add automata-plan
```

The example below also names types from `automata-core`; add it directly if
your crate uses it:

```sh
cargo add automata-core
```

## What it does

`automata-plan` is the plan store and its validator. A plan is a dependency
graph of work items with exactly four states: `open`, `in-progress`,
`in-review` and `closed`. Readiness is derived from dependencies on every
call, never stored. Validation refuses cycles, unknown dependencies, empty
acceptance lists and stale fields left by a transition bug before any work is
scheduled.

`Plan::apply` is the only way an item changes: it checks the actor, builds the
result, validates the whole plan and returns an `ItemChange` event.
`Plan::from_toml_str` reads a human-edited document and refuses invalid
content. The `tools::Tools` surface is the Plan agent's content interface
(create, update, estimate, supersede, cancel, list, show); it cannot move items
between states because it only builds `Create` and `Revise` commands.

The crate also owns the workflow graph types, estimation and export helpers. It
has no clock, socket, database or model call, and does not depend on
`automata-store` or `automata-events`.

## Example

```rust
use automata_core::{ItemId, PlanId};
use automata_plan::{
    Command, Creator, Effort, Glob, KnownSkills, ModelCriterion, Plan, PlanName, Role, Size,
    WorkItem,
};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let plan_id = PlanId::parse("plan_0000000000000000000000000a")?;
    let mut plan = Plan::new(plan_id, PlanName::parse("m6")?, 100);

    let item = WorkItem::new(
        ItemId::parse("item_0000000000000000000000000a")?,
        plan_id,
        "the first item",
    )
    .with_creator(Creator::Plan)
    .with_acceptance(["cargo test -p automata-plan --locked"])
    .with_scope([Glob::parse("crates/automata-plan/**")?])
    .with_criteria([ModelCriterion::Role])
    .with_size(Size::L)
    .with_effort(Effort::High)
    .with_reserve(10);

    let change = plan.apply(
        Command::Create {
            actor: Role::Plan,
            item,
        },
        &KnownSkills::empty(),
    )?;
    assert!(change.before.is_none());
    assert_eq!(plan.len(), 1);
    assert_eq!(plan.ready_set().len(), 1);
    Ok(())
}
```

## Features, MSRV and platforms

No optional Cargo features. Minimum supported Rust version: 1.100 (edition
2024). The crate is pure and has no platform-specific code.

## Documentation

- API reference: <https://docs.rs/automata-plan>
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
