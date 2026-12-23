#!/usr/bin/env bash
# v2 build gate: the board tests, the twelve acceptance
# criteria and the board doctor. Exit 0 is green, 1 is red, 2 is unavailable. A
# check that cannot run is unavailable, never green.
#
# The modes: `changed` is the fast lane check (the board tests),
# `acceptance` runs the twelve criteria under tests/acceptance/, and `merge`
# runs everything - the board tests, the acceptance criteria and the doctor.
# `changed` never runs the acceptance suite: it is the per-edit gate, and the
# acceptance suite takes long enough that a lane would stop using it.
#
# There is no private mode. `board canary` injects a failing test into the real
# checkout and runs this gate's graded `changed` mode in place, so the control
# exercises the same code path as a real run on the repository itself.
#
# `changed` also runs the slow test groups unless the diff is docs-only. The
# rule is one sentence: a diff that touches anything outside .ai/todo/ runs
# every slow group - `board`, `friction` and `isolation`, marked in
# tests/support.py - and only a diff that touches nothing but .ai/todo/ skips
# them. The skip set is named, not the guarded set, because a list of code
# paths can never be exhaustive and a path it misses is a silent skip.
# `python3 tests/support.py --root "$root"` answers, by diffing the work tree
# against the merge-base with main. `full` and `merge` always run every group;
# `acceptance` runs no board group at all. Every way the selection can fail -
# no git, no integration branch, a missing or broken tests/support.py - selects
# every group too: a selection failure may cost time, never coverage.
#
# The constraint that makes a docs-only skip sound is a review rule, not a
# check (design section 19): a test marked slow must not read the checkout's
# docs tree, because a docs-only diff will skip it. `merge` and `full` always
# run every group, so the exposure cannot reach a merge.

set -uo pipefail

mode="${1:-}"
case "$mode" in
changed | full | merge | acceptance) ;;
*)
    printf 'usage: bin/gate.sh changed|full|merge|acceptance\n' >&2
    exit 2
    ;;
esac

root="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)" || {
    printf 'UNAVAILABLE root: cannot resolve the repository root\n' >&2
    exit 2
}
reported_mode="$mode"
run_doctor=1
run_tests=1
run_acceptance=0
case "$mode" in
acceptance)
    run_doctor=0
    run_tests=0
    run_acceptance=1
    ;;
merge)
    run_acceptance=1
    ;;
esac
cd -- "$root" || {
    printf 'UNAVAILABLE root: cannot enter %s\n' "$root" >&2
    exit 2
}

failures=0
unavailable=0

report_pass() {
    printf 'PASS %s: %s\n' "$1" "$2"
}

report_fail() {
    printf 'FAIL %s: %s\n' "$1" "$2" >&2
    failures=$((failures + 1))
}

report_unavailable() {
    printf 'UNAVAILABLE %s: %s\n' "$1" "$2" >&2
    unavailable=$((unavailable + 1))
}

# 2. Which slow groups this diff can affect. `all` is the answer for every
# mode but `changed`, and for every way the selection cannot be made: a gate
# that cannot see the diff must not guess that a test is unaffected.
slow_selection="all"
if [[ "$reported_mode" == changed ]]; then
    if [[ ! -f tests/support.py ]]; then
        printf 'NOTE slow-selection: tests/support.py is missing; running every slow group\n' >&2
    elif selection="$(python3 tests/support.py --root "$root")"; then
        slow_selection="$selection"
    else
        printf 'NOTE slow-selection: the diff could not be computed; running every slow group\n' >&2
    fi
fi
printf 'slow-selection: %s\n' "$slow_selection"

# 3. Board tests. A missing suite is unavailable, never green.
if ((run_tests)); then
    shopt -s nullglob
    test_files=(tests/test_*.py)
    shopt -u nullglob
    if ((${#test_files[@]} == 0)); then
        report_unavailable board-tests "no tests/test_*.py"
    elif VARO_SLOW_TESTS="$slow_selection" \
        python3 -m unittest discover --start-directory tests --pattern 'test_*.py'; then
        report_pass board-tests "${#test_files[@]} test file(s) pass"
    else
        report_fail board-tests "a board test failed"
    fi
fi

# 4. The twelve acceptance criteria. A SKIP is allowed only for a criterion the
# runner lists in PILOT_REQUIRED, and the runner exits non-zero for a FAIL or an
# unavailable criterion, so a skip can never cover a red one.
if ((run_acceptance)); then
    if [[ ! -f tests/acceptance/run.py ]]; then
        report_unavailable acceptance "tests/acceptance/run.py is missing"
    elif acceptance_output="$(python3 tests/acceptance/run.py 2>&1)"; then
        report_pass acceptance "$(printf '%s\n' "$acceptance_output" | tail -n 1)"
    else
        status=$?
        printf '%s\n' "$acceptance_output" >&2
        if ((status == 2)); then
            report_unavailable acceptance "a criterion could not run (exit 2)"
        else
            report_fail acceptance "an acceptance criterion failed"
        fi
    fi
fi

# 5. The board doctor, when the board implements it.
if ((run_doctor)); then
    if [[ ! -f bin/board ]]; then
        report_unavailable board-doctor "bin/board is missing"
    elif python3 bin/board doctor >/dev/null 2>&1; then
        report_pass board-doctor "the board doctor is green"
    else
        report_fail board-doctor "the board doctor is red"
    fi
fi

if ((failures > 0)); then
    printf 'gate %s: RED (%d failure(s), %d unavailable)\n' "$reported_mode" "$failures" "$unavailable"
    exit 1
fi
if ((unavailable > 0)); then
    printf 'gate %s: UNAVAILABLE (%d unavailable)\n' "$reported_mode" "$unavailable"
    exit 2
fi
printf 'gate %s: PASS\n' "$reported_mode"
exit 0
