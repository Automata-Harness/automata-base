# automata-mcp

The MCP client and server adapters.

[![crates.io](https://img.shields.io/crates/v/automata-mcp.svg)](https://crates.io/crates/automata-mcp)
[![docs.rs](https://img.shields.io/docsrs/automata-mcp)](https://docs.rs/automata-mcp)
[![CI](https://github.com/Automata-Harness/automata-base/actions/workflows/ci.yml/badge.svg?branch=dev)](https://github.com/Automata-Harness/automata-base/actions/workflows/ci.yml)
[![License: MIT OR Apache-2.0](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue.svg)](#license)
[![MSRV](https://img.shields.io/badge/MSRV-1.100-blue.svg)](#msrv-and-platform)

## Status

Pre-1.0 (`0.x`, currently `0.1.0`). The public API is unstable until `1.0`
and may change between minor releases. This crate is part of the
[automata-base](../../README.md) workspace and the
[Automata project](../../../automata/docs/architecture.md).

## Install

```sh
cargo add automata-mcp
```

## What it does

`automata-mcp` is both halves of Model Context Protocol support: a client
that discovers and calls tools on external servers, and a server adapter that
exposes Automata's own tools, resources and skills to an external client. It
speaks MCP protocol version `2025-06-18`.

- `Client` owns the handshake, request ids, response correlation, health and
  restart bound over one `Transport` trait. `StdioTransport` frames one JSON
  message per line over a sandboxed child's pipes; `HttpTransport` posts to a
  streamable HTTP endpoint through an `Exchange` implemented by `automata-net`.
- `ToolIndex` is what a model sees: server, name, description and
  destructive flag, with full input schemas reachable by `ToolIndex::schema`
  only after discovery.
- `Gate` is the permission question asked before every call. `Client::new`
  and `Server::new` both require one, `BrokerGate` adapts
  `automata-permissions`, and `DenyAll` is the default refusal.
- `ChildSpec` starts stdio servers only through `automata_sandbox::Launcher`
  with an explicit environment allowlist and a stderr artifact.
- `Credential` and `SecretBroker` resolve broker keys per request and refuse
  missing or cleartext credentials; `Secret` overwrites its buffer on drop.
- `Server`, `Server::serve` and `StreamableHttp` serve the method table over
  `Tools`, `Resources` and `Skills` provider seams.

This crate is not the schema table, the permission model or the containment
boundary. The legacy pre-2025-03-26 SSE transport and OAuth are not
implemented; see the crate API documentation for the reasons.

## Example

Check that the JSON-RPC framing and the default permission gate both behave:

```rust
use automata_mcp::{Basis, Call, Decision, DenyAll, Gate, Message};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let frame = Message::parse(r#"{"jsonrpc":"2.0","id":1,"method":"tools/list"}"#)?;
    assert_eq!(frame.method(), Some("tools/list"));

    let call = Call::new("knowledge", "recall", false);
    let verdict = DenyAll.decide(&call);
    assert_eq!(verdict.decision(), Decision::Deny);
    assert_eq!(verdict.basis(), Basis::Default);
    Ok(())
}
```

## Feature flags

This crate defines no optional feature flags.

## MSRV and platform

- Minimum supported Rust version: 1.100 (edition 2024).
- Platform: Linux. Stdio child supervision uses process groups and `/proc`
  for child observation.

## Documentation

- API reference: <https://docs.rs/automata-mcp>
- Source repository: <https://github.com/Automata-Harness/automata-base>
- REPL-MCP configuration and trust rules: [docs/extensions.md](../../docs/extensions.md)
- Permissions: [docs/permissions.md](../../docs/permissions.md)
- Security claims: [security.md](../../docs/security.md)
- Workspace documentation: [automata-base README](../../README.md)
- Umbrella documentation: [architecture](../../../automata/docs/architecture.md)
- Errors: [docs/errors.md](../../docs/errors.md)

## Contributing and security

Contributions follow [CONTRIBUTING.md](../../CONTRIBUTING.md): Angular commit
messages with DCO sign-off, and pull requests against `dev`. Report
vulnerabilities privately as described in [SECURITY.md](../../SECURITY.md); do
not open a public issue for an exploitable defect.

## License

Licensed under MIT OR Apache-2.0. See [LICENSE-MIT](../../LICENSE-MIT) and
[LICENSE-APACHE](../../LICENSE-APACHE).
