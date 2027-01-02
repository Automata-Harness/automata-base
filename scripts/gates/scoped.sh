#!/bin/sh
# The scoped gate: the steps a merge's own diff can move, and nothing else.
#
# `offline.sh` is the **release gate** and runs every step over every crate. A
# merge used to run it too, which cost six to forty minutes per landing on this
# host for a change that touched one crate and one document: `cargo test
# --workspace` over sixty crates plus 219 board tests. A merge needs the steps
# its own diff can break. The full run belongs to the release gate, once every
# work item has landed.
#
# **The trade this makes, stated so nobody discovers it later.** The test step
# runs the changed crates and their reverse-dependency closure: a dependent
# whose *tests* break on a behaviour change is caught here, because it is in the
# closure, and `tests.sh` prints the crates it skipped. What the closure cannot
# see is a macro, a build script or a feature flag resolved outside the workspace
# graph; a diff touching `Cargo.toml`, `Cargo.lock` or `scripts/scaffold.py`
# runs `--workspace` instead and says why, and a change the graph cannot express
# still needs `--workspace` by hand.
#
# What is never skipped: the cheap structural steps. Census, ownership, board
# validation and formatting are seconds each and they catch the breakage that
# makes every later step meaningless. Everything expensive is conditional on a
# path that can actually move it, and every step that is skipped is named with
# the reason it cannot be reached - a silent skip is not a pass.
#
# Usage
#   bash scripts/gates/scoped.sh [BASE]
#
# BASE is the commit to diff against. Default: the staged merge (`MERGE_HEAD`
# is set and the index holds the merge result, which is how `dispatch.py merge`
# runs it), otherwise `replen/dev...HEAD` for a lane checking its own evidence.
#
# Exit codes follow the gate contract:
#   0  every step this diff can move is green
#   1  a step found a violation
#   2  a step could not run

set -eu

CDPATH=
ROOT=$(CDPATH='' cd -- "$(dirname -- "$0")/../.." && pwd)
cd "$ROOT"

# shellcheck source=scripts/gates/lib.sh
. "$(dirname -- "$0")/lib.sh"

command -v python3 >/dev/null 2>&1 || {
    printf 'CANNOT RUN  python3 is not installed\n' >&2
    exit 2
}

# A missing cargo is a host that cannot judge a Rust tree, not a tree
# violation. Without this the format step is the first to touch it and exits
# 127, which `run_step` reports as a red step - a cannot-run recorded as a
# failure. `tests.sh` also requires it, but that is after format, lint and
# rustdoc, so the gate would already have named the wrong step (the F0.2
# contract: a missing tool is exit 2, never 1).
require cargo

# The gate's own preamble runs Python too, so it takes the same wrapper as the
# steps below: a `pathlib.py` on the caller's `PYTHONPATH` made this line print
# the shadow's message and exit 2 before a single step ran, which is the
# cannot-run that discards a landing. `fixed_test_env` is defined by the `lib.sh`
# sourced above, so it is available here (H8.152).
workspace=$(fixed_test_env python3 scripts/coord/workspace.py) || exit 2

# The integration branch, named once. `scripts/coord/dispatch.py` derives the
# same name from its `BRANCH_NAMESPACE`, and `crates/replen-git`'s
# `integration_branch()` from the same value in Rust; the gate is shell and
# cannot import either, so this is its one spelling.
INTEGRATION_BRANCH=replen/dev

# --------------------------------------------------------------------- the diff
# A staged merge is the case this gate exists for: `dispatch.py merge` stages
# the lane, runs the gate, and commits only if it is green.
if [ $# -ge 1 ]; then
    base=$1
    range="$base...HEAD"
elif git rev-parse -q --verify MERGE_HEAD >/dev/null 2>&1; then
    base=""
    range=""
elif git rev-parse -q --verify "$INTEGRATION_BRANCH" >/dev/null 2>&1; then
    base="$INTEGRATION_BRANCH"
    range="$INTEGRATION_BRANCH...HEAD"
else
    # Neither a staged merge nor the integration branch. The old rule left the
    # base empty here and gated the staged index instead, which in a checkout
    # with a clean index means the gate ran over no paths at all and said
    # nothing about it: the silent under-gating this gate exists to prevent,
    # and it would have been every lane's evidence run the moment the branch
    # was renamed. A run that cannot know what it is gating is exit 2.
    cannot_run "neither a staged merge nor the integration branch $INTEGRATION_BRANCH exists, so this run cannot tell which paths it is gating"
fi

if [ -n "${range:-}" ]; then
    changed=$(git diff --name-only "$range")
else
    changed=$(git diff --cached --name-only)
fi

if [ -z "$changed" ]; then
    printf 'note: no changed paths against %s; only the structural steps run\n' \
        "${range:-the index}"
fi

has() {
    # has <prefix> - is any changed path under it?
    printf '%s\n' "$changed" | grep -q "^$1" || return 1
}

# The crates a diff touches, from `crates/<name>/...` and `benches/<name>/...`.
crates=$(printf '%s\n' "$changed" |
    sed -n -e 's#^crates/\([^/]*\)/.*#\1#p' -e 's#^benches/\([^/]*\)/.*#\1#p' |
    sort -u)

pkgs=""
for crate in $crates; do
    pkgs="$pkgs -p $crate"
done

printf 'scoped gate: %s changed path(s), %s crate(s)%s\n' \
    "$(printf '%s\n' "$changed" | grep -c . || true)" \
    "$(printf '%s\n' "$crates" | grep -c . || true)" \
    "$(printf '%s' "$pkgs" | sed 's/^/:/')"

# ------------------------------------------------- always: seconds, structural
# **Every interpreter invocation in this file runs under `fixed_test_env`**
# (lib.sh): the steps below, and the `$(...)` preamble that resolves `$workspace`
# before any step exists. The property is about the interpreter, not
# about which module a script imports: a `PYTHONPATH` entry shadows *any* import,
# stdlib included. `python3 scripts/scaffold.py --check` dies on a shadowed
# `tomllib` exactly as `.venv/bin/pytest` dies on a shadowed `_pytest`, and
# `python3 scripts/coord/workspace.py` dies on a shadowed `pathlib` - the last of
# those before a single step runs, so it is the gate's cannot-run (2) rather than
# a violation. The wrapper costs one `env` exec, and a site left bare would make
# this gate immune only to the `PYTHONPATH` somebody happened to observe, which
# is immunity by luck; `merge` aborts the landing on a red step, so a red that
# depends on the invoking shell discards a healthy merge (H8.152, H8.55 for the
# release gate's test step).
#
# Read top to bottom, this file has exactly one interpreter invocation outside a
# `run_step`: the `$workspace` substitution in the preamble, and it is wrapped
# too. Everything else that is not a wrapped step is `git`, `printf`,
# `sed`/`grep`, or a cargo step, none of which reads `sys.path`.
#
# The cargo steps stay bare - `format`, `lint` and `rustdoc` read no Python
# and have no `sys.path` - and `ty.sh`/`ruff.sh` stay bare because
# they clear the trio themselves through `python_env()`; wrapping them here would
# compose two wrappers for one need.
run_step "census" fixed_test_env python3 scripts/scaffold.py --check
run_step "ownership" fixed_test_env python3 scripts/gates/ownership.py
run_step "board" fixed_test_env python3 scripts/coord/dispatch.py --todo-dir "$workspace/todo" validate
run_step "format" cargo fmt --all --check

# ---------------------------------------------------- conditional on the paths
if has 'scripts/coord/' || has "$workspace/todo/" || has "$workspace/workflows/" ||
    has 'scripts/coord/fields.md'; then
    run_step "board tests" fixed_test_env python3 scripts/coord/dispatch_test.py
    run_step "workflow tests" fixed_test_env bash scripts/gates/workflow.sh
    run_step "evidence tests" fixed_test_env python3 scripts/coord/evidence_test.py
else
    skip "board tests" "no board, record or workflow path changed"
    skip "workflow tests" "no board, record or workflow path changed"
    skip "evidence tests" "no board, record or workflow path changed"
fi

if has 'prompts/' || has 'crates/replen-roles/'; then
    run_step "prompts" fixed_test_env python3 scripts/gates/prompts.py
    run_step "prompts controls" fixed_test_env python3 scripts/gates/prompts_test.py
else
    skip "prompts" "no prompt or role path changed"
    skip "prompts controls" "no prompt or role path changed"
fi

if has "$workspace/skills/"; then
    run_step "skills" fixed_test_env python3 scripts/gates/skills.py
else
    skip "skills" "no skill path changed"
fi

if has 'Cargo.toml' || has 'Cargo.lock' || has 'scripts/scaffold.py'; then
    run_step "deps" fixed_test_env python3 scripts/gates/deps.py
    run_step "deps tests" fixed_test_env python3 scripts/gates/deps_test.py
else
    skip "deps" "no manifest or census path changed"
    skip "deps tests" "no manifest or census path changed"
fi

if printf '%s\n' "$changed" | grep -q '\.rs$'; then
    run_step "unsafe census" fixed_test_env python3 scripts/gates/unsafe.py
    run_step "tmpdir" fixed_test_env python3 scripts/gates/tmpdir.py
else
    skip "unsafe census" "no Rust source changed"
    skip "tmpdir" "no Rust source changed"
fi

if [ -n "$pkgs" ]; then
    # shellcheck disable=SC2086
    run_step "lint" cargo clippy $pkgs --all-targets --locked -- -D warnings
    # shellcheck disable=SC2086
    run_step "rustdoc" env RUSTDOCFLAGS=-Dwarnings cargo doc $pkgs --no-deps --locked
else
    skip "lint" "no crate changed"
    skip "rustdoc" "no crate changed"
fi

# The targeted test step: the changed crates and their transitive
# reverse-dependency closure, so a consumer whose *tests* break on a behaviour
# change reds the landing. That is the F0.11 case: `replen-secrets` changed
# `SecretError::Empty`, `replen-cli` never mapped it, and a landing that tested
# only the changed crate left `replen/dev` red. A crate the diff cannot move is
# the release gate's. `tests.sh` owns the closure computation, the
# skipped-crate report, the sandbox launcher the CLI's tests exec, and the
# `--workspace` fallback for a manifest or generator change the dependency
# graph cannot see. A diff that touches neither a crate nor one of those paths
# has nothing for this step to test.
#
# The set the step chose lives in its log, and the bound is stated here so a
# reader of the digest knows what the gate did not prove without opening a log.
# The closure is transitive, not direct: a consumer's consumer is in it. What
# the graph cannot express - a macro, a build script, a feature flag, a
# generated file - is the report's job to name, and `tests.sh` forces
# `--workspace` when `Cargo.toml`, `Cargo.lock` or `scripts/scaffold.py`
# changed. A silent narrowing would be the defect; a stated bound is not.
if [ -n "$pkgs" ] || has 'Cargo.toml' || has 'Cargo.lock' ||
    has 'scripts/scaffold.py'; then
    printf '    test: changed crates and their transitive reverse-dependency\n'
    printf '          closure, from cargo metadata; a macro, build script,\n'
    printf '          feature flag or generated file needs --workspace and the\n'
    printf '          report must say so\n'
    if [ -n "${range:-}" ]; then
        run_step "test" fixed_test_env bash scripts/gates/tests.sh --changed "$base"
    else
        run_step "test" fixed_test_env bash scripts/gates/tests.sh --staged
    fi
    # The step prints the set it chose into its own log; echo it so the digest
    # names the crates this landing tested rather than only saying `ok`. The
    # bound above is printed either way, including on the red run where the
    # step's log tail carries this block.
    grep '^tests: ' "$step_log" | sed 's/^tests: /          /' || true
else
    skip "test" "no crate, manifest or generator changed"
fi

if has 'python/' || has 'scripts/' || has 'fixtures/' || has 'ty.toml' ||
    has 'pyproject.toml'; then
    # `ty.sh` and `ruff.sh` clear the Python trio themselves, through `python_env`
    # in lib.sh: they build `.venv` and ask it questions, so they take the
    # wrapper at their own site and this gate must not wrap them twice.
    #
    # The `fixtures/`, `ty.toml` and `pyproject.toml` predicates are not
    # decoration. `fixtures/` is code both checkers read since H8.164, and
    # `ty.toml` and `pyproject.toml` are the two files whose roots, exclusions
    # and per-file ignores decide *what* they read: a diff that touches only
    # those moves the check without touching a single `.py` file. Before this
    # predicate carried them, a landing that edited `ty.toml`'s `exclude` ran no
    # Python step at all.
    run_step "ty (python, scripts, fixtures)" bash scripts/gates/ty.sh
    run_step "ruff (python, scripts, fixtures)" bash scripts/gates/ruff.sh
    # The step above proves the tree is clean; this one proves the steps reach
    # it. `offline.sh` runs it too, and for the same reason: a `run_step` whose
    # command names nothing is green, and `ty.toml`'s root decides module
    # resolution rather than which files are checked. Without this step a
    # landing could widen the predicate above and still land a `ty.toml` that
    # excludes the tree, because `ty.sh` would exit 0 over a walk that read
    # nothing.
    #
    # Wrapped like every other interpreter invocation in this file: the case
    # imports `tomllib`, `pathlib` and `tempfile`, and a caller's `PYTHONPATH`
    # shadows any of them before the first case runs.
    run_step "fixtures checked" fixed_test_env python3 scripts/gates/fixtures_test.py
    # `fixed_test_env` is not decoration here. This is the only step in either
    # gate that runs pytest against the declared `.venv`, and a caller's
    # `PYTHONPATH` puts a directory ahead of it on `sys.path`: a nix profile's
    # 3.13 pytest made `.venv/bin/pytest` die on
    # `ImportError: cannot import name '_console_main'`. `merge` runs this gate on
    # the integrated tree and aborts the landing on a red step, so an unwrapped
    # step discards a healthy merge for a property of the shell that started it
    # (H8.152, and H8.55 for the same defect on the release gate's test step).
    run_step "python tests" fixed_test_env env PATH="/usr/bin:$PATH" uv run pytest python/tests -q
else
    skip "ty (python, scripts, fixtures)" "no Python source changed"
    skip "ruff (python, scripts, fixtures)" "no Python source changed"
    skip "fixtures checked" "no Python source changed"
    skip "python tests" "no Python source changed"
fi

if has 'scripts/gates/'; then
    # Wrapped like the rest: the case is itself Python, and its controls run
    # `python3` to ask whether a module is importable. Wrapping the parent is
    # what makes those controls ask about the shim it builds rather than about
    # the caller's shell (measured: the shadow reds this step bare and greens it
    # wrapped).
    run_step "exit codes" fixed_test_env bash scripts/gates/exit_codes_test.sh
    # The test step's own controls travel with the gate script edit that can
    # break the selector: a change to `tests.sh` is the one most likely to
    # narrow it silently.
    run_step "tests controls" fixed_test_env python3 scripts/gates/tests_test.py
    run_step "preflight controls" fixed_test_env python3 scripts/gates/preflight_test.py
    # The landing's own control: a two-crate fixture whose consumer must red
    # the test step, the set and bound the digest prints, and the two
    # cannot-run arms. A change to `scoped.sh` is the change most likely to
    # narrow the landing, so its control travels with it.
    run_step "scoped controls" fixed_test_env bash scripts/gates/scoped_test.sh
else
    skip "exit codes" "no gate script changed"
    skip "tests controls" "no gate script changed"
    skip "preflight controls" "no gate script changed"
    skip "scoped controls" "no gate script changed"
fi

# `lsp`, `golden retrieval` and `doctor` execute no Python: the first two are
# `cargo test` (and `retrieval.sh` already applies `fixed_test_env` to its own
# test), and `doctor` is `cargo run` over a Rust checker with no interpreter in
# it. Nothing here has a `sys.path`, so nothing here is wrapped.
if has 'crates/replen-lsp/' || has 'crates/replen-graph/' || has 'crates/replen-coord/'; then
    run_step "lsp" bash scripts/gates/lsp.sh
else
    skip "lsp" "no lsp, graph or coord path changed"
fi

if has 'crates/replen-knowledge/' || has 'crates/replen-research/'; then
    run_step "golden retrieval" bash scripts/gates/retrieval.sh
    run_step "retrieval controls" fixed_test_env python3 scripts/gates/retrieval_test.py
else
    skip "golden retrieval" "no knowledge or research path changed"
    skip "retrieval controls" "no knowledge or research path changed"
fi

# Parity is a claim about the migration records and about the tree's own tool
# surface, so the paths that can move it are the records and the two files that
# read them - never `benches/`. This step used to be keyed on `benches/`, which
# is the benchmark path: the one change that should run it, an edit to a record
# or to the gate, skipped it, and a change to a benchmark ran a step whose answer
# a benchmark cannot move. The condition and the step belonged to different
# features (H8.153).
#
# The controls are keyed on the same paths, and that is deliberate: a control
# skipped on the condition its gate runs on is a control that never runs. A
# change to `parity_test.py` runs both, because the control's own edit is the
# change most likely to break it.
#
# `all` is not decoration. `parity.sh` refuses a wrong argument count with 2
# before it asks the interpreter anything, and `run_step` carries a step's 2 as
# the gate's CANNOT RUN - so a bare invocation is a scoped gate that cannot run
# on every diff that reaches it, whatever the tree says.
if has 'docs/migration/' || has 'scripts/gates/parity.sh' ||
    has 'scripts/gates/parity.py' || has 'scripts/gates/parity_test.py'; then
    run_step "parity" fixed_test_env bash scripts/gates/parity.sh all
    run_step "parity controls" fixed_test_env python3 scripts/gates/parity_test.py
else
    skip "parity" "no migration record or parity script changed"
    skip "parity controls" "no migration record or parity script changed"
fi

if has 'crates/replen-cli/' || has "$workspace/skills/"; then
    run_step "doctor" bash scripts/gates/doctor.sh
else
    skip "doctor" "no cli or skill path changed"
fi

if has "$workspace/records/" || has 'docs/'; then
    run_step "records" fixed_test_env bash scripts/gates/records.sh
    run_step "records controls" fixed_test_env python3 scripts/gates/records_test.py
else
    skip "records" "no record or document path changed"
    skip "records controls" "no record or document path changed"
fi

printf '\nOK  scoped gate clean   (logs: target/gates/)\n'
printf '    The release gate is `bash scripts/gates/offline.sh`: it runs every\n'
printf '    step over every crate, including the suites this diff cannot move.\n'
