# replen-base - project facts

Read `~/workspace/replen/AGENTS.md` first; global policy is
`~/.config/opencode/AGENTS.md`.

This repository is both the single `replen-base` Rust library package and the
root umbrella repository. Docs, `install.sh`, `versions.toml`, `.gitmodules`,
packaging, cross-repo gates and the Python runtime live at the root; the Rust
headless engine and UI modules live under `src/`. The other 13 Cargo packages
are sibling/component repositories named `replen-*`, pinned by
`versions.toml` and `.gitmodules` under `components/replen-*`. Only
`replen-base` and `replen-daemon` are published on crates.io; the other 12
packages are distributed through signed releases and `install.sh`.

Python: `uv sync --frozen`, then `uv run --frozen pytest python/tests`; single
test `uv run --frozen pytest python/tests/test_x.py::test_name`. Rust:
`bash scripts/ci/gates.sh`; root package checks: `cargo test --locked`,
`cargo clippy --all-targets --all-features --locked -- -D warnings`. Component
checks run from each sibling `../replen-*` or initialized submodule checkout.

Checkout replen binaries build or update required sibling binaries with the
same profile; `REPLEN_NO_AUTOBUILD=1` disables checkout auto-build. Avoid
`crates/` paths; each repository has one root `Cargo.toml` and no workspace
members. `replen-daemon` exposes the embeddable `DaemonBuilder` /
`DaemonHandle` API for specialized host daemons.

Commit with Angular + DCO as in the workspace policy. Keep secrets, runtime
state, caches and built binaries out of git.
