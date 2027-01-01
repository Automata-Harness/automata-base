#!/bin/sh
# The reachability census, as a gate step.
#
# `U9`'s claim is that every `replen` verb is reachable from the TUI. A claim
# measured once decays: the next verb the CLI gains has no surface and nothing
# says so. `crates/replen-tui/tests/reachability.rs` is the census - it parses
# `replen --help` and refuses a verb with no surface and no exemption - and this
# step runs it on every landing, so a verb added in a later item fails the gate
# that lands it rather than a review three waves later.
#
# The help text is captured once, here, and handed to the test through
# `REPLEN_HELP_FILE`. The gate and the test would otherwise ask the CLI twice and
# could disagree about which text was checked; the capture is also this step's
# proof that the CLI can be asked at all.
#
# Exit codes follow the gate contract:
#   0  every verb has a surface or an exemption with a written reason
#   1  a verb has neither, or a surface names a row the TUI does not hold
#   2  the census could not run: no cargo, no CLI, or a help text with no verb
#
# A missing CLI is 2 and never green. An empty verb list is the worst failure
# this step can have - every verb would pass without a surface being checked -
# so it is refused here as well as in the test.
set -eu

CDPATH=
ROOT=$(CDPATH='' cd -- "$(dirname -- "$0")/../.." && pwd)
cd "$ROOT"

command -v cargo >/dev/null 2>&1 || {
    printf 'CANNOT RUN  cargo is not installed\n' >&2
    exit 2
}

LOG_DIR="$ROOT/target/gates"
mkdir -p "$LOG_DIR"

# `set -e` does not apply inside an `if` condition, and `$?` after the `fi` is
# the status of the `if` itself. The command's status is captured where it
# happens, or a failed capture reports 0 and the step becomes a lie.
HELP="$LOG_DIR/reachability-help.txt"
CAPTURE="$LOG_DIR/reachability-capture.log"
status=0
cargo run -q -p replen-cli --locked -- --help >"$HELP" 2>"$CAPTURE" || status=$?
if [ "$status" -ne 0 ]; then
    printf 'CANNOT RUN  `replen --help` exited %s: the census cannot read the verb list\n' "$status" >&2
    tail -n 10 "$CAPTURE" >&2
    exit 2
fi
if [ ! -s "$HELP" ]; then
    printf 'CANNOT RUN  `replen --help` printed nothing: an empty verb list would pass every verb\n' >&2
    exit 2
fi

TEST_LOG="$LOG_DIR/reachability-test.log"
status=0
REPLEN_HELP_FILE="$HELP" cargo test -q -p replen-tui --locked -- reachability >"$TEST_LOG" 2>&1 || status=$?
if [ "$status" -eq 0 ]; then
    exit 0
fi
if [ "$status" -eq 101 ]; then
    tail -n 40 "$TEST_LOG" >&2
    exit 1
fi
printf 'CANNOT RUN  the reachability test exited %s\n' "$status" >&2
tail -n 20 "$TEST_LOG" >&2
exit 2
