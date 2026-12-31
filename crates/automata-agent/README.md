# automata-agent

The turn loop: stream, tools, cancel, retry.

[![crates.io](https://img.shields.io/crates/v/automata-agent.svg)](https://crates.io/crates/automata-agent)
[![docs.rs](https://img.shields.io/docsrs/automata-agent.svg)](https://docs.rs/automata-agent)
[![CI](https://github.com/Automata-Harness/automata-base/actions/workflows/ci.yml/badge.svg?branch=dev)](https://github.com/Automata-Harness/automata-base/actions/workflows/ci.yml)
[![License: MIT OR Apache-2.0](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue.svg)](../../LICENSE-MIT)
[![MSRV 1.100](https://img.shields.io/badge/MSRV-1.100-blue.svg)](#msrv)

## Status

0.x (pre-1.0). The public API is unstable and may change in a minor release.
This crate is part of the `automata-base` workspace and the crates.io
publication set for the [Automata](../../../automata/README.md) project.

## Install

```sh
cargo add automata-agent
```

## What it does

`automata-agent` makes one agent run happen. It compiles the request with
`automata-context`, streams the turn through `automata-provider`, dispatches
the tool calls the model asked for, settles the budget at what the provider
measured, and stops on a bound with a typed reason. A run is bounded by
`Limits::turns` and a retry by `RetryPolicy::attempts`.

Every side effect is a seam: the model is a `automata_provider::Provider`, the
money is an `automata_budget::Ledger`, the context is an
`automata_context::Compiler`, the tools are `Tools`, time arrives through
`Clock`, waiting through `Waiter`, cancellation through `Cancel`, and
visible output through `Sink`. The crate reads no clock directly, draws no
random number and opens no socket.

The properties it keeps are: cancellation reaches the loop before the next frame
and aborts the tool call in flight, retries reserve budget before reaching the
provider, no loop is unbounded, and a replay over the same conversation,
provider recording and seed produces the same run record. Run records carry
budget settlements and compaction boundaries for storage by `automata-store`.

## Example

The example also depends on `automata-budget`, `automata-core` and
`automata-provider` for the ledger, session identifier and scripted provider
types:

```rust
use automata_agent::{Agent, FakeClock};
use automata_budget::{Attribution, Ledger, PoolConfig};
use automata_core::SessionId;
use automata_provider::{
    Capability, CapabilityTable, CompatibleProvider, Conversation, ScriptedTransport,
};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let body = concat!(
        "data: {\"choices\":[{\"delta\":{\"content\":\"hello\"}}]}\n\n",
        "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n",
        "data: [DONE]\n\n",
    );
    let provider = CompatibleProvider::new(
        ScriptedTransport::once(body),
        "https://example/v1",
        CapabilityTable::new().with("model", Capability::reference()),
    );
    let ledger = Ledger::new(PoolConfig::new(4, 100_000)?);
    let clock = FakeClock::zero();
    let who = Attribution::new(
        SessionId::parse("sess_0000000000000000000000000a")?,
        "implementer",
    )?;

    let agent = Agent::new(&provider, &ledger, &clock, who, "model");
    let mut conversation = Conversation::new();
    conversation.user("say hello");
    let run = agent.run(&mut conversation)?;

    assert_eq!(run.text(), "hello");
    assert!(run.stop().is_answer());
    assert_eq!(run.turn_count(), 1);
    Ok(())
}
```

## Features and platform notes

This crate declares no Cargo features. It contains no network, filesystem or
process implementation; the provider and tool seams provide those. It is
suitable for any platform with the Rust standard library.

## MSRV

The minimum supported Rust version is 1.100 (edition 2024).

## Documentation

- API reference: [docs.rs/automata-agent](https://docs.rs/automata-agent)
- Repository: [Automata-Harness/automata-base](https://github.com/Automata-Harness/automata-base)
- Workspace README: [automata-base](../../README.md)
- Umbrella docs: [architecture](../../../automata/docs/architecture.md),
  [providers](../../../automata/docs/providers.md),
  [protocol](../../../automata/docs/protocol.md)
- Reference in this repository: [protocol](../../docs/protocol.md),
  [providers](../../docs/providers.md), [errors](../../docs/errors.md)
- Umbrella reference: [budgets](../../../automata/docs/budgets.md)

## License

Licensed under MIT OR Apache-2.0. See [LICENSE-MIT](../../LICENSE-MIT) and
[LICENSE-APACHE](../../LICENSE-APACHE).

## Contributing and security

Contributions follow [CONTRIBUTING.md](../../CONTRIBUTING.md) and
[GOVERNANCE.md](../../GOVERNANCE.md). Report vulnerabilities through
[SECURITY.md](../../SECURITY.md); do not open a public issue for an
exploitable defect.
