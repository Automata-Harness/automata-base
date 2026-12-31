# automata-budget

Work credits: reserve, settle, refund.

[![crates.io](https://img.shields.io/crates/v/automata-budget.svg)](https://crates.io/crates/automata-budget)
[![docs.rs](https://img.shields.io/docsrs/automata-budget.svg)](https://docs.rs/automata-budget)
[![CI](https://github.com/Automata-Harness/automata-base/actions/workflows/ci.yml/badge.svg)](https://github.com/Automata-Harness/automata-base/actions/workflows/ci.yml)
[![License: MIT OR Apache-2.0](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue.svg)](../../LICENSE-MIT)
[![MSRV 1.100](https://img.shields.io/badge/MSRV-1.100-blue.svg)](https://github.com/Automata-Harness/automata-base)

## Status

Published `0.x` crate. The API is pre-1.0 and may change in minor releases until
`1.0`. See the [automata-base README](../../README.md) and the
[Automata umbrella](https://github.com/Automata-Harness/automata).

## Install

```sh
cargo add automata-budget
```

## What it does

This crate is the admission decision behind budgeted runs. `automata-store`
records what was set aside and what was spent; `automata-budget` answers whether
a run may start and with how much, so a pool cannot overspend under concurrency.

Four rules define the ledger:

1. A reservation is a ceiling, not a debit. `Ledger::reserve` holds the worst
   case before dispatch, `Ledger::settle` charges the measured usage and returns
   the remainder, and `Ledger::release` returns everything.
2. A reservation is all-or-nothing. A refusal leaves the pool unchanged.
3. Arithmetic is integer-only. Weights and weighted tokens are `u64`; credits
   are derived by integer division.
4. An overrun is recorded, not capped or refused. The spend is charged in full
   and the deficit is reported.

The public modules are `weights` (per-token-class weights and weighted usage),
`attribution` (who reserved and spent), `ledger` (the pool and its reservation
lifecycle), `price` (money cost when a model carries a price), and `error`
(typed refusals with stable codes).

## Example

```rust
use automata_budget::{Attribution, Ledger, Usage};
use automata_core::SessionId;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let ledger = Ledger::with_defaults();
    let whole_pool = ledger.snapshot().capacity;
    let session = SessionId::parse("sess_0000000000000000000000000a")?;
    let who = Attribution::new(session, "implementer")?;

    // The worst case, reserved before anything is dispatched.
    let reservation = ledger.reserve(who, 100_000)?;

    // What the provider measured: 6k fresh input at weight 4, 1k output at 12.
    let usage = Usage {
        input: 6_000,
        output: 1_000,
        ..Usage::default()
    };
    let settlement = ledger.settle(reservation, usage)?;
    assert_eq!(settlement.actual, 24_000 + 12_000);
    assert_eq!(settlement.returned, 100_000 - 36_000);

    // The remainder went back to the pool, not into a second allowance.
    assert_eq!(ledger.snapshot().available, whole_pool - 36_000);
    Ok(())
}
```

## Feature flags and MSRV

This crate defines no optional feature flags. `[package.metadata.docs.rs]` builds
with `all-features = true`.

The minimum supported Rust version is `1.100` (Rust edition 2024). The crate is
platform-independent.

## Documentation

- [API documentation](https://docs.rs/automata-budget)
- [Repository](https://github.com/Automata-Harness/automata-base)
- [automata-base README](../../README.md)
- [Error codes](../../docs/errors.md)
- [Umbrella architecture](https://github.com/Automata-Harness/automata/blob/dev/docs/architecture.md)
- [Umbrella budgets](https://github.com/Automata-Harness/automata/blob/dev/docs/budgets.md)

## Contributing and security

See [CONTRIBUTING.md](../../CONTRIBUTING.md). Use Angular commit messages with a
DCO `Signed-off-by:` trailer, and open pull requests against `dev`.

Report vulnerabilities through the process in [SECURITY.md](../../SECURITY.md);
do not open a public issue for an exploitable defect.

## License

Licensed under MIT OR Apache-2.0. See [LICENSE-MIT](../../LICENSE-MIT) and
[LICENSE-APACHE](../../LICENSE-APACHE).
