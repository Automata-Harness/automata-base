#!/bin/sh
# The v0.1 release gate: the corpus run, live and against the mock provider.
#
# The corpus under `scripts/gates/v0.1/` is fixed and committed, so two runs are
# comparable. There are two modes, and they answer different questions:
#
#   --self-test  runs the corpus end to end against the mock provider: no
#                network, no API key, deterministic. It is the reviewer's proof
#                and the merge gate's step, and `offline.sh` runs it.
#   --live       the release run. It stores the provider credential from the
#                environment under an isolated HOME, prints the provider, the
#                last four characters and the source - never the value - and
#                then runs the corpus. It spends money and calls a real model,
#                so it is never a step of `offline.sh`.
#
# The credential is read from `REPLEN_REFUSELESS_KEY` by `replen auth set refuseless
# --from-env`. The variable's *name* is on that command line and its value is
# never there, never in an artifact and never in a log line. Without the
# variable the live mode is exit 2 naming it, and that arm is the one this item
# proves offline: a live mode that quietly passed with no key would report a
# release that never happened.
#
# The corpus declares each cell's provider, so the live mode runs the corpus as
# it declares itself. What this mode owns is everything around that run: the
# credential, the isolated HOME, the provider digest and the exit codes. It runs
# the corpus once: determinism is --self-test's claim, and running a paid corpus
# twice to compare it is spend the release run does not ask for.
#
# Exit codes, the gate contract:
#   0  clean: the corpus is well formed and the run met its expectations
#   1  a violation: a malformed corpus, a run that broke an expectation, or a
#      credential store that echoed the value
#   2  could not run: a required tool or binary is missing, or the live mode has
#      no credential
#
# Both modes build the harness first. The build is warm in the offline gate (the
# `skills` and `security` steps build the same binaries), so the cost is the
# corpus itself.

set -eu

CDPATH=
# shellcheck source=scripts/gates/lib.sh
. "$(dirname -- "$0")/lib.sh"
cd "$ROOT"

usage() {
    printf 'usage: v0.1.sh --self-test [--corpus DIR]\n' >&2
    printf '       v0.1.sh --live [--corpus DIR]\n' >&2
    printf '       v0.1.sh          the live run; the bare invocation is --live\n' >&2
}

mode=
self_test_seen=0
live_seen=0
script_dir=$ROOT/scripts/gates/v0.1
corpus=$script_dir
while [ "$#" -gt 0 ]; do
    case "$1" in
    --self-test)
        mode=self-test
        self_test_seen=1
        ;;
    --live)
        mode=live
        live_seen=1
        ;;
    --corpus)
        shift
        if [ "$#" -eq 0 ]; then
            printf 'v0.1: --corpus needs a directory\n' >&2
            exit 2
        fi
        corpus=$1
        ;;
    -h | --help)
        usage
        exit 0
        ;;
    *)
        printf 'v0.1: unknown argument %s\n' "$1" >&2
        usage
        exit 2
        ;;
    esac
    shift
done

# Two modes named in one invocation is an ambiguous question, not a preference
# order: the answer would depend on which flag came last, so it is refused. The
# live mode spends money, so no flag combination may choose it by accident.
if [ "$self_test_seen" -eq 1 ] && [ "$live_seen" -eq 1 ]; then
    printf 'v0.1: --live and --self-test are one mode each; pass one\n' >&2
    exit 2
fi

# No mode is the live run, and that is the contract rather than a convenience:
# the release report's evidence line is the bare `bash scripts/gates/v0.1.sh`,
# so the default is what V0.1e runs. `offline.sh` never relies on it - its step
# names `--self-test` - and a case in the test reds if this default is removed.
if [ -z "$mode" ]; then
    mode=live
fi

require python3

# Well-formedness first: a malformed corpus is a violation (1) and costs
# nothing. run.py is the one reader of the corpus, and its --check is the same
# code both modes load before they run, so the two cannot disagree about what a
# well-formed task is.
set +e
python3 "$script_dir/run.py" --check --corpus "$corpus"
check=$?
set -e
if [ "$check" -ne 0 ]; then
    exit "$check"
fi

# Build the two binaries the corpus needs and resolve their paths. The build
# directory is resolved the way cargo resolves it: an unset or empty
# CARGO_TARGET_DIR means $ROOT/target, and a relative value is relative to the
# directory cargo runs in, which is $ROOT after the cd above.
build_harness() {
    require cargo
    build=${CARGO_TARGET_DIR:-$ROOT/target}
    case "$build" in
    /*) ;;
    *) build=$ROOT/$build ;;
    esac
    if ! cargo build -q -p replen-cli -p replen-sandbox-exec --locked; then
        printf 'v0.1: the harness did not build, so the run cannot start\n' >&2
        exit 1
    fi
    replen=$build/debug/replen
    launcher=$build/debug/replen-sandbox-exec
    [ -x "$replen" ] || cannot_run "the harness binary is not at $replen after a successful build"
    [ -x "$launcher" ] ||
        cannot_run "the sandbox launcher is not at $launcher after a successful build"
}

# The isolated HOME the live run keeps its credential in: never the operator's
# ~/.config/replen. The epic names it, and V01_LIVE_HOME lets a lane or a reviewer
# point it somewhere else.
#
# The default is per checkout, like the scratch projects below: two lanes in two
# worktrees have two stores, and neither can read the other's credential by
# accident. A fixed path here would be the one thing every lane shares.
#
# The path is checked rather than trusted because the mode writes a credential
# store under it: an empty value, a relative one or one that climbs out of
# itself would put that store somewhere this script does not mean to write,
# which is the one thing the isolation exists to prevent.
resolve_live_home() {
    live_home=${V01_LIVE_HOME:-/var/tmp/v0.1-$(basename -- "$ROOT")-live-home}
    case "$live_home" in
    /*/*) ;;
    *)
        cannot_run "the isolated HOME is '$live_home': it must be an absolute path with at least two components, because the live run writes a credential store under it"
        ;;
    esac
    case "$live_home" in
    */../* | */..)
        cannot_run "the isolated HOME is '$live_home': it climbs out of itself, and the live run writes a credential store under it"
        ;;
    esac
}

live_run() {
    key_variable=REPLEN_REFUSELESS_KEY
    case "${REPLEN_REFUSELESS_KEY:-}" in
    '')
        cannot_run "$key_variable is not set: the live run reads its credential from the environment with 'replen auth set refuseless --from-env $key_variable', and the value is never taken from a command line"
        ;;
    esac
    # Held only long enough to prove the store did not echo it, then dropped so
    # the value does not outlive the check in this shell's own memory. That is
    # deliberately unobservable: a non-exported shell variable cannot reach a
    # subprocess even if it is kept, so the leak protection a test can prove is
    # the `unset REPLEN_REFUSELESS_KEY` below, not this one.
    key=$REPLEN_REFUSELESS_KEY
    resolve_live_home

    build_harness

    mkdir -p "$live_home/config" ||
        cannot_run "cannot create the isolated HOME $live_home"

    # The credential is read by the verb itself: the variable's name is the
    # argument, its value is the environment. HOME and XDG_CONFIG_HOME both
    # point into the isolated HOME, so the store lands there and not in the
    # operator's ~/.config/replen.
    if ! auth_output=$(
        HOME=$live_home XDG_CONFIG_HOME=$live_home/config \
            "$replen" auth set refuseless --from-env "$key_variable"
    ); then
        cannot_run "the credential could not be stored from $key_variable under the isolated HOME $live_home"
    fi

    # The summary is the line replen auth set prints for a stored credential: the
    # provider, the last four characters and the source. Anything else is not a
    # summary, and a run that cannot say which credential it holds does not
    # start.
    summary=
    while IFS= read -r line; do
        case "$line" in
        refuseless*"****"*) summary=$line ;;
        esac
    done <<EOF
$auth_output
EOF
    if [ -z "$summary" ]; then
        cannot_run "replen auth set printed no provider summary, so the live run cannot say which credential it holds"
    fi
    # A store that echoes the value is a leak into whatever keeps this output,
    # so the run stops before anything is kept: the summary may carry the last
    # four characters and the source, and nothing else of the value.
    case "$summary" in
    *"$key"*)
        printf 'FAIL  the credential store echoed the value of %s; the live run refuses to continue\n' \
            "$key_variable" >&2
        exit 1
        ;;
    esac
    printf 'provider %s\n' "$summary"
    unset key
    # The corpus runner hands its whole environment to every subprocess it
    # starts, so a key left exported here would reach each of them. It was
    # stored under the isolated HOME, and nothing downstream needs the value.
    unset REPLEN_REFUSELESS_KEY

    # The runner is handed the isolated tree by name: it stores its own config
    # and state there, and without --home it would write a home of its own and
    # never read the credential this mode just stored.
    # The scratch project is per checkout and per mode: two lanes in two
    # worktrees share nothing, and a --live run and a --self-test run in the same
    # checkout do not race for one project either. V01_PROJECT overrides both
    # modes, which is how a lane or a reviewer points them somewhere else.
    project=${V01_PROJECT:-/var/tmp/v0.1-$(basename -- "$ROOT")-live-project}
    exec python3 "$script_dir/run.py" --self-test --repeat 1 --corpus "$corpus" \
        --replen "$replen" \
        --launcher "$launcher" \
        --python-path "$ROOT/python" \
        --workdir "$project" \
        --home "$live_home"
}

if [ "$mode" = live ]; then
    live_run
fi

build_harness

# The scratch project is per checkout and per mode: two lanes running this
# script at once share nothing, and the live mode's project and this one are two
# directories rather than one. The default names the tree it belongs to rather
# than one path every lane in every worktree would race for.
project=${V01_PROJECT:-/var/tmp/v0.1-$(basename -- "$ROOT")-self-test-project}

exec python3 "$script_dir/run.py" --self-test --corpus "$corpus" \
    --replen "$replen" \
    --launcher "$launcher" \
    --python-path "$ROOT/python" \
    --workdir "$project"
