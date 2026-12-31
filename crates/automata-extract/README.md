# automata-extract

Tree-sitter extraction, the approximate tier.

[![crates.io](https://img.shields.io/crates/v/automata-extract)](https://crates.io/crates/automata-extract) [![docs.rs](https://img.shields.io/docsrs/automata-extract)](https://docs.rs/automata-extract) [![CI](https://github.com/Automata-Harness/automata-base/actions/workflows/ci.yml/badge.svg)](https://github.com/Automata-Harness/automata-base/actions/workflows/ci.yml) [![License: MIT OR Apache-2.0](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue.svg)](https://github.com/Automata-Harness/automata-base#license) [![MSRV](https://img.shields.io/badge/MSRV-1.100-blue.svg)](https://github.com/Automata-Harness/automata-base/blob/dev/Cargo.toml)

## Status

`0.x` (currently `0.1.0`): APIs may change before 1.0. This crate is part of the 65-crate `automata-base` crates.io publication set. `dev` is the default integration branch and `main` is release-only; see the [umbrella repository](https://github.com/Automata-Harness/automata). GitHub Actions workflows are currently disabled; run the local gates.

## Install

```sh
cargo add automata-extract
```

## What it does

This crate is the approximate tier of the code graph. It reads source syntax with pinned Tree-sitter grammars and returns what one file says about itself: definitions with byte spans and graph ranges, mentions and call sites, imports, and the number of syntax errors it walked past. It covers Rust, C++, Luau, Python, TypeScript, Bash, JSON and GLSL.

Everything this crate produces is labelled as approximate: a name match has no compiler's authority, so edges are marked with `Provenance::TreeSitter` and a heuristic or unresolved confidence rather than `exact`. A reference becomes an edge only when the target is a unique definition in the same file. Cross-file resolution belongs to the precise tier and the resolver; a name with zero or several candidates stays a reference instead of becoming a guess. A syntax error does not fail the whole file: symbols parsed before the error are kept and `Outline::errors` records how many error nodes were seen.

The public surface is `extract`, `extract_path`, `Language`, `Grammar`, `Outline`, `SymbolOut`, `ReferenceOut`, `ImportOut`, `Drafts`, `Span`, `LineIndex` and `ExtractError`. `Outline::drafts` turns one file's outline into graph rows for a project.

## Example

```rust
use automata_extract::{Language, extract};

fn main() -> Result<(), automata_extract::ExtractError> {
    let outline = extract(Language::Rust, "src/a.rs", "pub fn open() {}\n")?;
    assert_eq!(outline.symbols.len(), 1);
    assert_eq!(outline.symbols[0].qualified, "open");
    assert_eq!(outline.errors, 0);
    Ok(())
}
```

## Feature flags and platform notes

No optional Cargo features are declared. MSRV is Rust 1.100 (edition 2024).

The crate compiles the C sources of eight Tree-sitter grammar crates, so a C/C++ compiler is needed at build time. TypeScript is extracted without TSX because the TSX grammar is not compiled. Each grammar is pinned in `Cargo.toml`, and `Language::grammar` records its crate version and ABI; `TREE_SITTER_VERSION` and `TREE_SITTER_ABI` expose the pinned parser range.

## Documentation

- API reference: [docs.rs/automata-extract](https://docs.rs/automata-extract)
- Source repository: [Automata-Harness/automata-base](https://github.com/Automata-Harness/automata-base)
- Local docs: [Rust lint policy](../../docs/clippy.md)
- Umbrella docs: [architecture](https://github.com/Automata-Harness/automata/blob/dev/docs/architecture.md), [Automata repository](https://github.com/Automata-Harness/automata)

## Contributing and security

Use Angular commit messages with a DCO `Signed-off-by:` trailer (`git commit -s`), and open PRs against `dev`. See [CONTRIBUTING.md](../../CONTRIBUTING.md). Install hooks with `bash scripts/install-hooks.sh`, and run the local gates with `bash scripts/ci/gates.sh`; a missing tool is exit 2, never green.

Report vulnerabilities through [SECURITY.md](../../SECURITY.md); do not open a public issue for an exploitable defect. Security design notes are in [docs/security.md](../../docs/security.md).

## License

Licensed under MIT OR Apache-2.0. See [LICENSE-MIT](../../LICENSE-MIT) and [LICENSE-APACHE](../../LICENSE-APACHE).
