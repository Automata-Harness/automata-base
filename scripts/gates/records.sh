#!/bin/sh
# The decision records, as a gate step.
#
# `doctor` checks the tree; it does not check the records. So an ADR missing a
# required section is a malformed durable record that nothing notices - and ADR-0007
# and ADR-0008 were both written that way, passing the whole gate and failing only
# when someone ran `replen records check` by hand. A record is the thing a later item
# is reviewed against, so a malformed one is worse than a missing one: it looks
# authoritative.
#
# Two questions are asked here, and they are different questions:
#
#   1. `replen records check` reads one record at a time: its front matter, its
#      status, its date, its sections and its `supersedes` links.
#   2. `scripts/gates/records.py` reads the *set* and the tree that cites it: the
#      numbers are unique and contiguous, and every `ADR-NNNN` cited in `docs/`
#      or in a module doc names a file.
#
# The second exists because the first cannot see it. Two lanes wrote `0015` on
# the same day - `0015-a-detached-workflow-child-is-reported-not-reaped.md` and
# `0015-language-server-launch-is-config.md` - and this step passed for both,
# because each file was well formed. A reader following `ADR-0015` would find
# two decisions, which is the one thing a record may not be. The same class bit
# the board with a duplicate item id, caught only because a human read the
# INDEX.
#
# Exit codes follow the gate contract:
#   0  every record is well formed, the numbering is contiguous and unique, and
#      every citation resolves
#   1  a record is malformed, a number is duplicated or skipped, or a citation
#      names no record
#   2  the check could not run

set -eu

CDPATH=
ROOT=$(CDPATH='' cd -- "$(dirname -- "$0")/../.." && pwd)
cd "$ROOT"

command -v cargo >/dev/null 2>&1 || {
    printf 'CANNOT RUN  cargo is not installed\n' >&2
    exit 2
}
# The set check is Python, and a host without an interpreter cannot be asked
# the question. The offline gate has already pinned one through
# `require_python_314`; this script is also run on its own, so it names the
# absence itself rather than letting it surface as a 127.
command -v python3 >/dev/null 2>&1 || {
    printf 'CANNOT RUN  python3 is not installed: the records set check needs it\n' >&2
    exit 2
}

LOG="${ROOT}/target/gates/records.log"
mkdir -p "$(dirname "$LOG")"

# `set -e` does not apply inside an `if` condition, and `$?` after the `fi` is
# the status of the `if` itself. The command's status has to be captured where it
# happens, or a red check reports 0 and the step becomes a lie.
status=0
cargo run -q -p replen-cli --locked -- records check >"$LOG" 2>&1 || status=$?

if [ "$status" -eq 1 ]; then
    tail -n 25 "$LOG" >&2
    exit 1
fi
if [ "$status" -ne 0 ]; then
    printf 'CANNOT RUN  replen records check exited %s\n' "$status" >&2
    tail -n 10 "$LOG" >&2
    exit 2
fi

# The set and the citations. Its own log, because a reader diagnosing one
# question should not have to read the other's output, and the two are asked by
# different programs.
SET_LOG="${ROOT}/target/gates/records-set.log"
status=0
python3 scripts/gates/records.py >"$SET_LOG" 2>&1 || status=$?

if [ "$status" -eq 0 ]; then
    exit 0
fi
if [ "$status" -eq 1 ]; then
    tail -n 25 "$SET_LOG" >&2
    exit 1
fi
printf 'CANNOT RUN  the records set check exited %s\n' "$status" >&2
tail -n 10 "$SET_LOG" >&2
exit 2
