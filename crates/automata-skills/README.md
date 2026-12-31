# automata-skills

The SKILL.toml catalog, overlays and clean room.

[![crates.io](https://img.shields.io/crates/v/automata-skills.svg)](https://crates.io/crates/automata-skills)
[![docs.rs](https://img.shields.io/docsrs/automata-skills)](https://docs.rs/automata-skills)
[![CI](https://github.com/Automata-Harness/automata-base/actions/workflows/ci.yml/badge.svg?branch=dev)](https://github.com/Automata-Harness/automata-base/actions/workflows/ci.yml)
[![License: MIT OR Apache-2.0](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue.svg)](#license)
[![MSRV: 1.100](https://img.shields.io/badge/MSRV-1.100-blue.svg)](#msrv-and-platform)

## Status

Version 0.x, pre-1.0. The crate is published to crates.io and part of the
[Automata harness](https://github.com/Automata-Harness/automata). The API may
change before 1.0.

`SKILL.toml` is the legacy compatibility skill format (ADR-0004); the crate is
the bridge that implements it. `SKILL.md` is never read here.

## Install

```sh
cargo add automata-skills
```

## What it does

A skill is one directory with a `SKILL.toml` declaration and, optionally, the
Python module it ships. `automata-skills` discovers, parses and validates those
declarations in three layers (project, workspace and global), where a name
declared twice is a conflict unless the higher layer sets `override = true`.
Every refusal names the file and the key and stays in `Catalog::rejected`
without taking the catalog down; a layer conflict refuses the catalog itself.

The crate also provides:

- overlays that bind installed skills and tools with fingerprints and state;
- manifest validation for names, instructions, tools, permissions and
  `[[mcp]]` declarations, with a permission being a declaration that is
  intersected with the calling agent's profile, never a grant;
- the clean-room runner, trust and lifecycle records, activation resources and
  the SEP-2640 Markdown renderer (`mcp_skills`);
- session candidate distilling and scoring, plus golden replay examples;
- the Python worker permission model and import classification.

## Example

```rust,no_run
use automata_skills::{Catalog, Layers};

fn main() -> Result<(), automata_skills::SkillError> {
    let layers = Layers::for_workspace(std::path::Path::new("."));
    let catalog = Catalog::load(&layers)?;
    for skill in catalog.list() {
        println!("{}", skill.catalog_line());
    }
    Ok(())
}
```

The example is marked `no_run` because `Catalog::load` reads the project,
workspace and global skill directories, which do not exist during a
documentation build.

## MSRV and platform

- Minimum supported Rust version: 1.100 (edition 2024).
- No Cargo feature flags are defined; docs.rs builds with `all-features`.
- No OS-specific code paths; the crate links the `tree-sitter` runtime and the
  `tree-sitter-python` grammar for module validation.

## Documentation

- API reference: <https://docs.rs/automata-skills>
- Repository: <https://github.com/Automata-Harness/automata-base>
- Skill format and rules: [docs/skills.md](../../docs/skills.md)
- Extensions overview: [docs/extensions.md](../../docs/extensions.md)
- Umbrella architecture: <https://github.com/Automata-Harness/automata/blob/dev/docs/architecture.md>

## Contributing and security

Angular commits with a DCO `Signed-off-by:` trailer, PRs against `dev`, and
the repository gates are described in [CONTRIBUTING.md](../../CONTRIBUTING.md).
Report vulnerabilities privately as described in [SECURITY.md](../../SECURITY.md);
do not open a public issue for an exploitable defect.

## License

Licensed under MIT OR Apache-2.0. See [LICENSE-MIT](../../LICENSE-MIT) and
[LICENSE-APACHE](../../LICENSE-APACHE).
