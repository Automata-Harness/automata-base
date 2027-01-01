#!/bin/sh
# The live gate: the real runtime under the real boundary.
#
# SPEC.md section 12 defines a live gate as "end-to-end with a real model". That
# step does not exist yet: the provider adapter is here but there is no daemon
# budget to spend, so no model call is made by this gate. What does exist is the
# next layer down, and R2.13 built it: a real CPython kernel started through
# `replen-sandbox-exec` with the kernel profile, plus the suites that kill it,
# restart it and run the escape fixtures through a cell. Those are the `#[ignore]`
# tests in `crates/*/tests/live_*.rs`, and this is where they run.
#
# # Why `#[ignore]` is the marking, and why the count is read
#
# The offline gate runs `cargo test --workspace`, which skips an ignored test.
# That is the whole mechanism by which a live suite never runs in the offline
# gate. This gate runs each live target with `--ignored`, asserts the number of
# tests that passed, and asserts that none was skipped: `cargo test -- <filter>`
# exits 0 when the filter matches nothing, and a run without `--ignored` still
# prints a passed count for the tests it did not skip, so both numbers are read.
# `scripts/coord/evidence.py` calls the first shape VACUOUS for the same reason.
#
# # The opt-in
#
# `REPLEN_LIVE=1`, before any tool is looked for. The gate will spend money the
# moment a provider/model step lands, and F0.2's exit-code contract
# (`scripts/gates/exit_codes_test.sh`) proves the refusal is exit 2, from the
# real script, with no tool touched.
#
# # The chain
#
# Offline, then the live suites: a live run over a tree that fails its own
# correctness gate proves nothing. The integration gate is **not** chained. It
# runs no suite of its own yet - it prints `no integration suite wired (owner:
# F0.7/P1.1)` and reds only when an integration suite appears - and nothing this
# gate runs is a cassette, a mock or an adapter. This omission is named here so
# it is a gap rather than a quiet skip.
#
# # Exit codes
#   0  clean
#   1  a violation
#   2  the gate could not run (no opt-in, or a required tool is missing)

set -eu

CDPATH=
# shellcheck source=scripts/gates/lib.sh
. "$(dirname -- "$0")/lib.sh"
cd "$ROOT"

[ "${REPLEN_LIVE:-}" = "1" ] || cannot_run \
    "REPLEN_LIVE is not 1: the live gate spends money and is opt-in only"

# The same floor `offline.sh` states, checked before this gate's own steps. The
# chained offline gate checks it again; a standalone live run must give the same
# answer rather than reach a step with an interpreter the tree refuses. The
# floor owns the missing-interpreter answer too, so no `require python3` stands
# in front of it.
require_python_314
require cargo
require rustfmt
require cargo-clippy
# `fixed_test_env` below runs each live suite through `env`.
require env

# ---------------------------------------------------------------- the gate

run_step "offline gate" sh "$ROOT/scripts/gates/offline.sh"

# The live suites need the launcher beside their test binaries, and the offline
# gate's `cargo test --workspace` already built it. The explicit build is the
# gate's own statement of the prerequisite: a cached test graph that skipped the
# bin would otherwise fail inside the suite with a message about a missing file.
run_step "sandbox launcher" cargo build -p replen-sandbox-exec --locked

# The lookup is done once, outside the step, so the digest can say whether the
# placeholder applies after the step passes. The set of live targets does not
# change during a run.
live_found=$(ls crates/*/tests/live_*.rs 2>/dev/null || true)
step "live suites"
(
    set -eu
    # The live suites are test steps, so they run with the gate's fixed
    # environment (`fixed_test_env`): a suite's verdict must not depend on the
    # shell the gate inherited. The offline gate it chains uses the same helper.
    found=$live_found
    if [ -z "$found" ]; then
        # A tree without a live suite has nothing to run. The *digest* carries
        # the placeholder line - one place, so the line a reader sees and the
        # line the contract test reads cannot drift - and this branch is what
        # keeps the loop below from running over nothing.
        echo "there is no crates/*/tests/live_*.rs target in this tree"
        exit 0
    fi
    ran=0
    for file in $found; do
        crate_dir=${file%/tests/*}
        package=${crate_dir##*/}
        name=${file##*/}
        target=${name%.rs}
        log="$step_log.$target"
        if ! fixed_test_env cargo test -p "$package" --test "$target" --locked -- --ignored >"$log" 2>&1; then
            cat "$log"
            exit 1
        fi
        passed=$(grep -o '[0-9][0-9]* passed' "$log" | tail -n 1)
        passed=${passed% passed}
        case "$passed" in
        '' | *[!0-9]*)
            echo "$target: the run reported no N passed line, so nothing is proven:"
            cat "$log"
            exit 1
            ;;
        0)
            echo "$target: --ignored ran 0 tests; that is a vacuous pass, not a green suite"
            cat "$log"
            exit 1
            ;;
        esac
        # A run without `--ignored` still prints `N passed` for the tests that
        # were not skipped, so the passed count alone cannot tell the two apart:
        # the ignored count is what proves the flag reached the harness. With
        # `--ignored` every selected test runs and this is 0; without it, the
        # ignored live tests are counted here and the step is red.
        ignored=$(grep -o '[0-9][0-9]* ignored' "$log" | tail -n 1)
        ignored=${ignored% ignored}
        case "$ignored" in
        '' | *[!0-9]*)
            echo "$target: the run reported no N ignored line, so the flag is unproven:"
            cat "$log"
            exit 1
            ;;
        0) ;;
        *)
            echo "$target: $ignored test(s) were ignored, so --ignored did not run them:"
            cat "$log"
            exit 1
            ;;
        esac
        echo "$target: $passed live test(s) passed, none ignored"
        ran=$((ran + passed))
    done
    if [ "$ran" -eq 0 ]; then
        echo "the live suite matched no test: a filter that matches nothing exits 0"
        exit 1
    fi
    echo "live suites: $ran test(s) passed; the offline gate ran none of them"
) >"$step_log" 2>&1 && pass || fail
# The placeholder is the digest line, printed from one place: the step above
# runs the suite when there is one, and this is what the gate says when there is
# not. `scripts/gates/exit_codes_test.sh` asserts both directions - the line
# with no live target, and no line with one - so deleting this print reds the
# contract test rather than quietly turning a declared gap into a silent pass.
if [ -z "$live_found" ]; then
    printf '      no live suite wired (owner: F0.7/P1.1)\n'
fi

# The provider/model step is the one SPEC.md section 12 calls "end-to-end with
# a real model", and it is P1.1's. This gate runs the kernel suites below it and
# says so with a declared line the exit-code contract asserts, rather than
# ending on an OK that reads as if the whole live gate ran.
step "provider/model suite"
(
    echo "no provider/model suite wired (owner: P1.1)"
    echo "The real provider and model step is P1.1's. The kernel suites above are"
    echo "what this gate proves until then; this line is asserted by"
    echo "scripts/gates/exit_codes_test.sh so it cannot be dropped in silence."
) >"$step_log" 2>&1 && pass || fail
printf '      no provider/model suite wired (owner: P1.1)\n'

printf '\nOK  live gate clean   (offline + live kernel suites; no provider/model suite wired; owner: P1.1)\n'
