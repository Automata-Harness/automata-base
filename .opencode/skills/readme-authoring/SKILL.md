---
name: readme-authoring
description: Use when writing, rewriting or reviewing a repository or crate README for GitHub, crates.io or docs.rs. Triggers on README.md, package description, docs.rs metadata, badges, install/usage sections, crate documentation, or a README that still says private or in development. Covers required sections, examples, links, status and validation.
---

# README authoring

Write the README a new user needs, not a summary for the author. GitHub shows
the README first; crates.io and docs.rs show the crate README on the package
page. Use `technical-writing` for sentence style and Diátaxis for longer docs.

## Repository README

Use this order; drop a section only when it has no content.

1. **Title** and one sentence: what the repository is and who it is for.
2. **Status**: public pre-1.0, the branch model (`dev` integration, `main`
   release), and whether packages are published. Say when a component is
   experimental.
3. **Install or build**: the shortest path to a working checkout. Use real
   commands; link long prerequisites.
4. **What is inside**: a short architecture map or a table of crates/packages.
5. **Usage**: one runnable quickstart; link tutorials for the rest.
6. **Documentation**: relative links to `docs/`; link the umbrella docs.
7. **Contributing**: Angular commits, DCO, PR target, gates.
8. **Security**: `SECURITY.md` and the private reporting channel.
9. **License**: MIT OR Apache-2.0, with links to both files.

GitHub's guidance: say why the project is useful, how to get started, where to
get help and who maintains it. Use relative links so clones keep working.

## Crate README

The first paragraph must match `Cargo.toml`'s `description`. Then:

- Badges: crates.io version, docs.rs, CI, license, MSRV.
- Status: `0.x`, API stability, link to the umbrella.
- Install: `cargo add <crate>`; for a binary, `cargo install <crate>`.
- What it does and why, in plain language.
- A minimal example that compiles, or `no_run` with the reason.
- Feature flags, MSRV (1.100), and platform notes.
- Links: docs.rs, repository, umbrella docs, protocol/reference.
- License and contribution/security links.

Cargo metadata for a published crate:

```toml
repository = "https://github.com/replen-harness/<repo>"
homepage = "https://github.com/replen-harness/replen"
documentation = "https://docs.rs/<crate>"
readme = "README.md"
keywords = ["replen", "..."]      # 5 max, lowercase
categories = ["development-tools"]
[package.metadata.docs.rs]
all-features = true
```

## Rules

- Do not invent APIs, commands, features or promises; read the source and the
  existing docs first.
- Every code block must compile, or be marked `no_run`/`ignore` with a reason.
- Use relative links inside the repository; absolute links only for external
  services.
- English and ASCII in committed docs; no emoji badges that hide the license.
- Say "experimental / not published" for GUI, Web and daemon crates.
- Keep the README under 500 KiB; move depth into `docs/` and link it.

## Validation

```sh
python3 scripts/ci/check_docs_links.py          # umbrella
cargo package --list -p <crate>                 # README is packaged
cargo doc -p <crate> --no-deps --locked
cargo test -p <crate> --doc --locked            # examples that are doctests
```

Check the rendered page on GitHub and the crates.io page after the first
publish. A broken relative link is a failed README.

## Subagent prompt for one crate

```
Write crates/<name>/README.md only.
Read Cargo.toml, src/lib.rs doc comments, the repository README and docs/.
Follow .opencode/skills/readme-authoring/SKILL.md.
Do not invent APIs; examples compile or are no_run with a reason.
ASCII, English, relative links, status 0.x, license MIT OR Apache-2.0.
Return the README path and the validation commands you ran.
```

## Anti-patterns

- A private-status banner left in a public repository.
- A crate README that only repeats `Cargo.toml`.
- A "features" list copied from a roadmap rather than the code.
- Badges that point at a disabled workflow or a missing package.
- Long tutorials in the README instead of a link to `docs/`.