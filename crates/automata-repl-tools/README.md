# automata-repl-tools

REPL-Tools manifests: session-local typed Python tool packages.

[![crates.io](https://img.shields.io/crates/v/automata-repl-tools.svg)](https://crates.io/crates/automata-repl-tools)
[![docs.rs](https://docs.rs/automata-repl-tools/badge.svg)](https://docs.rs/automata-repl-tools)
[![CI](https://github.com/Automata-Harness/automata-base/actions/workflows/ci.yml/badge.svg?branch=dev)](https://github.com/Automata-Harness/automata-base/actions/workflows/ci.yml)
[![license](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue.svg)](#license)
[![MSRV](https://img.shields.io/badge/MSRV-1.100-blue.svg)](#msrv)

## Status

0.x (currently 0.1.0). The API is pre-1.0 and may change between minor
releases. This crate is part of the published `automata-base` crate set; see
the [umbrella docs](https://github.com/Automata-Harness/automata/tree/dev/docs)
for the wider architecture.

## Install

```sh
cargo add automata-repl-tools
```

## What it does

`automata-repl-tools` parses, validates and discovers REPL-Tool packages: a
`tool.toml` manifest plus a Python package in the same directory, loaded into a
session REPL namespace. REPL-Tools are independent of Skills and REPL-MCP.

- **Manifest validation.** `parse_file` refuses unknown keys, requires a
  kebab-case package name matching its directory, a free Python namespace, at
  least one public-identifier tool, one-line tool descriptions, and pinned
  `distribution==version` requirements. Every `module:attribute` entry
  (`Entry`) must resolve to a `.py` file or package inside the package
  directory after symlink resolution.
- **Declared needs, not grants.** `Permissions` records `read:<path>` and
  `write:<path>` filesystem grants relative to the workspace, plus `network`
  and `subprocess` flags. The runtime intersects these declarations with the
  session profile.
- **Layered discovery.** `Discovery` searches workspace, ancestor, user and
  bundled roots, reading legacy `repl-tools` directories below canonical
  `tools` directories for migration. `Catalog::load` keeps the first package
  of a name, records shadowed copies, and isolates malformed manifests.
- **Runtime descriptor.** `Package::descriptor` and
  `Catalog::runtime_descriptor` render the JSON the kernel binding reads from
  `AUTOMATA_REPL_TOOLS`.

## Example

```rust
use automata_repl_tools::{Catalog, Discovery, Entry};

let entry = Entry::parse("git_review:review_range")
    .map_err(|reason| std::io::Error::new(std::io::ErrorKind::InvalidInput, reason))?;
assert_eq!(entry.module(), "git_review");
assert_eq!(entry.attribute(), "review_range");

let catalog = Catalog::load(&Discovery::new());
assert!(catalog.list().is_empty());

Ok::<(), Box<dyn std::error::Error>>(())
```

The example is compiled as a documentation test during validation. Loading a
real package requires a package directory containing `tool.toml` and the
referenced Python module; the full manifest format is in
[docs/extensions.md](../../docs/extensions.md).

## Feature flags and platform notes

No feature flags are defined. The crate is pure Rust and has no
platform-specific requirements.

## MSRV

Rust 1.100, edition 2024.

## Documentation

- API reference: [docs.rs/automata-repl-tools](https://docs.rs/automata-repl-tools)
- Repository: [Automata-Harness/automata-base](https://github.com/Automata-Harness/automata-base)
- Umbrella docs: [automata/docs](https://github.com/Automata-Harness/automata/tree/dev/docs)
- Extension formats and trust boundary: [docs/extensions.md](../../docs/extensions.md)
- Permissions: [docs/permissions.md](../../docs/permissions.md)

## Contributing

Use Angular commit messages with a DCO `Signed-off-by:` trailer, open PRs
against `dev`, and run `bash scripts/ci/gates.sh` before review. See
[CONTRIBUTING.md](../../CONTRIBUTING.md).

## Security

Report vulnerabilities through the process in [SECURITY.md](../../SECURITY.md).
Do not open a public issue for an exploitable defect.

## License

Licensed under MIT OR Apache-2.0. See [LICENSE-MIT](../../LICENSE-MIT) and
[LICENSE-APACHE](../../LICENSE-APACHE).
