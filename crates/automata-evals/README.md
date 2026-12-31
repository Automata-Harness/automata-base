# automata-evals

Behavioural evals: what the agent did, not what it said.

[![crates.io](https://img.shields.io/crates/v/automata-evals.svg)](https://crates.io/crates/automata-evals)
[![docs.rs](https://img.shields.io/docsrs/automata-evals)](https://docs.rs/automata-evals)
[![CI](https://github.com/Automata-Harness/automata-base/actions/workflows/ci.yml/badge.svg?branch=dev)](https://github.com/Automata-Harness/automata-base/actions/workflows/ci.yml)
[![License](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue.svg)](../../LICENSE-MIT)
[![MSRV](https://img.shields.io/badge/MSRV-1.100-blue.svg)](../../Cargo.toml)

## Status

Pre-1.0 (`0.x`). The API may change between minor releases while the workspace
is stabilized. This crate is part of the crates.io publication set of
[`automata-base`](../../README.md); see the [umbrella architecture
docs](../../../automata/docs/architecture.md) for the surrounding system.

## Install

```sh
cargo add automata-evals
```

## What it does

`automata-evals` checks the turn loop rather than the model's prose. Each eval
drives the real `automata_agent::Agent` over a recorded provider, a fixture
workspace and a fixed clock, then asserts on the action trace and the run's
record.

- `scenario` defines `Scenario`, `Eval`, `Tier` and the `Expect` assertions:
  tool calls and order, named arguments, tool refusals with an error code,
  stop reasons, request contents, files in the fixture workspace, and the final
  answer naming a fact.
- `provider` holds the recorded transcript steps (`ModelStep`, `Call`,
  `Refusal`).
- `runner` writes the fixture, builds the same `Agent` the daemon runs, plays
  the transcript through the real adapter, and returns an `Outcome`.
  `run_with` accepts any `automata_provider::Provider` as the live seam.
- `suite` contains the fast tier (every commit) and full tier (nightly), plus
  `validate`, which refuses a suite with duplicate or non-kebab ids, an eval
  that names no component, or an eval that asserts no action.
- `report` returns a vector of `EvalResult` values, each with its own checks
  and trace; there is no composite score.
- `catalogue`, `analyst` and `improve` support the eval catalogue, defect
  ledger and held-out improvement workflow.

The provider, clock, workspace and token counts are fixed, so the same suite
renders the same report on any machine. Nothing in the test path reaches a live
provider or the network.

## Example

```rust
use automata_evals::provider::ModelStep;
use automata_evals::runner;
use automata_evals::scenario::{Eval, Expect, Scenario, Tier};
use automata_evals::suite;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let evals = suite::fast();
    suite::validate(&evals).map_err(|problems| problems.join("; "))?;

    let scenario = Scenario::new("answer with the word ready")
        .with_script(vec![ModelStep::answer("ready")])
        .with_expect(vec![Expect::AnsweredWith("ready"), Expect::NoRefusal]);
    let eval = Eval::new(
        "readme-example",
        "automata-agent::loop",
        Tier::Fast,
        scenario,
    );

    let dir = std::env::temp_dir().join("automata-evals-readme");
    std::fs::create_dir_all(&dir)?;
    let result = runner::run(&eval, &dir);
    assert!(result.passed);
    let _ = std::fs::remove_dir_all(&dir);
    Ok(())
}
```

## Features and platform notes

No optional Cargo features are defined; the crate builds its default feature
set. The minimum supported Rust version is 1.100. The crate has no
platform-specific code; the example uses a directory under the host temporary
directory for its fixture workspace.

## Documentation

- API reference: <https://docs.rs/automata-evals>
- Eval catalogue: [../../evals/catalogue.txt](../../evals/catalogue.txt)
- Prompt-cell evaluation report: [../../docs/prompt-cell-evals.md](../../docs/prompt-cell-evals.md)
- Repository: <https://github.com/Automata-Harness/automata-base>
- Workspace README: [../../README.md](../../README.md)
- Umbrella architecture: [../../../automata/docs/architecture.md](../../../automata/docs/architecture.md)
- Umbrella live evals: [../../../automata/docs/evals-live.md](../../../automata/docs/evals-live.md)

## License

Licensed under MIT OR Apache-2.0. See [LICENSE-MIT](../../LICENSE-MIT) and
[LICENSE-APACHE](../../LICENSE-APACHE).

## Contributing and security

Contributions use Angular commit messages with a DCO `Signed-off-by:` trailer
and target `dev`; see [CONTRIBUTING.md](../../CONTRIBUTING.md). Report
vulnerabilities privately as described in [SECURITY.md](../../SECURITY.md) and
review the security claims in [docs/security.md](../../docs/security.md).
