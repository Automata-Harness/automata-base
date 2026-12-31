# automata-instructions

AGENTS.md import and instruction precedence.

[![crates.io](https://img.shields.io/crates/v/automata-instructions)](https://crates.io/crates/automata-instructions) [![docs.rs](https://img.shields.io/docsrs/automata-instructions)](https://docs.rs/automata-instructions) [![CI](https://github.com/Automata-Harness/automata-base/actions/workflows/ci.yml/badge.svg)](https://github.com/Automata-Harness/automata-base/actions/workflows/ci.yml) [![License: MIT OR Apache-2.0](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue.svg)](https://github.com/Automata-Harness/automata-base#license) [![MSRV](https://img.shields.io/badge/MSRV-1.100-blue.svg)](https://github.com/Automata-Harness/automata-base/blob/dev/Cargo.toml)

## Status

`0.x` (currently `0.1.0`): APIs may change before 1.0. This crate is part of the 65-crate `automata-base` crates.io publication set. `dev` is the default integration branch and `main` is release-only; see the [umbrella repository](https://github.com/Automata-Harness/automata). GitHub Actions workflows are currently disabled; run the local gates.

## Install

```sh
cargo add automata-instructions
```

## What it does

This crate treats `AGENTS.md`, `CLAUDE.md` and vault instruction notes as instruction sources rather than prompt text. It parses them into sections, keeps an index of imported documents, and renders the prompt in a fixed precedence order.

Three properties define the model:

1. **A section is a node with an identity.** `InstructionId` is `<document>#<heading-slug>`, so a vault note can name one section of `AGENTS.md` and leave the rest of the file in the prompt.
2. **Supersession is declared and recorded.** A vault note writes `supersedes: <id>`; `assemble` excludes the target and reports a `Supersession` for every declaration, applied or refused. Safety and system text is never excluded, and a refusal is recorded.
3. **The imported hash is visible.** Every document and section carries a blake3 hash, and `Assembled::sources` names each document the prompt was built from with its hash and priority, so a run can say which imported bytes it ran under.

The precedence ladder, highest first, is safety and system, project vault instructions, project `AGENTS.md`, workspace vault, global vault, global `AGENTS.md`, and `CLAUDE.md` equivalents. `Priority::of` maps origin and scope onto that total order. Skill instructions are not on the ladder: they are additive, passed separately to `assemble`, and appended last so they cannot displace a safety rule.

`Imported::index` replaces the document at its path, so an edit reindexes it; `Imported::remove` drops a deleted file and its sections and reports whether one existed. The public surface includes `Imported`, `Document`, `Section`, `InstructionId`, `Origin`, `Scope`, `Priority`, `KIND_LABEL`, `Assembled`, `Source`, `Supersession` and `assemble`.

## Example

```rust
use automata_instructions::{Imported, Origin, Scope, assemble};

fn main() {
    let mut imported = Imported::new();
    imported.index(
        "AGENTS.md",
        "# Rules\n\nUse fixed seeds.\n",
        Origin::AgentsMd,
        Scope::Project,
    );
    let prompt = assemble(&imported, &["Prefer small patches.".to_owned()]);
    println!("{}", prompt.text());
}
```

## Feature flags and platform notes

No optional Cargo features are declared. MSRV is Rust 1.100 (edition 2024). The crate is pure Rust with no filesystem access of its own: callers read instruction files and pass their text to `Imported::index`, so it has no platform-specific behaviour.

## Documentation

- API reference: [docs.rs/automata-instructions](https://docs.rs/automata-instructions)
- Source repository: [Automata-Harness/automata-base](https://github.com/Automata-Harness/automata-base)
- Local docs: [extensions](../../docs/extensions.md), [Rust lint policy](../../docs/clippy.md)
- Umbrella docs: [architecture](https://github.com/Automata-Harness/automata/blob/dev/docs/architecture.md), [Automata repository](https://github.com/Automata-Harness/automata)

## Contributing and security

Use Angular commit messages with a DCO `Signed-off-by:` trailer (`git commit -s`), and open PRs against `dev`. See [CONTRIBUTING.md](../../CONTRIBUTING.md). Install hooks with `bash scripts/install-hooks.sh`, and run the local gates with `bash scripts/ci/gates.sh`; a missing tool is exit 2, never green.

Report vulnerabilities through [SECURITY.md](../../SECURITY.md); do not open a public issue for an exploitable defect. Security design notes are in [docs/security.md](../../docs/security.md).

## License

Licensed under MIT OR Apache-2.0. See [LICENSE-MIT](../../LICENSE-MIT) and [LICENSE-APACHE](../../LICENSE-APACHE).
