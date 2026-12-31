# automata-workflow-host

The production workflow host shared by the daemon and `automata run`.

[![crates.io](https://img.shields.io/crates/v/automata-workflow-host.svg)](https://crates.io/crates/automata-workflow-host) [![docs.rs](https://docs.rs/automata-workflow-host/badge.svg)](https://docs.rs/automata-workflow-host) [![CI](https://github.com/Automata-Harness/automata-base/actions/workflows/ci.yml/badge.svg?branch=dev)](https://github.com/Automata-Harness/automata-base/actions/workflows/ci.yml) [![License: MIT OR Apache-2.0](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue.svg)](../../LICENSE-MIT) [![MSRV: 1.100](https://img.shields.io/badge/rust-1.100-orange.svg)](https://www.rust-lang.org/)

## Status

0.x (currently 0.1.0). The API may change before 1.0. The crate is part of
[automata-base](../../README.md) and the crates.io publication set. `dev` is
the integration branch and `main` is release-only.

## Install

```sh
cargo add automata-workflow-host
```

## What it does

There is one host type, `WorkflowHost`, and one entry point that loads, gates
and executes a document, `execute`. The daemon re-exports this crate's type and
`automata run --workflow <name> --item <id>` builds the same type, so both
reach the same effects host.

- `load` resolves one workflow document through its layers, runs the trust gate
  before parsing, parses and seals the graph, and returns a `Loaded` value with
  the workflow, its source layer and its recorded identity.
- `vocabulary` builds the production command, gate, skill and role vocabulary
  from `scripts/coord`, `scripts/gates` and `automata-roles`; a graph naming a
  missing command, gate, skill or role is refused by name before it runs.
- `execute` writes the item's `workflow: <name>@<hash>` line through
  `WorkflowHost::record_workflow_line` before the first action, then runs the
  executor. The executor is the only writer of run state.
- `WorkflowHost` supplies the effects an executor cannot perform itself:
  commands run as real processes in their own process group with a deadline and
  bounded output; gates are classified through `scripts/coord/evidence.py`
  rather than by exit code alone; agents make one model call; humans answer
  questions through `automata-questions`; facts come from the item's
  frontmatter.
- A deadline signals the command's process group, re-sending until the group is
  empty or a bounded grace passes. A child that leaves the group is not
  contained; the host measures and reports `detached` on the terminal event
  when it observed one. The accepted limit is recorded in ADR-0015.
- `Questions` holds the question log and fold used for human effects, and
  `board_root`, `read_facts` and `record_line` expose the workspace and item
  helpers the host uses.

## Example

Load, gate and execute a workflow for one board item. This example is `no_run`
because it needs a workspace with `.automata/todo/<item>.md`, a trusted
workflow layer, and `scripts/coord` and `scripts/gates` for the vocabulary:

```rust,no_run
use std::path::Path;

use automata_config::TrustGate;
use automata_config::workflow::WorkflowLayers;
use automata_workflow_host::{WorkflowHost, execute, load, vocabulary};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let root = Path::new(".");
    let layers = WorkflowLayers::new().with_workspace(root.join(".automata/workflows"));
    let gate = TrustGate::empty(root)?;
    let vocabulary = vocabulary(root, [])?;
    let loaded = load(&layers, &gate, "board", &vocabulary)
        .map_err(|error| error.to_string())?;
    let item = "A1.example";
    let mut host = WorkflowHost::new(root, root, item, loaded.identity.clone())
        .map_err(|error| error.to_string())?;
    let completed = execute(&mut host, &loaded.workflow, loaded.identity, item)
        .map_err(|error| error.to_string())?;
    println!("{}", completed.render());
    Ok(())
}
```

## Features

This crate defines no optional Cargo features; it builds with its default
dependencies only.

## MSRV and platform

Minimum supported Rust version: **1.100** (edition 2024). This crate uses Unix
process groups and signals, and the workspace targets Linux.

## Documentation

- API reference: [docs.rs/automata-workflow-host](https://docs.rs/automata-workflow-host)
- Source: [Automata-Harness/automata-base](https://github.com/Automata-Harness/automata-base)
- Workspace overview: [automata-base README](../../README.md)
- Umbrella architecture: [architecture.md](../../../automata/docs/architecture.md)
- Workflow protocol methods: [protocol.md](../../../automata/docs/protocol.md)
- Error and refusal codes: [errors.md](../../docs/errors.md)
- Configuration and trust layers: [configuration.md](../../../automata/docs/configuration.md)

## Contributing and security

Use Angular commit messages with a DCO `Signed-off-by:` trailer and open PRs
against `dev`. See [CONTRIBUTING.md](../../CONTRIBUTING.md) and run
`bash scripts/ci/gates.sh` before review. Report vulnerabilities privately as
described in [SECURITY.md](../../SECURITY.md).

## License

Licensed under MIT OR Apache-2.0. See [LICENSE-MIT](../../LICENSE-MIT) and
[LICENSE-APACHE](../../LICENSE-APACHE).
