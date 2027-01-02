#!/bin/sh
# The benchmark runner: the four numbers, and the corpus a gate can exercise.
#
# Usage
#   bash scripts/bench/run.sh --subset 3 --dry-run     print the plan, run nothing
#   bash scripts/bench/run.sh --report [--subset N]    the recorded reference report
#   bash scripts/bench/run.sh --baseline [--force]     regenerate the committed baseline
#   bash scripts/bench/run.sh --live --provider NAME --model ID [--out PATH]
#   bash scripts/bench/run.sh --live --provider NAME --model ID --dry-run
#
# `--report` and `--baseline` play the recorded reference attempt, so they need
# no model and no network: they are what a gate can run. `--live` runs the
# shipped harness against the provider and model it names, which is the only mode
# that needs a credential, and it is not a gate step.
#
# A task the check does not accept is a published `accepted=no`, not a non-zero
# exit: the benchmark's job is to report the number. The exit codes are the
# machine's: 0 when a report was printed or written, and 2 when it could not run
# (a bad corpus, a subset of zero, a live run naming no provider or model, a
# baseline that would be replaced without --force, an executor that produced no
# log). The refusals are the library's own - `BenchError`. Three of them are
# driven through this binary by `crates/replen-bench/tests/cli.rs` - a subset of
# zero, a live run naming no provider, and a baseline replaced without --force -
# and the rest are tested at the library: a bad corpus and an unknown check in
# `tests/checks.rs`, a missing log and a log with no settlement in
# `tests/runner.rs`. The shell does not restate them.
#
# The one early check here is `--subset 0`: it is the same rule the library
# enforces (`BenchError::SubsetZero`), said before cargo is asked to build, so a
# typo does not wait for a compile to be refused.
set -eu
CDPATH=
ROOT=$(CDPATH='' cd -- "$(dirname -- "$0")/../.." && pwd)
cd "$ROOT"

mode=report
dry_run=no
force=
subset=
out=
provider=
model=
program=

usage() {
    sed -n '5,9p' "$0" | sed 's/^# \{0,1\}//'
}

while [ $# -gt 0 ]; do
    case "$1" in
    --dry-run) dry_run=yes ;;
    --report) mode=report ;;
    --baseline) mode=baseline ;;
    --live) mode=live ;;
    --force) force=--force ;;
    --subset)
        shift
        [ $# -gt 0 ] || {
            echo "bench: --subset needs a count" >&2
            exit 2
        }
        subset=$1
        ;;
    --out)
        shift
        [ $# -gt 0 ] || {
            echo "bench: --out needs a path" >&2
            exit 2
        }
        out=$1
        ;;
    --provider)
        shift
        [ $# -gt 0 ] || {
            echo "bench: --provider needs a name" >&2
            exit 2
        }
        provider=$1
        ;;
    --model)
        shift
        [ $# -gt 0 ] || {
            echo "bench: --model needs an id" >&2
            exit 2
        }
        model=$1
        ;;
    --program)
        shift
        [ $# -gt 0 ] || {
            echo "bench: --program needs a path" >&2
            exit 2
        }
        program=$1
        ;;
    -h | --help)
        usage
        exit 0
        ;;
    *)
        echo "bench: unknown argument $1 (see --help)" >&2
        exit 2
        ;;
    esac
    shift
done

# The library refuses this too; saying it here saves a build.
if [ "$subset" = 0 ]; then
    echo "bench: a subset of zero tasks measures nothing; ask for at least one" >&2
    exit 2
fi

if ! command -v cargo >/dev/null 2>&1; then
    echo "bench: cannot run: cargo is not on PATH" >&2
    exit 2
fi

if [ "$dry_run" = yes ]; then
    if [ "$mode" = baseline ]; then
        echo "bench: --baseline writes a report; a dry run writes nothing" >&2
        exit 2
    fi
    if [ "$mode" = report ]; then
        mode=reference
    fi
fi

set -- run -q -p replen-bench --locked --bin replen-bench --
if [ -n "$subset" ]; then
    set -- "$@" --subset "$subset"
fi
if [ "$dry_run" = yes ]; then
    set -- "$@" --dry-run
fi
case "$mode" in
reference | report)
    set -- "$@" --reference
    if [ -n "$out" ]; then
        set -- "$@" --out "$out"
    fi
    ;;
baseline)
    set -- "$@" --reference --out fixtures/bench/baseline.txt
    if [ -n "$force" ]; then
        set -- "$@" --force
    fi
    ;;
live)
    set -- "$@" --live
    if [ -n "$provider" ]; then
        set -- "$@" --provider "$provider"
    fi
    if [ -n "$model" ]; then
        set -- "$@" --model "$model"
    fi
    if [ -n "$program" ]; then
        set -- "$@" --program "$program"
    fi
    if [ -n "$out" ]; then
        set -- "$@" --out "$out"
    fi
    ;;
esac

exec cargo "$@"
