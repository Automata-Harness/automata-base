# automata-policy

Policies: the rung ladder before any model is asked.

[![crates.io](https://img.shields.io/crates/v/automata-policy.svg)](https://crates.io/crates/automata-policy)
[![docs.rs](https://img.shields.io/docsrs/automata-policy)](https://docs.rs/automata-policy)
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
cargo add automata-policy
```

## What it does

`automata-policy` encodes the rule that a decision a function can compute is
never given to a model. It models a five-rung decision ladder in ascending
order:

1. rule or lookup, answering `Outcome::Determined` or `Outcome::Rejected`;
2. algorithm, answering a determined action or a rejection;
3. deterministic heuristic, answering a determined action;
4. model proposal, typed and validated, answering `Outcome::NeedsLlm`;
5. human decision, answering `Outcome::NeedsHuman`.

A `PolicySet` files policies by the `Rung` they claim, walks the rungs in
order and stops at the first answer that is not `Outcome::Undecided`. A rung
that declines costs nothing, so adding a rule cannot change what a higher rung
decides.

The crate is deterministic by construction: it has no clock, socket, filesystem
or randomness, and a decision is a pure function of a `Context` and an
`Event`. A unique identifier such as `RequestId` arrives as an argument. A
rung either determines an action for the caller to write, or hands a
`DecisionRequest` to the model; a `DecisionRequest` carries a mandatory
default action so an unavailable model is a decision rather than a deadlock.

Public building blocks include `ActionName`, `ActionSpec`, `Target`,
`AllowedActions`, `Tag`, `Event`, `Check`, `Rule`, `When`, `RuleThen`,
`Policy`, `PolicySet`, `FnPolicy`, `ModelRung`, `HumanRung`, `Outcome`,
`Ruling`, `Reason`, `Question`, `DecisionRequest`, `RequestBuilder`,
`Constraint`, `Evidence`, `Budget`, `Permissions`, `State` and `Context`.

## Example

```rust
use automata_policy::{
    ActionName, ActionSpec, Context, Event, PolicySet, Rule, RuleThen, Tag, Target, When,
};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let spec = ActionSpec::new(ActionName::parse("tool.read")?);
    let rule = Rule::new(
        "reads are always allowed",
        When::Kind(Tag::parse("tool.requested")?),
        RuleThen::Determine(spec.act(Target::parse("crates/automata-core")?)),
    );
    let ladder = PolicySet::new().with(rule);

    let event = Event::new(Tag::parse("tool.requested")?);
    assert!(!ladder.decide(&Context::default(), &event).is_undecided());
    Ok(())
}
```

## Features, MSRV and platforms

No optional Cargo features. Minimum supported Rust version: 1.100 (edition
2024). The crate is pure Rust with no platform-specific code.

## Documentation

- API reference: <https://docs.rs/automata-policy>
- Repository: <https://github.com/Automata-Harness/automata-base>
- Permission layers and related policy: [docs/permissions.md](../../docs/permissions.md)
- Loop design notes: [docs/design/loop.md](../../docs/design/loop.md)
- Workspace overview: [README.md](../../README.md)
- Umbrella documentation: [architecture](../../../automata/docs/architecture.md)

## Contributing and security

See [CONTRIBUTING.md](../../CONTRIBUTING.md) for the Angular commit format,
DCO sign-off and gates, and [SECURITY.md](../../SECURITY.md) for private
vulnerability reporting.

## License

Licensed under MIT OR Apache-2.0. See [LICENSE-MIT](../../LICENSE-MIT) and
[LICENSE-APACHE](../../LICENSE-APACHE).
