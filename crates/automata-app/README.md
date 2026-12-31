# automata-app

The application adapter protocol, and the desktop adapter.

[![crates.io](https://img.shields.io/crates/v/automata-app.svg)](https://crates.io/crates/automata-app)
[![docs.rs](https://img.shields.io/docsrs/automata-app.svg)](https://docs.rs/automata-app)
[![CI](https://github.com/Automata-Harness/automata-base/actions/workflows/ci.yml/badge.svg?branch=dev)](https://github.com/Automata-Harness/automata-base/actions/workflows/ci.yml)
[![License: MIT OR Apache-2.0](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue.svg)](../../LICENSE-MIT)
[![MSRV 1.100](https://img.shields.io/badge/MSRV-1.100-blue.svg)](#msrv)

## Status

0.x (pre-1.0). The public API is unstable and may change in a minor release.
This crate is part of the `automata-base` workspace and the crates.io
publication set for the [Automata](../../../automata/README.md) project.

## Install

```sh
cargo add automata-app
```

## What it does

`automata-app` implements the application adapter surface over one protocol.
Every public wire type is `automata_proto::app`'s; this crate adds behaviour
and no second wire shape. The protocol has eight verbs: `app.list`,
`app.describe`, `app.inspect`, `app.act`, `app.observe`, `app.step`,
`app.snapshot` and `app.wait_for`.

The pieces are:

- `adapter`: the `Adapter` trait every application is driven through, the
  closed `AppError` refusal vocabulary, and the protocol verbs.
- `apps`: the `Apps` registry the daemon holds. It is the one chokepoint
  for protocol calls and asks a `Gate` before driving an adapter;
  `CONTROL_ACTION` (`app.control`) is denied until a rule allows it for a
  specific target.
- `artifact`: `ArtifactStore`, which turns bytes into a path, a blake3 digest
  and a length; no bytes are put in a protocol frame.
- `desktop`: the desktop adapter over AT-SPI 2 on D-Bus behind the `Bus`
  seam, with element actions before coordinates and password fields redacted by
  role.
- `browser`: WebDriver BiDi over a WebSocket, with CDP as an optional
  companion for the full accessibility tree, console and network, and a
  declared fallback to another adapter.
- `engine`: a typed command surface over a game engine scene graph, with
  `step`, `snapshot` and replay recording.
- `cassette`: a recorded bus so desktop behaviour replays without a display or
  session bus.

The crate has no per-application server and no second action vocabulary. It
uses no screenshot-first loop, no `sleep` and no retry-as-synchronisation;
`Apps::wait_for` is the only wait and it is bounded by a deadline.

## Example

```rust
use automata_app::{Apps, Denial, Gate, CONTROL_ACTION};

struct DenyAll;

impl Gate for DenyAll {
    fn control(&self, target: &str) -> Result<(), Denial> {
        Err(Denial::new(target, "app.control is denied by default"))
    }
}

fn main() {
    let apps = Apps::new();
    assert!(apps.is_empty());
    let denial = match DenyAll.control("example") {
        Ok(()) => panic!("denied by default"),
        Err(denial) => denial,
    };
    assert_eq!(denial.action, CONTROL_ACTION);
}
```

## Features and platform notes

This crate declares no Cargo features. The desktop adapter talks to AT-SPI 2
over D-Bus behind `Bus`; the browser adapter uses WebDriver BiDi over a
WebSocket and optionally CDP; the engine adapter sits behind the `Bridge`
trait. The cassette bus replays recordings with no display and no session bus,
which is how the gates run on Linux without a desktop. Other platforms build and
run the protocol types and cassette tests; live desktop and browser access need
their respective services.

## MSRV

The minimum supported Rust version is 1.100 (edition 2024).

## Documentation

- API reference: [docs.rs/automata-app](https://docs.rs/automata-app)
- Repository: [Automata-Harness/automata-base](https://github.com/Automata-Harness/automata-base)
- Workspace README: [automata-base](../../README.md)
- Umbrella docs: [protocol](../../../automata/docs/protocol.md),
  [permissions](../../../automata/docs/permissions.md),
  [security](../../../automata/docs/security.md)
- Reference in this repository: [protocol](../../docs/protocol.md),
  [permissions](../../docs/permissions.md), [security](../../docs/security.md)

## License

Licensed under MIT OR Apache-2.0. See [LICENSE-MIT](../../LICENSE-MIT) and
[LICENSE-APACHE](../../LICENSE-APACHE).

## Contributing and security

Contributions follow [CONTRIBUTING.md](../../CONTRIBUTING.md) and
[GOVERNANCE.md](../../GOVERNANCE.md). Report vulnerabilities through
[SECURITY.md](../../SECURITY.md); do not open a public issue for an
exploitable defect.
