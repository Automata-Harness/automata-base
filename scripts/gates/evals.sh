#!/bin/sh
# The eval gate: the behavioural suite, and the record of its shape.
#
# Contract (SPEC.md section 12): the offline gate runs with no model and no
# network, and a later gate over a red earlier one is meaningless, so this
# script stops at the first red step.
#
# What it proves, and what it does not
#   It proves that the fast tier and the full tier pass, that each named guard
#   in each test binary actually ran, that the whole suite runs in under five
#   minutes, that the vector has as many passing evals as `evals/catalogue.txt`
#   records, and that the suite still matches that file - so deleting the eval
#   that fails reddens the gate instead of quietening it.
#   It does not prove a model is good. Every eval here plays a recorded
#   transcript: this is the mock half. A comparison of two live models over the
#   same scenarios is a separate, recorded run (`evals/README.md`).
#
# Exit codes
#   0  clean
#   1  a violation (an eval failed, or the suite drifted from its catalogue)
#   2  the gate could not run (a required tool is missing)
#
# A skip is not a pass: a run that prints no vector is a failure, not a quiet
# success.

set -eu

CDPATH=
# shellcheck source=scripts/gates/lib.sh
. "$(dirname -- "$0")/lib.sh"
cd "$ROOT"

require cargo
# `fixed_test_env` below runs each cargo test through `env`.
require env

# A step whose tests ran.
#
# `cargo test` exits 0 for a binary that ran no test at all: delete a `#[test]`
# attribute and the function becomes dead code, the binary links, the harness
# prints `test result: ok. 0 passed` and the step reads green. An exit code
# therefore proves the binary built, not that it tested anything, and the eval
# that fails is the eval whose attribute is easiest to lose.
#
# The full step has the vector to grep, so it needs nothing from this. The fast
# and catalogue tiers print no vector, so this reads libtest's own per-test
# lines and asks for each guard by name: `test <name> ... ok`. By name, not by
# count: a count is a second place to edit whenever the file grows, and a count
# left unedited reds a correct change, which teaches a reader to update the gate
# rather than read it. The names are the guards, so deleting a guard is a
# deletion here too - the diff a reviewer needs to see. A guard that is added to
# the file and not to this list still runs, because the step runs the whole
# binary; what it does not get is this check, until its name is added beside it.
ran_each() {
    unran=
    for name in "$@"; do
        grep -q "^test $name \.\.\. ok\$" "$step_log" ||
            unran="${unran:+$unran, }$name"
    done
    if [ -n "$unran" ]; then
        printf 'the step reported no passing test named: %s\n' "$unran" >&2
        fail
    fi
}

# The fast tier first: it is what a commit pays for, and a red fast tier makes
# the nightly numbers meaningless.
step "evals fast"
fixed_test_env cargo test -p replen-evals --locked --test fast >"$step_log" 2>&1 || fail
ran_each \
    the_fast_tier_passes_in_under_five_seconds \
    every_fast_eval_is_also_in_the_full_tier
pass

# The catalogue is the recorded shape of the suite. It runs before the full
# tier so a suite that shrank is named before its (smaller) report is printed.
step "evals catalogue"
fixed_test_env cargo test -p replen-evals --locked --test catalogue >"$step_log" 2>&1 || fail
ran_each \
    the_catalogue_matches_the_recorded_file \
    every_eval_names_a_component_and_an_action
pass

step "evals full"
fixed_test_env cargo test -p replen-evals --locked --test full -- --nocapture >"$step_log" 2>&1 || fail
# The vector is the report; a run that printed none measured nothing.
if ! grep -q '^vector ' "$step_log"; then
    printf 'the full suite ran but reported no vector\n' >&2
    fail
fi
# The count is derived, not restated. `evals/catalogue.txt` is the suite's
# recorded shape, and the step above proved the file is what
# `catalogue::render(&suite::full())` produces, so its line count is the size of
# the suite. Adding an eval is then one edit to the suite and one to the
# catalogue; a literal here would be a third place to forget, and the one that
# reds the offline gate for a suite that grew correctly.
expected=$(grep -c '' evals/catalogue.txt)
if ! grep -q "^vector $expected eval(s): $expected pass, 0 fail$" "$step_log"; then
    printf 'the full suite did not report %s passing evals\n' "$expected" >&2
    fail
fi
pass
sed -n 's/^vector /      vector /p; s/^ok   /      ok   /p; s/^FAIL /      FAIL /p' "$step_log"

printf '\nOK  eval gate clean\n'
