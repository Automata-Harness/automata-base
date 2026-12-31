# automata-vault

The Obsidian vault: parse, index, write, export.

[![crates.io](https://img.shields.io/crates/v/automata-vault.svg)](https://crates.io/crates/automata-vault) [![docs.rs](https://docs.rs/automata-vault/badge.svg)](https://docs.rs/automata-vault) [![CI](https://github.com/Automata-Harness/automata-base/actions/workflows/ci.yml/badge.svg?branch=dev)](https://github.com/Automata-Harness/automata-base/actions/workflows/ci.yml) [![License: MIT OR Apache-2.0](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue.svg)](../../LICENSE-MIT) [![MSRV: 1.100](https://img.shields.io/badge/rust-1.100-orange.svg)](https://www.rust-lang.org/)

## Status

0.x (currently 0.1.0). The API may change before 1.0. The crate is part of
[automata-base](../../README.md) and the crates.io publication set. `dev` is
the integration branch and `main` is release-only.

## Install

```sh
cargo add automata-vault
```

## What it does

The vault keeps Markdown as the source of truth in git and treats the index
built from it as derived and disposable. This crate makes that split hold:

- **Byte-exact parsing and rendering.** `parse::Document::parse` parses
  frontmatter, headings with stable slugs, wikilinks (with aliases, heading
  anchors and block anchors), embeds, tags, callouts, code fences and block ids
  without touching the filesystem. Parsing and rendering preserves key order,
  comments, CRLF, trailing whitespace and a missing final newline.
- **Explicit writes.** `Note::write_normalized` writes the canonical form,
  `Note::write_raw` writes the held bytes, and `store::DiskStore` performs a
  compare-and-swap against the bytes a caller read. `Note::render_normalized`
  is a separate call from rendering; `Document::unmodelled` names frontmatter
  keys the parser does not model so a caller can refuse them.
- **Vault layout and visibility.** `Vault` manages
  `<workspace>/.automata/vault/` with `public/`, `internal/` and `_meta/`
  folders, `Visibility` values, and `VaultReport` for folder and frontmatter
  mismatches.
- **Index and link graph.** `NoteIndex` reads the notes once and records
  paths, titles, frontmatter, headings, body hashes, mtimes, visibility,
  categories, doc kinds, tags and the resolved `LinkGraph` (outgoing links,
  backlinks, broken links and orphans). The derived graph is written through
  one `automata_graph::Snapshot`.
- **Publication as an artifact.** `export::PublicExport` materialises the
  public subset as its own artifact with a content hash and source commit, using
  `PublicAllowlist` and leak checks that refuse escapes by id, path, key,
  category or link.
- **Hygiene.** `hygiene::VaultHygiene` takes an index, a symbol map and
  policy exemptions as values and reports broken links, unresolved claims, stale
  links, missing visibility, notes without claims, symbols without notes,
  orphans and exemptions without a review date.

## Example

Parse a note and render the same bytes back without a filesystem:

```rust
use automata_vault::{Note, NotePath, parse::Document};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let source = "---\ntitle: A\n---\n\nSee [[B#A heading]].\n";
    let document = Document::parse(source)?;
    assert_eq!(document.render(), source);

    let note = Note::parse(NotePath::parse("public/a.md")?, source.to_owned())?;
    assert_eq!(note.render(), source);
    Ok(())
}
```

Discover an existing vault and render its report. This example is `no_run`
because it needs a workspace with `.automata/vault/`:

```rust,no_run
use automata_vault::Vault;

fn main() -> Result<(), automata_vault::VaultError> {
    let vault = Vault::discover(std::path::Path::new("."))?;
    let report = vault.report()?;
    print!("{}", report.render());
    Ok(())
}
```

## Features

This crate defines no optional Cargo features; it builds with its default
dependencies only.

## MSRV and platform

Minimum supported Rust version: **1.100** (edition 2024). The workspace targets
Linux, like the rest of Automata.

## Documentation

- API reference: [docs.rs/automata-vault](https://docs.rs/automata-vault)
- Source: [Automata-Harness/automata-base](https://github.com/Automata-Harness/automata-base)
- Workspace overview: [automata-base README](../../README.md)
- Umbrella architecture: [architecture.md](../../../automata/docs/architecture.md)
- Protocol reference, including `vault.report`: [protocol.md](../../../automata/docs/protocol.md)
- Configuration and tracked state: [configuration.md](../../../automata/docs/configuration.md)
- Error codes: [errors.md](../../docs/errors.md)

## Contributing and security

Use Angular commit messages with a DCO `Signed-off-by:` trailer and open PRs
against `dev`. See [CONTRIBUTING.md](../../CONTRIBUTING.md) and run
`bash scripts/ci/gates.sh` before review. Report vulnerabilities privately as
described in [SECURITY.md](../../SECURITY.md).

## License

Licensed under MIT OR Apache-2.0. See [LICENSE-MIT](../../LICENSE-MIT) and
[LICENSE-APACHE](../../LICENSE-APACHE).
