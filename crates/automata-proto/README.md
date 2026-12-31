# automata-proto

The client protocol: JSON-RPC methods and events.

[![crates.io](https://img.shields.io/crates/v/automata-proto.svg)](https://crates.io/crates/automata-proto)
[![docs.rs](https://img.shields.io/docsrs/automata-proto)](https://docs.rs/automata-proto)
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
cargo add automata-proto
```

## What it does

`automata-proto` is the single wire contract shared by the TUI, CLI, editor and
MCP clients, `ai-manager`, and web or desktop apps. It defines the JSON-RPC 2.0
messages and events, the typed method table and the server and client sides of
the connection.

- **Framing and envelopes**: `read_frame` and `write_frame` exchange one UTF-8
  line per JSON-RPC message with a size bound and no literal newline inside a
  frame. `Message`, `Request`, `Notification` and `Response` parse the
  JSON-RPC envelope strictly; unknown members are refused rather than defaulted.
- **Handshake**: `Hello`, `Welcome`, `ClientInfo`, `ServerIdentity` and
  `FeatureSet` check protocol versions symmetrically and negotiate feature
  flags as the intersection of both sides.
- **Methods and errors**: `Method` is the closed method table, `Refusal` and
  `ErrorObject` are the typed refusal shape, and `docs/errors.md` defines the
  error envelope clients branch on.
- **Events and replay**: `EventEnvelope` carries an event cursor and
  `SubscriptionFilter`; `Hub` replays from a cursor exactly once and in order
  with bounded queues.
- **Server and client**: `Hub`, `Backend`, `CallContext`, `Limits` and
  `Publisher` implement the daemon side. `Client` is the reference blocking
  client over any `BufRead` and `Write` transport.
- **App adapter, auth and archives**: the `app` module carries the
  application adapter protocol on the same frames, `Authenticator` and
  `Principal` enforce read/write/admin scopes for remote listeners, and
  `SessionArchive` supports redaction, BLAKE3 integrity, optional Ed25519
  signatures and optional AES-256-GCM encryption.

The protocol deliberately carries no model, provider, temperature or token
limit: routing belongs to the daemon so a client cannot route around the
budget. Provider details live in opaque event payloads.

## Example

```rust
use automata_proto::{Method, RequestId, Response, Value};

fn main() -> Result<(), automata_proto::Refusal> {
    let method = Method::parse("session.list")?;
    assert_eq!(method.name(), "session.list");

    let response = Response::result(RequestId::Number(1), Value::Object(Default::default()));
    assert!(response.outcome.is_ok());
    Ok(())
}
```

## Features, MSRV and platforms

No optional Cargo features. Minimum supported Rust version: 1.100 (edition
2024). The crate is pure Rust with no platform-specific code.

## Documentation

- API reference: <https://docs.rs/automata-proto>
- Repository: <https://github.com/Automata-Harness/automata-base>
- Client protocol: [docs/protocol.md](../../docs/protocol.md)
- Error envelope: [docs/errors.md](../../docs/errors.md)
- Workspace overview: [README.md](../../README.md)
- Umbrella documentation: [protocol](../../../automata/docs/protocol.md), [clients](../../../automata/docs/clients.md), [architecture](../../../automata/docs/architecture.md)

## Contributing and security

See [CONTRIBUTING.md](../../CONTRIBUTING.md) for the Angular commit format,
DCO sign-off and gates, and [SECURITY.md](../../SECURITY.md) for private
vulnerability reporting.

## License

Licensed under MIT OR Apache-2.0. See [LICENSE-MIT](../../LICENSE-MIT) and
[LICENSE-APACHE](../../LICENSE-APACHE).
