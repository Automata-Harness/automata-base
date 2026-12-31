# automata-sandbox

[![crates.io](https://img.shields.io/crates/v/automata-sandbox.svg)](https://crates.io/crates/automata-sandbox) [![docs.rs](https://img.shields.io/docsrs/automata-sandbox.svg)](https://docs.rs/automata-sandbox) [![CI](https://github.com/Automata-Harness/automata-base/actions/workflows/ci.yml/badge.svg?branch=dev)](https://github.com/Automata-Harness/automata-base/actions/workflows/ci.yml) [![License: MIT OR Apache-2.0](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue.svg)](../../LICENSE-MIT) [![MSRV: 1.100](https://img.shields.io/badge/MSRV-1.100-blue.svg)](https://github.com/Automata-Harness/automata-base/blob/dev/Cargo.toml)

Sandbox profiles: landlock, grants, network modes.

## Status

Pre-1.0 (`0.x`). The API may change before 1.0. This crate is part of the
crates.io publication set of [automata-base](../../README.md); `dev` is the
integration branch and `main` is release-only. See the
[umbrella project](https://github.com/Automata-Harness/automata) for overall
status and component relationships.

## Install

```sh
cargo add automata-sandbox
```

## What it does

A `Profile` is data answering one question: what may a process touch once it is
running? It holds a working directory, an ordered list of `Grant` entries and a
`NetworkMode`. This crate never makes a syscall; the
`automata-sandbox-exec` binary turns a profile into a kernel ruleset and applies
it before exec.

- Grants are a path plus an `Access`: `Read`, `ReadExecute` or `ReadWrite`.
  There is no read-write-execute access, because a writable executable directory
  lets a process replace the program it runs.
- The working directory must be covered by a grant. A grant on a missing path,
  on a path containing `..`, or on `/` is refused with a typed
  `SandboxError` rather than skipped.
- `NetworkMode` is three-valued: `Off`, `Proxy` (TCP to one loopback port) or
  `On`. There is no boolean that silently means unrestricted when a restriction
  cannot be applied.
- `Profile::launcher_args` and `Profile::from_launcher_args` implement the argv
  wire format shared with `automata-sandbox-exec`.
- `Profile::decide` is a lexical prediction used to explain a path in a
  message. It is not enforcement; the kernel ruleset is the boundary.
- Backend helpers report platform support and negotiate a backend
  (`capabilities`, `capability_matrix`, `negotiate`), and
  `TerminalSandboxProfile` describes the stricter terminal profile.

## Example

```rust
use automata_sandbox::{Access, NetworkMode, Profile};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let cwd = std::env::temp_dir();
    let profile = Profile::new("example", &cwd)?
        .grant(&cwd, Access::Read)?
        .network(NetworkMode::Off);
    assert_eq!(profile.name(), "example");
    assert!(!profile.launcher_args().is_empty());
    Ok(())
}
```

## Features, MSRV and platforms

No optional Cargo features are defined. The crate requires Rust 1.100 or newer
(edition 2024) and builds on any platform because it only describes profiles.
Enforcement depends on the companion launcher: Linux uses Landlock, macOS uses
the Seatbelt backend, and native Windows is refused rather than run unconfined.
The crate forbids stdout/stderr printing and the workspace forbids unsafe code.

## Documentation

- API reference: [docs.rs/automata-sandbox](https://docs.rs/automata-sandbox)
- Source repository: [Automata-Harness/automata-base](https://github.com/Automata-Harness/automata-base)
- Permissions and containment: [docs/permissions.md](../../docs/permissions.md)
- Security model: [docs/security.md](../../docs/security.md)
- Refusal codes: [docs/errors.md](../../docs/errors.md)
- Companion launcher: [automata-sandbox-exec](../automata-sandbox-exec/README.md)
- Umbrella docs: [security](https://github.com/Automata-Harness/automata/blob/dev/docs/security.md),
  [install](https://github.com/Automata-Harness/automata/blob/dev/docs/install.md)

## License and contributing

Licensed under MIT OR Apache-2.0. See [LICENSE-MIT](../../LICENSE-MIT) and
[LICENSE-APACHE](../../LICENSE-APACHE). Contributions follow
[CONTRIBUTING.md](../../CONTRIBUTING.md); open PRs against `dev` and sign commits
with DCO.

## Security

Report vulnerabilities privately as described in [SECURITY.md](../../SECURITY.md);
do not open a public issue for an exploitable defect.
A profile that is not applied confines nothing. Native Windows execution is
unsupported; use Linux Landlock, macOS Seatbelt or WSL2 with the host check
passing. If the blast radius of a run is unknown, run it in a container. See
[docs/security.md](../../docs/security.md).
