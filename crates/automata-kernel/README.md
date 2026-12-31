# automata-kernel

The CPython supervisor, protocol and artifacts.

[![crates.io](https://img.shields.io/crates/v/automata-kernel.svg)](https://crates.io/crates/automata-kernel)
[![docs.rs](https://img.shields.io/docsrs/automata-kernel)](https://docs.rs/automata-kernel)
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
cargo add automata-kernel
```

## What it does

`automata-kernel` owns the seam between the Rust host and one
`python -m automata_runtime` process. It defines the closed frame protocol,
supervises the child process, records typed display and inventory facts, and
stores cell output as bounded artifact files.

- `venv` builds a workspace environment from a lockfile and verifies it
  against that lockfile.
- `process` and `journal` choose a kernel's environment, start it in its own
  process group, and record it so an orphaned kernel can be found and ended.
- `protocol` and `supervisor` are the frame set and the `Kernel` loop that
  reads it.
- `artifact` confines cell bytes to `out/<n>/`, spills large results, and
  serves bounded tails and ranges instead of whole files.
- `capability` declares capabilities and the determinism ledger, including the
  proof that a deterministic capability agrees with itself on first use.
- `display`, `inventory`, `subagents`, `deadline`, `transport` and `xid`
  carry the typed facts, deadlines and identifiers the rest of the crate uses.

Containment is not implemented here. Landlock, the permission broker and the
sandbox launcher are separate crates; the kernel protocol and the crate's
boundary rules are described in [PROTOCOL.md](PROTOCOL.md) and
[security.md](../../docs/security.md).

## Example

Encode and decode one kernel request frame:

```rust
use automata_kernel::protocol::{decode_request, encode_request, ExecuteRequest};
use automata_kernel::{CellId, Request};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let request = Request::Execute(ExecuteRequest {
        id: CellId::new("cell-1")?,
        code: String::from("1 + 1"),
        stdout: String::from("stdout.txt"),
        stderr: String::from("stderr.txt"),
    });
    let line = encode_request(&request)?;
    let decoded = decode_request(&line)?;
    assert_eq!(decoded, request);
    Ok(())
}
```

## Feature flags

This crate defines no optional feature flags.

## MSRV and platform

- Minimum supported Rust version: 1.100 (edition 2024).
- Platform: Linux. The crate uses `/proc` for process identity and process
  groups for teardown.

## Documentation

- API reference: <https://docs.rs/automata-kernel>
- Source repository: <https://github.com/Automata-Harness/automata-base>
- Kernel wire protocol: [PROTOCOL.md](PROTOCOL.md)
- Client protocol (a different wire): [docs/protocol.md](../../docs/protocol.md)
- Workspace documentation: [automata-base README](../../README.md)
- Umbrella documentation: [architecture](../../../automata/docs/architecture.md),
  [platforms](../../../automata/docs/platforms.md)
- Errors: [docs/errors.md](../../docs/errors.md)

## Contributing and security

Contributions follow [CONTRIBUTING.md](../../CONTRIBUTING.md): Angular commit
messages with DCO sign-off, and pull requests against `dev`. Report
vulnerabilities privately as described in [SECURITY.md](../../SECURITY.md); do
not open a public issue for an exploitable defect.

## License

Licensed under MIT OR Apache-2.0. See [LICENSE-MIT](../../LICENSE-MIT) and
[LICENSE-APACHE](../../LICENSE-APACHE).
