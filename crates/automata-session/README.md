# automata-session

Session state as a projection, and resume.

[![crates.io](https://img.shields.io/crates/v/automata-session.svg)](https://crates.io/crates/automata-session)
[![docs.rs](https://img.shields.io/docsrs/automata-session)](https://docs.rs/automata-session)
[![CI](https://github.com/Automata-Harness/automata-base/actions/workflows/ci.yml/badge.svg?branch=dev)](https://github.com/Automata-Harness/automata-base/actions/workflows/ci.yml)
[![License: MIT OR Apache-2.0](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue.svg)](#license)
[![MSRV: 1.100](https://img.shields.io/badge/MSRV-1.100-blue.svg)](#msrv-and-platform)

## Status

Version 0.x, pre-1.0. The crate is published to crates.io and part of the
[Automata harness](https://github.com/Automata-Harness/automata). The API may
change before 1.0.

## Install

```sh
cargo add automata-session
```

## What it does

A session outlives the process working on it. `automata-session` treats session
state as a fold over the append-only event log in the event store: resume reads
a session's log and rebuilds the transcript, budget, summary and continuation
cursor, and append writes the next fact to the same log only when the log still
ends at the folded position.

Folding takes no clock, opens no socket and calls no model, so a resume is not a
re-run. What cannot be rebuilt is named: `Namespace` reports whether the
kernel snapshot is on disk, and `Notice` records a lost namespace or a call a
dead process started but never finished. The crate also provides session memory
scopes, a session search index, terminal registry types and a transcript entry
model.

## Example

```rust
use automata_core::SessionId;
use automata_events::{Actor, EventDraft, Payload, Timestamp};
use automata_session::Session;
use automata_store::Store;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let session = SessionId::parse("sess_0000000000000000000000000a")?;
    let mut store = Store::open_in_memory()?;
    let created = EventDraft::new(
        Timestamp::from_millis(1_700_000_000_000),
        Actor::User,
        Payload::SessionCreated {
            session,
            title: String::from("first light"),
        },
    );
    let receipt = store.append(&created)?;

    // No directory: an in-memory log has no file, so the namespace beside it is
    // reported as lost rather than silently assumed.
    let resumed = Session::resume_open(store, "/nonexistent", session)?;
    assert_eq!(resumed.cursor(), receipt.seq);
    assert!(resumed.transcript().is_empty());
    assert_eq!(resumed.notices().len(), 1, "the namespace is named as lost");
    Ok(())
}
```

## MSRV and platform

- Minimum supported Rust version: 1.100 (edition 2024).
- No Cargo feature flags are defined; docs.rs builds with `all-features`.
- No OS-specific code paths; the crate uses only portability-safe dependencies.

## Documentation

- API reference: <https://docs.rs/automata-session>
- Repository: <https://github.com/Automata-Harness/automata-base>
- Terminal model: [docs/terminal-state-machine.md](../../docs/terminal-state-machine.md)
- Client protocol: [docs/protocol.md](../../docs/protocol.md)
- Umbrella session search: <https://github.com/Automata-Harness/automata/blob/dev/docs/session-search.md>

## Contributing and security

Angular commits with a DCO `Signed-off-by:` trailer, PRs against `dev`, and
the repository gates are described in [CONTRIBUTING.md](../../CONTRIBUTING.md).
Report vulnerabilities privately as described in [SECURITY.md](../../SECURITY.md);
do not open a public issue for an exploitable defect.

## License

Licensed under MIT OR Apache-2.0. See [LICENSE-MIT](../../LICENSE-MIT) and
[LICENSE-APACHE](../../LICENSE-APACHE).
