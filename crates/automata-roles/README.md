# automata-roles

[![crates.io](https://img.shields.io/crates/v/automata-roles.svg)](https://crates.io/crates/automata-roles) [![docs.rs](https://img.shields.io/docsrs/automata-roles.svg)](https://docs.rs/automata-roles) [![CI](https://github.com/Automata-Harness/automata-base/actions/workflows/ci.yml/badge.svg?branch=dev)](https://github.com/Automata-Harness/automata-base/actions/workflows/ci.yml) [![License: MIT OR Apache-2.0](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue.svg)](../../LICENSE-MIT) [![MSRV: 1.100](https://img.shields.io/badge/MSRV-1.100-blue.svg)](https://github.com/Automata-Harness/automata-base/blob/dev/Cargo.toml)

Role authority, allowlists and output schemas.

## Status

Pre-1.0 (`0.x`). The API may change before 1.0. This crate is part of the
crates.io publication set of [automata-base](../../README.md); `dev` is the
integration branch and `main` is release-only. See the
[umbrella project](https://github.com/Automata-Harness/automata) for overall
status and component relationships.

## Install

```sh
cargo add automata-roles
```

## What it does

A role is a bundle: a system prompt, a tool allowlist, an output schema, and the
authority it runs under. This crate makes the boundary between roles a property
of its types rather than an instruction in a prompt.

- `Role::of` takes a `RoleId` and nothing else. The current build defines
  `RoleId::Plan` and `RoleId::Implementer`; authority is a closed table keyed by
  role id, with no configuration key, role file or field that widens an allowlist.
- A read-only role holds `ReadOnlyGrant`, which has a read set and a run set and
  no write set or write method. The write path exists only on `Grant`, so a
  role cannot escalate by adding a field.
- `Role::admit` is the single door a call comes through; it returns an
  `Admitted` proof, and a tool runner can take the proof instead of the name.
- Each role carries a JSON Schema (`OutputSchema`). `OutputSchema::validate`
  produces the only `Validated` report, and unsupported schema keywords fail at
  load time instead of being ignored.
- The crate also provides the implementer loop (`Implementer`, `Step`,
  `Report`), prompt records (`Prompt`, `RoleRecord`), role graph types,
  session workflow selection, and board/capability vocabulary used to compose
  and record a run.

This crate says what a run may reach. Enforcement lives in
`automata-permissions` and `automata-sandbox`.

## Example

```rust
use automata_roles::{Role, RoleId, WriteCapability};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let plan = Role::of(RoleId::Plan)?;
    assert_eq!(plan.record().role, RoleId::Plan);
    assert!(plan.admit(WriteCapability::FsWrite.name()).is_err());
    Ok(())
}
```

## Features, MSRV and platforms

No optional Cargo features are defined. The crate requires Rust 1.100 or newer
(edition 2024) and does not depend on a host platform.

## Documentation

- API reference: [docs.rs/automata-roles](https://docs.rs/automata-roles)
- Source repository: [Automata-Harness/automata-base](https://github.com/Automata-Harness/automata-base)
- Permissions model: [docs/permissions.md](../../docs/permissions.md)
- Refusal codes: [docs/errors.md](../../docs/errors.md)
- Umbrella docs: [permissions](https://github.com/Automata-Harness/automata/blob/dev/docs/permissions.md),
  [architecture](https://github.com/Automata-Harness/automata/blob/dev/docs/architecture.md)

## License and contributing

Licensed under MIT OR Apache-2.0. See [LICENSE-MIT](../../LICENSE-MIT) and
[LICENSE-APACHE](../../LICENSE-APACHE). Contributions follow
[CONTRIBUTING.md](../../CONTRIBUTING.md); open PRs against `dev` and sign commits
with DCO.

## Security

Report vulnerabilities privately as described in [SECURITY.md](../../SECURITY.md);
do not open a public issue for an exploitable defect.
Role boundaries are one gate in series with the permission broker and the kernel
sandbox; see [docs/permissions.md](../../docs/permissions.md) and
[docs/security.md](../../docs/security.md).
