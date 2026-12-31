# replen-decide

Decision requests, proposals and their validator.

[![crates.io](https://img.shields.io/crates/v/replen-decide.svg)](https://crates.io/crates/replen-decide) [![docs.rs](https://img.shields.io/docsrs/replen-decide)](https://docs.rs/replen-decide) [![CI](https://github.com/Automata-Harness/replen-base/actions/workflows/ci.yml/badge.svg)](https://github.com/Automata-Harness/replen-base/actions/workflows/ci.yml) [![License](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue.svg)](../../LICENSE-MIT) [![MSRV](https://img.shields.io/badge/MSRV-1.100-blue.svg)](../../Cargo.toml)

## Status

0.x, pre-1.0. The crate is published to crates.io and its API may change in
minor releases. It is part of the [replen-base](../../README.md) workspace
and the [Replen harness](../../../replen/README.md).

## Install

```sh
cargo add replen-decide
```

## What it does

`replen-decide` is the boundary between deterministic code and the model.
The model never mutates state. It emits a `Proposal`; the validator checks the
preconditions, policy, permissions, budget, schema and invariants; and the
runtime applies an accepted proposal as an event.

The pieces are:

- `DecisionRequest` (from `replen-policy`) is what a model is told.
- `Proposal` is the only thing a model may answer, parsed strictly.
- `Validator` checks a proposal and reports every violation, not only the
  first, so one retry can fix them all.
- `Engine` runs the cycle. `Engine::live` accepts only a `LiveSource`;
  `Engine::replay` accepts only a `Recorded`; `ProposalSource` is sealed, so a
  replay cannot call a model by construction. A missing recording returns
  `DecisionError::NotRecorded`.
- `DecisionEvent` records every step of the decision loop.

Every decision request carries a default action, so an unreachable model yields
the default rather than a deadlock.

## Example

```rust
use replen_decide::{Engine, Mode, Recorded, RetryBudget, Validator};
use replen_policy::{
    ActionName, ActionSpec, Context, Event, PolicySet, Rule, RuleThen, Tag, Target, When,
};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let spec = ActionSpec::new(ActionName::parse("tool.read")?);
    let rule = Rule::new(
        "reads are allowed",
        When::Kind(Tag::parse("tool.requested")?),
        RuleThen::Determine(spec.act(Target::parse("crates/replen-decide")?)),
    );
    let policies = PolicySet::new().with(rule);
    let validator = Validator::new();
    // A replay engine takes a recording and nothing else.
    let recording = Recorded::new();
    let engine = Engine::replay(&recording, &policies, &validator, RetryBudget::default());

    let event = Event::new(Tag::parse("tool.requested")?);
    let decision = engine.run(&Context::default(), &event)?;
    // A rule answered, so the transcript has no request, proposal or model call.
    assert_eq!(decision.events().len(), 2);
    assert!(!decision.asked_model());
    assert_eq!(engine.mode(), Mode::Replay);
    Ok(())
}
```

## Features, MSRV and platforms

No optional feature flags are defined. The crate uses edition 2024 and requires
Rust 1.100 or newer. It is pure Rust and has no platform-specific code.

## Documentation

- API reference: <https://docs.rs/replen-decide>
- Repository: <https://github.com/Automata-Harness/replen-base>
- Umbrella architecture: [docs/architecture.md](../../../replen/docs/architecture.md)
- Error reference: [docs/errors.md](../../../replen/docs/errors.md)
- Workspace overview: [README.md](../../README.md)

## License and contributing

Licensed under MIT OR Apache-2.0. See [LICENSE-MIT](../../LICENSE-MIT) and
[LICENSE-APACHE](../../LICENSE-APACHE). Contributions follow
[CONTRIBUTING.md](../../CONTRIBUTING.md). Report vulnerabilities privately as
described in [SECURITY.md](../../SECURITY.md).
