# automata-scheduler

[![crates.io](https://img.shields.io/crates/v/automata-scheduler.svg)](https://crates.io/crates/automata-scheduler) [![docs.rs](https://img.shields.io/docsrs/automata-scheduler.svg)](https://docs.rs/automata-scheduler) [![CI](https://github.com/Automata-Harness/automata-base/actions/workflows/ci.yml/badge.svg?branch=dev)](https://github.com/Automata-Harness/automata-base/actions/workflows/ci.yml) [![License: MIT OR Apache-2.0](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue.svg)](../../LICENSE-MIT) [![MSRV: 1.100](https://img.shields.io/badge/MSRV-1.100-blue.svg)](https://github.com/Automata-Harness/automata-base/blob/dev/Cargo.toml)

Readiness, conflicts, slots and reservations.

## Status

Pre-1.0 (`0.x`). The API may change before 1.0. This crate is part of the
crates.io publication set of [automata-base](../../README.md); `dev` is the
integration branch and `main` is release-only. See the
[umbrella project](https://github.com/Automata-Harness/automata) for overall
status and component relationships.

## Install

```sh
cargo add automata-scheduler
```

## What it does

The scheduler decides what may run now, in parallel, without overspending or
colliding. It is an algorithm, not a model: nothing here calls a provider, reads
a clock, opens a database or spawns a process; the current tick `now` is passed
in by the caller.

- Readiness comes from `automata_plan::Plan::readiness`. A `Job` is built from
  one ready item and queued by priority, age, effort class and size. Admission
  is capped at `min(max_subagents, cores)` lanes from `Limits`.
- Before admission, a job is checked against every running and selected job for
  declared scope overlap, exclusive keys and graph impact. It is also checked
  against the plan ceiling, the global budget pool and the model's rate bucket.
- An admitted job reserves from the `automata_budget::Ledger` before it is
  reported. `finish` settles the reservation against actual usage and
  `abandon` refunds the remainder.
- `ImpactIndex` is built from one bounded `automata_graph::Subgraph`. The
  scheduler never opens the graph database; if the graph is truncated, impact
  sets are treated as incomplete and conflict conservatively rather than
  assuming nothing depends on the scope.
- `Limits`, `RateTable`, `TokenBucket`, `Schedule`, `Dispatch`, `Deferral`
  and typed `Refusal`/`SchedulerError` values expose the decision and its
  reasons.

## Example

```rust
use automata_scheduler::{Limits, Priority, Scheduler};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let scheduler = Scheduler::with_default_budget(Limits::default())?;
    assert_eq!(scheduler.limits().lanes(), 4);
    assert_eq!(Priority::NORMAL.promote().value(), 1);
    Ok(())
}
```

## Features, MSRV and platforms

No optional Cargo features are defined. The crate requires Rust 1.100 or newer
(edition 2024) and is platform independent. It performs no I/O and is
deterministic for a given set of inputs, limits and tick.

## Documentation

- API reference: [docs.rs/automata-scheduler](https://docs.rs/automata-scheduler)
- Source repository: [Automata-Harness/automata-base](https://github.com/Automata-Harness/automata-base)
- Refusal codes: [docs/errors.md](../../docs/errors.md)
- Umbrella docs: [budgets](https://github.com/Automata-Harness/automata/blob/dev/docs/budgets.md),
  [architecture](https://github.com/Automata-Harness/automata/blob/dev/docs/architecture.md),
  [delegation](https://github.com/Automata-Harness/automata/blob/dev/docs/delegation.md)

## License and contributing

Licensed under MIT OR Apache-2.0. See [LICENSE-MIT](../../LICENSE-MIT) and
[LICENSE-APACHE](../../LICENSE-APACHE). Contributions follow
[CONTRIBUTING.md](../../CONTRIBUTING.md); open PRs against `dev` and sign commits
with DCO.

## Security

Report vulnerabilities privately as described in [SECURITY.md](../../SECURITY.md);
do not open a public issue for an exploitable defect.
Scheduling refuses admissions for budget, rate, scope or dependency reasons
rather than overcommitting shared resources. See
[docs/permissions.md](../../docs/permissions.md) for the policy boundary that
runs alongside it.
