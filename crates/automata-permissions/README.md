# automata-permissions

Actions, resources, scopes and rule resolution.

[![crates.io](https://img.shields.io/crates/v/automata-permissions.svg)](https://crates.io/crates/automata-permissions)
[![docs.rs](https://img.shields.io/docsrs/automata-permissions)](https://docs.rs/automata-permissions)
[![CI](https://github.com/Automata-Harness/automata-base/actions/workflows/ci.yml/badge.svg?branch=dev)](https://github.com/Automata-Harness/automata-base/actions/workflows/ci.yml)
[![license](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue.svg)](../../LICENSE-MIT)
[![MSRV](https://img.shields.io/badge/MSRV-1.100-blue.svg)](Cargo.toml)

## Status

`0.x`. Pre-1.0, so the public API may change between minor releases. This crate
is part of the published `automata-base` workspace; see the
[automata-base README](../../README.md) and the
[umbrella Automata repository](../../../automata/README.md).

## Install

```sh
cargo add automata-permissions
```

## What it does

`automata-permissions` models file, process, network, MCP, skill, plan, agent,
budget, secret and kernel permissions with one explainable decision function.

- `Action` is a closed set of actions, each with a required `ResourceKind`
  and an `ActionClass` whose default applies when no rule matches.
- `Resource` is the normalized target: a canonical path inside a root, a
  command and argv, a network scheme/host/port/path or an MCP server and tool.
- `Rule` pairs an action, a `Pattern`, a `Decision` and a `Scope`. It is
  data, so it can be serialized into an event and replayed.
- `Policy` is one scope's rules, and `Broker` resolves a `Request` across all
  scopes by taking the most restrictive answer.

Inside a scope, a strictly more specific rule wins only when containment is
proven; ties are settled by `deny` over `allow`. Across scopes, answers are
met, so a narrower scope can only restrict. `Explanation` records the decision,
the winning rule, the rules that lost and the class default, so `explain` can
say why.

This crate is policy, not containment: the landlock sandbox and calling the
broker in front of every tool call remain the boundary. It does not parse
`permissions.toml`, reads no clock and never prompts.

## Example

```rust
use std::fs;

use automata_permissions::{Action, Broker, Decision, Pattern, Policy, Rule, Scope};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let root = std::env::temp_dir().join("automata-permissions-readme");
    fs::create_dir_all(&root)?;

    let policy = Policy::build(
        Scope::Workspace,
        vec![Rule::new(
            Action::FsWrite,
            Pattern::glob(".git/**")?,
            Decision::Deny,
            Scope::Workspace,
        )],
    )?;
    let broker = Broker::new(&root)?.with_policy(policy);
    let explanation = broker.check("fs.write", ".git/config");
    assert_eq!(explanation.decision(), Decision::Deny);
    assert_eq!(explanation.code(), Some("permission.denied"));
    Ok(())
}
```

## Features, MSRV and platforms

No optional Cargo features. Minimum supported Rust version: 1.100 (edition
2024). Path canonicalization has Unix-specific branches; other platforms are
supported where the target filesystem APIs are available.

## Documentation

- API reference: <https://docs.rs/automata-permissions>
- Repository: <https://github.com/Automata-Harness/automata-base>
- Permission model and layers: [docs/permissions.md](../../docs/permissions.md)
- Security claims: [docs/security.md](../../docs/security.md)
- Workspace overview: [README.md](../../README.md)
- Umbrella documentation: [architecture](../../../automata/docs/architecture.md)

## Contributing and security

See [CONTRIBUTING.md](../../CONTRIBUTING.md) for the Angular commit format,
DCO sign-off and gates, and [SECURITY.md](../../SECURITY.md) for private
vulnerability reporting.

## License

Licensed under MIT OR Apache-2.0. See [LICENSE-MIT](../../LICENSE-MIT) and
[LICENSE-APACHE](../../LICENSE-APACHE).
