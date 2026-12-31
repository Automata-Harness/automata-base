# automata-routing

[![crates.io](https://img.shields.io/crates/v/automata-routing.svg)](https://crates.io/crates/automata-routing) [![docs.rs](https://img.shields.io/docsrs/automata-routing.svg)](https://docs.rs/automata-routing) [![CI](https://github.com/Automata-Harness/automata-base/actions/workflows/ci.yml/badge.svg?branch=dev)](https://github.com/Automata-Harness/automata-base/actions/workflows/ci.yml) [![License: MIT OR Apache-2.0](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue.svg)](../../LICENSE-MIT) [![MSRV: 1.100](https://img.shields.io/badge/MSRV-1.100-blue.svg)](https://github.com/Automata-Harness/automata-base/blob/dev/Cargo.toml)

Model selection from criteria, with a recorded reason.

## Status

Pre-1.0 (`0.x`). The API may change before 1.0. This crate is part of the
crates.io publication set of [automata-base](../../README.md); `dev` is the
integration branch and `main` is release-only. See the
[umbrella project](https://github.com/Automata-Harness/automata) for overall
status and component relationships.

## Install

```sh
cargo add automata-routing
```

## What it does

A request has to reach a model, and when that model is unavailable or refuses,
the next one has to be tried deterministically, with the spend recorded, and
without the caller knowing which vendor answered.

- `Catalog::route` is a pure function from a `Criteria` to a `Decision`: the
  fallback chain in trial order plus every losing candidate with its rejection
  reason. The catalogue keeps the operator's approved provider order and each
  role's candidate list as ordered vectors, so the same inputs produce the same
  decision.
- `Cascade` reserves from the budget ledger before reaching each model and
  settles on the amount that arrived. A refusal whose request never left the
  process is released instead of recorded as spend. `Registry` maps provider
  names to `Provider` adapters.
- Failures are typed: a non-viable model is a `Rejection` inside the decision, an
  empty candidate set is `RouteError::NoViableRoute`, a provider failure is
  `RouteError::Provider`, and an exhausted chain is `RouteError::Exhausted` with
  one `Attempt` per model tried.
- The approved fallback order is configuration data (`[routing] approved`); a
  provider absent from it is never called, whatever a role's list says. A
  `Route` cannot be assembled from a bare string: its fields are private and
  `Catalog::route` is the only constructor.

## Example

```rust
use std::collections::BTreeMap;

use automata_routing::{Catalog, CostTier, Criteria, Entry, ModelFacts};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut models = BTreeMap::new();
    models.insert(
        String::from("main"),
        Entry::new(
            "main",
            ModelFacts {
                provider: String::from("synthetic"),
                model: String::from("a-model"),
                context: 200_000,
                cost: CostTier::Standard,
                languages: vec![String::from("rust")],
                vision: false,
                max_size: 6,
            },
        )?,
    );
    let mut roles = BTreeMap::new();
    roles.insert(String::from("implementation"), vec![String::from("main")]);
    let catalog = Catalog::new(vec![String::from("synthetic")], roles, models);

    let decision = catalog.route(&Criteria::new("implementation", 3)?.with_language("rust"));
    assert_eq!(decision.chosen().map(|route| route.model()), Some("a-model"));
    assert!(decision.explain().contains("synthetic/a-model"));
    Ok(())
}
```

## Features, MSRV and platforms

No optional Cargo features are defined. The crate requires Rust 1.100 or newer
(edition 2024) and is platform independent. Routing uses no clock, random number
source or hash iteration order.

## Documentation

- API reference: [docs.rs/automata-routing](https://docs.rs/automata-routing)
- Source repository: [Automata-Harness/automata-base](https://github.com/Automata-Harness/automata-base)
- Providers: [docs/providers.md](../../docs/providers.md)
- Refusal codes: [docs/errors.md](../../docs/errors.md)
- Umbrella docs: [configuration](https://github.com/Automata-Harness/automata/blob/dev/docs/configuration.md),
  [providers](https://github.com/Automata-Harness/automata/blob/dev/docs/providers.md)

## License and contributing

Licensed under MIT OR Apache-2.0. See [LICENSE-MIT](../../LICENSE-MIT) and
[LICENSE-APACHE](../../LICENSE-APACHE). Contributions follow
[CONTRIBUTING.md](../../CONTRIBUTING.md); open PRs against `dev` and sign commits
with DCO.

## Security

Report vulnerabilities privately as described in [SECURITY.md](../../SECURITY.md);
do not open a public issue for an exploitable defect.
Routing decisions and provider calls are governed by the permission broker and
budget ledger; see [docs/providers.md](../../docs/providers.md) and
[docs/security.md](../../docs/security.md).
