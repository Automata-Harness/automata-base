#!/bin/sh
# The Python runtime's type check, in the environment the tree declares.
#
# `ty.toml` names `.venv` because `dill` is the runtime's serializer and the
# vault suite imports PyYAML; a check against the host's `python3` would report
# those as missing imports and call a violation what is really an environment
# that was never built. So this script builds the environment itself, from the
# lock, before the checker runs:
#
#   uv sync --frozen --offline --reinstall
#
# `--frozen` never rewrites `uv.lock`; `--offline` never reaches the network.
# `--reinstall` repairs an environment that exists but is incomplete: a package
# removed behind uv's back leaves its audit marker claiming the environment is
# current, and a plain sync would leave `yaml` missing while reporting success.
# A cache that lacks a package is the gate's "could not run" (2), named with
# `uv` and the cache, because the alternative - ty reporting `dill` as a type
# error - is a violation the check never found.
#
# `--reinstall` uninstalls before it installs, so the sync and the probe that
# follows it are one critical section per checkout: `python_env_lock` below holds
# an advisory lock from before the sync until this script exits, and a second run
# in the same checkout waits for this one by name. Two worktrees do not wait for
# each other - the lock is under this checkout's own `target/gates`, beside its
# own `.venv`. H8.135 measures both halves; lib.sh's comment on the helper says
# why the gate lock could not cover this.
#
# The checker is pinned at 0.0.110 - the version this tree is clean under - and
# `pyproject.toml`'s dev group carries the pin so that `uv.lock` records it.
# The pin is the point: ty is 0.0.x preview, its rule set moves between
# releases, and a gate that ran whatever `ty` its shell found would answer a
# different question. This host already answers two: the login PATH has a
# 0.0.109 binary ahead of the gate's evidence PATH, where /usr/bin has 0.0.110.
#
# Every invocation therefore goes through `uv run --frozen`, which runs the
# binary the lock names and refuses to re-resolve the lock. `--offline` keeps
# the gate's no-network contract: a cache that lacks the wheel is "could not
# run", never a reason to fetch.
#
# The version is checked, not assumed. `ty --version` is written to the step
# log first and compared with the pin; a different version is exit 2 naming
# both, because a tree that is clean under one and red under the other is the
# gate answering a question nobody asked.
#
# Exit codes, the same three the gate uses:
#   0  clean
#   1  ty found a diagnostic, warning or error (its own exit, propagated)
#   2  the environment could not be built, or the pinned ty is absent or is
#      not the pinned version

set -eu

CDPATH=
# shellcheck source=scripts/gates/lib.sh
. "$(dirname -- "$0")/lib.sh"
cd "$ROOT"

ty_pin=0.0.110

if ! command -v uv >/dev/null 2>&1; then
    printf 'uv is not installed: the gate cannot build the declared Python environment; install uv and populate its cache\n' >&2
    exit 2
fi

# Taken before the sync and held until this script exits: see `python_env_lock`
# in lib.sh for the measurement, the per-checkout path, and why the gate lock is
# not this lock. The `uv` check above comes first so a host without uv is still
# the 2 that names uv, not a 2 about the lock.
python_env_lock ty

if ! uv sync --frozen --offline --reinstall; then
    printf 'uv sync --frozen --offline --reinstall failed: the uv cache does not hold every package uv.lock names; populate the cache and rerun (the gate does not use the network)\n' >&2
    exit 2
fi

env_python=.venv/bin/python
if [ ! -x "$env_python" ]; then
    printf 'the Python environment is missing: %s after uv sync --frozen --offline --reinstall; the sync did not create the interpreter\n' "$env_python" >&2
    exit 2
fi

# The probe asks the declared environment a question, so it runs in
# `python_env`: an inherited `PYTHONPATH` puts a directory ahead of `.venv` on
# `sys.path`, and the probe then reports "incomplete" about a `yaml` the caller
# supplied while the environment the lock describes is whole. That was the
# transient cannot-run H8.52 records: exit 2 from the repair, and the very next
# `import yaml` in a clean shell succeeding. The same variable is cleared for
# the pin and the checker below, for the reason `fixed_test_env`'s comment gives
# for the test step (H8.55).
#
# There is no retry here, and the absence is deliberate. A second probe was
# measured against two gates running at once on one checkout - which uninstall
# the packages in each other's window - and it did not help: 19 of 25 rounds red
# with the retry, 16 of 25 without. A retry that repairs nothing is dead code
# that claims a repair, and a retry that reports the *second* answer as clean
# would hide a real absence. What serialises that window is `python_env_lock`,
# taken above: the second run waits for this one by name and never probes inside
# its uninstall. Nothing here asks a question twice, so a missing package is
# still the 2 it always was.
#
# The concurrency this addresses was claimed to be the gate lock's job
# (`target/gates/gate.lock`) and never was. That lock serialises
# `dispatch.py merge` only; `run_gate`'s own docstring says verbatim "a lane's
# own evidence run is not the gate and is not serialised here", and this item's
# evidence command is a bare `bash scripts/gates/ty.sh`. Hence a lock of this
# script's own, per checkout rather than per repository: two worktrees have
# separate `.venv`s and separate `target/` directories and must not block each
# other.
if ! python_env "$env_python" -c "import dill, yaml" >/dev/null 2>&1; then
    printf 'the Python environment is incomplete: %s cannot import dill and yaml after uv sync --frozen --offline --reinstall\n' "$env_python" >&2
    exit 2
fi

ty_output=$(python_env uv run --frozen --offline ty --version 2>&1) || {
    printf 'the pinned ty is missing: `uv run --frozen --offline ty --version` failed after the sync; uv.lock names ty==%s and the environment must hold it\n%s\n' \
        "$ty_pin" "$ty_output" >&2
    exit 2
}
printf '%s\n' "$ty_output"
# The locked wheel answers exactly `ty 0.0.110`; a standalone build of the same
# release appends `(commit date)`. The comparison is the pin as the whole
# version: the exact string, or the pin followed by a space, never a prefix of
# a longer version such as 0.0.1100.
case "$ty_output" in
"ty $ty_pin" | "ty $ty_pin "*) ;;
*)
    printf 'ty answered %s but this tree pins %s (pyproject.toml dev group, uv.lock): ty is 0.0.x preview, its rule set moves between releases, so a different one would answer a different question\n' \
        "'$ty_output'" "$ty_pin" >&2
    exit 2
    ;;
esac

# `python_env` here too, and this is the half that matters most: with a hostile
# `PYTHONPATH`, ty resolved the caller's `yaml` and reported five diagnostics
# about a module the tree does not depend on - a *violation*, which is worse
# than the cannot-run above because it looks like a finding. The checker must
# answer about the environment `ty.toml` names, not about the shell.
#
# All three trees are checked, and they are one step because they are one
# claim: a Python file in this repository ships only when ty is clean on it
# (AGENTS.md).
# `python/` is the runtime a cell writes against; `scripts/` is the board, the
# census and the gate's own checkers, which no type checker read until H8.49;
# `fixtures/` is the code the gate runs, which no type checker read until
# H8.164 - `fixtures/security/run.py` is the census the security step executes,
# and the escape scripts are the attacks the live sandbox suite runs.
# `ty.toml` names all three trees, so the sibling imports in `scripts/coord`
# resolve rather than reporting `import-not-found` about an environment that was
# never described.
python_env uv run --frozen --offline ty check --error-on-warning python
python_env uv run --frozen --offline ty check --error-on-warning scripts
python_env uv run --frozen --offline ty check --error-on-warning fixtures
