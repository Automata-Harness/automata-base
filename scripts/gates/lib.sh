#!/bin/sh
# Shared helpers for the three gates (SPEC.md section 12). Sourced, never run.
#
# The contract these helpers exist to keep:
#   0  clean
#   1  a violation
#   2  the gate could not run (a required tool is missing, or an opt-in is
#      absent)
#
# There is no `skip` helper on purpose: a skip is not a pass, and a gate that
# cannot run says so and exits 2. A step reports its own inability the same
# way, by exiting 2, and `run_step` carries that code through instead of
# reporting it as a violation. A step that is a placeholder names itself a
# placeholder; it does not pretend a suite ran.
#
# The sourcing gate must already have `set -eu` and `CDPATH=`, and must
# `cd "$ROOT"` after sourcing.
#
# ROOT is derived from $0, so a gate copied into another directory governs
# that directory. scripts/gates/exit_codes_test.sh relies on exactly that to
# build a broken tree under target/ without touching the real one.

GATE_DIR=$(CDPATH='' cd -- "$(dirname -- "$0")" && pwd)
ROOT=$(CDPATH='' cd -- "$GATE_DIR/../.." && pwd)

# One log per step, kept after the run: the digest is what a reader sees, the
# log is what a failure is diagnosed from. The directory is created below,
# after `cannot_run` exists: a `mkdir` that cannot create it is the gate being
# unable to run, and saying so is not possible this early in the file.
LOG_DIR="$ROOT/target/gates"

step_name=
step_log=

# Announce a step and point the log at it. The digest is one line per step:
# a step prints its name, then `ok` or nothing (a failure prints its own
# report and exits).
step() {
    step_name=$1
    step_log="$LOG_DIR/$(printf '%s' "$1" | tr ' /:' '___').log"
    printf '  %-24s' "$1"
}

pass() {
    printf 'ok\n'
}

skip() {
    # A step the scoped gate cannot reach, named with its reason. A silent skip
    # reads as a pass, and the step still runs at the release gate.
    step "$1"
    printf 'skipped  (%s)\n' "$2"
}

# Report the current step red and stop the gate: a later step over a red one
# would be measuring a tree that is already known to be broken.
fail() {
    printf 'FAIL  %s\n' "$step_name" >&2
    printf '      log: %s\n\n' "$step_log" >&2
    # Order matters: `>&2` first duplicates the real stderr, then `2>/dev/null`
    # silences only tail's own errors. The other order points fd 1 at /dev/null
    # and the log tail disappears on the one run that needs it.
    tail -n 60 "$step_log" >&2 2>/dev/null || true
    exit 1
}

# The gate could not run at all. Distinct from `fail`: nothing was proven,
# so this is never 1 and never 0.
cannot_run() {
    printf 'CANNOT RUN  %s\n' "$1" >&2
    exit 2
}

require() {
    command -v "$1" >/dev/null 2>&1 || cannot_run "$1 is not installed"
}

# The tree's Python floor, and the interpreter every step will use.
#
# `pyproject.toml` declares `requires-python = ">=3.14"` and `ty.toml` targets
# 3.14, so a 3.13 interpreter is not a source the gate may judge: it is a host
# that cannot answer the question. Before R2.30b the tree happened to parse under
# both, which is why a gate could take whatever `python3` the shell exported and
# look green on either. R2.30b's formatter pass introduces PEP 758 (`except A,
# B:`), after which the source is 3.14-only and the same green became a red
# `test` step on a 3.13 shell.
#
# So this function does two things, in this order, and nothing else:
#
#   1. It asks the `python3` on PATH for its version. Below 3.14 the gate exits
#      2 and names both the found version and the required one: that difference
#      is a missing prerequisite, never a violation of the tree's source.
#   2. On a host that answers, it resolves that exact binary once, prints it in
#      the digest, and pins it as the first `python3` on PATH. Every later step
#      - the `python3 scripts/...` steps and the test binaries that spawn an
#      interpreter by name - then runs the same interpreter whichever `python3`
#      sits later on the caller's PATH. The pin is visible: the digest line names
#      the absolute binary and its version, so a reader never has to guess which
#      one answered.
#
# The pin is a directory under `target/gates/`, which is derived and disposable.
# It holds one symlink and no state; a second gate run rewrites it. `ln` is the
# only helper the pin needs and is checked here rather than letting a missing
# one surface as a 127 inside a step.
#
# The floor is a function rather than a step so the step count does not move for
# a prerequisite that runs before the first step. H8.60 adds the exit-code step
# independently; the counter in the artifact says which base it was measured on.
require_python_314() {
    python3_bin=$(command -v python3 2>/dev/null || true)
    [ -n "$python3_bin" ] ||
        cannot_run "python3 is not installed: this tree requires Python 3.14 or newer"
    case "$python3_bin" in
    /*) ;;
    *)
        cannot_run "python3 resolved to $python3_bin, which is not an absolute path: the gate cannot pin the interpreter its steps will run"
        ;;
    esac
    python3_version=$("$python3_bin" --version 2>&1) ||
        cannot_run "python3 --version failed for $python3_bin: $python3_version"
    case "$python3_version" in
    "Python "*) python3_number=${python3_version#Python } ;;
    *)
        cannot_run "python3 --version did not answer with a Python version ($python3_bin): $python3_version"
        ;;
    esac
    python3_major=${python3_number%%.*}
    python3_rest=${python3_number#*.}
    python3_minor=${python3_rest%%.*}
    case "$python3_major$python3_minor" in
    '' | *[!0-9]*)
        cannot_run "could not read a major.minor version from python3 --version ($python3_bin): $python3_version"
        ;;
    esac
    if [ "$python3_major" -lt 3 ] ||
        { [ "$python3_major" -eq 3 ] && [ "$python3_minor" -lt 14 ]; }; then
        cannot_run "python3 is $python3_number ($python3_bin), below the floor this tree declares: Python 3.14 or newer (pyproject requires-python, ty and ruff target 3.14)"
    fi
    command -v ln >/dev/null 2>&1 ||
        cannot_run "ln is not installed: the gate cannot pin python3 ($python3_bin) for its steps"
    python3_pin="$LOG_DIR/interpreter"
    mkdir -p "$python3_pin" || cannot_run "cannot create $python3_pin"
    if [ "$python3_bin" = "$python3_pin/python3" ]; then
        # A gate that chained another gate inherits the pin it made. Relinking
        # the pin to itself is an error in `ln`, and the answer is already
        # pinned; the digest says so instead of naming a path it cannot resolve
        # without a second tool.
        python3_where="pinned by the parent gate"
    else
        ln -sf "$python3_bin" "$python3_pin/python3" ||
            cannot_run "cannot pin python3 ($python3_bin) under $python3_pin"
        python3_where="$python3_bin"
    fi
    PATH="$python3_pin:$PATH"
    export PATH
    printf '  %-24s%s (%s)\n' "python3" "$python3_number" "$python3_where"
}

# The current step reported that it could not run. Same code as `cannot_run`,
# same shape as `fail`: the step is named and its log is shown, because the
# message that says what was missing is in that log.
step_cannot_run() {
    printf 'CANNOT RUN  %s\n' "$step_name" >&2
    printf '            log: %s\n\n' "$step_log" >&2
    tail -n 60 "$step_log" >&2 2>/dev/null || true
    exit 2
}

# The current step's log cannot be written. Same code as `step_cannot_run`, and
# for the same reason: nothing was proven about the tree. This is a separate
# helper because the shell reports a failed redirection as status 1, so a bare
# `"$@" >"$step_log" 2>&1` folds "the disk is full" into "the tree is broken" -
# which is how a full disk was reported as a tree violation three times in one
# afternoon on 2026-11-28. The log is the only place a step's output survives,
# so a step whose output never reached it cannot be judged, whether the log
# refused the redirection or the writes after it.
step_log_unwritable() {
    printf 'CANNOT RUN  %s\n' "$step_name" >&2
    printf '            log: %s\n' "$step_log" >&2
    # An empty reason is a write the kernel refused without letting the writing
    # process report it - a file-size limit stops it with a signal - so the
    # absence is named rather than printed as a blank.
    printf '            the log cannot be written: %s\n' \
        "${1:-no error text: the write was refused}" >&2
    exit 2
}

# Create the log directory now that `cannot_run` is defined. The bare
# `mkdir -p "$LOG_DIR"` this replaces ran under the caller's `set -e`, so a full
# disk, a read-only `target/` or a removed `gates/` directory exited 1 - a
# violation of a tree that was never read - instead of 2.
if ! log_dir_error=$(mkdir -p "$LOG_DIR" 2>&1); then
    cannot_run "cannot create the log directory $LOG_DIR: $log_dir_error"
fi

# A step whose body is a command. Its output goes to the step log, which is
# only shown when the command fails.
#
# The step's status is narrowed to the gate's three codes, and the narrowing
# is the whole contract: 0 is clean, a step's own 2 means it could not run and
# the gate says 2, and every other nonzero is the step's refusal, which is 1.
# Folding 2 into 1 would report "violation" about a question that was never
# asked - the defect S5.13 fixed inside `skills.py` and this helper undid.
#
# The log is the one thing that can make that status unreadable. The shell
# reports a failed redirection as status 1, the same code a step uses for a
# violation, and a step whose output hit a full disk may report anything at all
# - a shell that ignores its own write error reports 0. So the question is put
# to the log, after the step and whatever the step said: a log that will not
# take one more byte is a log that did not keep what the step wrote, and the
# gate says 2 naming it. Nothing was proven, so it is never 1 and never 0.
#
# What the probe proves, exactly: the log's filesystem still had room when the
# step ended. A full disk cannot give that, so a full disk is 2 rather than the
# 1 the step's own status would be read as - which is the whole point of the
# item. Two shapes stay outside it, both narrow: a write the kernel accepts into
# the page cache and only loses at writeback - ext4's delayed allocation lets a
# full disk look writable until the flush - and a step that frees space before
# it exits. Neither is caught, so the status stands; that is no worse than
# before this helper.
#
# After the step, not before it. A probe before the step has to open the log
# for writing, and opening it for writing truncates it - which frees the space
# the probe's own byte then reuses, so the probe succeeds on a full disk and
# the step's write is the one that fails. A log left by a previous run is the
# normal state here, because `target/gates` keeps its logs by design; the probe
# therefore covered only a log that did not yet exist. Asking afterwards asks
# the same question about the file the step actually wrote.
# `exit_codes_test.sh` witnesses both halves with `/dev/full` - a real ENOSPC
# on every write, no mount needed - and with a file-size limit that lets the
# step's truncation through and refuses the write after it.
run_step() {
    step "$1"
    shift
    step_status=0
    "$@" >"$step_log" 2>&1 || step_status=$?
    if ! step_log_error=$( (printf '\n' >>"$step_log") 2>&1); then
        step_log_unwritable "$step_log_error"
    fi
    case $step_status in
    0) pass ;;
    2) step_cannot_run ;;
    *)
        # A status above 128 is a signal death, not a verdict: the shell
        # reports 128+n for a child killed by signal n. Nothing was proven
        # about the tree, so this is the gate's cannot-run, not a
        # violation. Without this branch a step SIGKILLed by the OOM killer
        # or by a sibling lane's build looked exactly like a step that
        # found something - H8.130's reviewer hit it at load 70, where
        # `board tests` was killed and the gate reported FAIL with a
        # one-byte log.
        if [ "$step_status" -gt 128 ]; then
            step_signalled=$((step_status - 128))
            printf 'CANNOT RUN  %s: the step was killed by signal %s\n' \
                "$step_name" "$step_signalled" >&2
            printf '            log: %s\n\n' "$step_log" >&2
            tail -n 60 "$step_log" >&2 2>/dev/null || true
            exit 2
        fi
        fail
        ;;
    esac
}

# The environment every test step runs in: TMPDIR, PYTHONPATH, PYTHONHOME and
# PYTHONSTARTUP removed, TZ, LANG and LC_ALL fixed to known values.
#
# A gate that inherits the caller's environment is not one gate. A6.20d merged
# red because a single test required `TMPDIR`, which every lane of that session
# set (`TMPDIR=/tmp/opencode/<id>`) and the merger's shell did not: the lane's
# gate was green, the merge gate was red, and both were the same script. The
# coordinator's gate is the one that decides a merge, so a test that reads the
# shell it runs in must read *this* shell, whoever started the gate.
#
# `TMPDIR` is removed rather than fixed. A fixed value would be a fixture root
# the gate owns: it would have to create it, remove it, and survive two gates
# running at once, and it would move `std::env::temp_dir()` away from the host's
# real temporary directory - which tests that assert what is above a fixture
# (no repository, no checkout) depend on. Removing it leaves the host's default,
# which is the same thing a test sees when nothing is exported. `REPLEN_TEST_TMPDIR`
# is deliberately absent from this list: it is the harness's declared fixture
# root, read on purpose by `replen_testkit`, not inheritance to be hidden.
#
# `TZ`, `LANG` and `LC_ALL` are fixed rather than removed, because *their* unset
# defaults are host state - `/etc/localtime`, the system locale - which is the
# same defect one indirection further away. UTC and the C locale are the same
# value on every host. `LC_ALL` overrides the other `LC_*` categories, so it is
# the one that matters; `LANG` is set beside it so the intent is legible.
#
# The Python trio is removed for the same reason as `TMPDIR`: it redirects an
# import, it does not configure one. A host with a nix-shell `PYTHONPATH` made
# `uv run pytest` import that profile's pytest instead of the declared `.venv`'s
# and exit 1 with an ImportError the tree never caused; H8.43's fixed environment
# cleared the other four and missed it, and X7.7's review recorded the miss.
# `PYTHONHOME` relocates the standard library and `PYTHONSTARTUP` runs a file in
# an interactive interpreter, so both are the same defect with a different name.
# They are the *only* thing that can put a directory ahead of the `.venv` on
# `sys.path`; the interpreter itself is chosen by `PATH` or by the step.
#
# Everything else is kept: `PATH`, `HOME`, cargo's own variables, and the
# caller's `REPLEN_*` opt-ins. This hides inherited state, not the workspace.
#
# A step names it inside `run_step`, so the digest still reads the step's own
# name:
#     run_step "test" fixed_test_env cargo test --workspace --locked --quiet
fixed_test_env() {
    env -u TMPDIR -u PYTHONPATH -u PYTHONHOME -u PYTHONSTARTUP \
        TZ=UTC LANG=C LC_ALL=C "$@"
}

# The environment a Python invocation runs in when the question is about the
# *declared* environment rather than about the caller's shell.
#
# `ty.sh` and `ruff.sh` build `.venv` from the lock and then ask it two
# questions: can it import the packages the tree depends on, and does the
# pinned checker answer its version. Both are questions about the environment
# `uv.lock` describes, and the trio below redirects the answer instead of
# giving it: `PYTHONPATH` puts a directory ahead of the `.venv` on `sys.path`,
# `PYTHONHOME` relocates the standard library, and `PYTHONSTARTUP` runs a file.
#
# H8.55 and X7.7's review recorded this for the test step, where a nix-shell
# `PYTHONPATH` made `uv run pytest` import that profile's pytest instead of the
# declared `.venv`'s. The two checker wrappers had the same hole facing the
# other way, and it was worse there: the step's own import probe read the
# caller's `yaml`, reported "the Python environment is incomplete" and exited
# 2 - the gate's cannot-run - while the very next `import yaml` in a shell
# without the variable succeeded. A cannot-run that depends on the shell that
# started the gate discards a merge for no reason, which is H8.52.
#
# `TZ`, `LANG` and `LC_ALL` are not cleared here: they change no import, and a
# wrapper that also fixed them would claim a determinism it does not need. The
# three that do are the three that are named.
python_env() {
    env -u PYTHONPATH -u PYTHONHOME -u PYTHONSTARTUP "$@"
}

# One checkout's declared Python environment, one run at a time.
#
# `uv sync --frozen --offline --reinstall` does not replace packages atomically:
# it uninstalls them and then installs them, and a second run that probes the
# environment inside that window finds `.venv/bin/python` unable to import the
# packages the lock names.
#
# This is the one measured set the tree cites *for the race*, and every other
# place that needs those numbers points at this comment rather than repeating
# them. Taken on this host on 2026-11-29, one checkout, 16 cores, 1-minute load
# average 22.7 to 27.6 while it ran. The driver starts the named runs together in
# one checkout and counts a round red when any of them exits non-zero:
#
#     | contention                    | parent 615b4f65 | HEAD 7a0f8fe8 |
#     |-------------------------------|-----------------|---------------|
#     | two  `sh scripts/gates/ty.sh` | 24 of 30 rounds | 0 of 30       |
#     | four `sh scripts/gates/ty.sh` | 16 of 16        | 0 of 16       |
#     | `ty.sh` and `ruff.sh`         |  4 of  8        | 0 of  8       |
#
# Every red at the parent carried one sentence - "the Python environment is
# incomplete: .venv/bin/python cannot import dill and yaml after uv sync
# --frozen --offline --reinstall" - and no round at HEAD was red. The figures
# H8.135 carried before this measurement (46 of 70 and 24 of 32) and the ones its
# item file carried (15 of 30 and 15 of 16) came from other hosts and other
# drivers: same direction, same message, three counts. One set, taken once, is
# the claim; the waiter's own message is what `exit_codes_test.sh` asserts, not
# what this table counts.
#
# The driver is a round of two runs and a count of the ones that exited non-zero;
# the four-way case is four of them, the pair one `ty.sh` and one `ruff.sh`.
# `PATH` is `/usr/bin:$PATH`, so both trees resolve the same `python3` and the
# floor does not decide the round:
#
#     sh scripts/gates/ty.sh & a=$!; sh scripts/gates/ty.sh & b=$!
#     wait $a || red=$((red + 1)); wait $b || red=$((red + 1))
#
# A retry was measured too, by H8.52 on another host and in a different
# experiment, and did not help: 19 of 25 rounds red with it and 16 of 25 without.
# So the answer is serialisation, not a second question, and a retry would also
# hide a real absence by reporting the second answer as the clean one.
#
# The lock is per *checkout*, not per repository, and the path is the reason.
# `$ROOT` is derived from this file's own `$0` (see the top of this file), so
# two worktrees have two `target/gates` directories, two lock files, and - the
# point - two `.venv`s and two build directories. They must not wait for each
# other. `dispatch.py` puts the full gate's lock under the *main* worktree's
# `target/` for the opposite reason: one gate for the whole workspace. That is a
# different lock, and it is not this one. It serialises `dispatch.py merge`, and
# `run_gate` says verbatim that "a lane's own evidence run is not the gate and is
# not serialised here". A bare `bash scripts/gates/ty.sh` is exactly such a run,
# which is how this race survived the gate lock and why the lock belongs here.
#
# The shape is `run_gate`'s: a non-blocking take, then a blocking one behind a
# message that names the holder. `flock` is the primitive because the kernel
# releases it when the holder exits for any reason, a signal and a kill
# included, so an abandoned lock is recoverable without hand-editing state. The
# holder writes its name only after it holds the lock, so a waiter that read a
# name read a live holder.
#
# The fd stays open until the script exits, and that is deliberate. `uv run`
# syncs the environment too - it is the same `.venv`, and `--frozen` only stops
# it re-resolving the lock - so the pin check and the checker can land inside a
# concurrent run's uninstall just as the sync can. "One sync and probe at a
# time" is the measured claim; one run of the wrapper per checkout is what
# actually holds.
#
# The caller names itself, so a waiter can say what it waits for:
#     python_env_lock ty
python_env_lock() {
    env_lock_file="$LOG_DIR/python_env.lock"
    command -v flock >/dev/null 2>&1 ||
        cannot_run "flock is not installed: the gate cannot serialise two runs on one checkout's Python environment ($env_lock_file), and a second run's probe would land inside the first run's uninstall"
    # `<>` rather than `>`: opening for writing truncates, and a truncation here
    # would erase the holder's name before this run has read it. It is also the
    # open that creates the file, so one open answers both questions.
    #
    # That open is guarded, and it is the only open that proves the lock
    # openable, so there is no second proving open for a `chmod` to land
    # between: a lock that cannot be opened is the gate's 2 and never the
    # shell's 1. A redirection that fails on a bare `exec` ends a
    # non-interactive shell before `||` can run on some `/bin/sh`
    # implementations, and the status is then the shell's own 1 - a violation of
    # a tree that was never read, which is what commit 25b0e761 exists to
    # prevent. The brace group is what keeps the shell: its redirection belongs
    # to the group and is undone when the group ends, so `2>/dev/null` silences
    # the shell's own "Permission denied" and nothing after it, while the `exec`
    # inside the group opens fd 9 in this shell - the fd `flock` below needs,
    # and the reason the open cannot happen in a subshell. The holder's name is
    # written through a second open at the end of this function; that one is
    # guarded by its own `|| cannot_run`, so it is not a second proving open and
    # nothing about the lock's openability rests on it.
    #
    # Measured on this host's `/bin/sh` (bash 5.3) on 2026-11-29, both halves: a
    # `chmod 0222` lock reaches `cannot_run` and exits 2, and `strace` shows the
    # failed open as the only one this function attempts, where the pre-fix bare
    # `exec` on the same lock is the shell's 1; and a readable lock leaves fd 9
    # held by the caller once the function returns, where a second run's
    # `flock -n 9` fails, names the holder, and acquires only after the holder
    # releases. That measurement is this host's `/bin/sh` alone, and it is the
    # only shell this comment describes.
    #
    # An append-only pre-check is not enough, and 25b0e761's was one: `: >>file`
    # needs write alone, so a write-only lock passed it and the `exec 9<>` that
    # needs read as well then ended the shell with 1. The measured case is
    # `chmod 0222 target/gates/python_env.lock` followed by `sh
    # scripts/gates/ty.sh`: "Permission denied" and exit 1, where the contract
    # says 2. exit_codes_test.sh drives that mode now.
    { command exec 9<>"$env_lock_file"; } 2>/dev/null ||
        cannot_run "cannot open the Python environment lock $env_lock_file"
    if ! flock -n 9; then
        # `read` rather than `cat`: the read is a builtin, so the message does
        # not depend on a tool the gate's PATH may not carry, and the open above
        # already proved the file is there. An empty first line is a holder that
        # has not written its name yet, which is named rather than printed blank.
        env_lock_holder=
        IFS= read -r env_lock_holder <"$env_lock_file" || true
        printf 'python environment: waiting for %s; one sync and probe at a time per checkout\n' \
            "${env_lock_holder:-a run whose holder left no name}" >&2
        flock 9 ||
            cannot_run "cannot wait for the Python environment lock $env_lock_file"
    fi
    printf 'pid %s: %s\n' "$$" "$1" >"$env_lock_file" ||
        cannot_run "cannot write the holder's name to the Python environment lock $env_lock_file"
}
