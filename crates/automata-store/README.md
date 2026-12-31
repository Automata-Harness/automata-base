# automata-store

The append-only event store, projections and replay.

[![Crates.io](https://img.shields.io/crates/v/automata-store.svg)](https://crates.io/crates/automata-store)
[![docs.rs](https://docs.rs/automata-store/badge.svg)](https://docs.rs/automata-store)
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
cargo add automata-store
```

This is a library crate and installs no binaries.

## What it does

The harness keeps one append-only event log per session and treats it as the
only source of truth. User messages, model calls, tool calls, plan mutations,
state transitions, budget reservations and approvals are rows in that log;
views such as the terminal UI, cost reports and audit trails are folds over it.

This crate owns the writing side. The event vocabulary lives in
`automata-events`, and the store guarantees four properties:

- **Append-only.** SQLite triggers refuse `UPDATE` and `DELETE` on the log.
- **Idempotent.** Repeating a draft with an idempotency key already in the log
  writes nothing and returns the position of the original append.
- **Atomic.** An append is one transaction; a killed process leaves no partial
  event.
- **Deterministic.** `Store::replay` folds the log with no clock, randomness,
  socket or model, so the same log yields the same projections twice.

The main types are `Store`, `AppendReceipt`, `LogIdentity`, `Projections`,
`StoreError` and `ProjectionError`. The crate also provides canonical
fingerprinting through `Canonical` and `Fingerprint`.

## Example

Add `automata-core` and `automata-events` alongside this crate for the shared
identifiers and event vocabulary:

```rust
use automata_core::SessionId;
use automata_events::{Actor, EventDraft, Payload, Timestamp};
use automata_store::Store;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut store = Store::open_in_memory()?;
    let session = SessionId::parse("sess_0000000000000000000000000a")?;
    let created = EventDraft::new(
        Timestamp::from_millis(1_700_000_000_000),
        Actor::User,
        Payload::SessionCreated {
            session,
            title: String::from("first light"),
        },
    );
    let receipt = store.append(&created)?;
    assert_eq!(receipt.seq.get(), 1);
    assert!(!receipt.duplicate);

    let projections = store.replay()?;
    assert_eq!(projections.sessions.len(), 1);
    assert_eq!(projections.head(), Some(receipt.seq));
    Ok(())
}
```

## Features and platform notes

This crate declares no Cargo features. SQLite is provided by the bundled
`rusqlite` dependency, so no system SQLite installation is required. The
crate uses WAL journaling and `synchronous = FULL` for the on-disk log.

MSRV: Rust 1.100 (edition 2024).

## Documentation

- API reference: <https://docs.rs/automata-store>
- Source repository: <https://github.com/Automata-Harness/automata-base>
- Workspace README: [../../README.md](../../README.md)
- Umbrella architecture: [Architecture](../../../automata/docs/architecture.md)
- Client protocol: [docs/protocol.md](../../docs/protocol.md)
- Error catalog: [docs/errors.md](../../docs/errors.md)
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
