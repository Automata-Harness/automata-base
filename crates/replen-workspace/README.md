# replen-workspace

The workspace manifest and project registry.

[![crates.io](https://img.shields.io/crates/v/replen-workspace.svg)](https://crates.io/crates/replen-workspace) [![docs.rs](https://docs.rs/replen-workspace/badge.svg)](https://docs.rs/replen-workspace) [![CI](https://github.com/Automata-Harness/replen-base/actions/workflows/ci.yml/badge.svg?branch=dev)](https://github.com/Automata-Harness/replen-base/actions/workflows/ci.yml) [![License: MIT OR Apache-2.0](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue.svg)](../../LICENSE-MIT) [![MSRV: 1.100](https://img.shields.io/badge/rust-1.100-orange.svg)](https://www.rust-lang.org/)

## Status

0.x (currently 0.1.0). The API may change before 1.0. The crate is part of
[replen-base](../../README.md) and the crates.io publication set. `dev` is
the integration branch and `main` is release-only.

## Install

```sh
cargo add replen-workspace
```

## What it does

A workspace is a directory with a `.replen/` directory in it, and it hosts
one or more projects. A project is a tree of source with a declared slug
`ProjectId` that scopes the code graph, vault, coverage matrix and skills, so
moving a project or renaming its directory keeps its derived identity.

- **Manifest and fragments.** `.replen/projects.toml` declares projects and
  requires a `version` checked against `replen_core::SCHEMA`. Each project
  requires `id`, `name`, `root` and `languages`; `ignore`, `build`,
  `default_branch`, `parent` and `depends_on` are optional. Unknown keys are
  refused with the file and key named. Large workspaces can split projects into
  fragments under `.replen/projects/*.toml`; duplicate ids are refused.
- **Identity and languages.** An id is a slug of at most 64 characters and is
  compared exactly. A `Language` is validated by shape rather than against a
  closed set, with case folded so `Rust` and `rust` are one language.
- **Nesting.** A project root may contain another project's root only when the
  inner project declares the nearest enclosing project as `parent`; duplicate
  roots, undeclared nesting, wrong parents and roots outside the workspace are
  refused. Roots are canonicalised on load.
- **Dependencies.** `depends_on` names other projects in the same workspace.
  Unknown ids, self-dependencies and cycles are refused when the workspace is
  read. There are no versions or pinned revisions because the harness indexes
  checkouts, not published packages.
- **Lookups.** `Registry::load` returns a validated registry;
  `Registry::projects`, `get` and `by_language` answer by id or language,
  and `by_path` attributes a file to the project with the longest matching
  root.

`.replen/workspace.toml` belongs to `replen-config`. This crate owns
`.replen/projects.toml` and `.replen/projects/*.toml`, so its strict
reader is never merged with layered settings.

## Example

Load a workspace registry and list its projects. This example is `no_run`
because it needs a workspace with `.replen/projects.toml`:

```rust,no_run
use replen_workspace::Registry;

fn main() -> Result<(), replen_workspace::WorkspaceError> {
    let registry = Registry::load(std::path::Path::new("."))?;
    for project in registry.projects() {
        println!("{} at {}", project.id(), project.root().display());
    }
    Ok(())
}
```

A minimal manifest:

```toml
version = "1.0"

[[project]]
id = "core"
name = "Core"
root = "crates/core"
languages = ["rust"]
```

## Features

This crate defines no optional Cargo features; it builds with its default
dependencies only.

## MSRV and platform

Minimum supported Rust version: **1.100** (edition 2024). The workspace targets
Linux, like the rest of Replen.

## Documentation

- API reference: [docs.rs/replen-workspace](https://docs.rs/replen-workspace)
- Source: [Automata-Harness/replen-base](https://github.com/Automata-Harness/replen-base)
- Workspace overview: [replen-base README](../../README.md)
- Umbrella architecture: [architecture.md](../../../replen/docs/architecture.md)
- Configuration layers and registries: [configuration.md](../../../replen/docs/configuration.md)
- Workspace commands and project registry: [terminal-prompt.md](../../../replen/docs/references/terminal-prompt.md)
- Error codes: [errors.md](../../docs/errors.md)

## Contributing and security

Use Angular commit messages with a DCO `Signed-off-by:` trailer and open PRs
against `dev`. See [CONTRIBUTING.md](../../CONTRIBUTING.md) and run
`bash scripts/ci/gates.sh` before review. Report vulnerabilities privately as
described in [SECURITY.md](../../SECURITY.md).

## License

Licensed under MIT OR Apache-2.0. See [LICENSE-MIT](../../LICENSE-MIT) and
[LICENSE-APACHE](../../LICENSE-APACHE).
