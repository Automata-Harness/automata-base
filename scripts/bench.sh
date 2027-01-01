#!/bin/sh
# The performance budgets: measure, compare with docs/performance.md, report.
#
# Usage
#   bash scripts/bench.sh --check     measure every budget and refuse a regression
#   bash scripts/bench.sh --publish   print this run's numbers as table rows
#
# `--check` is the item's evidence and the reviewer's rerun. It first runs the
# crate's parity tests - they read the document and the registry and touch no
# clock - and then measures. The measurements are the expensive part: the full
# index of a million lines runs twice, because a clock is the minimum of N and a
# second pass over unchanged bytes skips every file.
#
# Exit codes follow the gate convention: 0 clean, 1 a budget is past the
# published number times the published margin (or the document disagrees with
# the code), 2 the run could not happen - no cargo, no document, a build that
# failed. `cargo bench` reports a failed target as 101, so the discriminator is
# the bench's own last line rather than cargo's exit code.
set -eu
CDPATH=
ROOT=$(CDPATH='' cd -- "$(dirname -- "$0")/.." && pwd)
cd "$ROOT"

mode=--check
case "${1:---check}" in
--check) mode=--check ;;
--publish) mode=--publish ;;
*)
    printf 'bench: unknown argument %s (--check, --publish)\n' "$1" >&2
    exit 2
    ;;
esac

if ! command -v cargo >/dev/null 2>&1; then
    echo "bench: cannot run: cargo is not on PATH" >&2
    exit 2
fi
if [ ! -f docs/performance.md ]; then
    echo "bench: cannot run: docs/performance.md is missing" >&2
    exit 2
fi

# The parity tests are the half of the budget a host cannot move: a published
# row with no benchmark, a benchmark with no published number, a unit the two
# disagree about. They are cheap and they answer before the clock is read, so a
# document that stopped matching the code fails here instead of after five
# minutes of measuring.
if [ "$mode" = --check ]; then
    if ! cargo test -p replen-perf --locked --quiet; then
        echo "bench: the published table and the benchmarks disagree" >&2
        exit 1
    fi
fi

mkdir -p target
log=target/bench.log
status=0
cargo bench -p replen-perf --locked --bench budgets -- "$mode" >"$log" 2>&1 || status=$?
cat "$log"

if [ "$status" -eq 0 ]; then
    exit 0
fi
if grep -qx 'budgets RED' "$log"; then
    echo "bench: a budget is past its published margin, or a measurement guard refused" >&2
    exit 1
fi
echo "bench: cannot run: the bench did not finish (see $log)" >&2
exit 2
