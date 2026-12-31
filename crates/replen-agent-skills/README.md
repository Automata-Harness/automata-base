# replen-agent-skills

Standard Agent Skills (SKILL.md) parsing, discovery and activation.

[![crates.io](https://img.shields.io/crates/v/replen-agent-skills.svg)](https://crates.io/crates/replen-agent-skills)
[![docs.rs](https://img.shields.io/docsrs/replen-agent-skills.svg)](https://docs.rs/replen-agent-skills)
[![CI](https://github.com/Automata-Harness/replen-base/actions/workflows/ci.yml/badge.svg?branch=dev)](https://github.com/Automata-Harness/replen-base/actions/workflows/ci.yml)
[![License: MIT OR Apache-2.0](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue.svg)](../../LICENSE-MIT)
[![MSRV 1.100](https://img.shields.io/badge/MSRV-1.100-blue.svg)](#msrv)

## Status

0.x (pre-1.0). The public API is unstable and may change in a minor release.
This crate is part of the `replen-base` workspace and the crates.io
publication set for the [Replen](../../../replen/README.md) project.

## Install

```sh
cargo add replen-agent-skills
```

## What it does

`replen-agent-skills` owns the Skills surface only. A skill is a directory
with a `SKILL.md` file (YAML frontmatter plus a Markdown body) and optional
supporting files. Skills carry instructions and resources; they have no Python
tools, no MCP servers and no permission grants. Tool packages belong to
`replen-repl-tools` and MCP servers to `replen-repl-mcp`.

The crate parses standard Agent Skills frontmatter, including `name`,
`description`, optional `license`, `compatibility`, `metadata` and
`allowed-tools`. Unknown frontmatter fields are tolerated and recorded, and
`allowed-tools` is advisory: it never becomes a permission grant.

Discovery scans native and cross-client roots in deterministic precedence order:
project `.replen/skills`, project `.agents/skills`, compatibility roots
`.claude/skills` and `.opencode/skills`, then the user-scope equivalents.
The first skill of a given name wins and the shadowed copy is recorded. A
malformed skill is isolated and reported instead of hiding healthy skills.
Activation is explicit and idempotent; a catalog lists names and descriptions,
and active bodies are read from the catalog. Resource reads are confined to the
skill directory and do not follow symlinks outside it.

## Example

```rust
use replen_agent_skills::{Activations, Catalog, Discovery};
use std::path::Path;

fn main() {
    let discovery = Discovery::for_workspace(Path::new("."));
    let catalog = Catalog::load(&discovery);
    let mut active = Activations::new(&catalog);
    if catalog.get("git-review").is_some() {
        let _ = active.activate("git-review");
    }
    for (name, _instructions) in active.active_bodies() {
        println!("{name}");
    }
}
```

## Features and platform notes

This crate declares no Cargo features. It reads files from the standard
filesystem and has no network, process or clock dependency. Resource reads
refuse absolute paths, parent traversal and symlinks that resolve outside the
skill directory.

## MSRV

The minimum supported Rust version is 1.100 (edition 2024).

## Documentation

- API reference: [docs.rs/replen-agent-skills](https://docs.rs/replen-agent-skills)
- Repository: [Automata-Harness/replen-base](https://github.com/Automata-Harness/replen-base)
- Workspace README: [replen-base](../../README.md)
- Umbrella docs: [extensions](../../../replen/docs/extensions.md),
  [skills](../../../replen/docs/skills.md),
  [security](../../../replen/docs/security.md)
- Reference in this repository: [extensions](../../docs/extensions.md),
  [skills](../../docs/skills.md), [security](../../docs/security.md)

## License

Licensed under MIT OR Apache-2.0. See [LICENSE-MIT](../../LICENSE-MIT) and
[LICENSE-APACHE](../../LICENSE-APACHE).

## Contributing and security

Contributions follow [CONTRIBUTING.md](../../CONTRIBUTING.md) and
[GOVERNANCE.md](../../GOVERNANCE.md). Report vulnerabilities through
[SECURITY.md](../../SECURITY.md); do not open a public issue for an
exploitable defect.
