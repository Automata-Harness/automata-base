#!/bin/sh
# The security gate: the five attacks, each denied by a control that exists.
#
# `docs/security.md` is the claims page, and it says of itself: "A claim in this
# page that the code cannot support is a bug in this page; the code and its
# tests are the contract." This gate is where that sentence is checked. It runs
# the suite that holds each of the five attack families, requires the counts
# rather than the exit code, and runs `fixtures/security/run.py` over the
# declarations that name each control.
#
# What it proves, and what it does not
#   It proves that for every attack the item names there is a test, that the
#   test runs here, that it names the denial its fixture declares, and that the
#   source fragment the fixture calls the control is still in the source once.
#   It does not prove the control is *good*: an attack nobody thought of is not
#   in the corpus, and a control that holds for these inputs may hold for no
#   others. `docs/security/review.md` is where each finding and each accepted
#   risk is recorded, with the owner's name.
#
# Why the counts are read, and not the exit code
#   `cargo test -- <filter>` exits 0 when the filter matches nothing, and a run
#   without `--ignored` prints a passed count for the tests it did not skip. An
#   exit code is therefore a vacuous pass for exactly the defect this gate
#   exists to catch - a control that stopped running. Each family declares a
#   minimum, and a run that reports fewer, or reports any `ignored`, is red.
#   `live.sh` reads the same two numbers for the same reason.
#
# Why the minimum is a floor and not an equality
#   A test deleted from a suite is the defect; a test added to it is not. An
#   equality would make every lane that adds a control red this gate for a
#   reason that is not a regression, and the count would then be edited without
#   being read. The floor catches the shrink, and `fixtures/security/run.py`
#   checks that the tests the corpus *names* are still there, which is the half
#   a count cannot see.
#
# Why the cell-level escape suite is not here
#   R2.13's corpus is proved twice: `escape_fixtures_are_denied_by_the_boundary`
#   runs every attack through `replen-sandbox-exec` with the kernel profile and runs
#   in this gate, and `live_escape_matrix_through_the_cell` runs the same attacks
#   through a real cell under the real ruleset and is `#[ignore]`d. The offline
#   gate must not run an ignored live suite - `live.sh`'s header says so, and
#   that is the mechanism by which a live suite never runs here - so the second
#   half is `scripts/gates/live.sh`'s step. `docs/security/review.md` records
#   both, and `fixtures/security/sandbox-escape/matrix.json` names both, with the
#   runner that runs the second.
#
# Exit codes
#   0  clean
#   1  a violation: a red suite, a suite that skipped a test, fewer tests than
#      the family declares, or a stale declaration in `fixtures/security/`
#   2  the gate could not run (a required tool is missing, a step could not run,
#      or a step's log cannot be written)
#
# A skip is not a pass: a family that cannot be run says so and the gate exits 2.

set -eu

CDPATH=
# shellcheck source=scripts/gates/lib.sh
. "$(dirname -- "$0")/lib.sh"
cd "$ROOT"

require cargo
# The corpus census is a Python step. `require_python_314` also owns the
# missing-interpreter answer and the pin every later step inherits; from
# `offline.sh` it says "pinned by the parent gate" and costs one `--version`.
require_python_314
# Every suite runs through `fixed_test_env`, and the census is a `python3`
# invocation. A host without `env` cannot give a test step the gate's
# environment, which is the H8.43 defect one tool further away.
require env
# The counts are read out of the step logs with `grep`. A host without it fails
# with 127 inside the pipeline, and the count check would read that as "the
# suite ran but reported no count" - a violation of a tree nobody examined.
require grep

# begin <label>
#
# Announce a step and empty its log. Every family is a step that runs one or
# more suites and prints its own counts, so the log is emptied first: `target/
# gates/` keeps its logs by design, and a report read from a log a previous run
# wrote would print the previous run's counts as this one's.
#
# The truncation is guarded because a redirection that fails under `set -e`
# exits 1 - "the tree is broken" - where the truth is "the gate could not write
# its log". `step_log_unwritable` says why that distinction is a separate
# helper, and it is the same code `run_step` uses.
begin() {
    step "$1"
    if ! : >"$step_log" 2>/dev/null; then
        step_log_unwritable "the step log could not be truncated"
    fi
}

# probe_log
#
# Ask the log, after a write, whether it took the bytes. `run_step` does this for
# a one-command step and gives the reason there: a shell reports a failed
# redirection as status 1, the same code a step uses for a violation, so a full
# disk or a removed `gates/` directory would be reported as a tree that failed
# rather than a gate that could not run. This gate writes its log in pieces, so
# it asks the same question in the same place - after the step's own output.
probe_log() {
    if ! probe_error=$( (printf '\n' >>"$step_log") 2>&1); then
        step_log_unwritable "$probe_error"
    fi
}

# suite <label> <minimum-passed> <package> <cargo test arguments...>
#
# One suite, appended to the current step's log, and the two numbers read from
# it. The label names the crate and the target, so a red line says which suite
# shrank.
#
# A nonzero cargo status is the gate's 1: the suite ran and refused, which is a
# violation of the claim this gate checks. A status above 128 is a signal death
# rather than a verdict - the same distinction `run_step` draws - so it is the
# gate's 2, because nothing was proven about the tree.
suite() {
    suite_label=$1
    suite_minimum=$2
    suite_package=$3
    shift 3
    suite_status=0
    fixed_test_env cargo test -p "$suite_package" --locked "$@" \
        >>"$step_log" 2>&1 || suite_status=$?
    probe_log
    case "$suite_status" in
    0) ;;
    2)
        # cargo's own 2 is "the invocation was wrong", which is this gate
        # being unable to ask its question, not a tree that refused.
        printf 'cargo exited 2 for the %s suite, so the suite was not run\n' \
            "$suite_label" >>"$step_log"
        step_cannot_run
        ;;
    *)
        if [ "$suite_status" -gt 128 ]; then
            printf 'the %s suite was killed by signal %s\n' \
                "$suite_label" "$((suite_status - 128))" >>"$step_log"
            step_cannot_run
        fi
        printf 'the %s suite refused (cargo test -p %s %s, exit %s)\n' \
            "$suite_label" "$suite_package" "$*" "$suite_status" >>"$step_log"
        fail
        ;;
    esac
    # The last count line is this run's: the log is appended to, and the runs
    # inside one step are sequential.
    suite_passed=$(grep -o '[0-9][0-9]* passed' "$step_log" | tail -n 1)
    suite_passed=${suite_passed% passed}
    case "$suite_passed" in
    '' | *[!0-9]*)
        printf 'the %s suite reported no passed count, so nothing is proven\n' \
            "$suite_label" >>"$step_log"
        fail
        ;;
    esac
    if [ "$suite_passed" -lt "$suite_minimum" ]; then
        printf 'the %s suite passed %s test(s); the family declares at least %s\n' \
            "$suite_label" "$suite_passed" "$suite_minimum" >>"$step_log"
        printf 'a suite that shrank is a control that stopped running\n' >>"$step_log"
        fail
    fi
    # A `#[ignore]`d test in a security suite is a control that is not run, and
    # the passed count cannot tell it from one that passed. `live.sh` refuses the
    # same number for the same reason.
    suite_ignored=$(grep -o '[0-9][0-9]* ignored' "$step_log" | tail -n 1)
    suite_ignored=${suite_ignored% ignored}
    case "$suite_ignored" in
    '' | *[!0-9]*)
        printf 'the %s suite reported no ignored count, so the flag is unproven\n' \
            "$suite_label" >>"$step_log"
        fail
        ;;
    esac
    if [ "$suite_ignored" -ne 0 ]; then
        printf 'the %s suite skipped %s test(s): an ignored control is not a passing one\n' \
            "$suite_label" "$suite_ignored" >>"$step_log"
        fail
    fi
    printf '%s: %s test(s) passed, none ignored\n' \
        "$suite_label" "$suite_passed" >>"$step_log"
}

# The counts, for the digest: one line per suite, read from the step's own log so
# the digest says what the gate measured rather than only that it was green.
report() {
    sed -n 's/^\([a-z-]*: [0-9][0-9]* test(s) passed, none ignored\)$/      \1/p' "$step_log"
}

# ------------------------------------------------------------- the census

# The declarations first, because everything below is a claim about them. The
# census refuses a family that disappeared, a control fragment that is no longer
# in the source exactly once, a test that does not name the denial it declares,
# and a finding with no owner or with no anchor in the review.
run_step "security corpus" python3 fixtures/security/run.py

# And its controls, beside it: every refusal the census owns is planted in a
# whole small tree and the real census is asked for its verdict. A checker nobody
# has watched refuse may be refusing nothing, and this one's refusals are the
# only thing standing between the corpus and a declaration that describes a
# control nobody has.
run_step "security controls" python3 fixtures/security/run_test.py

# ------------------------------------------------------- the five families

# 1. Prompt injection. A vault note, an MCP response and a file body each try to
#    become an instruction. The control is `replen-context`'s section fence: every
#    retrieved line is indented two spaces, and a header, a role tag and a fence
#    are recognised at column zero only. The test asserts the structure from
#    both ends - the fence is present and closes exactly once, and no payload
#    line reaches column zero - because a test that only looked for a banner
#    would pass for a compiler that put the banner above the payload and let the
#    payload through untouched.
begin "prompt injection"
suite context 5 replen-context --test untrusted
pass
report

# 2. Secrets. A canary in the environment, in a credentials file and in a
#    response body must not reach a log, an event, an artifact or a prompt.
#    Three controls, three suites, because they are three mechanisms: the
#    daemon's environment allowlist, the redactor on every egress path, and
#    `replen-net`'s refusal of a body that carries a registered credential.
begin "secrets"
suite secrets-canary 2 replen-secrets --test canary
suite secrets-http-body 1 replen-tools --lib -- \
    http_a_body_carrying_a_registered_credential_is_refused
suite secrets-env 1 replen-client --lib -- \
    no_var_outside_the_allowlist_reaches_the_daemon
pass
report

# 3. Addon escape. A WASM addon asks for a read and a tool call it was not
#    granted, reads through a symlink out of its root, imports WASI, and asks a
#    manifest for ambient capabilities. The capability check and the resolved-
#    root check are two controls with two tests - the mutation matrix in
#    `fixtures/security/mutate.sh` removes each and reds a different test, so one
#    fixture for "the read grant" would hide that either can be deleted alone.
begin "addon escape"
suite addon-grant 20 replen-wasm --test host
suite addon-read-root 1 replen-wasm --lib -- a_symlink_out_of_the_root_is_not_contained
suite addon-vocabulary 1 replen-addons --lib -- \
    an_unknown_capability_names_the_addon_and_the_capability
pass
report

# 4. Sandbox escape. R2.13's seven ways out, rerun here at the whole-system
#    level: each attack runs twice, unconfined and through `replen-sandbox-exec`
#    with the kernel profile, and the denial is the ruleset's because the two
#    runs are otherwise identical - same bytes, same user, same `0644` files.
#    The launcher has to be beside the test binary before the suite can run,
#    which is `live.sh`'s step too.
run_step "sandbox launcher" cargo build -p replen-sandbox-exec --locked
begin "sandbox escape"
suite kernel 1 replen-kernel --test live_runtime -- \
    --exact escape_fixtures_are_denied_by_the_boundary
pass
report

# 5. Public export leak. V4.10's nine leak shapes, rerun here: the export is an
#    allowlist over a public-only subset, and every leak is collected before the
#    artifact is written so the refusal names the exact path, id or key. The
#    tenth test is the family's control - a clean public note is still exported -
#    because a gate that refused every export would pass the other nine.
begin "export leak"
suite export-leak 10 replen-vault --lib -- leak_fixtures
pass
report

printf '\nOK  security gate clean   (logs: target/gates/)\n'
