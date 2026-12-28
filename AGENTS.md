# automata-base - project facts

Read `~/workspace/automata/AGENTS.md` first; global policy is
`~/.config/opencode/AGENTS.md`.

Headless Rust engine/facade plus the Python runtime under `python/` and bundled extension copies. Python: `uv sync --frozen`, then `uv run --frozen pytest python/tests`; single test `uv run --frozen pytest python/tests/test_x.py::test_name`. Rust: `bash scripts/ci/gates.sh`.

Commit with Angular + DCO as in the workspace policy. Keep secrets, runtime
state, caches and built binaries out of git.
