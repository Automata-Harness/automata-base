#!/bin/sh
# The faults gate: every named fault, its typed outcome, and the recovery after.
#
# Contract (SPEC.md section 12): a later gate over a red earlier one is
# meaningless, so this script stops at the first red step.
#
# What it proves, and what it does not
#   It proves that `fixtures/faults/` holds exactly the eleven faults the item
#   names, that each one's description agrees with the catalogue in
#   `crates/replen-testkit/src/faults.rs`, and that the injectors cause the failure
#   rather than a mock returning an error. Seven of the eleven are produced by
#   the kernel or a real process - a real `SIGKILL`, the kernel's `ENOSPC` from
#   `/dev/full`, a real merge conflict, a real flipped byte, a real `SIGTERM`
#   handler. Four are not, and `fixtures/faults/README.md` says which: 429 and
#   500 are described values, the truncated stream is a `Read` adapter, and the
#   watcher storm writes its burst without a watcher attached.
#   It does not prove the production recovery paths are wired to those outcomes.
#   Those belong to the crate that owns each path and are proved there:
#   `replen-store`'s crash test, `replen-session`'s resume, `replen-merge`'s queue,
#   `replen-provider`'s refusal handling, `replen-graph`'s rebuild, `replen-index`'s
#   coalescer.
#
# Exit codes
#   0  clean
#   1  a violation
#   2  the gate could not run (a required tool is missing)
#
# A skip is not a pass: a run that reports no test count is a failure, not a
# quiet success. The count is read because `cargo test -- <filter>` exits 0 when
# the filter matches nothing, which is the vacuous pass this tree keeps finding.

set -eu

CDPATH=
# shellcheck source=scripts/gates/lib.sh
. "$(dirname -- "$0")/lib.sh"
cd "$ROOT"

require cargo
# `fixed_test_env` below runs the cargo test through `env`.
require env
# The kill fixtures install shell scripts and send signals through `sh`.
require sh
# The digest below is read with `grep`, `sed` and `head`. A host missing one of
# them would otherwise fail at 127 inside the count - which is "a violation",
# not "the gate could not run".
require grep
require sed
require head
# One fault writes to the kernel's full device, and the conflict fixture needs a
# git that is not the host's configured one.
if [ ! -e /dev/full ]; then
    cannot_run "/dev/full is not on this host, so the disk-full fault cannot be produced"
fi
require git

# The digest is one line per step, and this step's numbers are the reason the
# gate exists: the count of faults, of tests and of outcomes. A gate that only
# said "pass" would hide a corpus that lost a directory.
step "faults"
fixed_test_env cargo test -p replen-testkit --locked --lib -- faults >"$step_log" 2>&1 || fail

# The count, not the exit code. A filter that matched nothing prints
# `running 0 tests` and succeeds.
if ! grep -q '^test result: ok\.' "$step_log"; then
    printf 'the faults suite did not report a result line\n' >&2
    fail
fi
tests=$(sed -n 's/^test result: ok\. \([0-9][0-9]*\) passed.*/\1/p' "$step_log" | head -n 1)
case "$tests" in
'' | 0)
    printf 'the faults suite ran no test: a filter that matches nothing is not a pass\n' >&2
    fail
    ;;
esac
if [ "$tests" -lt 25 ]; then
    printf 'only %s fault tests ran; the corpus names eleven faults with a control each\n' "$tests" >&2
    fail
fi
pass
printf '      %s fault tests passed\n' "$tests"

printf '\nOK  faults gate clean\n'
