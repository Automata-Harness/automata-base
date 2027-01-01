#!/bin/sh
# The retrieval gate: the golden corpus, measured against its baseline.
#
# Contract (SPEC.md section 12): `gate:offline` proves "golden retrieval", and a
# later gate over a red earlier one is meaningless, so this script stops at the
# first red step.
#
# What it proves, and what it does not
#   It proves that a fixed index built from committed source trees answers the
#   committed questions the way the committed baseline says it does: every
#   expected symbol is returned, no query answers against an empty expectation,
#   and no number moved without a reviewed baseline diff.
#   It does not prove the graph is good. It proves the graph is *measured*, and
#   that the measurement can go red.
#
# The measurement is only a claim about the tree the commit holds
#   A golden is a promise about a revision, not about a working directory. Two
#   ways of breaking that promise are silent today and are refused here:
#
#   - a source file under `fixtures/golden/corpus/` that git does not carry (new
#     and untracked, or matched by an ignore rule), or a `queries.jsonl` line
#     that was edited and not committed. The lane measures the extra symbol, the
#     reviewer's frozen commit does not have it, and the gate reds at review
#     with a drift finding that reads like a retrieval defect;
#   - a control that is `#[ignore]`d. The gate reads an exit code and a totals
#     line, so a skipped control is indistinguishable from a control that
#     passed. `regenerate` is the one deliberate `#[ignore]` in the harness;
#     any other one is a guard that stopped running.
#
# The baseline is deliberately *not* pinned to HEAD
#   The baseline is the measurement's output, and the point of committing it in
#   its own commit is that its diff is the review. A regenerate therefore leaves
#   `baseline.json` modified, and this gate stays green over it when the
#   measurement agrees with it: that agreement is the whole check.
#
# No second run for determinism, because the baseline is the transcript
#   The committed report records, per query, the ids, the counts, the scores,
#   the rank of every expected symbol, the missing set and the ordered stray
#   list. Two runs of the gate that are both green against that one baseline are
#   the same run: any difference between them would have to differ from the
#   committed report too, and the drift check reds on that. Determinism is
#   therefore proved by pinning the baseline, not by running twice and hoping.
#
# Exit codes
#   0  clean
#   1  a violation (a miss, a stray where nothing was expected, drift from the
#      baseline, an unpinned input, or a skipped control)
#   2  the gate could not run (a required tool is missing)
#
# A skip is not a pass: a run that prints no totals is a failure, not a quiet
# success.

set -eu

CDPATH=
# shellcheck source=scripts/gates/lib.sh
. "$(dirname -- "$0")/lib.sh"
cd "$ROOT"

require cargo
# `fixed_test_env` below runs the cargo test through `env`.
require env
# The inputs are pinned by asking git which files the commit carries. A host
# without git cannot answer that, so it is this gate's cannot-run (2) rather
# than a violation of the tree.
require git
# Both the totals line and the skipped-control list are read out of the step log
# with `grep`. A host without it fails with 127 inside the pipeline, and the
# totals check below reads that as "the golden test ran but reported no totals" -
# a violation of a tree nobody examined. Ask here, where the answer is this
# gate's cannot-run (2).
require grep

GOLDEN=fixtures/golden
CORPUS="$GOLDEN/corpus"
QUERIES="$GOLDEN/queries.jsonl"

# The digest is one line per step, but this step's numbers are the reason the
# gate exists: recall and precision, per query and in aggregate, printed under
# the `ok`. A gate that only said "pass" would hide a query that returns forty
# symbols of which three are right, which is the case this gate was built for.
#
# This is a test step too, so it gets the gate's fixed environment
# (`fixed_test_env`): a golden measurement that moved with the shell that ran it
# would be a measurement of the shell.
step "golden retrieval"

# `--untracked-files=all` because a new corpus directory would otherwise be
# reported as one collapsed line, and `--ignored` because a corpus file that an
# ignore rule swallows is a file a checkout does not carry - the same defect one
# step further away, and the one a reader would never think to look for.
pinned=$(git status --porcelain --untracked-files=all --ignored -- "$CORPUS" "$QUERIES" 2>&1) ||
    cannot_run "git status could not answer for $GOLDEN: $pinned"
if [ -n "$pinned" ]; then
    {
        printf 'the golden set is not the set this commit carries: %s and %s\n' \
            "$CORPUS" "$QUERIES"
        printf 'must be committed before the numbers they produce mean anything.\n'
        printf '%s\n' "$pinned" | sed 's/^/  /'
        printf 'commit them - a baseline regenerate is its own reviewed commit - and\n'
        printf 'run this gate again. An uncommitted input is a measurement of a tree\n'
        printf 'the reviewer will never hold.\n'
    } >"$step_log"
    fail
fi

fixed_test_env cargo test -p replen-knowledge --locked --test golden -- --nocapture >"$step_log" 2>&1 || fail

# `cargo test --nocapture` writes `test <name> ... ` with no trailing newline
# before the test's own stdout, so an interleaved run delivers the totals as
# `test <name> ... retrieval total ...`. Anchoring on `^retrieval total ` red
# the gate one run in two while the measurement itself was fine. Accept the
# harness prefix as well as the standalone line.
if ! grep -Eq '^(retrieval total |test .* \.\.\. retrieval total )' "$step_log"; then
    printf 'the golden test ran but reported no totals\n' >&2
    fail
fi

# `cargo test` prints `test <name> ... ignored` for every `#[ignore]` it skipped,
# and `test <name> ... ignored, <reason>` when the attribute carries one, which
# is the form a planted marker usually takes. `regenerate` is the one that is
# meant to be skipped, because it rewrites the committed baseline and is a
# deliberate act. Everything else is a control or a measurement that did not
# run, and a gate whose refusal was never exercised is a gate nobody has watched
# fire.
#
# The status is read rather than discarded. `grep -v` exits 1 when no line
# survives the filter, which is the normal clean run, and 2 when it could not
# read its input; the first version wrote `|| true`, which folded both into
# "nothing was skipped" and reported a gate green over a list nobody read. Only
# 0 and 1 are answers here - anything else is this gate's cannot-run (2). The
# log has already been read by the totals check above, so a `sed` that cannot
# read it is the same failure one line earlier.
skipped_status=0
skipped=$(sed -n 's/^test \(.*\) \.\.\. ignored.*$/\1/p' "$step_log" | grep -v '^regenerate$') ||
    skipped_status=$?
if [ "$skipped_status" -gt 1 ]; then
    cannot_run "the skipped-control list could not be read from $step_log: grep exited $skipped_status"
fi
if [ -n "$skipped" ]; then
    {
        printf '\nthe golden run skipped test(s) other than regenerate:\n'
        printf '%s\n' "$skipped" | sed 's/^/  /'
        printf 'a control marked #[ignore] is a control that is not run, and the\n'
        printf 'exit code and the totals line cannot tell it from one that passed.\n'
    } >>"$step_log"
    fail
fi

pass
sed -n -e 's/^retrieval /      /p' -e 's/^test .* \.\.\. retrieval /      /p' "$step_log"

printf '\nOK  retrieval gate clean\n'
