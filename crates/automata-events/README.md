# automata-events

The event vocabulary, one type per fact.

[![crates.io](https://img.shields.io/crates/v/automata-events.svg)](https://crates.io/crates/automata-events)
[![docs.rs](https://img.shields.io/docsrs/automata-events)](https://docs.rs/automata-events)
[![CI](https://github.com/Automata-Harness/automata-base/actions/workflows/ci.yml/badge.svg?branch=dev)](https://github.com/Automata-Harness/automata-base/actions/workflows/ci.yml)
[![License](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue.svg)](../../LICENSE-MIT)
[![MSRV](https://img.shields.io/badge/MSRV-1.100-blue.svg)](../../Cargo.toml)

## Status

Pre-1.0 (`0.x`). The API may change between minor releases while the workspace
is stabilized. This crate is part of the crates.io publication set of
[`automata-base`](../../README.md); see the [umbrella architecture
docs](../../../automata/docs/architecture.md) for the surrounding system.

## Install

```sh
cargo add automata-events
```

## What it does

The harness is event-sourced: every message, model call, tool call, plan
mutation, state transition, budget reservation and approval is a row in an
append-only log. State, the terminal UI, cost and the audit trail are
projections over that log. `automata-events` is the vocabulary and only the
vocabulary; it has no database, clock, filesystem or network. `automata-store`
writes rows and rebuilds projections.

- `json` is the canonical payload text encoding: sorted object members,
  integers only and one escaping rule, so the same value always produces the
  same bytes.
- `event` holds the fields of a row, `EventDraft` for the draft that becomes
  a row, and identifiers such as `Seq`, `Timestamp` and `Actor`.
- `payload` defines `Payload` with one variant per fact, the tag table, and a
  decode that keeps an unknown kind as `Payload::Unknown` with its tag and body
  byte for byte.
- `EVENT_SCHEMA` is the version of the event wire schema this build writes.

Compatibility is additive: adding a variant and tag or adding a body field
does not break a reader, while removing a field, renaming a tag or changing a
field's type requires a new major version of `EVENT_SCHEMA`.

## Example

```rust
use automata_core::SessionId;
use automata_events::{Actor, EventDraft, Payload, Timestamp};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let session = SessionId::parse("sess_0000000000000000000000000a")?;
    let draft = EventDraft::new(
        Timestamp::from_millis(1_700_000_000_000),
        Actor::User,
        Payload::SessionCreated {
            session,
            title: String::from("first light"),
        },
    );

    let body = draft.payload.body();
    assert_eq!(
        body,
        r#"{"session":"sess_0000000000000000000000000a","title":"first light"}"#
    );
    assert_eq!(Payload::decode(draft.payload.kind(), &body), Ok(draft.payload));
    Ok(())
}
```

## Features and platform notes

No optional Cargo features are defined; the crate builds its default feature
set. The minimum supported Rust version is 1.100. The crate has no
platform-specific code and performs no I/O.

## Documentation

- API reference: <https://docs.rs/automata-events>
- Protocol reference: [../../docs/protocol.md](../../docs/protocol.md)
- Repository: <https://github.com/Automata-Harness/automata-base>
- Workspace README: [../../README.md](../../README.md)
- Umbrella architecture: [../../../automata/docs/architecture.md](../../../automata/docs/architecture.md)

## License

Licensed under MIT OR Apache-2.0. See [LICENSE-MIT](../../LICENSE-MIT) and
[LICENSE-APACHE](../../LICENSE-APACHE).

## Contributing and security

Contributions use Angular commit messages with a DCO `Signed-off-by:` trailer
and target `dev`; see [CONTRIBUTING.md](../../CONTRIBUTING.md). Report
vulnerabilities privately as described in [SECURITY.md](../../SECURITY.md) and
review the security claims in [docs/security.md](../../docs/security.md).
