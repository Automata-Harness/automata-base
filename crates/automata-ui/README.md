# automata-ui

Shared Rust UI model: scene tree, themes, layout and semantic actions.

[![Crates.io](https://img.shields.io/crates/v/automata-ui.svg)](https://crates.io/crates/automata-ui)
[![docs.rs](https://docs.rs/automata-ui/badge.svg)](https://docs.rs/automata-ui)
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
cargo add automata-ui
```

This is a library crate and installs no binaries.

## What it does

The TUI, web frontend and GUI all consume the same UI vocabulary. This crate
performs no I/O and renders nothing itself; it owns the data every backend
agrees on:

- **Scene tree** (`Scene`, `Node`, `NodeId`, `NodeKind`, `BlockKind`,
  `ModalKind`, `NodeState`, `SemanticNode`): semantic nodes with roles,
  accessible names, block kinds, state and actions such as click, type, focus,
  submit and close.
- **Themes** (`Theme`, `ThemeCatalog`, `Tokens`, `SyntaxTokens`,
  `SyntaxStyle`): semantic colour roles, bundled themes, syntax palette
  derivation and WCAG contrast validation.
- **Layout** (`Rect`, `Size`, `Edges`, `LayoutBox`, `Axis`, `TextMeasure`):
  shared geometry and measurement abstractions.
- **Content surfaces**: markdown, syntax highlighting, math, selection, colour
  profiles, tokens, regions, document and media presentation, custom panes,
  slash-command and projection helpers.

## Example

```rust
use automata_ui::{Node, NodeKind, Role, Scene, ThemeCatalog};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let catalog = ThemeCatalog::bundled();
    let theme = catalog.get(catalog.default_name())?;
    let scene = Scene::new(
        "demo",
        theme.name.as_str(),
        Node::new("root", Role::Application, NodeKind::App, "demo").child(
            Node::new("greeting", Role::Heading, NodeKind::Header, "greeting").text("hello"),
        ),
    );

    assert_eq!(scene.semantic_nodes().len(), 2);
    assert_eq!(scene.semantic_nodes()[0].role, Role::Application);
    Ok(())
}
```

## Features and platform notes

This crate declares no Cargo features. The `net` and `server` modules are
compiled only when `target_arch` is not `wasm32`, so the crate can be used from
a WebAssembly frontend.

MSRV: Rust 1.100 (edition 2024).

## Documentation

- API reference: <https://docs.rs/automata-ui>
- Source repository: <https://github.com/Automata-Harness/automata-base>
- Workspace README: [../../README.md](../../README.md)
- Umbrella architecture: [Architecture](../../../automata/docs/architecture.md)
- Umbrella TUI guide: [TUI](../../../automata/docs/tui.md)
- Workspace TUI guide: [docs/tui.md](../../docs/tui.md)
- Client protocol: [docs/protocol.md](../../docs/protocol.md)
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
