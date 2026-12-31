# automata-testkit

Fake provider, fake clock, temp workspace.

[![Crates.io](https://img.shields.io/crates/v/automata-testkit.svg)](https://crates.io/crates/automata-testkit)
[![docs.rs](https://docs.rs/automata-testkit/badge.svg)](https://docs.rs/automata-testkit)
[![CI](https://github.com/Automata-Harness/automata-base/actions/workflows/ci.yml/badge.svg?branch=dev)](https://github.com/Automata-Harness/automata-base/actions/workflows/ci.yml)
[![License: MIT OR Apache-2.0](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue.svg)](../../LICENSE-MIT)
[![MSRV: 1.100](https://img.shields.io/badge/MSRV-1.100-blue.svg)](Cargo.toml)

## Status

Pre-1.0 (0.x). The public API may change between minor releases. This crate is
part of the crates.io publication set; `dev` is the integration branch and
`main` is release-only. See the [Automata umbrella repository](../../../automata/README.md)
and the [automata-base workspace README](../../README.md).

## Install

```sh
cargo add --dev automata-testkit
```

This is a library crate and installs no binaries.

## What it does

The testkit makes deterministic, offline tests the default. A test cannot reach
a model, a socket or the host clock by accident unless it goes through the
sanctioned entry point, and the crate provides:

- `clock::FakeClock` for controlled time and `clock::NoClock` to fail on a real
  clock read while armed.
- `rng::SeededRng`, a SplitMix64 generator with a pinned sequence so failures
  reproduce from their seed.
- `provider::ScriptedProvider` to replay transcript frames, plus `Quirk` to
  name provider defects adapters must survive.
- `workspace::TempWorkspace`, a throwaway workspace with a fixture vault,
  skills and repo, deleted on drop.
- `cassette` for JSON-lines HTTP recordings that replay without a socket,
  `executable` and `fixtures` for deterministic fixtures, and `socket` for
  short socket paths.
- `faults`, `faults_stream`, `faults_disk`, `faults_git`, `faults_kill` and
  `faults_index` for the fault corpus and injectors.
- `guard::NoNetwork`, `clock::NoClock` and `provider::CountingProvider` as
  tripwires. They catch accidental host access; the real boundary is the
  sandbox and permission broker.

## Example

```rust
use automata_testkit::{FakeClock, Millis, SeededRng, TempWorkspace};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let clock = FakeClock::at(Millis::EPOCH.as_millis());
    assert_eq!(clock.now(), Millis::EPOCH);
    clock.advance(250);
    assert_eq!(clock.now().as_millis(), Millis::EPOCH.as_millis() + 250);

    let mut rng = SeededRng::seeded(7);
    assert!(rng.below(100) < 100);

    let workspace = TempWorkspace::fixture("readme-example")?;
    assert!(workspace.vault().is_dir());
    assert!(workspace.skills().is_dir());
    assert!(workspace.repo().is_dir());
    Ok(())
}
```

## Features and platform notes

This crate declares no Cargo features. The fixture root honours the
`AUTOMATA_TEST_TMPDIR` environment variable. Some fault injectors exercise
Unix process and filesystem behavior, including `SIGKILL` and `/dev/full`;
those tests are intended for Unix hosts.

MSRV: Rust 1.100 (edition 2024).

## Documentation

- API reference: <https://docs.rs/automata-testkit>
- Source repository: <https://github.com/Automata-Harness/automata-base>
- Workspace README: [../../README.md](../../README.md)
- Umbrella fault matrix: [Faults](../../../automata/docs/faults.md)
- Umbrella architecture: [Architecture](../../../automata/docs/architecture.md)
- Security model: [docs/security.md](../../docs/security.md)

## Contributing

Use Angular commit messages with a DCO `Signed-off-by:` trailer
(`git commit -s`), and open pull requests against `dev`. See
[CONTRIBUTING.md](../../CONTRIBUTING.md).

## Security

Follow [SECURITY.md](../../SECURITY.md) to report vulnerabilities; do not open
a public issue for an exploitable defect.

## License

Licensed under MIT OR Apache-2.0. See [LICENSE-MIT](../../LICENSE-MIT) and
[LICENSE-APACHE](../../LICENSE-APACHE).
