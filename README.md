# automata-base

Private repository. Headless engine and `automata-base` embedding facade, configuration/migration/permissions/plugin host/REPL-Tool host, protocol/client and CPython runtime.

- Pre-production active/default branch: `main` (direct pushes allowed; single squashed `chore: init v0.1` history). Production branch and release policy activates later.
- Commits: Angular format with DCO sign-off; PR title checked with the same checker.
- Required check: `ci-required` (fail-closed aggregate). Local gate: `bash scripts/ci/gates.sh`; hygiene: `python3 scripts/ci/hygiene.py`; commits: `python3 scripts/ci/check_commits.py`.
- All repositories remain private. No crates.io/PyPI/npm/Pages/public release while private; publishing checks are dry-run only.

## Agent surface

The model works in daemon-owned persistent Python and program terminals. Chat
Sessions own terminals (default reserved id `main`); Python calls use the
pre-bound `automata` package and canonical `automata.<module>.<tool>(...)`.
The retired `tools.*` namespace and `rrepl` return a typed `tool.removed`
refusal. Program terminals accept direct argv only (no shell interpreters or
scripts). See docs/repl-terminals.md, docs/hot-reload.md and docs/tui.md.

- Package/module layout and configuration contract: see `docs/` in the umbrella repository and the root plan in `~/.opencode/plan/automata-private-multirepo-todolist.md`.
