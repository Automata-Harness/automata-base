#!/bin/sh
# The Python tree's lint and format check, in the environment the tree declares.
#
# The checker is pinned at 0.17.6 - the version R2.30 and R2.31 measured the
# tree clean with - and `pyproject.toml`'s dev group carries the pin so that
# `uv.lock` records it. The pin is the point: the rule set and the formatter's
# output move between minor versions, so a gate that ran whatever `ruff` its
# shell found would answer a different question. This host is exactly that
# shadow: a 0.15.14 binary sits ahead of 0.17.6 on PATH, and the earlier counts
# taken through it hid R2.30i's delta.
#
# Every invocation therefore goes through `uv run --frozen`, which runs the
# binary the lock names and refuses to re-resolve the lock. `--offline` keeps
# the gate's no-network contract: a cache that lacks the wheel is "could not
# run", never a reason to fetch. `uv sync --frozen --offline --reinstall` runs
# first for the reason `ty.sh`'s header gives: a package removed behind uv's
# back leaves its audit marker claiming the environment is current, and the
# plain run would then fall back to PATH's ruff.
#
# The version is checked, not assumed. `ruff --version` is written to the step
# log first and compared with the pin; a different version is exit 2 naming
# both, because a tree that is clean under one and red under the other is the
# gate answering a question nobody asked.
#
# Exit codes, the same three the gate uses:
#   0  clean: no lint finding and no file the formatter would rewrite
#   1  ruff found a finding, or `ruff format --check` found a file (its 1)
#   2  the environment could not be built, or the pinned ruff is absent or is
#      not the pinned version

set -eu

CDPATH=
# shellcheck source=scripts/gates/lib.sh
. "$(dirname -- "$0")/lib.sh"
cd "$ROOT"

ruff_pin=0.17.6

if ! command -v uv >/dev/null 2>&1; then
    printf 'uv is not installed: the gate cannot build the declared Python environment; install uv and populate its cache\n' >&2
    exit 2
fi

# The same critical section `ty.sh` takes, on the same `.venv` and the same
# per-checkout lock file: `uv sync --reinstall` uninstalls before it installs, so
# this run and a concurrent `ty.sh` would otherwise probe inside each other's
# window. lib.sh's comment on `python_env_lock` has the measurement and the path;
# `exit_codes_test.sh` holds *this* step's lock case, so an edit that drops the
# call below reds the contract test instead of passing in silence.
python_env_lock ruff

if ! uv sync --frozen --offline --reinstall; then
    printf 'uv sync --frozen --offline --reinstall failed: the uv cache does not hold every package uv.lock names; populate the cache and rerun (the gate does not use the network)\n' >&2
    exit 2
fi

ruff_output=$(python_env uv run --frozen --offline ruff --version 2>&1) || {
    printf 'the pinned ruff is missing: `uv run --frozen --offline ruff --version` failed after the sync; uv.lock names ruff==%s and the environment must hold it\n%s\n' \
        "$ruff_pin" "$ruff_output" >&2
    exit 2
}
printf '%s\n' "$ruff_output"
case "$ruff_output" in
"ruff $ruff_pin") ;;
*)
    printf 'ruff answered %s but this tree pins %s (pyproject.toml dev group, uv.lock): the rule set and the formatter move between versions, so a different one would answer a different question\n' \
        "'$ruff_output'" "$ruff_pin" >&2
    exit 2
    ;;
esac

# The same `python_env` as `ty.sh`'s, for the same reason and with the same
# evidence: the checker answers about the environment `uv.lock` names, and the
# caller's `PYTHONPATH`, `PYTHONHOME` and `PYTHONSTARTUP` redirect that answer
# instead of giving it. H8.52 records the shape - a cannot-run that depends on
# the shell that started the gate - and this wrapper had it twice: at the pin
# above and at the checks below.
python_env uv run --frozen --offline ruff check python
python_env uv run --frozen --offline ruff format --check python
# The same two checks over `scripts/`: the board, the census and the gate's own
# checkers. `pyproject.toml`'s per-file ignores name the two things those files
# legitimately do differently - a script's stdout is its report, and a test is
# an assertion - and every other rule applies to them exactly as it does to the
# runtime (H8.49).
python_env uv run --frozen --offline ruff check scripts
python_env uv run --frozen --offline ruff format --check scripts
# `fixtures/` is code this gate runs, not data it reads: the census in
# `fixtures/security/run.py` is what the security step executes, and the escape
# scripts are the attacks the live sandbox suite runs. It was in neither checker's
# path, so 245 findings lived in files no step read (H8.164). The rules a
# fixture legitimately breaks are named per directory in `pyproject.toml`'s
# per-file ignores, each with the behaviour that would break if it were
# satisfied, and a rule that is not named still applies here.
#
# There is no `format --check` over `fixtures/`, and that absence is the one
# deliberate asymmetry. `fixtures/coverage/sources/python/cosmetic.py` exists to
# differ from `mod.py` cosmetically - two-space indents, a renamed local - and
# the coverage tool compares the two files to prove it reads a cosmetic change
# as the same symbol. A formatter would rewrite the fixture into the thing it
# exists to differ from, so the formatter is what is excluded and the lint is
# what covers the directory. `ruff check` still reads every file.
python_env uv run --frozen --offline ruff check fixtures
