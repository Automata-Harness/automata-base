# replen-client

The client that speaks the daemon protocol.

[![crates.io](https://img.shields.io/crates/v/replen-client.svg)](https://crates.io/crates/replen-client)
[![docs.rs](https://img.shields.io/docsrs/replen-client.svg)](https://docs.rs/replen-client)
[![CI](https://github.com/Automata-Harness/replen-base/actions/workflows/ci.yml/badge.svg)](https://github.com/Automata-Harness/replen-base/actions/workflows/ci.yml)
[![License: MIT OR Apache-2.0](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue.svg)](../../LICENSE-MIT)
[![MSRV 1.100](https://img.shields.io/badge/MSRV-1.100-blue.svg)](https://github.com/Automata-Harness/replen-base)

## Status

Published `0.x` crate. The API is pre-1.0 and may change in minor releases until
`1.0`. See the [replen-base README](../../README.md) and the
[Replen umbrella](https://github.com/Automata-Harness/replen).

## Install

```sh
cargo add replen-client
```

## What it does

This is the workspace-aware client for the Replen daemon protocol. One daemon
serves a workspace over a Unix socket, and this crate is the shared client
library for every process that talks to it. It owns the attach-or-start
lifecycle, the launcher, and the workspace-level wrappers; framing, the
handshake, the method table and the refusal vocabulary remain
`replen-proto`'s.

The public modules are:

- `attach` - connect, handshake, resolve the session, and start `replend` only
  when the socket says nobody is listening. `Policy::AttachOnly` is the
  `--no-start` switch.
- `launch` - the one place a daemon process is created: the exact `replend`
  binary, argv only, an environment allowlist, a `0600` log and a detach
  marker.
- `app` - the eight calls of `ai.app`: targets, describe, inspect, act,
  observe, step, snapshot and a bounded wait.
- `graph` - the three read calls of the knowledge map.
- `runner` - report, evidence, ask and status operations for an external
  runner.
- `workflow` - workflow calls over the same protocol.
- `selftest` - start the shipped `replend` on a real socket and complete the
  handshake, the harness half of `serve --selftest`.

Refusals keep the daemon's stable code and message and name the socket they
came from.

## Example

The example needs `replen-proto` and `replen-core` as dependencies in
addition to `replen-client`. It is marked `no_run` because it needs a running
or startable daemon and an existing Unix socket.

```rust,no_run
use std::path::PathBuf;

use replen_client::{attach, Policy};
use replen_core::PROTOCOL;
use replen_proto::{ClientInfo, FeatureSet, Hello};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let socket = PathBuf::from("/run/user/1000/replen/replen.sock");
    let hello = Hello::new(
        PROTOCOL,
        ClientInfo::new("example", None),
        FeatureSet::new(),
    );
    let connection = attach(socket, hello, None, Policy::AttachOnly)?;
    println!("attached to session {}", connection.session);
    Ok(())
}
```

## Feature flags and MSRV

This crate defines no optional feature flags. `[package.metadata.docs.rs]` builds
with `all-features = true`.

The minimum supported Rust version is `1.100` (Rust edition 2024).

Platform note: this crate targets Unix-like systems. It uses Unix domain
sockets, file permissions and process groups through `std::os::unix` and
`nix`.

## Documentation

- [API documentation](https://docs.rs/replen-client)
- [Repository](https://github.com/Automata-Harness/replen-base)
- [replen-base README](../../README.md)
- [Client protocol](../../docs/protocol.md)
- [Error codes](../../docs/errors.md)
- [Umbrella clients](https://github.com/Automata-Harness/replen/blob/dev/docs/clients.md)
- [Umbrella protocol](https://github.com/Automata-Harness/replen/blob/dev/docs/protocol.md)

## Contributing and security

See [CONTRIBUTING.md](../../CONTRIBUTING.md). Use Angular commit messages with a
DCO `Signed-off-by:` trailer, and open pull requests against `dev`.

Report vulnerabilities through the process in [SECURITY.md](../../SECURITY.md);
do not open a public issue for an exploitable defect.

## License

Licensed under MIT OR Apache-2.0. See [LICENSE-MIT](../../LICENSE-MIT) and
[LICENSE-APACHE](../../LICENSE-APACHE).
