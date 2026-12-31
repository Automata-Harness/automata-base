# automata-wasm

The WASM component host and its host functions.

[![crates.io](https://img.shields.io/crates/v/automata-wasm.svg)](https://crates.io/crates/automata-wasm) [![docs.rs](https://docs.rs/automata-wasm/badge.svg)](https://docs.rs/automata-wasm) [![CI](https://github.com/Automata-Harness/automata-base/actions/workflows/ci.yml/badge.svg?branch=dev)](https://github.com/Automata-Harness/automata-base/actions/workflows/ci.yml) [![License: MIT OR Apache-2.0](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue.svg)](../../LICENSE-MIT) [![MSRV: 1.100](https://img.shields.io/badge/rust-1.100-orange.svg)](https://www.rust-lang.org/)

## Status

0.x (currently 0.1.0). The API may change before 1.0. The crate is part of
[automata-base](../../README.md) and the crates.io publication set. `dev` is
the integration branch and `main` is release-only.

## Install

```sh
cargo add automata-wasm
```

## What it does

An addon is a WebAssembly component that imports [`wit/host.wit`](wit/host.wit)
and exports one of the four addon interfaces (tool, command, render or event).
`WasmHost` compiles and runs an already-vetted component with wasmtime's
component model, gives it exactly the functions in the host world, and gives it
nothing else: no WASI filesystem, no WASI sockets, no clock and no process
import. A component that imports anything outside the world's interface fails
to instantiate and is reported as a load failure.

Every run carries four configured budgets in `Limits`: fuel, a linear-memory
ceiling, a wall-clock deadline driven by an epoch watchdog, and an output
budget. A limit is a typed refusal when a host function can still return one,
and a trap when execution has to stop. Either way the addon is marked failed
(`RunStatus::Disabled`), recorded in the `RunReport`, and the next call refuses
without running it. A component that returns a typed refusal is
`RunStatus::Refused` and stays enabled.

`Grant` intersects what the caller allows with the resources the component
names: `HostCapability::EmitEvent`, `HostCapability::RenderBlock`,
`HostCapability::CallTool` and `HostCapability::ReadFile`. `tool:call` and
`fs:read` have no manifest spelling and can only be granted through
`Grant::with_tool` and `Grant::with_read_root`.

The registry in `automata-addons` decides which component may load and which
capabilities its manifest declares. This crate is the runner that receives a
vetted component and a grant; it does not install, pin or hash an addon and does
not write `.automata/addons.toml`.

## Example

Build a host and run one component call. This example is `no_run` because it
needs a compiled WebAssembly component (`triage.wasm`) built against
`wit/host.wit`. `AddonName` comes from `automata-addons`, so add that crate as
well:

```rust,no_run
use std::fs;

use automata_addons::AddonName;
use automata_wasm::{AddonCall, Grant, Limits, RunStatus, StaticTools, WasmHost};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let addon = AddonName::parse("triage")?;
    let component = fs::read("triage.wasm")?;
    let grant = Grant::new(addon.clone()).with_tool("echo");
    let mut host = WasmHost::new(Limits::new(), ".")?;
    let result = host.run(
        &addon,
        &component,
        grant,
        "session-1",
        Box::new(StaticTools::new().with("echo", "hello")),
        AddonCall::Tool {
            arguments: String::new(),
        },
    )?;
    if result.status == RunStatus::Completed {
        println!("{:?}", result.report.answer);
    }
    Ok(())
}
```

## Features

This crate defines no optional Cargo features. Its wasmtime dependency is
pinned and built with the `component-model`, `cranelift`, `runtime`, `std`
and `wat` features only.

## MSRV and platform

Minimum supported Rust version: **1.100** (edition 2024). This crate is
Linux-only, like the rest of Automata, and uses Unix file and process
primitives in the host.

## Documentation

- API reference: [docs.rs/automata-wasm](https://docs.rs/automata-wasm)
- Source: [Automata-Harness/automata-base](https://github.com/Automata-Harness/automata-base)
- Workspace overview: [automata-base README](../../README.md)
- Umbrella architecture: [architecture.md](../../../automata/docs/architecture.md)
- Extension surfaces: [extensions.md](../../docs/extensions.md)
- Addon protocol verbs: [protocol.md](../../../automata/docs/protocol.md)
- Error codes: [errors.md](../../docs/errors.md)

## Contributing and security

Use Angular commit messages with a DCO `Signed-off-by:` trailer and open PRs
against `dev`. See [CONTRIBUTING.md](../../CONTRIBUTING.md) and run
`bash scripts/ci/gates.sh` before review. Report vulnerabilities privately as
described in [SECURITY.md](../../SECURITY.md).

## License

Licensed under MIT OR Apache-2.0. See [LICENSE-MIT](../../LICENSE-MIT) and
[LICENSE-APACHE](../../LICENSE-APACHE).
