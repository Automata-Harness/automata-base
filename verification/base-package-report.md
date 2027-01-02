# replen-base package report (I1-I8)

Date: 2027-01-02
Repository: /home/fluffy/workspace/replen/replen-base (branch feat/package-restructure)
Base tree: 06ccd2b0d133 base commit plus f294671 UI web pin fix; verification reports are added in the following docs commit.

## Root package and layout

- Single Cargo package replen-base v0.1.0 at the repository root with one
  Cargo.toml and no workspace members.
- 65 former base crates are modules under src/replen-_ with facade paths
  (replen*base::replen*_ plus short aliases in src/lib.rs); no crates/ tree
  remains, and the old components/base, components/daemon, components/tui and
  components/gui workspace directories and src/replen-sandbox-exec are absent.
- The root also owns docs/, install.sh, versions.toml, .gitmodules, packaging/,
  scripts/ci/, scripts/gates/, Python runtime and the 21 pinned submodules
  (13 Cargo component repositories under components/replen-\* plus components/replend,
  and 8 plugin/REPL-Tool repositories).
- cargo metadata --no-deps reports one package, no binary target, library
  replen_base, and examples/embed.rs as the root example.

## Feature gates

- Features (Cargo.toml): default = full; ui = minimal core + UI model;
  testkit = full plus test helpers; mcp = ui + MCP/security/config support;
  full = complete engine; docs.rs all-features metadata present.
- cargo check --no-default-features --features ui --locked --offline: exit 0.
- cargo test --no-default-features --features ui --locked --offline: exit 0.
- cargo check --no-default-features --features mcp --locked --offline: exit 0.
- cargo test --no-default-features --features mcp --locked --offline: exit 0
  (530 lib tests etc.; testkit is available in cfg(test) and socket PATH_LIMIT
  is sourced from replen-core so no full-only module is required).
- cargo check --features full,testkit --locked --offline: exit 0.
- cargo test --features full,testkit --locked --offline: exit 0 (all unit/integration/doc tests pass).
- replen-ui-web (features ui only) wasm32 check and asset build pass; see
  restructure-gates-report.md.

## Root gates and tests

Command log: /tmp/opencode/base-v1.log

- cargo fmt --all -- --check: exit 0.
- cargo clippy --all-targets --all-features --locked --offline -- -D warnings:
  exit 0.
- RUSTDOCFLAGS=-Dwarnings cargo doc --no-deps --all-features --locked --offline:
  exit 0.
- cargo test --locked --offline: exit 0 (unit tests, 192 integration test
  binaries and doctests; all pass).

Python runtime:

- UV_OFFLINE=1 uv run --frozen python -m pytest python/tests -q: exit 0
  (full Python suite passed; log /tmp/opencode/base-python-tests3.log).

Go plugins and Python REPL-Tools compatibility:

- plugins/sdk, goal, todo, ui-panels: go test ./... exit 0.
- repl-tools/git, knowledge, todo, workspace: python3 -m unittest discover
  exit 0.

## Packaging

- cargo package --list / --no-verify results are in verification/package-audit.md:
  1077 files, no binary target, no submodules/docs/runtime artifacts.

## Evidence

- /tmp/opencode/base-v1.log
- /tmp/opencode/base-mcp-test3.log
- /tmp/opencode/package-audit.log
- verification/package-audit.md
- verification/restructure-gates-report.md
