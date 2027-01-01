# replen-base - project facts

Read `~/workspace/replen/AGENTS.md` first; global policy is
`~/.config/opencode/AGENTS.md`.

Headless Rust engine/facade plus the Python runtime under `python/` and bundled extension copies. Python: `uv sync --frozen`, then `uv run --frozen pytest python/tests`; single test `uv run --frozen pytest python/tests/test_x.py::test_name`. Rust: `bash scripts/ci/gates.sh`.

Checkout replen binaries build or update required sibling binaries with the
same profile; `REPLEN_NO_AUTOBUILD=1` disables checkout auto-build.

Commit with Angular + DCO as in the workspace policy. Keep secrets, runtime
state, caches and built binaries out of git.
