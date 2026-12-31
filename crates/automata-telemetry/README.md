# automata-telemetry

Tokens, cache, cost and interventions.

[![Crates.io](https://img.shields.io/crates/v/automata-telemetry.svg)](https://crates.io/crates/automata-telemetry)
[![docs.rs](https://docs.rs/automata-telemetry/badge.svg)](https://docs.rs/automata-telemetry)
[![CI](https://github.com/Automata-Harness/automata-base/actions/workflows/ci.yml/badge.svg?branch=dev)](https://github.com/Automata-Harness/automata-base/actions/workflows/ci.yml)
[![License: MIT OR Apache-2.0](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue.svg)](../../LICENSE-MIT)
[![MSRV: 1.100](https://img.shields.io/badge/MSRV-1.100-blue.svg)](Cargo.toml)

## Status

Pre-1.0 (0.x). The public API may change between minor releases. This crate is
part of the crates.io publication set; `dev` is the integration branch and
`main` is release-only. See the [Automata umbrella repository](../../../automata/README.md)
and the [automata-base workspace README](../../README.md).

## Install

```sh
cargo add automata-telemetry
```

This is a library crate and installs no binaries.

## What it does

This crate is a deterministic projection over a recorded event log, not a
store. Every number it produces comes from events, with no clock, socket,
filesystem or model, so a recorded session projects to the same answer on every
read. A session with no events projects to zeroes rather than an error, and an
unpaired call reports `Elapsed::Unknown` rather than a zero duration.

It folds:

- **Command telemetry** (`SessionTelemetry`): calls, finished calls, elapsed
  time and failures, counted separately for cell statements, skill invocations,
  tool calls and MCP calls.
- **Cost** (`CostReport`, `ModelSpend`, `RunSpend`): tokens and latency per
  model from model-call rows, weighted tokens per run from budget-settled rows,
  and human interventions and failures per run. `NOT_RECORDED` names the facts
  the log does not carry.
- **Context and cache** (`ContextReport`): produced, delivered and saved bytes,
  plus provider prompt-cache reads and writes per session.
- **Verdicts** (`JudgmentReport`): outcome verdicts, demoted scores with the
  prediction test, and session-end preferences.
- **MCP use** (`McpUseReport`): per-server calls, tools, bytes, elapsed time,
  downstream use and repeat queries.
- **Export** (`export::render`): the versioned document printed by
  `automata cost --json`.

## Example

Add `automata-core` and `automata-events` alongside this crate for the shared
identifiers and event vocabulary:

```rust
use automata_core::RunId;
use automata_events::{Actor, EventDraft, Payload, Timestamp};
use automata_telemetry::{CommandKind, Elapsed, SessionTelemetry};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let run = RunId::parse("run_0000000000000000000000000a")?;
    let repl = || Actor::Tool {
        tool: String::from("repl"),
    };
    let started = EventDraft::new(
        Timestamp::from_millis(1_000),
        repl(),
        Payload::ToolCallStarted {
            run,
            tool: String::from("repl"),
            arguments: String::from("{\"code\":\"1 + 1\"}"),
        },
    )
    .at(automata_events::Seq::FIRST);
    let finished = EventDraft::new(
        Timestamp::from_millis(1_250),
        repl(),
        Payload::ToolCallFinished {
            run,
            tool: String::from("repl"),
            ok: true,
            summary: String::from("2"),
        },
    )
    .at(automata_events::Seq::new(2)?);

    let telemetry = SessionTelemetry::project(&[started, finished]);
    let cell = telemetry.command(CommandKind::CellStatement);
    assert_eq!(cell.calls, 1);
    assert_eq!(cell.elapsed, Elapsed::Known(250));
    assert_eq!(telemetry.command(CommandKind::McpCall).calls, 0);
    Ok(())
}
```

## Features and platform notes

This crate declares no Cargo features. It depends on no platform-specific APIs
and has no known platform restrictions.

MSRV: Rust 1.100 (edition 2024).

## Documentation

- API reference: <https://docs.rs/automata-telemetry>
- Source repository: <https://github.com/Automata-Harness/automata-base>
- Workspace README: [../../README.md](../../README.md)
- Umbrella telemetry architecture: [Telemetry](../../../automata/docs/telemetry.md)
- Umbrella architecture: [Architecture](../../../automata/docs/architecture.md)
- Client protocol: [docs/protocol.md](../../docs/protocol.md)
- Security model: [docs/security.md](../../docs/security.md)

## Contributing

Use Angular commit messages with a DCO `Signed-off-by:` trailer
(`git commit -s`), and open pull requests against `dev`. See
[CONTRIBUTING.md](../../CONTRIBUTING.md).

## Security

Follow [SECURITY.md](../../SECURITY.md) to report vulnerabilities; do not open
a public issue for an exploitable defect.

## License

Licensed under MIT OR Apache-2.0. See [LICENSE-MIT](../../LICENSE-MIT) and
[LICENSE-APACHE](../../LICENSE-APACHE).
