# Restructure gates report (V1)

Date: 2027-01-02
Environment: local Linux, Rust 1.100, cargo offline, TZ=UTC, LC_ALL=C.UTF-8.
Target directories: existing component targets under
/home/fluffy/workspace/replen/replen/components/{base,daemon,tui,gui}/target
and the umbrella target for coord/bench (the /tmp tmpfs is 16 GiB, too small
for the full build artifacts).

## Layout audit

- check_language_boundaries.py: boundaries: 14 single-package repositories and
  boundaries are clean; self-test ok.
- check_contracts.py: plugin and REPL-Tool manifests resolve; self-test ok.
- Per-repository tracked Cargo.toml audit: each of the 14 repositories has
  exactly one tracked Cargo.toml at its root (no nested package manifests).
- replen-base gitlinks: 21 total = 13 Cargo component repositories
  (components/replen-base is a symlink to .., components/replend and the 12
  components/replen-\* repositories) + 8 plugin/REPL-Tool repositories
  (plugins/{goal,sdk,todo,ui-panels}, repl-tools/{git,knowledge,todo,workspace}).
- Old workspace paths absent in replen-base: crates/, components/base,
  components/daemon, components/tui, components/gui, src/replen-sandbox-exec.

## replen-base (root package)

Command log: /tmp/opencode/base-v1.log

- cargo fmt --all -- --check: exit 0.
- cargo clippy --all-targets --all-features --locked --offline -- -D warnings: exit 0.
- RUSTDOCFLAGS=-Dwarnings cargo doc --no-deps --all-features --locked --offline: exit 0.
- cargo test --locked --offline: exit 0.
- cargo test --no-default-features --features ui --locked --offline: exit 0.
- cargo test --no-default-features --features mcp --locked --offline: exit 0.
- cargo test --features full,testkit --locked --offline: exit 0.
- Root docs/config checks: check_docs_links.py, check_docs_examples.py,
  check_hot_reload_docs.py and check_ci_config.py exit 0.
- Root gates: scripts/ci/gates.sh final log /tmp/opencode/root-gates-final.log
  EXIT=0 (shell-lint, format, rust-deps, hygiene, checkout-submodules,
  cargo fmt, clippy all-targets all-features, rustdoc -Dwarnings, cargo test,
  integration_gate, compat).
- Python runtime tests: UV_OFFLINE=1 uv run --frozen python -m pytest python/tests -q
  exit 0 (see base report).
- Go plugins and Python REPL-Tools: all tests exit 0.

## Other 13 repositories

Per-repo log directory: /tmp/opencode/repo-verify/<repo>.log
Each repository runs: cargo fmt --all -- --check, cargo clippy --all-targets
--locked --offline -- -D warnings, RUSTDOCFLAGS=-Dwarnings cargo doc --no-deps
--locked --offline, cargo test --locked --offline; replen-ui-web also runs
cargo check --target wasm32-unknown-unknown --locked --offline and
scripts/build-web.sh --assets-only --out-dir /tmp/opencode/ui-web-assets.

| Repository          | Result | Notes                                                                                                                                         |
| ------------------- | ------ | --------------------------------------------------------------------------------------------------------------------------------------------- |
| replen-daemon       | exit 0 | fmt, clippy, doc, test (855 lib passed + 3 embedding; 3 ignored)                                                                              |
| replen-tui-lib      | exit 0 | fmt, clippy, doc, test                                                                                                                        |
| replen-tui          | exit 0 | fmt, clippy, doc, test                                                                                                                        |
| replen-tui-mcp      | exit 0 | fmt, clippy, doc, test                                                                                                                        |
| replen-gui-lib      | exit 0 | fmt, clippy, doc, test (12 tests across suites)                                                                                               |
| replen-gui          | exit 0 | fmt, clippy, doc, test                                                                                                                        |
| replen-cli          | exit 0 | fmt, clippy, doc, test (90 tests)                                                                                                             |
| replend             | exit 0 | fmt, clippy, doc, test (2 tests)                                                                                                              |
| replen-web          | exit 0 | fmt, clippy, doc, test                                                                                                                        |
| replen-coord        | exit 0 | fmt, clippy, doc, test (34 + 2 tests)                                                                                                         |
| replen-bench        | exit 0 | fmt, clippy, doc, test (31 + 5 tests)                                                                                                         |
| replen-ui-web       | exit 0 | after formatting commit dff19be: fmt, clippy, doc, cargo test (26 passed), wasm32 check, build-web assets-only -> /tmp/opencode/ui-web-assets |
| replen-sandbox-exec | exit 0 | fmt, clippy, doc, test (22 + 18 + 12 + 1 tests)                                                                                               |

Logs: /tmp/opencode/repo-verify/<repo>.log. The only V1 fix needed was
formatting replen-ui-web/src/lib.rs (commit dff19be in replen-ui-web,
base pin f294671); the subsequent rerun exited 0.

## Evidence

- /tmp/opencode/base-v1.log
- /tmp/opencode/repo-verify/
- /tmp/opencode/root-gates-final.log
- verification/package-audit.md
