#!/bin/sh
# Proves the gate exit-code contract by running the gates, not by asserting
# prose about them (SPEC.md section 12; the F0.2 review checklist).
#
# What is proven:
#   0  a clean run of each gate
#   1  a gate whose step is red
#   2  a gate that cannot run: a step that exits 2, a missing required tool,
#      the live opt-in, or a log it cannot write
#
# It also proves the test step's fixed environment, which is the H8.43 defect
# and H8.55's follow-up: the fixture's `cargo` stand-in refuses a `test`
# subcommand that sees `TMPDIR` or that can import a module reachable only
# through the caller's `PYTHONPATH`, so the same fixture is green with each
# variable exported by the caller only because the gate removed it, and a copy of
# the step with the normalisation removed is red and names the variable. The
# function's whole list is also read as an environment dump, so a variable that
# no fixture step witnesses cannot be dropped from it in silence. Two shells, one
# answer.
#
# It also proves the Python floor and the pin behind it: a 3.13 stand-in is 2
# naming both versions, a 3.14 stand-in proceeds, and the first step after the
# check records the gate's pinned interpreter path rather than the shim's. The
# export is what makes every later step use the pin; the first step's log is
# what this fixture can witness, and it is the claim the case makes.
#
# And it proves the three things the F0.2 attestation found only claimed:
#
#   * the commit-format step is wired - a red stand-in reds the gate and a
#     missing stand-in is 2, which is the shape the merged tree shipped;
#   * the offline gate's test step is isolated from the network - a stand-in
#     `cargo test` that opens a route out reds the gate, and the same run with
#     the namespace removed from the step passes, so the red is the guard's and
#     not the probe's; a host without `unshare`, or with a broken one, is 2
#     naming it;
#   * the integration and live placeholders are a contract - each digest must
#     carry `no <suite> wired (owner: <item>)`, and each guard reds when its
#     condition appears (an `integration*.rs` target, a `live_*.rs` target, a
#     missing testkit manifest or census row).
#
# Every case runs a throwaway fixture outside the checkout with PATH reduced to
# a shim of symlinks, except one: the live gate's opt-in guard is exercised on
# the real script, because it refuses before it touches a tool and therefore
# costs nothing.
#
# Why the fixture rather than the real tree: the contract is a property of the
# gate scripts, and the fixture holds byte-identical copies of them. Running
# the real offline gate would spawn `cargo test --workspace` on every case,
# which makes the test take a minute and - because `scripts/coord/dispatch.py`
# derives its lane count from the live load average - makes it fail on a busy
# host for reasons that have nothing to do with exit codes. A contract test
# that goes red when the machine is loaded is a broken test. The real gates'
# clean exits are proven by their own evidence commands (`offline.sh`,
# `integration.sh`), which a reviewer runs anyway.
#
# The consequence is that this test never runs the real `offline.sh` from the
# real tree, and `offline.sh` now runs this test as a step. That is not the gate
# calling itself: the fixture cases run the fixture's copy of the gate, and the
# fixture's own `exit codes` step is a stub, so the recursion stops at depth
# one. The copies are refreshed from `$ROOT` on every run, which is what makes
# breaking `run_step` in the real file red this step.
#
# The exception is the live gate's opt-in refusal, which runs the real `live.sh`
# on the real tree because it refuses before it touches a tool. That gate chains
# `offline.sh`, which runs this test, so the refusal is only a refusal if the
# opt-in really is absent - which is why `REPLEN_LIVE` is unset beside
# `CARGO_TARGET_DIR` below, and why inheriting it here recursed instead of
# refusing.
#
# The fixture carries one stand-in per step `offline.sh` names. That is not
# decoration: `python3` exits 2 for a script it cannot open, so a step with no
# stand-in would make the clean control exit 2 - through the propagation this
# test exists to prove. The clean case is therefore also the census of the
# fixture: a step added to the gate and not to the fixture turns it red.
#
# `ownership.py`, `skills.py`, `workflow.sh` and `workflow_test.py` are copies
# of the real steps rather than stubs, because they read the tree instead of a
# manifest and a stub would be a step that cannot fail. The fixture below is the
# tree they read: the crates, the board, the role table and the workflow
# documents.
#
# A tool the shim omits is invisible to the gate: that is how the exit-2 cases
# are built, and it is why the shim is an explicit list rather than a copy of
# the host's PATH.
#
# The test's own tools are asserted the same way. One this test cannot find is
# its own 2, not the 127 the next use would exit with; `dirname` and `mkdir`
# are checked before lib.sh is sourced, because sourcing it needs them.
#
# The clean fixture run is a control, not a courtesy. A shim missing one of the
# coreutils the helpers use would make every fixture run exit 1, and the "red
# step exits 1" case would then pass for the wrong reason. The control fails
# first, and loudly, if the shim is incomplete.
#
# No sleep: the lock cases below wait on a real `flock` and read the waiter's
# own message from a fifo, which is a blocking read rather than a poll. The
# deadlines are `timeout` around those reads, and each one is a verdict rather
# than a wait: the expiry means "nothing arrived", which is how a removed lock
# reds instead of hanging the step, and how a second run that went ahead of the
# holder is caught.

set -eu

# The one workspace name the fixture proves, and the retired one it refuses.
# The flip renamed the directory and H8.115g closed the migration window, so
# every gate script answers `.replen` only; `make_fixture` takes the name as an
# argument, and the old-name fixture below is the proof that the fallback is
# gone rather than merely unused.
FIX_WORKSPACE=.replen
OLD_WORKSPACE=.ai

# Sourcing lib.sh needs `dirname` for its own path and `mkdir` for the log
# directory, so those two are named before the helper that would name the rest
# exists. They keep the gate's code and message: a missing one is 2, not the
# 127 the source line would otherwise exit with, which reads as a failed test
# rather than an unable one.
for tool in dirname mkdir; do
    command -v "$tool" >/dev/null 2>&1 || {
        printf 'CANNOT RUN  %s is not installed: the exit-code test cannot build its fixture\n' "$tool" >&2
        exit 2
    }
done

CDPATH=
# shellcheck source=scripts/gates/lib.sh
. "$(dirname -- "$0")/lib.sh"
cd "$ROOT"

# The tools this test invokes to build the fixture, make the shims and clean
# up, plus the two the environment-lock cases need: `mkfifo` for the pipe a
# waiting run's message is read from, and `timeout` for the one deadline, on the
# second checkout's run. They are asserted before the first use for the same
# reason as the loop below: a missing `ln` must say 2, not fail at the first
# symlink as if a case had gone red.
for tool in mktemp ln cp chmod rm cat sed mkfifo timeout; do
    command -v "$tool" >/dev/null 2>&1 ||
        cannot_run "$tool is not installed: the exit-code test cannot build its fixture"
done

# The gate measures the filesystem cargo builds on, and cargo builds wherever
# `CARGO_TARGET_DIR` says. A value inherited from the shell that runs this test
# would make every fixture case depend on that shell - the defect A6.20d fixed
# for `TMPDIR` - because the fixture's `df` stand-in keys on the path it is
# asked about. The cases that are about the variable set it themselves, with
# `env`, and the rest read the default. Unsetting it here is what makes the
# clean control's answer this test's own rather than the caller's.
unset CARGO_TARGET_DIR

# `REPLEN_LIVE` is the same kind of inherited value, and it is the one that can
# make a case run a different gate than the case names. Two cases below run the
# **real** live gate on the real tree - the opt-in refusal, and the ordering
# that puts it before any tool lookup - and both are cases about the opt-in's
# absence. The live gate chains the offline gate, and the offline gate runs this
# test as a step. So a run that inherits `REPLEN_LIVE=1` hands the opt-in to those
# two cases, and the first of them starts the real live gate again, which chains
# the offline gate, which runs this test again: the gates proving the contract
# by calling each other, for ever, instead of exiting.
#
# That run is not hypothetical. It is this item's own live evidence,
# `REPLEN_LIVE=1 bash scripts/gates/live.sh`, whose offline step runs this test. A
# gate whose evidence command cannot terminate has not been proven by anything.
#
# Unsetting it here is the same rule as `TMPDIR` above and the same rule as the
# `TMPDIR` case further down: a case that reads its own environment is the
# defect it exists to catch. The cases that need the opt-in export it
# themselves, and unset it again when they are done.
unset REPLEN_LIVE

# The non-absolute `python3` case starts the gate from inside the fixture with
# a relative PATH entry, so the shell that starts it is named by absolute path:
# a relative entry would otherwise resolve against this test's directory rather
# than the fixture root.
sh_path=$(command -v sh 2>/dev/null || true)
case "$sh_path" in
/*) ;;
*) cannot_run "sh did not resolve to an absolute path: the exit-code test cannot start the relative-PATH case" ;;
esac

# The one deadline in this file, and it has to be an absolute path: the case that
# uses it runs the second checkout under the shim's PATH, which carries only the
# tools a gate step needs and no `timeout`.
timeout_path=$(command -v timeout 2>/dev/null || true)
case "$timeout_path" in
/*) ;;
*) cannot_run "timeout did not resolve to an absolute path: the exit-code test cannot bound the second checkout's run" ;;
esac

# This test proves the gate's Python floor, so it stands on that floor itself: a
# direct run on a 3.13 host is 2 naming both versions, not a fixture case that
# goes red and reads as a violation of the gate. The pin it makes is also what
# the shim's `python3` below is built from, so the fixture runs the interpreter
# this host declared rather than a second lookup of its own.
require_python_314

# The name this checkout actually uses is only needed for one thing: the real
# workflow documents the fixture copies. The fixture itself is built under each
# side of the flip by `make_fixture`, so a case cannot pass by sharing the
# host's name.
REAL_WORKSPACE=$(python3 "$ROOT/scripts/coord/workspace.py" "$ROOT") ||
    cannot_run "the exit-code test cannot resolve the real workspace directory under $ROOT"

# The fixture lives outside the checkout: AGENTS.md forbids a fixture inside
# it, because a fixture under `target/` is inside a git repository, and a case
# that asks what happens when there is no repository finds the parent's `.git`.
# The real `skills.py` copy below asks git what the repository keeps, so the
# fixture must not be inside this one. `REPLEN_TEST_TMPDIR` is the same override
# `replen_testkit::tempdir` honours; `/tmp/opencode` is the approved default.
fixture_root=${REPLEN_TEST_TMPDIR:-/tmp/opencode}
mkdir -p "$fixture_root" || cannot_run "cannot create the fixture root: $fixture_root"
WORK=$(mktemp -d "$fixture_root/replen-exit-codes.XXXXXX") ||
    cannot_run "cannot create the exit-code fixture under $fixture_root"

# A cleanup that cannot remove its fixture is a failure, not a shrug: a silent
# `rm -rf` left thousands of directories and gigabytes behind once, and nothing
# said so. The original status is preserved; a removal that fails is 2.
cleanup() {
    status=$?
    trap - EXIT
    if ! rm -rf "$WORK"; then
        printf 'CANNOT RUN  the exit-code fixture could not be removed: %s\n' "$WORK" >&2
        exit 2
    fi
    exit "$status"
}
trap cleanup EXIT
trap 'exit 130' INT
trap 'exit 143' TERM

# expect_exit <want> <label> <shim|empty> <command...>
#
# An empty shim means "inherit the caller's PATH". A non-empty shim replaces
# it wholesale.
expect_exit() {
    want=$1
    label=$2
    shim=$3
    shift 3
    set +e
    if [ -n "$shim" ]; then
        (
            PATH=$shim
            export PATH
            "$@"
        ) >"$WORK/out.log" 2>&1
    else
        ("$@") >"$WORK/out.log" 2>&1
    fi
    got=$?
    set -e
    if [ "$got" -ne "$want" ]; then
        printf 'FAIL  %s\n      expected exit %s, got %s\n' "$label" "$want" "$got" >&2
        sed 's/^/      | /' "$WORK/out.log" >&2 || true
        exit 1
    fi
    printf '  %-32s exit %s\n' "$label" "$got"
}

# expect_exit_stderr <want> <label> <shim|empty> <needle> <command...>
#
# The exit code is necessary but not sufficient. The gate promises that a red
# step's log is shown, and the promise is on stderr, not in the digest. This
# helper captures the two streams separately and refuses when the needle is
# absent from stderr. `grep -F` because the needle is a log body, not a pattern.
expect_exit_stderr() {
    want=$1
    label=$2
    shim=$3
    needle=$4
    shift 4
    set +e
    if [ -n "$shim" ]; then
        (
            PATH=$shim
            export PATH
            "$@"
        ) >"$WORK/out.log" 2>"$WORK/err.log"
    else
        ("$@") >"$WORK/out.log" 2>"$WORK/err.log"
    fi
    got=$?
    set -e
    if [ "$got" -ne "$want" ]; then
        printf 'FAIL  %s\n      expected exit %s, got %s\n' "$label" "$want" "$got" >&2
        sed 's/^/      | /' "$WORK/out.log" >&2 || true
        sed 's/^/      | /' "$WORK/err.log" >&2 || true
        exit 1
    fi
    if ! grep -F -- "$needle" "$WORK/err.log" >/dev/null 2>&1; then
        printf 'FAIL  %s\n      exit %s was right, but stderr does not carry the step log\n      missing: %s\n' \
            "$label" "$got" "$needle" >&2
        sed 's/^/      | /' "$WORK/err.log" >&2 || true
        exit 1
    fi
    printf '  %-32s exit %s, stderr carries the log\n' "$label" "$got"
}

# expect_exit_stdout <want> <label> <shim|empty> <needle> <command...>
#
# The digest is on stdout, and a placeholder that names the owner of an absent
# suite is a claim about that digest rather than about an exit code. This helper
# is the stderr one with the stream swapped, so a gate that stops printing the
# line reds here even while it still exits 0.
expect_exit_stdout() {
    want=$1
    label=$2
    shim=$3
    needle=$4
    shift 4
    set +e
    if [ -n "$shim" ]; then
        (
            PATH=$shim
            export PATH
            "$@"
        ) >"$WORK/out.log" 2>"$WORK/err.log"
    else
        ("$@") >"$WORK/out.log" 2>"$WORK/err.log"
    fi
    got=$?
    set -e
    if [ "$got" -ne "$want" ]; then
        printf 'FAIL  %s\n      expected exit %s, got %s\n' "$label" "$want" "$got" >&2
        sed 's/^/      | /' "$WORK/out.log" >&2 || true
        sed 's/^/      | /' "$WORK/err.log" >&2 || true
        exit 1
    fi
    if ! grep -F -- "$needle" "$WORK/out.log" >/dev/null 2>&1; then
        printf 'FAIL  %s\n      exit %s was right, but stdout does not carry the line\n      missing: %s\n' \
            "$label" "$got" "$needle" >&2
        sed 's/^/      | /' "$WORK/out.log" >&2 || true
        exit 1
    fi
    printf '  %-32s exit %s, stdout names the owner\n' "$label" "$got"
}

# ---------------------------------------------------------------- the shim

SHIM=$WORK/shim
mkdir -p "$SHIM"

shim_tool() {
    tool=$1
    tool_path=$(command -v "$tool" 2>/dev/null || true)
    case "$tool_path" in
    /*) ln -s "$tool_path" "$SHIM/$tool" ;;
    # A shell builtin needs no PATH entry to be usable.
    *) : ;;
    esac
}

# `sh` is here because integration.sh and live.sh chain the offline gate by
# invoking `sh` again, and the shim is the whole PATH. `env` is here because
# the skills step is `env XDG_CONFIG_HOME=... cargo ...`. `bash` is here
# because three offline steps run a shell script by name.
#
# Every one of them is also a prerequisite of this test, and `shim_tool` cannot
# tell "found" from "missing": it skips a builtin on purpose and a missing tool
# by accident. Without the assertion below, a host without grep makes the clean
# control's `offline.sh` exit 2 at `require grep`, `expect_exit` reports
# "expected exit 0, got 2", and this test exits 1 - a test that could not run
# reporting a violation. The absence is named here, as exit 2, instead.
# `ln` is in the shim because `require_python_314` pins the resolved interpreter
# by symlink under `target/gates/interpreter` before the first step runs; without
# it the clean control would exit 2 at the pin rather than at a broken step.
# `flock` is in the shim because `ty.sh` and `ruff.sh` take the per-checkout
# environment lock before their sync, and the lock cases below hold it too: a
# shim without it would make the clean control the lock's own cannot-run (2).
for tool in sh dirname pwd mkdir tr tail grep ls env bash ln flock unshare ip setpriv cat; do
    command -v "$tool" >/dev/null 2>&1 ||
        cannot_run "$tool is not installed: the exit-code test cannot build its shim"
    shim_tool "$tool"
done

# `git` is not optional for this fixture. offline.sh requires it, and the
# skills check asks git which files the repository keeps. `shim_tool` skips a
# tool it cannot find, which would turn a host without git into a shim missing
# it - so the absence is named here, as exit 2, instead of being discovered as
# a failure inside a step.
git_path=$(command -v git 2>/dev/null || true)
case "$git_path" in
/*) ln -s "$git_path" "$SHIM/git" ;;
*) cannot_run "git is not installed: offline.sh requires it and the exit-code test cannot build its shim" ;;
esac

# The Rust toolchain is stubbed: a fixture step must not build a workspace to
# prove an exit code, and a stub that exits 0 is what a clean step looks like
# from the gate's side.
#
# The `cargo` stand-in is more than a stub: its `test` subcommand is the witness
# for the gate's fixed test environment, and exits 1 when `TMPDIR` is set or when
# a module reachable only through the caller's `PYTHONPATH` imports. So the clean
# control below is green only because the test step cleared those variables, and
# the copy without the normalisation reds and names the one it saw. `TMPDIR` is
# the witness for A6.20d, the variable that actually split that merge: every lane
# sets `TMPDIR=/tmp/opencode/<id>`, the merger's shell had none, and that test
# read the difference. `PYTHONPATH` is the witness for H8.55: a nix-shell
# `PYTHONPATH` made `uv run pytest` import the profile's pytest instead of the
# declared `.venv`'s, and H8.43's list missed it. The probe is an import against
# the shim's real `python3`, not a pattern match on a variable, so the case
# proves the import path and not merely the spelling of the fix. Every other
# subcommand is a plain stub, because the fixture has steps that run `cargo run`,
# `cargo fmt`, `cargo clippy` and `cargo build` and none of them is a test step.
cat >"$SHIM/cargo" <<'SH'
#!/bin/sh
if [ "${1:-}" = "test" ]; then
    if [ -n "${TMPDIR:-}" ]; then
        echo "TMPDIR is set for cargo test: the gate did not normalise the test environment" >&2
        exit 1
    fi
    # `replen_foreign_probe` exists only under the caller's PYTHONPATH, written by
    # the case below. A successful import means the test step inherited another
    # interpreter's site-packages, which is the defect the case exists for. The
    # failed import on a clean run is suppressed: only success is a verdict.
    if python3 -c 'import replen_foreign_probe' 2>/dev/null; then
        echo "PYTHONPATH leaked into cargo test: replen_foreign_probe was imported from the caller's environment" >&2
        exit 1
    fi
fi
exit 0
SH
chmod +x "$SHIM/cargo"
# `rustdoc` is a stand-in in its own right because offline.sh requires it
# before the rustdoc step: a host with cargo but without the doc binary is the
# gate's cannot-run (2), not a doc violation. The missing-rustdoc case below
# deletes this one; the cargo stand-in answers every subcommand, so the clean
# control only reaches the rustdoc step because `require rustdoc` found this.
for tool in rustfmt cargo-clippy rustdoc; do
    printf '#!/bin/sh\nexit 0\n' >"$SHIM/$tool"
    chmod +x "$SHIM/$tool"
done

# The disk probe's stand-in is a script, not a symlink to the host's `df`: the
# clean control must report a fixed amount of free space, or this test would go
# red on the full host the check exists for. The values are ample for every
# threshold, and the header is present because `df -Pk` prints one. The gate
# reads the fourth field of the last line, which is where the real tool puts
# the available block count.
cat >"$SHIM/df" <<'SH'
#!/bin/sh
printf 'Filesystem     1024-blocks      Used Available Capacity Mounted on\n'
printf '/dev/fixture     1073741824         0 1073741824       0%% /\n'
SH
chmod +x "$SHIM/df"

# There is no PATH stand-in for `ty`: the ty step reaches its checker through
# `uv run --frozen --offline ty`, so a `ty` on the shim's PATH would witness
# nothing. Its pin and its absence are exercised through the uv stand-in below,
# the way the ruff step's are, because that is the door the step uses.

# `uv` is the stand-in for the declared Python environment, so it has to answer
# the questions the ruff and ty steps actually ask of it: `uv run --frozen
# --offline <checker> --version`. A bare `exit 0` would answer with an empty
# string, and a step would correctly call that "the pinned checker is missing" -
# the clean control would then exit 2 for a reason the fixture invented. Every
# other invocation, including the sync, stays a plain stub.
write_uv_ok() {
    cat >"$1" <<'SH'
#!/bin/sh
if [ "${1:-}" = "run" ]; then
    case " $* " in
        *" ruff --version "*) echo "ruff 0.17.6"; exit 0 ;;
        *" ty --version "*) echo "ty 0.0.110"; exit 0 ;;
    esac
fi
exit 0
SH
    chmod +x "$1"
}
write_uv_ok "$SHIM/uv"

python_path=$(command -v python3 2>/dev/null || true)
case "$python_path" in
/*) ln -s "$python_path" "$SHIM/python3" ;;
*) cannot_run "python3 is not installed: the exit-code test cannot build its shim" ;;
esac

SHIM_NO_CLIPPY=$WORK/shim-no-clippy
SHIM_NO_CARGO=$WORK/shim-no-cargo
SHIM_NO_RUSTDOC=$WORK/shim-no-rustdoc
SHIM_NO_PYTHON=$WORK/shim-no-python
SHIM_NO_GIT=$WORK/shim-no-git
SHIM_NO_GREP=$WORK/shim-no-grep
SHIM_NO_UV=$WORK/shim-no-uv
SHIM_NO_FLOCK=$WORK/shim-no-flock
SHIM_NO_LN=$WORK/shim-no-ln
SHIM_NO_DF=$WORK/shim-no-df
SHIM_LOW_ROOT_DISK=$WORK/shim-low-root-disk
SHIM_LOW_BUILD_DISK=$WORK/shim-low-build-disk
SHIM_LOW_TEMP_DISK=$WORK/shim-low-temp-disk
SHIM_LOW_REPLEN_TMPDIR=$WORK/shim-low-replen-test-tmpdir
SHIM_LOW_TMPDIR=$WORK/shim-low-tmpdir
SHIM_PY_313=$WORK/shim-py-313
SHIM_PY_314_PIN=$WORK/shim-py-314-pin
SHIM_NO_UNSHARE=$WORK/shim-no-unshare
SHIM_BAD_UNSHARE=$WORK/shim-bad-unshare
SHIM_NO_SETPRIV=$WORK/shim-no-setpriv
SHIM_FAKE_UNSHARE=$WORK/shim-fake-unshare
SHIM_SOCKET=$WORK/shim-socket
SHIM_LIVE_OK=$WORK/shim-live-ok
cp -a "$SHIM" "$SHIM_NO_CLIPPY"
cp -a "$SHIM" "$SHIM_NO_CARGO"
cp -a "$SHIM" "$SHIM_NO_RUSTDOC"
cp -a "$SHIM" "$SHIM_NO_PYTHON"
cp -a "$SHIM" "$SHIM_NO_GIT"
cp -a "$SHIM" "$SHIM_NO_GREP"
cp -a "$SHIM" "$SHIM_NO_UV"
cp -a "$SHIM" "$SHIM_NO_FLOCK"
cp -a "$SHIM" "$SHIM_NO_LN"
cp -a "$SHIM" "$SHIM_NO_DF"
cp -a "$SHIM" "$SHIM_LOW_ROOT_DISK"
cp -a "$SHIM" "$SHIM_LOW_BUILD_DISK"
cp -a "$SHIM" "$SHIM_LOW_TEMP_DISK"
cp -a "$SHIM" "$SHIM_LOW_REPLEN_TMPDIR"
cp -a "$SHIM" "$SHIM_LOW_TMPDIR"
cp -a "$SHIM" "$SHIM_PY_313"
cp -a "$SHIM" "$SHIM_PY_314_PIN"
cp -a "$SHIM" "$SHIM_NO_UNSHARE"
cp -a "$SHIM" "$SHIM_BAD_UNSHARE"
cp -a "$SHIM" "$SHIM_NO_SETPRIV"
cp -a "$SHIM" "$SHIM_FAKE_UNSHARE"
cp -a "$SHIM" "$SHIM_SOCKET"
cp -a "$SHIM" "$SHIM_LIVE_OK"
rm "$SHIM_NO_CLIPPY/cargo-clippy"
rm "$SHIM_NO_CARGO/cargo"
rm "$SHIM_NO_RUSTDOC/rustdoc"
rm "$SHIM_NO_PYTHON/python3"
rm "$SHIM_NO_GIT/git"
rm "$SHIM_NO_GREP/grep"
rm "$SHIM_NO_UV/uv"
rm "$SHIM_NO_FLOCK/flock"
rm "$SHIM_NO_LN/ln"
rm "$SHIM_NO_DF/df"
rm "$SHIM_NO_SETPRIV/setpriv"
rm "$SHIM_NO_UNSHARE/unshare"

# A host whose `unshare` exists but gives no usable namespace. The stand-in
# refuses every form, so the gate's probe ladder falls through to its own
# cannot-run - the branch a gate that trusted `command -v unshare` would never
# reach, and would then run its test step unisolated and print ok.
rm "$SHIM_BAD_UNSHARE/unshare"
printf '#!/bin/sh\necho "unshare: unshare failed: Operation not permitted" >&2\nexit 1\n' \
    >"$SHIM_BAD_UNSHARE/unshare"
chmod +x "$SHIM_BAD_UNSHARE/unshare"

# A host whose `unshare` exits 0 without isolating anything. This is the shape
# the `net_probe` route rejection exists to catch, and the one the exit-1
# stand-in above cannot witness: a mechanism that reports success is not a
# mechanism that a gate may trust, so the gate has to test the namespace it got.
# The stand-in strips the namespace flags and runs the command in the host
# namespace, and the `ip` stand-in makes loopback come up and the documented
# route reachable - so the only branch the real probe can take is the route
# rejection, which turns both forms of the ladder into the gate's cannot-run.
rm "$SHIM_FAKE_UNSHARE/unshare"
cat >"$SHIM_FAKE_UNSHARE/unshare" <<'SH'
#!/bin/sh
# Strip the namespace flags and run the command in the host namespace: this is
# a mechanism that says yes and isolates nothing.
while [ "$#" -gt 0 ]; do
    case "$1" in
        -n|--net|--user|--map-current-user|--keep-caps) shift ;;
        *) break ;;
    esac
done
exec "$@"
SH
chmod +x "$SHIM_FAKE_UNSHARE/unshare"
rm "$SHIM_FAKE_UNSHARE/ip"
cat >"$SHIM_FAKE_UNSHARE/ip" <<'SH'
#!/bin/sh
# Loopback comes up and the documented address has a route: the probe must see
# the route and refuse, which is the branch this case is about.
exit 0
SH
chmod +x "$SHIM_FAKE_UNSHARE/ip"
# The capability drop that follows the namespace is a stub here too: the fake
# unshare hands back the real uid, where the real drop is refused for lack of
# privilege, and that refusal is not the branch this case is about. With the
# stub the gate runs to a clean exit `net_probe` alone decides, which is what
# makes the mutant below green - the fake isolation accepted - instead of red
# for a reason the probe did not cause.
rm "$SHIM_FAKE_UNSHARE/setpriv"
printf '#!/bin/sh\nexit 0\n' >"$SHIM_FAKE_UNSHARE/setpriv"
chmod +x "$SHIM_FAKE_UNSHARE/setpriv"

# The socket probe: the fixture's `cargo test` stand-in becomes a test that
# reaches for a route out. That is the shape the attestation found passing the
# gate - a test that opens a socket and the gate printing OK - so it is the
# probe the guard must red on. A documented-address UDP connect is used rather
# than a loopback listener because the tree's own offline wire tests use
# loopback on purpose; the guard's claim is about the route, not about whether
# a socket can be opened at all. It is written here rather than committed into
# the checkout: a fixture that lives in the tree is a fixture the gate would
# then run as its own suite.
#
# The `TMPDIR` refusal the shared stand-in carries is kept, so this copy still
# witnesses the fixed test environment: the probe is only reached by a step that
# normalised its environment.
cat >"$SHIM_SOCKET/cargo" <<'SH'
#!/bin/sh
if [ "${1:-}" = "test" ]; then
    if [ -n "${TMPDIR:-}" ]; then
        echo "TMPDIR is set for cargo test: the gate did not normalise the test environment" >&2
        exit 1
    fi
    python3 - <<'PY'
import socket
import sys

# A route, not a listener: loopback is up in the gate's namespace on purpose,
# because the tree's offline wire tests use it. What must be absent is a route
# out. A documented-address UDP connect needs one and sends nothing.
route = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
try:
    route.connect(("192.0.2.1", 9))
except OSError as error:
    print(f"the socket probe could not reach a route: {error}", file=sys.stderr)
    sys.exit(1)
print("the socket probe reached a route out: the test step is not isolated from the network")
PY
    exit $?
fi
exit 0
SH
chmod +x "$SHIM_SOCKET/cargo"
# A `cargo` stand-in whose `test` subcommand prints the two counts the live
# gate reads. It is what lets the *negative* of the live placeholder be a real
# case: a tree that carries a live target must run it and must print no
# placeholder. The shared stand-in prints nothing, which the gate correctly
# reads as a vacuous run.
cat >"$SHIM_LIVE_OK/cargo" <<'SH'
#!/bin/sh
if [ "${1:-}" = "test" ]; then
    echo "running 1 test"
    echo "test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out"
fi
exit 0
SH
chmod +x "$SHIM_LIVE_OK/cargo"

# The same stand-in, made short on one path at a time. The gate probes
# `target/gates`, then the build directory, then the test root, so each copy
# proves one probe: every other path it is asked about reports ample space. A
# single low-everywhere copy would only ever prove the first, because the gate
# stops at the first short one - exactly the filesystem H8.101 did not fail on.
# The last three copies answer per variable, which is what the build-directory
# and REPLEN_TEST_TMPDIR cases need.
cat >"$SHIM_LOW_ROOT_DISK/df" <<'SH'
#!/bin/sh
case " $* " in
    *target/gates*) free=1024 ;;
    *) free=1073741824 ;;
esac
printf 'Filesystem     1024-blocks      Used Available Capacity Mounted on\n'
printf '/dev/fixture     1073741824         0 %s       0%% /\n' "$free"
SH
# The build directory is the path the gate resolved from `CARGO_TARGET_DIR`, so
# the shim cannot key on a spelling of its own: the case passes the path it
# expects the gate to resolve, and a gate that resolved a different one - the
# variable ignored, or a relative value resolved against another directory -
# reports ample space and is green. One shim, two cases: the absolute value and
# the relative one that resolves to the same filesystem.
cat >"$SHIM_LOW_BUILD_DISK/df" <<'SH'
#!/bin/sh
case " $* " in
    *"${REPLEN_BUILD_PROBE_PATH:-/no-such-build-directory}"*) free=1024 ;;
    *) free=1073741824 ;;
esac
printf 'Filesystem     1024-blocks      Used Available Capacity Mounted on\n'
printf '/dev/fixture     1073741824         0 %s       0%% /\n' "$free"
SH
# The test root is `/tmp` when `REPLEN_TEST_TMPDIR` is unset, and the fixture lives
# under `/tmp/opencode`, so a substring match on `/tmp` would make the build
# directory and the log directory look short too. The pattern is the whole
# argument `-- /tmp`, which only the test-root probe asks about.
cat >"$SHIM_LOW_TEMP_DISK/df" <<'SH'
#!/bin/sh
case " $* " in
    *" -- /tmp "*) free=1024 ;;
    *) free=1073741824 ;;
esac
printf 'Filesystem     1024-blocks      Used Available Capacity Mounted on\n'
printf '/dev/fixture     1073741824         0 %s       0%% /\n' "$free"
SH
cat >"$SHIM_LOW_REPLEN_TMPDIR/df" <<'SH'
#!/bin/sh
case " $* " in
    *"${REPLEN_TEST_TMPDIR:-/no-such-test-root}"*) free=1024 ;;
    *) free=1073741824 ;;
esac
printf 'Filesystem     1024-blocks      Used Available Capacity Mounted on\n'
printf '/dev/fixture     1073741824         0 %s       0%% /\n' "$free"
SH
cat >"$SHIM_LOW_TMPDIR/df" <<'SH'
#!/bin/sh
case " $* " in
    *"${TMPDIR:-/no-such-tmpdir}"*) free=1024 ;;
    *) free=1073741824 ;;
esac
printf 'Filesystem     1024-blocks      Used Available Capacity Mounted on\n'
printf '/dev/fixture     1073741824         0 %s       0%% /\n' "$free"
SH
chmod +x "$SHIM_LOW_ROOT_DISK/df" "$SHIM_LOW_BUILD_DISK/df" \
    "$SHIM_LOW_TEMP_DISK/df" "$SHIM_LOW_REPLEN_TMPDIR/df" "$SHIM_LOW_TMPDIR/df"

# A 3.13 stand-in for the floor case: it answers `--version` with a real-looking
# 3.13 and refuses everything else. A gate that skipped the version check would
# reach its census step and exit 1; this shim is what makes an exit of 1 mean
# "the floor was not read" rather than "the fixture broke".
rm "$SHIM_PY_313/python3"
cat >"$SHIM_PY_313/python3" <<'SH'
#!/bin/sh
if [ "${1:-}" = "--version" ]; then
    echo "Python 3.13.13"
    exit 0
fi
echo "the 3.13 stand-in answers only --version" >&2
exit 1
SH
chmod +x "$SHIM_PY_313/python3"

# A 3.14 stand-in that answers the floor and then writes down how a step reached
# it. `$0` is the path the kernel exec'd, so a pinned step records the gate's
# `target/gates/interpreter/python3` and an unpinned one records this shim's own
# path. The case below reds when the log names anything but the pin, which is
# the one-interpreter claim and not merely the floor's.
rm "$SHIM_PY_314_PIN/python3"
cat >"$SHIM_PY_314_PIN/python3" <<SH
#!/bin/sh
if [ "\${1:-}" = "--version" ]; then
    echo "Python 3.14.10"
    exit 0
fi
printf '%s\n' "\$0 \$*" >>"$WORK/pinned-interpreter.log"
exit 1
SH
chmod +x "$SHIM_PY_314_PIN/python3"

# Stand-ins for the rest of the floor's refusal branches: a `python3` whose
# `--version` exits non-zero, and one that answers with text that is not a
# Python version. Each must be 2 with the branch's own message; a floor that
# only asked whether python3 exists would carry either into the first step and
# report a violation it never found.
SHIM_PY_VERSION_FAIL=$WORK/shim-py-version-fail
SHIM_PY_NOT_VERSION=$WORK/shim-py-not-version
cp -a "$SHIM" "$SHIM_PY_VERSION_FAIL"
cp -a "$SHIM" "$SHIM_PY_NOT_VERSION"
rm "$SHIM_PY_VERSION_FAIL/python3" "$SHIM_PY_NOT_VERSION/python3"
cat >"$SHIM_PY_VERSION_FAIL/python3" <<'SH'
#!/bin/sh
if [ "${1:-}" = "--version" ]; then
    echo "the version stand-in is broken"
    exit 3
fi
echo "the version stand-in exits non-zero" >&2
exit 3
SH
cat >"$SHIM_PY_NOT_VERSION/python3" <<'SH'
#!/bin/sh
if [ "${1:-}" = "--version" ]; then
    echo "Not a Python version"
    exit 0
fi
echo "the non-version stand-in answers only --version" >&2
exit 1
SH
chmod +x "$SHIM_PY_VERSION_FAIL/python3" "$SHIM_PY_NOT_VERSION/python3"

# ------------------------------------------------------------- the fixtures

# A fixture is a gate tree shaped like the real one: copies of the four gate
# scripts and of the two steps that read the tree, a census that passes, a
# board that passes, and the files the steps look at. Each red case overwrites
# exactly one stand-in, so the step that fails is unambiguous.

write_census_ok() {
    sed "s/@WORKSPACE_DIR@/$2/" >"$1" <<'PY'
"""Fixture stand-in for scripts/scaffold.py: the census and its owner table.

`--check` and `--self-test` pass, and `--list` names the one crate the fixture
has. `WORKSPACE_FILES` is present because `ownership.py` is a copy of the real
step and imports the table the census owns; `WORKSPACE_DIR` mirrors the real
scaffold's constant. The fixture has no workspace `*.toml`, so an empty table
is the truth about it.
"""
import sys

WORKSPACE_DIR = "@WORKSPACE_DIR@"
WORKSPACE_FILES = {}

if __name__ == "__main__":
    if "--list" in sys.argv:
        print("replen-testkit          lib  Fixture cassette harness.")
        print()
        print("1 crates")
    sys.exit(0)
PY
}

# The census without the cassette harness. `--check` and `--self-test` still
# pass, so only the integration gate's own `testkit wired` step can red - the
# crate exists and its manifest is right, and the census is the one thing that
# no longer names it. That is the rename the step exists to catch.
write_census_no_testkit() {
    sed "s/@WORKSPACE_DIR@/$2/" >"$1" <<'PY'
"""Fixture stand-in for scripts/scaffold.py that does not declare replen-testkit."""

import sys

WORKSPACE_DIR = "@WORKSPACE_DIR@"
WORKSPACE_FILES = {}

if __name__ == "__main__":
    if "--list" in sys.argv:
        print("replen-other            lib  A crate the census does declare.")
        print()
        print("1 crates")
    sys.exit(0)
PY
}

write_census_self_test_red() {
    sed "s/@WORKSPACE_DIR@/$2/" >"$1" <<'PY'
"""Fixture stand-in for scripts/scaffold.py whose self-test refuses.

`--check` still passes, so only the `census self-test` step can be the one that
reds the gate. A stand-in that failed both steps would prove the census step
was wired and say nothing about this one.
"""
import sys

WORKSPACE_DIR = "@WORKSPACE_DIR@"
WORKSPACE_FILES = {}

if __name__ == "__main__":
    if "--self-test" in sys.argv:
        print("deliberate self-test failure")
        sys.exit(1)
    sys.exit(0)
PY
}

write_board_stub() {
    cat >"$1" <<'PY'
"""Fixture stand-in for scripts/coord/dispatch.py.

The board step only has to pass here, so this file exits 0 when it is run.
`skills.py` is a copy of the real step and imports the board's front-matter
reader, so the stand-in reads the one field that script asks for.
`workflow_test.py` is also a real copy: it imports `STATES` and reads the
`add_parser` calls with `ast`, so the stub declares the states and the verbs the
fixture's documents name. A stub that exported nothing would make the clean
control red for a reason that is not an exit code.
"""

# The board's four states, as `workflow_test.py` asks for them.
STATES = ("open", "in-progress", "in-review", "closed")


class _VerbParser:
    """The one method `workflow_test.py` collects; the calls never run."""

    def add_parser(self, name):
        return name


def _declare_verbs():
    """The subcommands the fixture's workflow documents name.

    `workflow_test.py` reads this source with `ast` and collects the literal
    arguments, so these calls are declarations rather than code the fixture
    executes.
    """
    parser = _VerbParser()
    parser.add_parser("abandon")
    parser.add_parser("close")
    parser.add_parser("merge")
    parser.add_parser("reopen")
    parser.add_parser("report")
    parser.add_parser("review")
    parser.add_parser("start")


class BoardError(Exception):
    """The board's refusal of an item it cannot read, as `skills.py` catches it."""


def parse_front_matter(path):
    """The item's front matter, parsed the way the board parses this field."""
    text = path.read_text(encoding="utf-8")
    if not text.startswith("---\n"):
        raise BoardError(f"{path}: no front matter")
    end = text.find("\n---", 4)
    if end < 0:
        raise BoardError(f"{path}: unterminated front matter")
    data = {}
    for line in text[4:end].splitlines():
        if not line or line.startswith((" ", "#")):
            continue
        key, separator, value = line.partition(":")
        if not separator:
            continue
        value = value.strip()
        if value.startswith("[") and value.endswith("]"):
            data[key.strip()] = [
                name.strip() for name in value[1:-1].split(",") if name.strip()
            ]
        elif value:
            data[key.strip()] = value
        else:
            data[key.strip()] = None
    return data, text[end + 4:]


if __name__ == "__main__":
    raise SystemExit(0)
PY
}

write_stub_ok() {
    printf 'import sys\nsys.exit(0)\n' >"$1"
}

write_stub_red() {
    printf 'import sys\nprint("deliberate failure")\nsys.exit(1)\n' >"$1"
}

# The compile_fail checker's stand-in, split by mode. `--check` reads the tree
# and `--self-test` drives fixtures, and each is its own `run_step`; a stub that
# reds both would let either step's removal go unnoticed, because the other one
# would still red the gate. So each writer reds exactly one mode and passes the
# other, which is what makes the case below a proof that *that* step is wired.
write_compile_fail_ok() {
    printf 'import sys\nsys.exit(0)\n' >"$1"
}

write_compile_fail_red() {
    mode=$2
    cat >"$1" <<PY
import sys

if "$mode" in sys.argv:
    print("deliberate failure in $mode")
    sys.exit(1)
sys.exit(0)
PY
}

# The design loop's two structural steps (`scripts/design/frames.py --score` and
# `scripts/design/drift.py --inventory`). They read the committed frames and the
# crate sources, neither of which the fixture has, so each is a stub - but a
# stub that answers its own mode, so a red case can red exactly one step and the
# clean control proves the step is wired rather than merely written down.
write_design_ok() {
    printf 'import sys\nsys.exit(0)\n' >"$1"
}

write_design_red() {
    printf 'import sys\nprint("deliberate design failure")\nsys.exit(1)\n' >"$1"
}

# A step that cannot do its work says so with 2, which is the gate's "could not
# run" and not its "violation". The message is what the gate's log shows.
write_stub_cannot_run() {
    printf 'import sys\nprint("deliberate inability: no tool")\nsys.exit(2)\n' >"$1"
}

write_shell_ok() {
    printf '#!/bin/sh\nexit 0\n' >"$1"
    chmod +x "$1"
}

# A stand-in for a shell step whose real script starts an interpreter itself:
# `lsp.sh` runs a `cargo test` whose fixture spawns a `python3` server,
# `security.sh` runs `python3 fixtures/security/run.py`, `records.sh` runs
# `python3 scripts/gates/records.py`, and this test is Python from end to end.
#
# `write_shell_ok` above is a bare `exit 0` and starts nothing, so the
# `sitecustomize` shadow below reached none of those four: a wrap removed from
# one of those steps left this whole suite green, which is H8.155's round-3
# finding - the same blindness round 2 found in the `sys`-only Python stubs, one
# level down, because a step that never starts an interpreter cannot witness the
# environment it was started in.
#
# The exec is the `write_parity_ok` treatment and sits in the same place: after
# the stand-in's own check, which for these four is no check at all, because
# none of them has an argument to refuse. `parity.sh` keeps its argument
# refusal in front of the same exec, and that is why the `all` case above still
# holds it to the argument rather than to the environment.
write_shell_python_ok() {
    cat >"$1" <<'SH'
#!/bin/sh
exec python3 -c 'import sys; sys.exit(0)'
SH
    chmod +x "$1"
}

# The parity step's stand-in is a witness for its argument rather than a plain
# stub, and that is what makes the argument falsifiable. `parity.sh` refuses a
# wrong argument count with 2 before it asks the interpreter anything, and
# `run_step` carries a step's 2 as the gate's cannot-run - so a gate that calls
# the wrapper bare, which is exactly what the scoped gate did before H8.153,
# turns the clean control red here as a 2 rather than passing quietly. A stand-in
# that answered `exit 0` to anything would witness only that the step ran.
#
# It execs `python3` too, in the order the real wrapper does: the argument is
# refused first, and only then is the interpreter started. The real `parity.sh`
# runs `exec python3 parity.py` once per record, so a stand-in that never reached
# an interpreter would make H8.155's wrapper invisible at this step - the same
# reason the `cargo` stand-in imports a module the caller could put on
# `PYTHONPATH`. The shadow case below is what that buys: a wrapper removed here
# reds, where a shell-only stand-in stayed green for the whole defect.
write_parity_ok() {
    cat >"$1" <<'SH'
#!/bin/sh
if [ "$#" -ne 1 ] || [ "$1" != all ]; then
    echo "usage: parity.sh <area>|all   (a record under docs/migration/)" >&2
    exit 2
fi
exec python3 -c 'import sys; sys.exit(0)'
SH
    chmod +x "$1"
}

# The retirement gate's stand-in, split by mode. `--check` reads the tree and
# `--self-test` drives fixtures, and each is its own `run_step`; a stub that
# redded both would let either step's removal go unnoticed, because the other
# one would still red the gate. So each writer reds exactly one mode and passes
# the other, which is what makes the case below a proof that *that* step is
# wired.
write_mcp_retired_ok() {
    printf 'import sys\nsys.exit(0)\n' >"$1"
}

write_mcp_retired_red() {
    mode=$2
    cat >"$1" <<PY
import sys

if "$mode" in sys.argv:
    print("deliberate failure in $mode")
    sys.exit(1)
sys.exit(0)
PY
}

make_fixture() {
    fixture=$1
    workspace=$2
    mkdir -p "$fixture/scripts/gates" "$fixture/scripts/coord"
    mkdir -p "$fixture/crates/replen-sandbox-exec" "$fixture/crates/replen-testkit"
    # The ty step checks the declared uv environment before the checker runs,
    # and the fixture's stand-in is a *witness* rather than a plain stub: it
    # refuses when one of the Python trio reached it, the way the `cargo`
    # stand-in refuses `TMPDIR`. So the clean control below is green only
    # because `python_env` cleared the three, and a copy of the step without the
    # clear reds and names the one it saw. That is H8.52: the probe used to read
    # the caller's `yaml`, report "the Python environment is incomplete" and
    # exit 2 while the very next import in a clean shell succeeded.
    #
    # It answers the one question the step asks it - `-c "import dill, yaml"` -
    # and says nothing else, because a real interpreter here would make the
    # clean control depend on this host's site-packages.
    mkdir -p "$fixture/.venv/bin"
    cat >"$fixture/.venv/bin/python" <<'SH'
#!/bin/sh
for variable in PYTHONPATH PYTHONHOME PYTHONSTARTUP; do
    eval "value=\${$variable:-}"
    if [ -n "$value" ]; then
        printf '%s reached the environment probe: the gate did not clear it\n' \
            "$variable" >&2
        exit 1
    fi
done
exit 0
SH
    chmod +x "$fixture/.venv/bin/python"
    mkdir -p "$fixture/crates/replen-config/src" "$fixture/crates/replen-roles/src"
    cp "$ROOT/scripts/gates/lib.sh" \
        "$ROOT/scripts/gates/offline.sh" \
        "$ROOT/scripts/gates/integration.sh" \
        "$ROOT/scripts/gates/live.sh" \
        "$ROOT/scripts/gates/release.sh" \
        "$ROOT/scripts/gates/ty.sh" \
        "$ROOT/scripts/gates/ruff.sh" \
        "$fixture/scripts/gates/"
    # The steps that read the tree are the real scripts. A stub here would be a
    # step that cannot fail, and the clean control would stop proving that the
    # fixture is a tree these steps can read.
    cp "$ROOT/scripts/gates/ownership.py" \
        "$ROOT/scripts/gates/skills.py" \
        "$ROOT/scripts/gates/unsafe.py" \
        "$ROOT/scripts/gates/workflow.sh" \
        "$fixture/scripts/gates/"
    cp "$ROOT/scripts/coord/workflow_test.py" \
        "$ROOT/scripts/coord/workspace.py" \
        "$fixture/scripts/coord/"
    write_census_ok "$fixture/scripts/scaffold.py" "$workspace"
    write_board_stub "$fixture/scripts/coord/dispatch.py"
    for step in dispatch_test evidence_test brief; do
        write_stub_ok "$fixture/scripts/coord/$step.py"
    done
    for step in skills_test tmpdir tmpdir_test deps deps_test unsafe_test records_test; do
        write_stub_ok "$fixture/scripts/gates/$step.py"
    done
    # `fixtures_test.py` is a stub for the reason the six above are: it builds a
    # relocated copy of the config and runs the pinned checkers over it, and a
    # fixture that did the same would prove this exit-code contract by copying a
    # project and invoking a checker. Its own cases are proven against the real
    # scripts in the real tree, where the step above runs it.
    write_stub_ok "$fixture/scripts/gates/fixtures_test.py"
    # The old-workspace census reads the git index, and a fixture is not a
    # repository: the real script would say 2 and make the clean control red
    # for a question this fixture cannot answer. Its own fixture cases run in
    # the same step against trees under /tmp/opencode, so the stand-in here is
    # one level, not a recursion.
    write_stub_ok "$fixture/scripts/gates/workspace_census.py"
    # The targeted test step and the merge preflight have controls of their own
    # in the real tree, and both build a fixture of their own inside the
    # fixture. A stub here is the same decision as the six above: the clean
    # control is the census that every step `offline.sh` runs has a stand-in,
    # and these two are new steps, not a second copy of the contract.
    for step in tests_test preflight_test; do
        write_stub_ok "$fixture/scripts/gates/$step.py"
    done
    # The scoped gate's controls are a shell step that builds a two-crate
    # workspace and runs cargo, so they are a stub here for the reason the two
    # above are: the control is proven against the real scripts in the real
    # tree, and a clean control that ran it would prove this exit-code contract
    # by building a workspace twice. It execs an interpreter because the real
    # script does, so a wrap lost from this step reaches one here.
    write_shell_python_ok "$fixture/scripts/gates/scoped_test.sh"
    # The prompt gate and its controls are stubs here, not copies, and that is
    # the one place this fixture departs from "a step that reads the tree is the
    # real script". The real checker's honest answer to a tree with no
    # `prompts/` and no pinned table is 2 - it says the corpus moved rather than
    # reporting a clean tree - so a copy would make the clean control red for a
    # reason that is not an exit-code defect. Giving the fixture a corpus and a
    # matching FNV-1a pin would make this test compute a fingerprint in shell to
    # prove a contract about exit codes. The gate's own content checks are
    # proven in the real tree: `prompts` runs as a step of the real gate, and
    # `prompts_test.py` plants a defect per case against the real script.
    for step in prompts prompts_test; do
        write_stub_ok "$fixture/scripts/gates/$step.py"
    done
    # The compile_fail checker and its controls are one file with two modes:
    # `--check` reads the tree and `--self-test` drives fixtures. The fixture
    # here has no Rust sources to read and no cargo build worth paying for, so
    # its stand-in is a stub - but a stub that answers both modes the same way
    # would prove only that *a* compile_fail step is wired, not that both are.
    # It is therefore split: this one passes every mode, and the two red cases
    # below red one mode at a time.
    write_compile_fail_ok "$fixture/scripts/gates/compile_fail.py"
    # The design loop's two steps live under `scripts/design/`, not
    # `scripts/gates/`, so the fixture creates that directory for them. Each is a
    # stub that answers its own mode; the red cases below red one at a time, so
    # removing either `run_step` from `offline.sh` leaves its red case green and
    # the case fails - which is what makes the step wired.
    mkdir -p "$fixture/scripts/design"
    write_design_ok "$fixture/scripts/design/frames.py"
    write_design_ok "$fixture/scripts/design/drift.py"
    write_stub_ok "$fixture/scripts/check_commit_msg_test.py"
    # The shell steps, split by whether the gate wraps them. `retrieval`,
    # `doctor` and `evals` are bare steps - a cargo suite and the CLI, none of
    # which starts an interpreter in the real tree - so their stand-in stays a
    # bare `exit 0`: a stand-in that started one would red the clean control for
    # a step H8.155 deliberately left unwrapped. `lsp` and `records` are wrapped
    # steps whose real scripts do start one, so their stand-in must start one
    # too, or a wrap lost from either is invisible here.
    for step in retrieval doctor evals; do
        write_shell_ok "$fixture/scripts/gates/$step.sh"
    done
    for step in lsp records; do
        write_shell_python_ok "$fixture/scripts/gates/$step.sh"
    done
    # `reachability.sh` captures `replen --help` and runs the census test. Both are
    # cargo invocations, and the fixture's `cargo` is a stub that prints
    # nothing, so a copy of the real script would call the empty help text a
    # cannot-run and red the clean control for a reason the fixture invented.
    # It starts no interpreter - cargo is the whole of what it runs - so its
    # stand-in is a bare `exit 0`, like `retrieval`, `doctor` and `evals`.
    write_shell_ok "$fixture/scripts/gates/reachability.sh"
    # `security.sh` is a stand-in for the reason the shell steps above are: its
    # own suites are real cargo runs, and a fixture that ran them would prove
    # this contract by building a workspace. Its exit-code half is proved on the
    # real script below, where `require cargo` refuses before any tool is
    # touched. It execs an interpreter because the real script does - its corpus
    # step is `python3 fixtures/security/run.py` - so a wrap lost from this step
    # reaches a Python start here rather than nothing.
    write_shell_python_ok "$fixture/scripts/gates/security.sh"
    # The v0.1 self-test is a shell step that starts an interpreter (its corpus
    # checker and its mock-provider runner), so its stand-in starts one too: a
    # wrap lost from this step reaches Python here instead of nothing.
    write_shell_python_ok "$fixture/scripts/gates/v0.1.sh"
    # `offline.sh` runs the retrieval controls beside the retrieval gate, and
    # this is a stub for the reason `exit codes` above is: the real test builds a
    # fixture of its own inside the fixture, and a second level would prove the
    # same contract again rather than a new one. A step added to the gate and not
    # to this list turns the clean control red, which is the census.
    write_stub_ok "$fixture/scripts/gates/retrieval_test.py"
    # `offline.sh` runs the migration parity gate and its controls, and both are
    # stand-ins here for the reason `security.sh` is: the real step resolves
    # `cargo test --list` over three crates, and a fixture that proved an exit
    # code by building a workspace would prove it slowly and flakily. The clean
    # control below is also the census of this list: removing either stand-in
    # reds it - measured, `bash` reports a missing script as 127 and `run_step`
    # carries that as the gate's violation, so the control fails rather than
    # passing quietly. That is what H8.153 added these two lines for: the step had
    # no stand-in because the step itself was in no gate.
    write_parity_ok "$fixture/scripts/gates/parity.sh"
    write_stub_ok "$fixture/scripts/gates/parity_test.py"
    # The retirement gate has two modes in the one file, and each is its own
    # `run_step`: `--check` reads this tree and `--self-test` drives fixtures.
    # Both are stubs here for the reason every other checker's is - the real
    # `--check` is red on this tree until V0.1a2 retires the three checkouts, and
    # a copy would make the clean control red for a reason that is not an
    # exit-code defect. The two red cases below red one mode at a time, so
    # removing either `run_step` from `offline.sh` leaves its own case green and
    # the case fails - which is what makes the step wired rather than only
    # written down.
    write_mcp_retired_ok "$fixture/scripts/gates/mcp_retired.py"
    # `offline.sh` runs this test as a step, and the copy above carries that
    # step. It is a stub here on purpose: the real test would build a fixture of
    # its own inside the fixture and prove the same contract at every level.
    # One level is the proof; a second is a recursion. It execs an interpreter
    # for the reason the stand-ins above do: the real test is Python steps and
    # shell steps that start one, so a wrap lost from this step must reach one
    # here instead of a bare `exit 0` that answers nothing.
    write_shell_python_ok "$fixture/scripts/gates/exit_codes_test.sh"
    # The unsafe census counts exactly one crate declaring `deny`.
    printf '[lints]\nunsafe_code = "deny"\n' >"$fixture/crates/replen-sandbox-exec/Cargo.toml"
    printf '[package]\nname = "replen-testkit"\n' >"$fixture/crates/replen-testkit/Cargo.toml"
    # `ownership.py` reads the settings-owner list from the Rust source; an
    # empty list is the truth about a fixture with no workspace `*.toml`.
    printf 'pub const FOREIGN: &[&str] = &[];\n' >"$fixture/crates/replen-config/src/resolve.rs"
    # `workflow_test.py` reads the four role names from this table. It is the
    # real file for the same reason the workflow documents below are: the
    # fixture must be a tree the real checker can read.
    cp "$ROOT/crates/replen-roles/src/role.rs" "$fixture/crates/replen-roles/src/role.rs"
    # `skills.py` reads the board, the catalog and the exception list.
    mkdir -p "$fixture/$workspace/todo" \
        "$fixture/$workspace/skills/known-skill"
    # `workflow_test.py` checks the shipped documents' names against this tree,
    # so the fixture carries the same documents the real gate checks. The red
    # case breaks a command in the copy, and the restore copies it again.
    mkdir -p "$fixture/$workspace/workflows"
    cp "$ROOT/$REAL_WORKSPACE/workflows/board.toml" \
        "$ROOT/$REAL_WORKSPACE/workflows/audit.toml" \
        "$fixture/$workspace/workflows/"
    printf '# not an item\n' >"$fixture/$workspace/todo/INDEX.md"
    cat >"$fixture/$workspace/todo/T.1.md" <<'MD'
---
id: T.1
title: A fixture item
milestone: M0
size: S
effort: low
state: open
deps: []
scope: ["scripts/gates/**"]
exclusive: []
manifests: none
kind: implement
skills: [known-skill]
evidence:
  - cmd: python3 scripts/gates/skills.py
---

# T.1 - a fixture item
MD
    cat >"$fixture/$workspace/skills/known-skill/SKILL.toml" <<'TOML'
[skill]
name = "known-skill"
version = "0.1.0"
description = "A skill that exists, for the exit-code fixture."
category = "testing"
visibility = "internal"
activation = "auto"
triggers = ["the fixture"]
instructions = """
Present so the fixture's skills step has a declaration to find.
"""
TOML
    printf '[retired]\n' >"$fixture/scripts/gates/skills-allow.toml"
}

# A throwaway git repository that installs the real `pre-merge-commit` hook with
# the real `scripts/install-hooks.sh`, so a case observes the hook being
# *installed and invoked* by a real `git merge` - not a call to `release.sh`
# directly. That is the seam this item exists to close: a hook nothing installs,
# or one installed and never run, must red a case rather than pass a test that
# proves only the script.
#
# The other three hooks the installer writes are stubs here. This case is about
# `pre-merge-commit`; the real `check-commit-msg` would refuse the
# `Merge branch ...` subject before the merge commit exists, and the real
# `check-staged-merge` would refuse a merge in a coordinator-shaped worktree.
make_hook_repo() {
    repo=$1
    mkdir -p "$repo/scripts/coord" "$repo/scripts/gates"
    git init -q -b main "$repo" ||
        cannot_run "the hook fixture could not init a repository at $repo"
    git -C "$repo" config user.email hook@fixture.invalid
    git -C "$repo" config user.name "hook fixture"
    git -C "$repo" config commit.gpgsign false
    # core.hooksPath points at the repo's own hooks directory, so the case is
    # hermetic against a host that configures a global hooks path.
    git -C "$repo" config core.hooksPath "$repo/.git/hooks"
    cp "$ROOT/scripts/install-hooks.sh" "$repo/scripts/install-hooks.sh"
    printf '#!/bin/sh\nexit 0\n' >"$repo/scripts/check-commit-msg"
    printf '#!/bin/sh\nexit 0\n' >"$repo/scripts/check-staged-merge"
    chmod +x "$repo/scripts/check-commit-msg" "$repo/scripts/check-staged-merge"
    printf 'import sys\nsys.exit(0)\n' >"$repo/scripts/coord/dispatch.py"
    (cd "$repo" && sh scripts/install-hooks.sh >/dev/null) ||
        cannot_run "the hook fixture could not install the hooks in $repo"
}

# The release gate's stand-in for the hook cases. It writes a sentinel the case
# reads to prove the gate *ran*, then exits with the code the case names. A stub
# that only exited would let a hook that never called it look the same as one
# that did - which is the "hook never runs" defect this probe exists for.
write_release_stub() {
    repo=$1
    sentinel=$2
    code=$3
    cat >"$repo/scripts/gates/release.sh" <<SH
#!/bin/sh
printf ran >"$sentinel"
exit $code
SH
    chmod +x "$repo/scripts/gates/release.sh"
}

# ---------------------------------------------------------------- the cases

printf 'exit code contract\n'

# --- 2 on the real script: the live gate is exit 2 without the opt-in. That is
# the cost guard, and it is checked before any tool, so the message names the
# opt-in rather than a tool. This one case runs the real file on the real tree.
expect_exit 2 "live: no opt-in" "" sh "$ROOT/scripts/gates/live.sh"

FIX=$WORK/fixture
make_fixture "$FIX" "$FIX_WORKSPACE"
# The same fixture under the retired name. The resolver answers one name, so a
# tree shaped like a checkout before the flip must be the gate's cannot-run
# rather than a green run under the old spelling. The fixture carries the real
# `workspace.py` and the real ownership step, so the refusal is the resolver's
# and not a missing file.
FIX_OLD=$WORK/fixture-ai
make_fixture "$FIX_OLD" "$OLD_WORKSPACE"

# --- the control: the same fixture and the same shim, with nothing broken.
expect_exit 0 "offline: clean" "$SHIM" sh "$FIX/scripts/gates/offline.sh"
# --- the old name is out of scope after H8.115g: the resolver finds no board
# under the one name it answers, and the gate says it cannot run rather than
# reading a migration the tree did not finish. The needle is the ownership
# step's own message, which is the first step that resolves the workspace.
expect_exit_stderr 2 "offline: old name cannot run" "$SHIM" \
    "no workspace directory" sh "$FIX_OLD/scripts/gates/offline.sh"

# --- the v0.1 self-test step is wired. The clean control above is the census
# that every step has a stand-in; this is the proof that the step's stand-in is
# actually run. The replacement is shell, not Python, because the step is
# invoked with `bash`: a Python stub would fail as a shell script and red for
# the wrong reason.
printf '#!/bin/sh\nprintf "deliberate failure\\n" >&2\nexit 1\n' \
    >"$FIX/scripts/gates/v0.1.sh"
expect_exit_stderr 1 "offline: red v0.1 self-test" "$SHIM" \
    "deliberate failure" sh "$FIX/scripts/gates/offline.sh"
write_shell_python_ok "$FIX/scripts/gates/v0.1.sh"
# --- the retirement gate's two steps are wired, and each reds on its own. The
# clean control above is the census that every step has a stand-in; these are
# the proof that each stand-in is actually reached. The stand-in passes both
# modes, and each writer below reds exactly one, so removing either `run_step`
# from `offline.sh` leaves that step's case green and the case fails - which is
# what "wired" means here. They are the last two steps of the gate, so a red one
# is attributable to itself and to nothing after it.
write_mcp_retired_red "$FIX/scripts/gates/mcp_retired.py" --check
expect_exit_stderr 1 "offline: red mcp retired" "$SHIM" \
    "deliberate failure in --check" sh "$FIX/scripts/gates/offline.sh"
write_mcp_retired_red "$FIX/scripts/gates/mcp_retired.py" --self-test
expect_exit_stderr 1 "offline: red mcp retired controls" "$SHIM" \
    "deliberate failure in --self-test" sh "$FIX/scripts/gates/offline.sh"
# And a step that says it could not run is the gate's 2, not its 1: the checker's
# own cannot-run arms - a missing record, an unreadable root, a scan that read
# nothing - must travel to the gate's exit code rather than being flattened into
# a violation of a tree nothing read.
write_stub_cannot_run "$FIX/scripts/gates/mcp_retired.py"
expect_exit_stderr 2 "offline: mcp retired cannot run" "$SHIM" \
    "deliberate inability: no tool" sh "$FIX/scripts/gates/offline.sh"
write_mcp_retired_ok "$FIX/scripts/gates/mcp_retired.py"

expect_exit 0 "integration: clean" "$SHIM" sh "$FIX/scripts/gates/integration.sh"
REPLEN_LIVE=1
export REPLEN_LIVE
expect_exit 0 "live: clean with opt-in" "$SHIM" sh "$FIX/scripts/gates/live.sh"
unset REPLEN_LIVE
# --- the placeholder contract (owner ruling 2026-12-04). The integration and
# live gates run no suite of their own yet, and a gate that exits 0 while
# claiming a suite it does not run is a skip dressed as a pass. Each placeholder
# now names the owner of the absent suite in the digest, and the assertions
# below are what makes that line a contract rather than a comment: a gate that
# stops printing it reds here even while it still exits 0.
expect_exit_stdout 0 "integration: placeholder line" "$SHIM" \
    "no integration suite wired (owner: F0.7/P1.1)" \
    sh "$FIX/scripts/gates/integration.sh"
REPLEN_LIVE=1
export REPLEN_LIVE
expect_exit_stdout 0 "live: placeholder line" "$SHIM" \
    "no live suite wired (owner: F0.7/P1.1)" sh "$FIX/scripts/gates/live.sh"
expect_exit_stdout 0 "live: provider placeholder" "$SHIM" \
    "no provider/model suite wired (owner: P1.1)" sh "$FIX/scripts/gates/live.sh"
unset REPLEN_LIVE
# The negative of the same contract: a tree that *does* carry a live target
# runs it and prints no placeholder. Without this case, deleting the
# placeholder print would leave the positive cases green, because they only
# ever ask whether the line is there on a tree that has no suite. `SHIM_LIVE_OK`
# prints the two counts the gate reads, so a passing suite is what the run
# sees.
mkdir -p "$FIX/crates/replen-testkit/tests"
: >"$FIX/crates/replen-testkit/tests/live_runtime.rs"
REPLEN_LIVE=1
export REPLEN_LIVE
expect_exit 0 "live: live suite runs, no placeholder" "$SHIM_LIVE_OK" \
    sh "$FIX/scripts/gates/live.sh"
if grep -F -- "no live suite wired" "$WORK/out.log" >/dev/null 2>&1; then
    printf 'FAIL  live: live suite runs, no placeholder\n' >&2
    printf '      the gate claimed a placeholder over a tree that has a live suite\n' >&2
    sed 's/^/      | /' "$WORK/out.log" >&2 || true
    exit 1
fi
# The suite's own line is in its step log, not in the digest: the digest says
# the step passed, the log says what ran.
if ! grep -F -- "1 live test(s) passed" "$FIX/target/gates/live_suites.log" \
    >/dev/null 2>&1; then
    printf 'FAIL  live: live suite runs, no placeholder\n' >&2
    printf '      the suite did not run: its step log names no passing live test\n' >&2
    sed 's/^/      | /' "$FIX/target/gates/live_suites.log" >&2 2>/dev/null || true
    exit 1
fi
printf '  %-32s ran the suite, printed no gap\n' "live: live suite runs"
unset REPLEN_LIVE
rm -rf "$FIX/crates/replen-testkit/tests"

# --- and each placeholder guard reds the moment its condition appears. These
# are the failing tests the attestation found missing: without them, deleting
# the guard left this whole suite green, which is a guard with no control.
#
# The first case is the negative the guard's narrowing needs: every crate ships
# unit-level integration tests under `tests/`, the offline gate's `cargo test
# --workspace` already runs them, and a guard that redded on any `tests/` tree
# would be red on the tree this gate ships in. Only an `integration*.rs` target
# or a `tests/integration/` directory counts as the suite F0.7/P1.1 will wire.
mkdir -p "$FIX/crates/replen-testkit/tests"
printf '#[test]\nfn a_unit_test() {}\n' >"$FIX/crates/replen-testkit/tests/cassette.rs"
expect_exit 0 "integration: tests/ is not a suite" "$SHIM" \
    sh "$FIX/scripts/gates/integration.sh"
printf '#[test]\nfn a_cassette_suite() {}\n' \
    >"$FIX/crates/replen-testkit/tests/integration_cassettes.rs"
expect_exit_stderr 1 "integration: suite appears" "$SHIM" \
    "an integration suite exists but this gate does not run it" \
    sh "$FIX/scripts/gates/integration.sh"
# The other spelling of the same suite: a `tests/integration/` directory. It
# is a separate glob in the gate and a separate case here because the `.rs`
# case above cannot witness it - deleting the directory glob leaves that case
# green, because the catalogued target it creates is still caught by
# `integration*.rs`. The needle is the directory path, so the case proves the
# gate named the directory and not merely that it refused something.
rm -rf "$FIX/crates/replen-testkit/tests"
mkdir -p "$FIX/crates/replen-testkit/tests/integration"
expect_exit_stderr 1 "integration: suite directory appears" "$SHIM" \
    "crates/replen-testkit/tests/integration" \
    sh "$FIX/scripts/gates/integration.sh"
rm -rf "$FIX/crates/replen-testkit/tests"

# The live guard: a `live_*.rs` target is what retires the placeholder, so a
# tree that gains one must red here until the gate runs it. The fixture's cargo
# stand-in prints no `N passed` line, which is the same verdict a live target
# that ran nothing would produce.
mkdir -p "$FIX/crates/replen-testkit/tests"
: >"$FIX/crates/replen-testkit/tests/live_runtime.rs"
REPLEN_LIVE=1
export REPLEN_LIVE
expect_exit_stderr 1 "live: live suite appears" "$SHIM" \
    "reported no N passed line" sh "$FIX/scripts/gates/live.sh"
unset REPLEN_LIVE
rm -rf "$FIX/crates/replen-testkit/tests"

# And the harness the suite would use: the manifest, and the census that owns
# the crate set. Each is a guard of its own, and each reds alone.
mv "$FIX/crates/replen-testkit/Cargo.toml" "$WORK/testkit-manifest"
expect_exit_stderr 1 "integration: testkit manifest gone" "$SHIM" \
    "the cassette harness crate is missing" sh "$FIX/scripts/gates/integration.sh"
mv "$WORK/testkit-manifest" "$FIX/crates/replen-testkit/Cargo.toml"
write_census_no_testkit "$FIX/scripts/scaffold.py" "$FIX_WORKSPACE"
expect_exit_stderr 1 "integration: census drops testkit" "$SHIM" \
    "the census does not declare replen-testkit" sh "$FIX/scripts/gates/integration.sh"
write_census_ok "$FIX/scripts/scaffold.py" "$FIX_WORKSPACE"

# --- the offline gate's no-network posture, blocker 2 of the attestation. The
# fixture's `cargo test` stand-in becomes a test that opens a route out. The
# gate reds because the test step runs inside a network namespace with no route.
# The second case is the same run with the namespace taken off the step, and it
# is green - which is the proof that the namespace is what reds the first, not
# the probe's own spelling.
expect_exit_stderr 1 "offline: socket probe reds" "$SHIM_SOCKET" \
    "the socket probe could not reach a route" sh "$FIX/scripts/gates/offline.sh"
# The copy is built by a small Python edit rather than a one-line sed: the
# step is a multi-line sh -c, and removing only the unshare prefix would leave
# the loopback/capability preamble to fail outside a namespace for a reason
# that is not the guard. The edit replaces the whole step with the plain
# cargo test, and the assertion below proves it matched.
python3 - "$FIX/scripts/gates/offline.sh" "$FIX/scripts/gates/offline-unisolated.sh" <<'PY'
import sys

text = open(sys.argv[1]).read()
old = '''run_step "test" fixed_test_env $network_isolation sh -c '
    ip link set lo up 2>/dev/null || true
    exec setpriv --bounding-set=-all --inh-caps=-all --ambient-caps=-all -- "$@"
' isolated cargo test --workspace --locked --quiet'''
new = 'run_step "test" fixed_test_env cargo test --workspace --locked --quiet'
assert text.count(old) == 1, text.count(old)
open(sys.argv[2], 'w').write(text.replace(old, new, 1))
PY
if ! grep -q '^run_step "test" fixed_test_env cargo test' \
    "$FIX/scripts/gates/offline-unisolated.sh"; then
    cannot_run "the exit-code fixture could not remove the network namespace from its gate copy"
fi

expect_exit 0 "offline: no namespace, probe passes" "$SHIM_SOCKET" \
    sh "$FIX/scripts/gates/offline-unisolated.sh"
if ! grep -F -- "reached a route out" \
    "$FIX/target/gates/test.log" >/dev/null 2>&1; then
    printf 'FAIL  offline: no namespace, probe passes\n' >&2
    printf '      the unisolated step did not run the probe, so the red case above proves nothing\n' >&2
    sed 's/^/      | /' "$FIX/target/gates/test.log" >&2 2>/dev/null || true
    exit 1
fi
printf '  %-32s the route is reachable without it\n' "offline: no namespace"
rm "$FIX/scripts/gates/offline-unisolated.sh"

# A host where the mechanism is absent, or present and unusable, is the gate's
# cannot-run (2) naming it - never a green gate over an unguarded test step.
expect_exit_stderr 2 "offline: missing unshare" "$SHIM_NO_UNSHARE" \
    "unshare is not installed" sh "$FIX/scripts/gates/offline.sh"
expect_exit_stderr 2 "offline: no network isolation" "$SHIM_BAD_UNSHARE" \
    "cannot isolate the test step's network" sh "$FIX/scripts/gates/offline.sh"
# The next rung, and the one the exit-1 stand-in above cannot reach: a mechanism
# that exits 0 without isolating. The route is reachable in the namespace it
# hands back, so the probe must refuse it. With `net_probe` reduced to
# `return 0` this case is green - the gate accepts the fake isolation - which is
# what makes it the control for the route rejection rather than for the
# mechanism's exit status.
expect_exit_stderr 2 "offline: fake isolation rejected" "$SHIM_FAKE_UNSHARE" \
    "cannot isolate the test step's network" sh "$FIX/scripts/gates/offline.sh"

# --- the commit-format step, blocker 1 of the attestation. The fixture stubs
# `scripts/check_commit_msg_test.py`; before that stub existed the clean control
# exited 1 with `FAIL offline: clean` and this test was red on the merged tree.
# A red stub reds the step, and a missing stub is the gate's cannot-run rather
# than a green fixture, so neither shape can come back quietly.
write_stub_red "$FIX/scripts/check_commit_msg_test.py"
expect_exit_stderr 1 "offline: red commit format step" "$SHIM" \
    "deliberate failure" sh "$FIX/scripts/gates/offline.sh"
rm "$FIX/scripts/check_commit_msg_test.py"
expect_exit_stderr 2 "offline: commit format step missing" "$SHIM" \
    "check_commit_msg_test.py" sh "$FIX/scripts/gates/offline.sh"
write_stub_ok "$FIX/scripts/check_commit_msg_test.py"

# --- the opt-in is checked before any tool is looked for. A shim with no cargo
# at all must still answer with the REPLEN_LIVE message: the ordering keeps a
# missing tool from masking a missing opt-in, and it is the one case that runs
# the real script on the real tree because it refuses before it touches one.
expect_exit_stderr 2 "live: opt-in before tools" "$SHIM_NO_CARGO" \
    "REPLEN_LIVE is not 1" sh "$ROOT/scripts/gates/live.sh"

# --- the fixed test environment: green with the variable exported. The same
# fixture, the same shim, and `TMPDIR` set by the caller. The `cargo` stand-in
# reds a `test` subcommand that sees it, so this is 0 only because the gate's
# test step removed it. The case sets `TMPDIR` itself instead of leaning on the
# shell that runs this test: a case that reads its own environment would be the
# defect it exists to catch.
mkdir -p "$WORK/caller-tmp"
expect_exit 0 "offline: TMPDIR from the caller" "$SHIM" \
    env TMPDIR="$WORK/caller-tmp" sh "$FIX/scripts/gates/offline.sh"

# --- the same claim for `PYTHONPATH`, H8.55's defect. A module the test step
# would import exists only under a directory the caller puts on the variable,
# and the `cargo` stand-in imports it. Green here means the gate cleared the
# variable, because the next case is the same run with the clear removed.
FOREIGN_PYTHON=$WORK/foreign-python
mkdir -p "$FOREIGN_PYTHON"
printf 'SENTINEL = "H8.55: reachable only through an inherited PYTHONPATH"\n' \
    >"$FOREIGN_PYTHON/replen_foreign_probe.py"
expect_exit 0 "offline: PYTHONPATH from the caller" "$SHIM" \
    env PYTHONPATH="$FOREIGN_PYTHON" sh "$FIX/scripts/gates/offline.sh"

# --- the same claim for the ty step's environment probe, which is H8.52. The
# fixture's `.venv/bin/python` refuses when one of the trio reached it, so the
# green `PYTHONPATH` case above already proves the clear for both steps in one
# run - the test step's and the probe's. That is the one variable a gate-level
# case can witness: `PYTHONHOME` relocates the standard library for *every*
# `python3`, so a gate started under it stops at the census step (the shim's
# real interpreter) before the ty step runs, and `PYTHONSTARTUP` only runs in an
# interactive interpreter, which no step is. Both are cleared in `python_env`
# because the list is `fixed_test_env`'s and a probe should ask one question
# about one environment, not because this test can watch them; saying so is
# better than a case that passes for a reason it did not build.
#
# The negative is the load-bearing half, and it is the observation itself: the
# same fixture, the same shim and the same variable, with `python_env` taken off
# the probe, is the gate's cannot-run (2) carrying "the Python environment is
# incomplete" - while the environment is whole and the very next import in a
# clean shell succeeds. That is the transient cannot-run H8.52 records, built on
# purpose; the green case above is the same run with the clear in place. The
# witness's own stderr is swallowed by the probe's redirect, by design - the
# probe asks a yes-or-no question - so the needle is the step's message, which
# is what a reader of the gate actually sees. The grep proves the sed edited the
# line it meant to; a copy that silently kept `python_env` would make this case
# fail for the right reason rather than pass for the wrong one. `ty.sh` resolves
# `ROOT` from its own `$0`, so the copy lives beside the original in the
# fixture's `scripts/gates/` and the gate copy below points at it.
sed 's|^if ! python_env "\$env_python" -c "import dill, yaml"|if ! "$env_python" -c "import dill, yaml"|' \
    "$FIX/scripts/gates/ty.sh" >"$FIX/scripts/gates/ty-nonorm.sh"
if ! grep -q '^if ! "\$env_python" -c "import dill, yaml"' \
    "$FIX/scripts/gates/ty-nonorm.sh"; then
    cannot_run "the exit-code fixture could not remove python_env from its ty copy"
fi
sed 's|^run_step "ty (python, scripts, fixtures)" bash scripts/gates/ty.sh$|run_step "ty (python, scripts, fixtures)" bash scripts/gates/ty-nonorm.sh|' \
    "$FIX/scripts/gates/offline.sh" >"$FIX/scripts/gates/offline-nonorm-ty.sh"
if ! grep -q 'run_step "ty (python, scripts, fixtures)" bash scripts/gates/ty-nonorm.sh' \
    "$FIX/scripts/gates/offline-nonorm-ty.sh"; then
    cannot_run "the exit-code fixture could not point its gate copy at the ty copy"
fi
expect_exit_stderr 2 "offline: probe without python_env" "$SHIM" \
    "the Python environment is incomplete" \
    env -u PYTHONHOME -u PYTHONSTARTUP PYTHONPATH="$FOREIGN_PYTHON" \
    sh "$FIX/scripts/gates/offline-nonorm-ty.sh"
rm "$FIX/scripts/gates/offline-nonorm-ty.sh" "$FIX/scripts/gates/ty-nonorm.sh"

# --- and the other half of the checklist: no retry may hide a real absence. The
# probe is asked once, so an environment that genuinely cannot import the
# packages is the gate's 2 with no second chance. This case exists to keep it
# that way: a later "repair once and ask again" would pass it only by reporting
# the second answer, and an interpreter that always fails still reds here.
mv "$FIX/.venv/bin/python" "$WORK/fixture-python-ok"
printf '#!/bin/sh\nexit 1\n' >"$FIX/.venv/bin/python"
chmod +x "$FIX/.venv/bin/python"
expect_exit_stderr 2 "offline: absent package, no repair" "$SHIM" \
    "cannot import dill and yaml after uv sync" \
    sh "$FIX/scripts/gates/offline.sh"
mv "$WORK/fixture-python-ok" "$FIX/.venv/bin/python"

# --- the environment lock, H8.135: one sync and probe at a time per checkout.
# `uv sync --reinstall` uninstalls before it installs, so a second run that
# probes inside that window finds `.venv/bin/python` unable to import `dill` and
# `yaml`. The gate lock does not cover it - `run_gate` says "a lane's own evidence
# run is not the gate and is not serialised here", and a bare
# `bash scripts/gates/ty.sh` is such a run - so the step takes a lock of its own.
# The measurement, its driver, this host's load and the date are in lib.sh's
# comment on `python_env_lock`; this file cites no counts of its own.
#
# The shape is the gate lock's own test (dispatch_test.py, "a second gate waits
# for the holder and names it"): the parent holds the file the step takes, the
# child blocks on it, and the child's wait message is the proof that it reached
# the wait rather than running beside the holder. The negative is the same run:
# with the lock removed the child never waits, writes nothing, and the read
# returns empty - so the case reds on the missing message rather than passing
# because both runs finished.
ENV_LOCK=$FIX/target/gates/python_env.lock
mkdir -p "$FIX/target/gates"
exec 8<>"$ENV_LOCK" || cannot_run "the exit-code fixture cannot open $ENV_LOCK"
flock 8 || cannot_run "the exit-code fixture cannot take $ENV_LOCK"
printf 'pid %s: the test holds this checkout\n' "$$" >"$ENV_LOCK"
mkfifo "$WORK/env-lock.fifo"
# One line from the fifo, within a deadline. The open happens inside the timed
# child, so a run that never writes cannot block this test on an open; the
# status is the read's own, and 124 means the deadline expired with nothing to
# read - which is a verdict here, not a wait. `env_lock_line` is the line.
env_lock_read_line() {
    env_lock_seconds=$1
    env_lock_read_status=0
    env_lock_line=$(
        "$timeout_path" "$env_lock_seconds" \
            sh -c 'IFS= read -r line <"$1" || exit 0; printf "%s" "$line"' \
            _ "$WORK/env-lock.fifo"
    ) || env_lock_read_status=$?
}
# A red case must not leave a run behind: `cleanup` removes `$WORK`, and a live
# run still writing into it makes the removal fail and reports the violation as
# the fixture's own inability. Releasing the lock first is what lets the waiter
# finish rather than block; the bare `wait` covers every child this section
# started, which are the only ones this test has.
env_lock_settle() {
    wait || true
}
# `8>&-` in the child, so it cannot inherit the parent's hold and deadlock on
# the lock it is supposed to wait for. The completion line goes to the same fifo
# as the wait message, so "it has not finished" and "it has finished" are both
# observable without polling a file.
(
    PATH=$SHIM
    export PATH
    exec sh -c 'sh "$1"; printf "finished %s\n" "$?" >&2' _ "$FIX/scripts/gates/ty.sh"
) >"$WORK/env-lock.out" 2>"$WORK/env-lock.fifo" 8>&- &
env_lock_child=$!
env_lock_read_line 60
for env_lock_needle in \
    "waiting for pid $$: the test holds this checkout" \
    "one sync and probe at a time per checkout"; do
    if ! printf '%s\n' "$env_lock_line" | grep -F -- "$env_lock_needle" >/dev/null 2>&1; then
        printf 'FAIL  ty: the second run waits and names the holder\n' >&2
        printf '      the second run did not report: %s (read exited %s)\n' \
            "$env_lock_needle" "$env_lock_read_status" >&2
        sed 's/^/      | /' "$WORK/env-lock.out" >&2 || true
        exec 8>&-
        env_lock_settle
        exit 1
    fi
done
printf '  %-32s waiting for pid %s\n' "ty: waits for the holder" "$$"
# And it must not have *finished* while this checkout's lock is held: a run that
# announced the wait and then went ahead would say the message and complete, and
# the message alone would not notice. The deadline is 2 seconds against a run
# that takes about 25 ms, and it is a deadline rather than a sleep: it is the
# read that expires, and 124 is the verdict - a line here is the defect.
env_lock_read_line 2
if [ "$env_lock_read_status" -ne 124 ]; then
    printf 'FAIL  ty: the second run waits for the holder\n' >&2
    printf '      the second run finished while the first still held the lock: %s\n' \
        "$env_lock_line" >&2
    sed 's/^/      | /' "$WORK/env-lock.out" >&2 || true
    exec 8>&-
    env_lock_settle
    exit 1
fi
printf '  %-32s held for the deadline\n' "ty: does not run beside it"
# Closing the fd releases the lock, the same way the kernel releases a holder
# that died. The waiter then takes it, writes its own name, and finishes.
exec 8>&-
env_lock_read_line 60
if [ "$env_lock_read_status" -ne 0 ] || [ "$env_lock_line" != "finished 0" ]; then
    printf 'FAIL  ty: the second run waits and names the holder\n' >&2
    printf '      the run that waited did not finish cleanly: %s (read exited %s)\n' \
        "$env_lock_line" "$env_lock_read_status" >&2
    sed 's/^/      | /' "$WORK/env-lock.out" >&2 || true
    env_lock_settle
    exit 1
fi
env_lock_status=0
wait "$env_lock_child" || env_lock_status=$?
if [ "$env_lock_status" -ne 0 ]; then
    printf 'FAIL  ty: the second run waits and names the holder\n' >&2
    printf '      the run that waited exited %s\n' "$env_lock_status" >&2
    sed 's/^/      | /' "$WORK/env-lock.out" >&2 || true
    exit 1
fi
env_lock_name=
IFS= read -r env_lock_name <"$ENV_LOCK" || true
case "$env_lock_name" in
"pid "*": ty") ;;
*)
    printf 'FAIL  ty: the second run waits and names the holder\n' >&2
    printf '      the run that waited left no name in %s: %s\n' \
        "$ENV_LOCK" "${env_lock_name:-an empty file}" >&2
    exit 1
    ;;
esac

# Both at once: the lock must serialise them without deadlocking either, and
# both runs must exit 0. The fixture's `uv` is a stand-in, so this half is the
# lock's own liveness - the case above is the load-bearing one.
env_lock_pids=
for env_lock_run in a b; do
    (
        PATH=$SHIM
        export PATH
        exec sh "$FIX/scripts/gates/ty.sh"
    ) >"$WORK/env-lock-$env_lock_run.out" 2>&1 &
    env_lock_pids="$env_lock_pids $!"
done
for env_lock_pid in $env_lock_pids; do
    env_lock_status=0
    wait "$env_lock_pid" || env_lock_status=$?
    if [ "$env_lock_status" -ne 0 ]; then
        printf 'FAIL  ty: two runs at once both succeed\n' >&2
        printf '      the run with pid %s exited %s\n' "$env_lock_pid" "$env_lock_status" >&2
        for env_lock_run in a b; do
            sed 's/^/      | /' "$WORK/env-lock-$env_lock_run.out" >&2 || true
        done
        env_lock_settle
        exit 1
    fi
done
printf '  %-32s both exit 0\n' "ty: two runs at once"

# --- the same case against `ruff.sh`, because the lock is the *step's* and not
# `ty.sh`'s. `ruff.sh` runs `uv sync --reinstall` over the same `.venv`, so a
# `ty.sh` beside it is the same race: 4 of 8 rounds red at the parent and 0 of 8
# at HEAD, in lib.sh's measured set. Deleting `python_env_lock ruff` from the
# step reds this case and nothing else - every `ty` case above stays green,
# because they drive `ty.sh` - which is exactly the silent drop this case
# exists to catch. The shape is the ty case's, line for line: the parent holds
# the lock, the child blocks on it and says so, and the file names the step that
# took it.
exec 8<>"$ENV_LOCK" || cannot_run "the exit-code fixture cannot open $ENV_LOCK"
flock 8 || cannot_run "the exit-code fixture cannot take $ENV_LOCK"
printf 'pid %s: the test holds this checkout\n' "$$" >"$ENV_LOCK"
(
    PATH=$SHIM
    export PATH
    exec sh -c 'sh "$1"; printf "finished %s\n" "$?" >&2' _ "$FIX/scripts/gates/ruff.sh"
) >"$WORK/env-lock-ruff.out" 2>"$WORK/env-lock.fifo" 8>&- &
env_lock_child=$!
env_lock_read_line 60
for env_lock_needle in \
    "waiting for pid $$: the test holds this checkout" \
    "one sync and probe at a time per checkout"; do
    if ! printf '%s\n' "$env_lock_line" | grep -F -- "$env_lock_needle" >/dev/null 2>&1; then
        printf 'FAIL  ruff: the second run waits and names the holder\n' >&2
        printf '      the ruff run did not report: %s (read exited %s)\n' \
            "$env_lock_needle" "$env_lock_read_status" >&2
        sed 's/^/      | /' "$WORK/env-lock-ruff.out" >&2 || true
        exec 8>&-
        env_lock_settle
        exit 1
    fi
done
printf '  %-32s waiting for pid %s\n' "ruff: waits for the holder" "$$"
# The deadline, not a sleep: a `ruff.sh` that announced the wait and then went
# ahead would finish inside these two seconds, and 124 is the verdict that it
# did not.
env_lock_read_line 2
if [ "$env_lock_read_status" -ne 124 ]; then
    printf 'FAIL  ruff: the second run waits for the holder\n' >&2
    printf '      the ruff run finished while the first still held the lock: %s\n' \
        "$env_lock_line" >&2
    sed 's/^/      | /' "$WORK/env-lock-ruff.out" >&2 || true
    exec 8>&-
    env_lock_settle
    exit 1
fi
printf '  %-32s held for the deadline\n' "ruff: does not run beside it"
exec 8>&-
env_lock_read_line 60
if [ "$env_lock_read_status" -ne 0 ] || [ "$env_lock_line" != "finished 0" ]; then
    printf 'FAIL  ruff: the second run waits and names the holder\n' >&2
    printf '      the ruff run that waited did not finish cleanly: %s (read exited %s)\n' \
        "$env_lock_line" "$env_lock_read_status" >&2
    sed 's/^/      | /' "$WORK/env-lock-ruff.out" >&2 || true
    env_lock_settle
    exit 1
fi
env_lock_status=0
wait "$env_lock_child" || env_lock_status=$?
if [ "$env_lock_status" -ne 0 ]; then
    printf 'FAIL  ruff: the second run waits and names the holder\n' >&2
    printf '      the ruff run that waited exited %s\n' "$env_lock_status" >&2
    sed 's/^/      | /' "$WORK/env-lock-ruff.out" >&2 || true
    exit 1
fi
env_lock_name=
IFS= read -r env_lock_name <"$ENV_LOCK" || true
case "$env_lock_name" in
"pid "*": ruff") ;;
*)
    printf 'FAIL  ruff: the second run waits and names the holder\n' >&2
    printf '      the ruff run left no name in %s: %s\n' \
        "$ENV_LOCK" "${env_lock_name:-an empty file}" >&2
    exit 1
    ;;
esac
printf '  %-32s the lock names the step\n' "ruff: names itself"

# And the pair at once, which is the contention the parent's 4 of 8 measured:
# the two steps share one `.venv`, so the lock has to serialise them without
# deadlocking either, and both must exit 0. The fixture's `uv` is a stand-in, so
# this half is the lock's own liveness; the case above is the load-bearing one.
env_lock_pids=
for env_lock_step in ty ruff; do
    (
        PATH=$SHIM
        export PATH
        exec sh "$FIX/scripts/gates/$env_lock_step.sh"
    ) >"$WORK/env-lock-pair-$env_lock_step.out" 2>&1 &
    env_lock_pids="$env_lock_pids $!"
done
for env_lock_pid in $env_lock_pids; do
    env_lock_status=0
    wait "$env_lock_pid" || env_lock_status=$?
    if [ "$env_lock_status" -ne 0 ]; then
        printf 'FAIL  ty+ruff: one checkout, both steps at once\n' >&2
        printf '      the run with pid %s exited %s\n' "$env_lock_pid" "$env_lock_status" >&2
        for env_lock_step in ty ruff; do
            sed 's/^/      | /' "$WORK/env-lock-pair-$env_lock_step.out" >&2 || true
        done
        env_lock_settle
        exit 1
    fi
done
printf '  %-32s both exit 0\n' "ty+ruff: at once"

# --- per checkout, not per repository. `$ROOT` is derived from the script's own
# `$0`, so the second fixture is another checkout with its own `target/gates`
# and its own `.venv`: while this checkout's lock is held it must still run. The
# deadline is what makes a lock shared across checkouts a red line (124) rather
# than a hung step; a run that does not wait finishes in about 25 ms.
exec 8<>"$ENV_LOCK" || cannot_run "the exit-code fixture cannot open $ENV_LOCK"
flock 8 || cannot_run "the exit-code fixture cannot take $ENV_LOCK"
printf 'pid %s: the test holds this checkout\n' "$$" >"$ENV_LOCK"
env_lock_status=0
(
    PATH=$SHIM
    export PATH
    exec "$timeout_path" 60 sh "$FIX_OLD/scripts/gates/ty.sh"
) >"$WORK/env-lock-other.out" 2>&1 8>&- || env_lock_status=$?
exec 8>&-
if [ "$env_lock_status" -ne 0 ]; then
    printf 'FAIL  ty: the other checkout does not wait\n' >&2
    printf '      a run in the second checkout exited %s while this one held the lock\n' \
        "$env_lock_status" >&2
    sed 's/^/      | /' "$WORK/env-lock-other.out" >&2 || true
    exit 1
fi
if grep -F -- "the test holds this checkout" \
    "$FIX_OLD/target/gates/python_env.lock" >/dev/null 2>&1; then
    printf 'FAIL  ty: the other checkout does not wait\n' >&2
    printf "      the second checkout ran under this checkout's lock file\n" >&2
    exit 1
fi
if ! grep -F -- "pid " "$FIX_OLD/target/gates/python_env.lock" >/dev/null 2>&1; then
    printf 'FAIL  ty: the other checkout does not wait\n' >&2
    printf '      the second checkout left no holder in its own lock file\n' >&2
    exit 1
fi
printf '  %-32s its own lock, no wait\n' "ty: per checkout"

# A lock file that cannot be opened is the same cannot-run as a log that cannot
# be written: nothing was proven about the tree, so it is 2 naming the file and
# never the 1 a bare `exec` redirection would report. A directory is used rather
# than a mode, because a read-only file passes on a root host and proves nothing.
rm -f "$ENV_LOCK"
mkdir -p "$ENV_LOCK"
expect_exit_stderr 2 "offline: lock cannot be opened" "$SHIM" \
    "cannot open the Python environment lock" sh "$FIX/scripts/gates/offline.sh"
rm -rf "$ENV_LOCK"

# A lock that can be appended to but not opened for reading is the mode the
# directory above does not reach: `: >>file` passes with write permission alone,
# and `exec 9<>file` needs read as well. That is B2 of H8.135's second review -
# `chmod 0222 target/gates/python_env.lock` followed by `sh scripts/gates/ty.sh`
# printed "Permission denied" and exited 1, where the contract says 2 - and the
# guard in `python_env_lock` is on the read-write open itself, so removing it
# reds this case with the shell's 1. A 0222 file is the witness only on a host
# whose uid cannot read it: root reads it, so the open succeeds and nothing is
# proven. The condition below builds the case from the witness itself rather
# than from the mode, and a host that cannot build it is 2, never a printed
# pass: a skip that exits 0 is a green suite with no failing test behind the
# guard.
#
# The directory case above is not a stand-in for this one, and this comment used
# to claim it was. Measured against the pre-fix `lib.sh` - the colon-append
# pre-check without the guarded read-write open - the directory case passes,
# because `: >>dir` fails with EISDIR before the old unguarded `exec 9<>` is
# ever reached. What it proves is that an unopenable lock *path* is 2 on any
# uid, and nothing about the read-write open, so it cannot cover for a
# write-only case this host could not build.
printf 'pid 0: a lock this run may write but not read\n' >"$ENV_LOCK"
chmod 0222 "$ENV_LOCK"
if (: >>"$ENV_LOCK") 2>/dev/null && ! (exec 9<>"$ENV_LOCK") 2>/dev/null; then
    expect_exit_stderr 2 "offline: lock is write-only" "$SHIM" \
        "cannot open the Python environment lock" sh "$FIX/scripts/gates/offline.sh"
    printf '  %-32s append passes, read-write does not\n' "offline: lock write-only"
else
    cannot_run "the exit-code test cannot build a write-only lock on this uid: root reads a 0222 file, so the append and the read-write open agree and the guard this case alone proves would go untested"
fi
chmod 0644 "$ENV_LOCK"
rm -f "$ENV_LOCK"

# --- and the negatives, because a green case alone does not prove the
# normalisation is load-bearing. The same run against a copy of the step with
# `fixed_test_env` removed from the test step: the stand-in must see each
# variable, refuse, and the gate must show its message rather than report a
# quiet 0. The grep proves the sed edited the line it meant to; a copy that
# silently kept the normalisation would make these cases fail for the right
# reason, not pass for the wrong one. One copy, two variables, two runs: the
# stand-in names the one it saw, so neither case can pass on the other's proof.
#
# Each run carries only the variable it is about. The stand-in reports `TMPDIR`
# before `PYTHONPATH`, so a `PYTHONPATH` run that inherited the caller's
# `TMPDIR` - which every lane sets, `TMPDIR=/tmp/opencode/<id>` - would name
# `TMPDIR` and this case would fail for the other variable's reason. `env -u`
# is what makes the witness unambiguous, and it is why the case is red only when
# the `PYTHONPATH` clear is missing.
sed 's/run_step "test" fixed_test_env /run_step "test" /' \
    "$FIX/scripts/gates/offline.sh" >"$FIX/scripts/gates/offline-nonorm.sh"
# The namespace stays in the copy: this case is about the environment, and a
# copy that also dropped the isolation would red for the other reason.
if ! grep -q '^run_step "test" \$network_isolation sh -c' \
    "$FIX/scripts/gates/offline-nonorm.sh"; then
    cannot_run "the exit-code fixture could not remove the test environment from its gate copy"
fi
expect_exit_stderr 1 "offline: no fixed environment" "$SHIM" \
    "TMPDIR is set for cargo test" \
    env -u PYTHONPATH TMPDIR="$WORK/caller-tmp" sh "$FIX/scripts/gates/offline-nonorm.sh"
expect_exit_stderr 1 "offline: PYTHONPATH does not survive" "$SHIM" \
    "PYTHONPATH leaked into cargo test" \
    env -u TMPDIR PYTHONPATH="$FOREIGN_PYTHON" sh "$FIX/scripts/gates/offline-nonorm.sh"
rm "$FIX/scripts/gates/offline-nonorm.sh"

# --- the function itself, read as an environment dump. The gate-level cases
# above prove the step's witness; this one proves the whole list, including the
# two variables no fixture step reads today, so deleting one from
# `fixed_test_env` reds here instead of surviving until a host happens to set
# it. Seven sentinels are exported by this shell, and a command run under the
# function must see none of the four removed ones and exactly the three fixed
# values. A sentinel that survived is named, not reported as one opaque failure.
(
    TMPDIR="$WORK/caller-tmp"
    PYTHONPATH="$FOREIGN_PYTHON"
    PYTHONHOME="$WORK/foreign-python-home"
    PYTHONSTARTUP="$WORK/startup.py"
    TZ=Pacific/Kiritimati
    LANG=fr_FR.UTF-8
    LC_ALL=fr_FR.UTF-8
    export TMPDIR PYTHONPATH PYTHONHOME PYTHONSTARTUP TZ LANG LC_ALL
    fixed_test_env env >"$WORK/fixed-env.log"
)
for variable in TMPDIR PYTHONPATH PYTHONHOME PYTHONSTARTUP; do
    if grep -q "^$variable=" "$WORK/fixed-env.log"; then
        printf 'FAIL  fixed environment: %s survived the gate\n' "$variable" >&2
        exit 1
    fi
done
for assignment in TZ=UTC LANG=C LC_ALL=C; do
    if ! grep -qx "$assignment" "$WORK/fixed-env.log"; then
        printf 'FAIL  fixed environment: %s is not what the gate declares\n' "$assignment" >&2
        exit 1
    fi
done
printf '  %-32s seven cleared, three fixed\n' "fixed environment"

# --- 1: the census's own test is a step, not a comment. A stand-in whose
# `--check` passes and whose `--self-test` refuses must red the gate, and the
# refusal must reach stderr. A stand-in that failed both would prove the census
# step was wired and say nothing about the step this case exists for.
write_census_self_test_red "$FIX/scripts/scaffold.py" "$FIX_WORKSPACE"
expect_exit_stderr 1 "offline: red census self-test" "$SHIM" \
    "deliberate self-test failure" sh "$FIX/scripts/gates/offline.sh"
write_census_ok "$FIX/scripts/scaffold.py" "$FIX_WORKSPACE"

# --- 1: a step that fails for a real reason. It is the census this time, and
# it exits 1; the gate must report its own 1, not the 2 that means "could not
# run". The stderr check is the other half of the contract: `fail` must show
# the step's log tail, not just the path to it.
write_stub_red "$FIX/scripts/scaffold.py"
expect_exit_stderr 1 "offline: red census step" "$SHIM" "deliberate failure" \
    sh "$FIX/scripts/gates/offline.sh"

# --- 1: the old-workspace census is a step, not a comment. Its stand-in passes
# in the clean control; this one must reach the gate as a violation and show
# the planted file and line, or the step could be unwired and the clean control
# would still be green. The stand-in is Python because the real checker needs a
# git index and a fixture is not a repository. The census above is restored
# first, so the step that fails is the one this case is about.
write_census_ok "$FIX/scripts/scaffold.py" "$FIX_WORKSPACE"
printf 'import sys\nprint("notes.md:1: planted")\nsys.exit(1)\n' \
    >"$FIX/scripts/gates/workspace_census.py"
expect_exit_stderr 1 "offline: red workspace census" "$SHIM" "notes.md:1" \
    sh "$FIX/scripts/gates/offline.sh"
write_stub_ok "$FIX/scripts/gates/workspace_census.py"

# The ty step is the same claim for the Python runtime: a checker that exits 1
# is the gate's 1, and its message reaches stderr rather than only the log path.
# The witness is the uv stand-in, because the step reaches ty through
# `uv run --frozen --offline ty`; the census is restored first, so the step that
# fails is the one this case is about.
write_census_ok "$FIX/scripts/scaffold.py" "$FIX_WORKSPACE"
cat >"$SHIM/uv" <<'SH'
#!/bin/sh
if [ "${1:-}" = "run" ]; then
    case " $* " in
        *" ty --version "*) echo "ty 0.0.110"; exit 0 ;;
        *" ty check "*) echo "deliberate ty failure" >&2; exit 1 ;;
    esac
fi
exit 0
SH
chmod +x "$SHIM/uv"
expect_exit_stderr 1 "offline: red ty step" "$SHIM" \
    "deliberate ty failure" sh "$FIX/scripts/gates/offline.sh"
write_uv_ok "$SHIM/uv"

# The ruff step is the same claim for the lint and format check, and its pin is
# what these cases are about. The stand-in answers `uv run ... ruff` because
# that is how the step reaches the checker: a stub that answered through PATH's
# `ruff` would not witness the locked binary at all.
#
# 1: a finding. The version is the pin and `check` refuses, so the step's own 1
# reaches the gate and its message reaches stderr rather than only the log path.
# The ty step runs before this one and asks the same stand-in for its own
# version, so every ruff stand-in below answers both pins: otherwise the gate
# would stop at ty and this case would prove the earlier step.
cat >"$SHIM/uv" <<'SH'
#!/bin/sh
if [ "${1:-}" = "run" ]; then
    case " $* " in
        *" ty --version "*) echo "ty 0.0.110"; exit 0 ;;
        *" ruff --version "*) echo "ruff 0.17.6"; exit 0 ;;
        *" ruff check "*) echo "deliberate ruff finding" >&2; exit 1 ;;
    esac
fi
exit 0
SH
chmod +x "$SHIM/uv"
expect_exit_stderr 1 "offline: red ruff step" "$SHIM" \
    "deliberate ruff finding" sh "$FIX/scripts/gates/offline.sh"

# 2: a different ruff. 0.15.14 is this host's PATH shadow; the step must refuse
# to run it rather than answer its question. The message names both versions,
# because the reader has to see which one answered and which one is pinned.
cat >"$SHIM/uv" <<'SH'
#!/bin/sh
if [ "${1:-}" = "run" ]; then
    case " $* " in
        *" ty --version "*) echo "ty 0.0.110"; exit 0 ;;
        *" ruff --version "*) echo "ruff 0.15.14"; exit 0 ;;
    esac
fi
exit 0
SH
chmod +x "$SHIM/uv"
expect_exit_stderr 2 "offline: ruff below the pin" "$SHIM" "ruff 0.15.14" \
    sh "$FIX/scripts/gates/offline.sh"
if ! grep -F -- "0.17.6" "$WORK/err.log" >/dev/null 2>&1; then
    printf 'FAIL  offline: ruff below the pin\n' >&2
    printf '      exit 2 named 0.15.14, but not the pinned 0.17.6\n' >&2
    sed 's/^/      | /' "$WORK/err.log" >&2 || true
    exit 1
fi
printf '  %-32s found 0.15.14, pinned 0.17.6\n' "offline: ruff states both"

# 2: no ruff in the declared environment. uv's own spawn failure is the gate's
# "could not run", not a lint finding, so the step names the pin it expected.
cat >"$SHIM/uv" <<'SH'
#!/bin/sh
if [ "${1:-}" = "run" ]; then
    case " $* " in
        *" ty --version "*) echo "ty 0.0.110"; exit 0 ;;
        *" ruff --version "*) echo "error: Failed to spawn: ruff" >&2; exit 2 ;;
    esac
fi
exit 0
SH
chmod +x "$SHIM/uv"
expect_exit_stderr 2 "offline: missing ruff" "$SHIM" \
    "the pinned ruff is missing" sh "$FIX/scripts/gates/offline.sh"
write_uv_ok "$SHIM/uv"

# The `fixtures checked` step is the control that proves `ty.sh` and `ruff.sh`
# reach the tree (H8.164), so it gets the same red case every other reading step
# gets: a step nobody has watched fail may be a step that cannot. The census
# above proves a *missing* stand-in is the gate's 2; this is the other half - a
# stand-in that reds the way the real file does is the gate's 1, and its message
# reaches stderr rather than only the log path. The uv stand-in above answers
# both pins, so the steps before this one are green and the red one is the step
# this case is about.
write_stub_red "$FIX/scripts/gates/fixtures_test.py"
expect_exit_stderr 1 "offline: red fixtures step" "$SHIM" "deliberate failure" \
    sh "$FIX/scripts/gates/offline.sh"
write_stub_ok "$FIX/scripts/gates/fixtures_test.py"

# The ty step is the same claim for the type check, and its pin is what these
# cases are about. The stand-in answers `uv run ... ty` for the same reason the
# ruff stand-in does: a PATH `ty` would not witness the locked binary at all.
# The ruff step runs after this one, so each stand-in answers ruff's pin too and
# a failure here is the ty step's and not a later step's.
#
# 2: a different ty. 0.0.109 is this host's login-PATH binary; the step must
# refuse to run it rather than answer its question. The message names both
# versions, because the reader has to see which one answered and which is
# pinned.
cat >"$SHIM/uv" <<'SH'
#!/bin/sh
if [ "${1:-}" = "run" ]; then
    case " $* " in
        *" ty --version "*) echo "ty 0.0.109"; exit 0 ;;
        *" ruff --version "*) echo "ruff 0.17.6"; exit 0 ;;
    esac
fi
exit 0
SH
chmod +x "$SHIM/uv"
expect_exit_stderr 2 "offline: ty below the pin" "$SHIM" "ty 0.0.109" \
    sh "$FIX/scripts/gates/offline.sh"
if ! grep -F -- "0.0.110" "$WORK/err.log" >/dev/null 2>&1; then
    printf 'FAIL  offline: ty below the pin\n' >&2
    printf '      exit 2 named 0.0.109, but not the pinned 0.0.110\n' >&2
    sed 's/^/      | /' "$WORK/err.log" >&2 || true
    exit 1
fi
printf '  %-32s found 0.0.109, pinned 0.0.110\n' "offline: ty states both"

# 2: no ty in the declared environment. uv's own spawn failure is the gate's
# "could not run", not a type error, so the step names the pin it expected.
cat >"$SHIM/uv" <<'SH'
#!/bin/sh
if [ "${1:-}" = "run" ]; then
    case " $* " in
        *" ty --version "*) echo "error: Failed to spawn: ty" >&2; exit 2 ;;
        *" ruff --version "*) echo "ruff 0.17.6"; exit 0 ;;
    esac
fi
exit 0
SH
chmod +x "$SHIM/uv"
expect_exit_stderr 2 "offline: missing ty" "$SHIM" \
    "the pinned ty is missing" sh "$FIX/scripts/gates/offline.sh"

# 0: the pinned version printed with a standalone build's banner. The locked
# wheel answers `ty 0.0.110`; a standalone binary of the same release appends
# the commit and date. Both are the pinned version, so the step must accept
# both rather than call the right version a mismatch - an exact-string
# comparison reds here. The stand-in is restored afterwards.
cat >"$SHIM/uv" <<'SH'
#!/bin/sh
if [ "${1:-}" = "run" ]; then
    case " $* " in
        *" ty --version "*) echo "ty 0.0.110 (e9c01db8d 2026-11-24)"; exit 0 ;;
        *" ruff --version "*) echo "ruff 0.17.6"; exit 0 ;;
    esac
fi
exit 0
SH
chmod +x "$SHIM/uv"
expect_exit 0 "offline: ty build banner" "$SHIM" sh "$FIX/scripts/gates/offline.sh"
write_uv_ok "$SHIM/uv"

# A cache that cannot supply uv.lock is the same "could not run": the wrapper
# names `uv sync --frozen --offline` and the cache, and the gate carries 2
# rather than reporting a type error the checker never found. The uv stand-in
# is restored so the later cases see a clean shim.
printf '#!/bin/sh\necho "deliberate uv cache miss" >&2\nexit 1\n' >"$SHIM/uv"
chmod +x "$SHIM/uv"
expect_exit_stderr 2 "offline: uv cache miss" "$SHIM" \
    "uv sync --frozen --offline --reinstall failed" sh "$FIX/scripts/gates/offline.sh"
write_uv_ok "$SHIM/uv"

# A clone without the declared environment has not run the type check at all:
# ty would report the missing `dill` and pytest imports as typing errors.
# The step must say 2 and name the environment instead, and the gate must carry
# that code rather than turn it into the 1 the previous case proved.
mv "$FIX/.venv" "$WORK/fixture-no-env"
expect_exit_stderr 2 "offline: missing Python environment" "$SHIM" \
    "the Python environment is missing" sh "$FIX/scripts/gates/offline.sh"
mv "$WORK/fixture-no-env" "$FIX/.venv"

# The board is what every merge depends on, so it is a gate step in its own
# right. These two cases prove the step is wired, not merely written down.
write_census_ok "$FIX/scripts/scaffold.py" "$FIX_WORKSPACE"
write_stub_red "$FIX/scripts/coord/dispatch.py"
expect_exit 1 "offline: red board step" "$SHIM" sh "$FIX/scripts/gates/offline.sh"
write_board_stub "$FIX/scripts/coord/dispatch.py"
write_stub_red "$FIX/scripts/coord/dispatch_test.py"
expect_exit 1 "offline: red board tests step" "$SHIM" sh "$FIX/scripts/gates/offline.sh"
write_stub_ok "$FIX/scripts/coord/dispatch_test.py"

# The compile_fail checker is the one step that turns "a doctest fails" into
# "a doctest fails for the reason it names", so a gate that stopped running it
# would be green over the defect the step exists for. One case per mode,
# because the two `run_step` lines are two steps: a stand-in that reds `--check`
# reds the gate only while the tree-reading step is wired, and one that reds
# `--self-test` reds it only while the controls step is. Deleting either
# `run_step` line from `offline.sh` leaves the fixture green for that case and
# it fails, which is what makes the step wired rather than merely written down.
write_compile_fail_red "$FIX/scripts/gates/compile_fail.py" --check
expect_exit 1 "offline: red compile_fail step" "$SHIM" sh "$FIX/scripts/gates/offline.sh"
write_compile_fail_red "$FIX/scripts/gates/compile_fail.py" --self-test
expect_exit 1 "offline: red compile_fail controls" "$SHIM" sh "$FIX/scripts/gates/offline.sh"
write_compile_fail_ok "$FIX/scripts/gates/compile_fail.py"

# The design loop's two structural steps (U10d). One red case each, because the
# two `run_step` lines are two steps: a red `frames.py` reds the gate only while
# the score step is wired, and a red `drift.py` only while the inventory step is.
# Deleting either line leaves its case green and this file fails, which is what
# makes the step wired rather than merely written down. The stand-in is restored
# after each case so a later case cannot pass for this one's reason.
write_design_red "$FIX/scripts/design/frames.py"
expect_exit 1 "offline: red design frames" "$SHIM" sh "$FIX/scripts/gates/offline.sh"
write_design_ok "$FIX/scripts/design/frames.py"
write_design_red "$FIX/scripts/design/drift.py"
expect_exit 1 "offline: red design drift" "$SHIM" sh "$FIX/scripts/gates/offline.sh"
write_design_ok "$FIX/scripts/design/drift.py"

# The workflow documents are checked by the same gate the board is. The copy of
# the real step reads the workspace `workflows` directory, so breaking a command
# name there must red the step: this is what proves the step is wired, not
# merely listed. The stderr check proves the failing document is shown, not only
# the log path.
sed 's/dispatch\.py start/dispatch.py missing/' \
    "$FIX/$FIX_WORKSPACE/workflows/board.toml" >"$WORK/board.toml"
cp "$WORK/board.toml" "$FIX/$FIX_WORKSPACE/workflows/board.toml"
expect_exit_stderr 1 "offline: red workflow step" "$SHIM" "node 'start' runs" \
    sh "$FIX/scripts/gates/offline.sh"
cp "$ROOT/$REAL_WORKSPACE/workflows/board.toml" \
    "$FIX/$FIX_WORKSPACE/workflows/board.toml"

# The checker alone treats an absent workspace `workflows` document as a note
# and exits 0, which is exactly why the wrapper exists. Remove the shipped board
# document and the gate must be 2, naming it, instead of green.
rm "$FIX/$FIX_WORKSPACE/workflows/board.toml"
expect_exit_stderr 2 "offline: missing workflow document" "$SHIM" \
    "$FIX_WORKSPACE/workflows/board.toml is missing" \
    sh "$FIX/scripts/gates/offline.sh"
cp "$ROOT/$REAL_WORKSPACE/workflows/board.toml" \
    "$FIX/$FIX_WORKSPACE/workflows/board.toml"

# The wrapper's document list is a claim: board.toml and audit.toml are
# required, but the directory is not required to hold only those two. A third
# document present in a subdirectory (outside the checker's top-level glob) must
# not make the wrapper itself fail.
mkdir -p "$FIX/$FIX_WORKSPACE/workflows/extra"
cp "$ROOT/$REAL_WORKSPACE/workflows/audit.toml" \
    "$FIX/$FIX_WORKSPACE/workflows/extra/audit.toml"
expect_exit 0 "workflow: third document" "$SHIM" sh "$FIX/scripts/gates/workflow.sh"
rm -rf "$FIX/$FIX_WORKSPACE/workflows/extra"

# Both names in the wrapper's list are checked; audit.toml is the second.
rm "$FIX/$FIX_WORKSPACE/workflows/audit.toml"
expect_exit_stderr 2 "workflow: missing audit document" "$SHIM" \
    "$FIX_WORKSPACE/workflows/audit.toml is missing" \
    sh "$FIX/scripts/gates/workflow.sh"
cp "$ROOT/$REAL_WORKSPACE/workflows/audit.toml" \
    "$FIX/$FIX_WORKSPACE/workflows/audit.toml"

# The wrapper names the interpreter itself, so a direct invocation without
# python3 is its own 2 rather than reaching the checker with a 127.
expect_exit_stderr 2 "workflow: missing python3" "$SHIM_NO_PYTHON" \
    "python3 is not installed" sh "$FIX/scripts/gates/workflow.sh"

# The security gate is a step of this gate, not only a script in the tree. Its
# own suites are real cargo runs, so the fixture's copy is a stand-in - but a
# stand-in that is wired, which is what these two cases prove: a refusal of the
# step is the gate's 1 and its message reaches stderr, and a step that could not
# run is the gate's 2. A step written into `offline.sh` and left out of the
# fixture would red the clean control above; a step in the fixture and not in
# `offline.sh` would leave these cases green for the wrong reason, which is why
# the stub is overwritten and restored around them rather than left red.
printf '#!/bin/sh\necho "deliberate security failure" >&2\nexit 1\n' \
    >"$FIX/scripts/gates/security.sh"
chmod +x "$FIX/scripts/gates/security.sh"
expect_exit_stderr 1 "offline: red security step" "$SHIM" \
    "deliberate security failure" sh "$FIX/scripts/gates/offline.sh"
printf '#!/bin/sh\necho "deliberate inability: no cargo" >&2\nexit 2\n' \
    >"$FIX/scripts/gates/security.sh"
chmod +x "$FIX/scripts/gates/security.sh"
expect_exit_stderr 2 "offline: security cannot run" "$SHIM" \
    "deliberate inability: no cargo" sh "$FIX/scripts/gates/offline.sh"
write_shell_python_ok "$FIX/scripts/gates/security.sh"

# The migration parity gate is a step of this gate too, and it had no stand-in
# here at all: H8.153 found `grep -n parity scripts/gates/exit_codes_test.sh`
# empty, because the step lived only in the scoped gate and was keyed on
# `benches/`. The three cases below are the wiring proof, in the shape the
# security step's pair has - a refusal is the gate's 1 and its message reaches
# stderr, a step that could not run is the gate's 2 - plus the controls step,
# which is a second step and would otherwise be the one a rename could drop in
# silence. The stand-in is restored after each case rather than left red, so a
# later case cannot pass for this one's reason.
printf '#!/bin/sh\necho "deliberate parity failure" >&2\nexit 1\n' \
    >"$FIX/scripts/gates/parity.sh"
chmod +x "$FIX/scripts/gates/parity.sh"
expect_exit_stderr 1 "offline: red parity step" "$SHIM" \
    "deliberate parity failure" sh "$FIX/scripts/gates/offline.sh"
printf '#!/bin/sh\necho "deliberate inability: no record" >&2\nexit 2\n' \
    >"$FIX/scripts/gates/parity.sh"
chmod +x "$FIX/scripts/gates/parity.sh"
expect_exit_stderr 2 "offline: parity cannot run" "$SHIM" \
    "deliberate inability: no record" sh "$FIX/scripts/gates/offline.sh"
write_parity_ok "$FIX/scripts/gates/parity.sh"
write_stub_red "$FIX/scripts/gates/parity_test.py"
expect_exit_stderr 1 "offline: red parity controls" "$SHIM" "deliberate failure" \
    sh "$FIX/scripts/gates/offline.sh"
write_stub_ok "$FIX/scripts/gates/parity_test.py"

# And the step's argument is load-bearing rather than decoration: the same
# fixture with `all` removed from the call is the gate's cannot-run (2) carrying
# the wrapper's usage line, which is exactly what the scoped gate did before
# H8.153 - `parity.sh` refuses a wrong argument count with 2, and `run_step`
# carries that 2 through. The grep proves the sed edited the line it meant to, so
# a copy that silently kept `all` reds this case for the right reason instead of
# passing for the wrong one.
#
# The pattern spans whatever stands between the step's name and its script
# rather than naming the script directly. H8.155 wrapped this step in
# `fixed_test_env` - the gate must not inherit the caller's `PYTHONPATH` - and a
# pattern that spelled `run_step "parity" bash` stopped matching, which made this
# fixture a cannot-run for a reason it is not about. The case asserts the
# *argument* is load-bearing; the environment the step runs in is somebody
# else's question, and the pattern should not have an opinion on it.
sed 's|^run_step "parity" \(.*\)scripts/gates/parity\.sh all$|run_step "parity" \1scripts/gates/parity.sh|' \
    "$FIX/scripts/gates/offline.sh" >"$FIX/scripts/gates/offline-noall.sh"
if ! grep -q '^run_step "parity" .*scripts/gates/parity\.sh$' \
    "$FIX/scripts/gates/offline-noall.sh"; then
    cannot_run "the exit-code fixture could not remove the parity argument from its gate copy"
fi
expect_exit_stderr 2 "offline: parity without all" "$SHIM" "usage: parity.sh" \
    sh "$FIX/scripts/gates/offline-noall.sh"
rm "$FIX/scripts/gates/offline-noall.sh"

# --- the wrapper at every shape the fixture can witness, under one shadow. This
# is H8.155's own rule as a test: the gate wraps every interpreter invocation in
# `fixed_test_env`, and until this case existed nothing failed when a wrap was
# removed. The clean control above cannot witness it, because the fixture's
# Python steps are `sys`-only stubs - a stub that imports nothing a shadow could
# replace exits 0 wrapped or bare. `test` and `ty` were the only two steps the
# fixture could falsify, and the item added 28 wraps.
#
# The three shapes below are the ones round 2 named. Round 3 found that naming
# three is not the same as covering the wraps: the shell stand-ins for `lsp`,
# `security`, `records` and `exit codes` were bare `exit 0`, so no interpreter
# started and a wrap lost from any of them left this suite green. They exec one
# now (`write_shell_python_ok`), and each has its own case below, because a case
# that cannot name its own defect is half a case.
#
# The shadow is a `sitecustomize.py` that refuses. The interpreter imports it
# while initialising `site`, before the script runs, so it is reached by every
# `python3` start - a script, `-c`, or a shell that execs one - and one file
# answers all three shapes. That is also the honest generalisation of "a module
# on `PYTHONPATH`": H8.155's claim is about the interpreter, not about which
# stdlib module a step happens to import. Measured on this host's 3.14.10: a
# shadowed `tomllib` or `pathlib` reaches only the steps that import it, and
# `python3 --version` - lib.sh's floor check, the one invocation outside a wrap -
# imports nothing from the caller, so only a `sitecustomize` shadow can red a
# whole-run control. Its cost is that this shadow is stronger than any single
# module: a step that never imports Python-visible state is still refused by it.
# That is the right direction for a negative - it makes a missing wrapper
# visible - and the positive below keeps it honest.
#
# `env -u PYTHONPATH` is deliberately absent from every run below: the caller's
# variable is left set, so a copy that still wrapped the line would be green and
# the case would fail for the right reason rather than pass for the wrong one.
SHADOW=$WORK/shadow
mkdir -p "$SHADOW"
printf 'raise SystemExit("H8.155: a step inherited the caller PYTHONPATH")\n' \
    >"$SHADOW/sitecustomize.py"

# Order matters here, and it is the one thing this case has to get right. The
# mutants come first and the whole-run control last, because the fixture copies
# the *real* `offline.sh`: a mutation in the real gate reds the control before
# any mutant case is reached, and the shapes would then be unproven code that
# only ever ran on a pristine tree. With this order a mutation in the real gate
# still reds the suite - at the case that names that step, because each case
# greps the fixture's copy before it seds - while a pristine tree keeps the
# control green and lets every shape demonstrate its own verdict.
#
# Within the mutants the order is the gate's own: the census first, the
# `$workspace` substitution second, the workflow step third, and only then the
# steps below it. A case whose step runs after the mutated one would otherwise
# report that step's verdict as its own, which is the defect this round is
# fixing.
#
# A wrapped shell step, unwrapped in a copy of the gate, must red that copy with
# the step's own refusal (1) carrying the shadow's message. The first grep is on
# the fixture's copy before the sed, for the reason case 1 gives: a gate that
# already lost this wrap must red *this* case, naming the step, instead of
# letting the sed no-op and the case report a later step's verdict. `grep -F`
# because the script path is a literal, not a pattern. The copy is named per
# step and removed after its case, so a failing case cannot leave a second gate
# behind for the next one to run by accident.
expect_lost_wrap_reds() {
    lost_step=$1
    lost_script=$2
    lost_copy="$FIX/scripts/gates/offline-bare-$(printf '%s' "$lost_step" | tr ' ' '-').sh"
    if ! grep -qxF "run_step \"$lost_step\" fixed_test_env bash $lost_script" \
        "$FIX/scripts/gates/offline.sh"; then
        printf 'FAIL  offline: %s wrapper removed\n      the gate does not run the %s step under fixed_test_env\n' \
            "$lost_step" "$lost_step" >&2
        exit 1
    fi
    sed "s|^run_step \"$lost_step\" fixed_test_env bash |run_step \"$lost_step\" bash |" \
        "$FIX/scripts/gates/offline.sh" >"$lost_copy"
    if ! grep -qxF "run_step \"$lost_step\" bash $lost_script" "$lost_copy"; then
        cannot_run "the exit-code fixture could not unwrap the $lost_step step in its gate copy"
    fi
    expect_exit_stderr 1 "offline: $lost_step wrapper removed" "$SHIM" \
        "a step inherited the caller PYTHONPATH" \
        env PYTHONPATH="$SHADOW" sh "$lost_copy"
    rm "$lost_copy"
}

# 1. a `run_step` that runs `python3` directly (`census`, offline.sh:256). The
# census is the first step, so the verdict is the gate's 1 - `run_step` reads a
# step's own nonzero as a violation - and the log tail carries the shadow's
# message.
#
# The first grep is on the fixture's copy, before the sed: it is what makes this
# case name its own shape when the real gate already lost the wrap. Without it
# the sed would be a no-op, the second grep would pass on the copy it was given,
# and the case would report a later shape's verdict for this one's defect - which
# is exactly what a mutation of the real gate produced when this case was first
# written. It is a violation (1), not a cannot-run (2): the gate not running this
# line under `fixed_test_env` is the defect, and a test that called it unable to
# run would be reporting the tree's fault as its own.
if ! grep -qx 'run_step "census" fixed_test_env python3 scripts/scaffold.py --check' \
    "$FIX/scripts/gates/offline.sh"; then
    printf 'FAIL  offline: census wrapper removed\n      the gate does not run the census step under fixed_test_env\n' >&2
    exit 1
fi
sed 's/^run_step "census" fixed_test_env python3 /run_step "census" python3 /' \
    "$FIX/scripts/gates/offline.sh" >"$FIX/scripts/gates/offline-bare-census.sh"
if ! grep -q '^run_step "census" python3 scripts/scaffold.py --check$' \
    "$FIX/scripts/gates/offline-bare-census.sh"; then
    cannot_run "the exit-code fixture could not unwrap the census step in its gate copy"
fi
expect_exit_stderr 1 "offline: census wrapper removed" "$SHIM" \
    "a step inherited the caller PYTHONPATH" \
    env PYTHONPATH="$SHADOW" sh "$FIX/scripts/gates/offline-bare-census.sh"
rm "$FIX/scripts/gates/offline-bare-census.sh"

# 2. the bare `$(...)` substitution that resolves `$workspace` (offline.sh:301),
# the one interpreter invocation outside a `run_step`. Its own `|| exit 2` is the
# verdict, so the shadow must reach the gate's cannot-run rather than a step's
# failure - and it does so *between* steps: the six before it print ok and the
# seventh never runs. The grep proves the substitution was unwrapped and the
# `|| exit 2` kept, because the claim is about the wrapper and not about the
# line's error handling. No step log exists at that point, so the shadow's
# refusal reaches the caller's stderr directly and is the needle.
if ! grep -qx 'workspace=$(fixed_test_env python3 scripts/coord/workspace.py) || exit 2' \
    "$FIX/scripts/gates/offline.sh"; then
    printf 'FAIL  offline: workspace wrapper removed\n      the gate does not run the workspace substitution under fixed_test_env\n' >&2
    exit 1
fi
sed 's/^workspace=$(fixed_test_env python3 /workspace=$(python3 /' \
    "$FIX/scripts/gates/offline.sh" >"$FIX/scripts/gates/offline-bare-workspace.sh"
if ! grep -q '^workspace=$(python3 scripts/coord/workspace.py) || exit 2$' \
    "$FIX/scripts/gates/offline-bare-workspace.sh"; then
    cannot_run "the exit-code fixture could not unwrap the workspace substitution in its gate copy"
fi
expect_exit_stderr 2 "offline: workspace wrapper removed" "$SHIM" \
    "a step inherited the caller PYTHONPATH" \
    env PYTHONPATH="$SHADOW" sh "$FIX/scripts/gates/offline-bare-workspace.sh"
rm "$FIX/scripts/gates/offline-bare-workspace.sh"

# 3. `workflow tests`, the step the advisory was about. Its real script resolves
# the workspace with a bare `python3` and calls that failure its own cannot-run,
# so a copy of the real script under the shadow reds the gate at 2: the right
# verdict for that step, but it stops the gate before any later case reaches its
# own, and a case that reports another step's verdict is half a case. The
# fixture therefore gives this step a stand-in that starts an interpreter, the
# `write_shell_python_ok` treatment, so a lost wrap fails *as a step* (1) with
# the shadow's message and names itself.
#
# This case sits here, before `parity` and before the four steps below, because
# the workflow step runs at offline.sh:326 and every one of them runs later. A
# gate that lost this wrap reds at the workflow step, and a case placed after it
# would report that verdict as its own.
#
# The stand-in stays installed through the control and the real script is put
# back below it, because a later case - `offline: workflow cannot run` at the
# missing role.rs - is about the real script's own refusal. The document cases
# it used to name are above this block, not after it, and removing the restore
# does not red them.
write_shell_python_ok "$FIX/scripts/gates/workflow.sh"
expect_lost_wrap_reds "workflow tests" "scripts/gates/workflow.sh"

# 4. a shell step that starts the interpreter itself (`parity`, offline.sh:539),
# the shape H8.152's round 3 was about: the `run_step` wrapper is what reaches
# the `exec python3` inside `parity.sh`, because the environment at the parent is
# the one the child inherits. `write_parity_ok` execs an interpreter for exactly
# this case, and it still refuses a wrong argument first, so the `all` case above
# holds it to that and this one holds it to the environment.
if ! grep -qx 'run_step "parity" fixed_test_env bash scripts/gates/parity.sh all' \
    "$FIX/scripts/gates/offline.sh"; then
    printf 'FAIL  offline: parity wrapper removed\n      the gate does not run the parity step under fixed_test_env\n' >&2
    exit 1
fi
sed 's/^run_step "parity" fixed_test_env bash /run_step "parity" bash /' \
    "$FIX/scripts/gates/offline.sh" >"$FIX/scripts/gates/offline-bare-parity.sh"
if ! grep -q '^run_step "parity" bash scripts/gates/parity.sh all$' \
    "$FIX/scripts/gates/offline-bare-parity.sh"; then
    cannot_run "the exit-code fixture could not unwrap the parity step in its gate copy"
fi
expect_exit_stderr 1 "offline: parity wrapper removed" "$SHIM" \
    "a step inherited the caller PYTHONPATH" \
    env PYTHONPATH="$SHADOW" sh "$FIX/scripts/gates/offline-bare-parity.sh"
rm "$FIX/scripts/gates/offline-bare-parity.sh"

# 5. The wrapped shell steps the fixture could not witness until round 3:
# `lsp`, `security`, `records` and `exit codes` all start an interpreter in the
# real tree, and all four were bare `exit 0` here, so a wrap lost from any of
# them left this suite green. Each case unwraps its own step in a copy of the
# gate and requires that copy to red with the step's own refusal (1) carrying
# the shadow's message - the verdict the step has, not a cannot-run borrowed
# from a later step.
expect_lost_wrap_reds "lsp" "scripts/gates/lsp.sh"
expect_lost_wrap_reds "security" "scripts/gates/security.sh"
expect_lost_wrap_reds "records" "scripts/gates/records.sh"
expect_lost_wrap_reds "exit codes" "scripts/gates/exit_codes_test.sh"

# The control, and the one that catches any wrap the cases above do not name:
# the unmodified gate under the same shadow is green, every step ok. It is also
# what makes the mutants violations rather than a gate that could not run at
# all, and it is the half a mutation alone can never prove. Last, for the reason
# the block comment above gives.
expect_exit 0 "offline: shadow, wraps intact" "$SHIM" \
    env PYTHONPATH="$SHADOW" sh "$FIX/scripts/gates/offline.sh"
cp "$ROOT/scripts/gates/workflow.sh" "$FIX/scripts/gates/workflow.sh"

# A later gate over a red earlier gate is meaningless: the chain must carry the
# earlier gate's code rather than run its own steps anyway.
write_stub_red "$FIX/scripts/scaffold.py"
expect_exit 1 "integration: red offline ends it" "$SHIM" sh "$FIX/scripts/gates/integration.sh"
REPLEN_LIVE=1
export REPLEN_LIVE
expect_exit 1 "live: red offline ends it" "$SHIM" sh "$FIX/scripts/gates/live.sh"
unset REPLEN_LIVE
write_census_ok "$FIX/scripts/scaffold.py" "$FIX_WORKSPACE"

# --- 2: a step reports that it could not run. The real ownership step is
# replaced by one that says so, and the gate must carry the 2 rather than
# flatten it into the 1 the previous case just proved for a real refusal. The
# chain carries it too: a later gate over a gate that could not run says 2.
write_stub_cannot_run "$FIX/scripts/gates/ownership.py"
expect_exit 2 "offline: step cannot run" "$SHIM" sh "$FIX/scripts/gates/offline.sh"
expect_exit 2 "integration: offline cannot run" "$SHIM" sh "$FIX/scripts/gates/integration.sh"
REPLEN_LIVE=1
export REPLEN_LIVE
expect_exit 2 "live: offline cannot run" "$SHIM" sh "$FIX/scripts/gates/live.sh"
unset REPLEN_LIVE
cp "$ROOT/scripts/gates/ownership.py" "$FIX/scripts/gates/ownership.py"

# The workflow step reads the role table. Without it the real checker exits 2
# with "cannot run", and the gate must name the step and show the reason rather
# than report a violation it never found or discard the log tail.
rm "$FIX/crates/replen-roles/src/role.rs"
expect_exit_stderr 2 "offline: workflow cannot run" "$SHIM" "role.rs does not exist" \
    sh "$FIX/scripts/gates/offline.sh"
cp "$ROOT/crates/replen-roles/src/role.rs" "$FIX/crates/replen-roles/src/role.rs"

# --- 2: the gate cannot run at all. A required tool missing from the shim is
# the gate's 2, and the gate names the tool rather than reporting a violation
# it never found. `git` is required because the skills check asks it what the
# repository keeps; `grep` because the retrieval and exit-code steps read their
# logs with it, and a step that found no grep would report a failure it never
# examined. `python3` runs every step in this group, including the workflow
# step, so an offline gate without it stops before the first one.
#
# A 3.13 `python3` is the same answer, and a different message: the host cannot
# answer the question the tree asks, so the gate is 2 and names both versions.
# The stand-in answers `--version` and nothing else, which is what makes 2 the
# floor's verdict: a gate that skipped the check would run its census with the
# stand-in, exit 1, and fail this case rather than pass it for another reason.
expect_exit_stderr 2 "offline: python3 below the floor" "$SHIM_PY_313" \
    "3.13.13" sh "$FIX/scripts/gates/offline.sh"
if ! grep -F -- "Python 3.14 or newer" "$WORK/err.log" >/dev/null 2>&1; then
    printf 'FAIL  offline: python3 below the floor\n' >&2
    printf '      exit 2 named 3.13.13, but not the 3.14 floor it is below\n' >&2
    sed 's/^/      | /' "$WORK/err.log" >&2 || true
    exit 1
fi
printf '  %-32s found 3.13.13, required 3.14\n' "offline: floor states both"

# --- the rest of the floor's refusal branches, each with the message it owns.
# The exit code alone would pass for any of them; the needle says which branch
# answered. A relative PATH entry is only non-absolute to the shell that keeps
# it relative, so this case starts the gate from the fixture with `bash`, the
# way the gate's own evidence runs it; the other three keep the absolute shim.
# The relative shim is a full copy because the gate must find its own helpers
# before it reaches the floor.
cp -a "$SHIM" "$FIX/relshim"
# The `-c` body's `$1` and `$@` belong to the inner shell; SC2016 reads that as
# a mistake, which it is everywhere else (offline.sh's unsafe census carries the
# same exception).
# shellcheck disable=SC2016
expect_exit_stderr 2 "offline: python3 not absolute" "relshim" \
    "which is not an absolute path" \
    "$sh_path" -c 'cd "$1" || exit 125; shift; exec "$@"' _ "$FIX" \
    bash "$FIX/scripts/gates/offline.sh"
expect_exit_stderr 2 "offline: python3 --version fails" "$SHIM_PY_VERSION_FAIL" \
    "python3 --version failed" sh "$FIX/scripts/gates/offline.sh"
expect_exit_stderr 2 "offline: --version is not a version" "$SHIM_PY_NOT_VERSION" \
    "did not answer with a Python version" sh "$FIX/scripts/gates/offline.sh"
expect_exit_stderr 2 "offline: missing ln" "$SHIM_NO_LN" \
    "ln is not installed: the gate cannot pin python3" sh "$FIX/scripts/gates/offline.sh"

# --- the floor's other half: the first step after the check runs the
# interpreter that answered, and the exported PATH is how every later step
# reaches it. The stand-in writes down the path the kernel executed it as, so a
# pinned step records the gate's `target/gates/interpreter/python3` and an
# unpinned one records the shim's own path. The gate exits 1 because the
# stand-in refuses the census - which is exactly the point: the first step is
# running the interpreter the floor resolved.
expect_exit 1 "offline: first step runs the pin" "$SHIM_PY_314_PIN" \
    sh "$FIX/scripts/gates/offline.sh"
if ! grep -q "/target/gates/interpreter/python3" \
    "$WORK/pinned-interpreter.log" 2>/dev/null; then
    printf 'FAIL  offline: first step runs the pin\n' >&2
    printf '      the first step did not run the interpreter the floor resolved\n' >&2
    sed 's/^/      | /' "$WORK/pinned-interpreter.log" >&2 2>/dev/null || true
    exit 1
fi
printf '  %-32s resolved once, the first step runs it\n' "offline: one interpreter"
expect_exit 2 "offline: missing cargo-clippy" "$SHIM_NO_CLIPPY" \
    sh "$FIX/scripts/gates/offline.sh"
# The security gate's own exit-code contract, on the real script and the real
# tree. It refuses before it touches a tool - `require cargo` is its first line
# after the helpers - so this case costs nothing and needs no fixture, the same
# way the live gate's opt-in case above does. A gate that reached a step without
# cargo would exit 1 with a 127 inside a suite, and this case is what tells the
# two apart.
expect_exit_stderr 2 "security: missing cargo" "$SHIM_NO_CARGO" \
    "cargo is not installed" sh "$ROOT/scripts/gates/security.sh"
# A host with cargo but no rustdoc is the same cannot-run: `require rustdoc`
# must answer 2 and name the missing doc binary, not let `cargo doc`'s own 101
# become the violation the gate would report as 1. The shim's cargo is still
# there; only rustdoc is gone. The clean control above is the other half: it is
# 0 only because the full shim carries the rustdoc stand-in.
expect_exit_stderr 2 "offline: missing rustdoc" "$SHIM_NO_RUSTDOC" \
    "rustdoc is not installed" sh "$FIX/scripts/gates/offline.sh"

# Disk headroom is the same cannot-run, on every filesystem the gate writes.
# The stand-in holds every path at a fixed ample value in the clean control
# above. These copies make one path short at a time: 1024 KiB is below any
# threshold, and the gate must name that measured number and the threshold it
# is below rather than carry on to a step that would fail for the wrong reason.
# The temp copy is the shape of the observed 16G `/tmp` failure: the target
# filesystem is ample, so only the last probe can answer 2. Both TMPDIR and
# REPLEN_TEST_TMPDIR are unset, so the test root is `/tmp`.
expect_exit_stderr 2 "offline: low target headroom" "$SHIM_LOW_ROOT_DISK" \
    "has 1024 KiB free" sh "$FIX/scripts/gates/offline.sh"
if ! grep -F -- "the gate requires" "$WORK/err.log" >/dev/null 2>&1; then
    printf 'FAIL  offline: low target headroom\n' >&2
    printf '      exit 2 named 1024 KiB free, but not the threshold it is below\n' >&2
    sed 's/^/      | /' "$WORK/err.log" >&2 || true
    exit 1
fi
printf '  %-32s measured 1024, threshold named\n' "offline: target headroom"

# --- the build's filesystem, which is not the checkout's when
# `CARGO_TARGET_DIR` says otherwise. Every lane here exports
# `CARGO_TARGET_DIR=/var/tmp/<id>-buildcache` and cargo writes the build there,
# so a probe that measured `$ROOT/target` asked about a disk nothing was
# filling. H8.119's reviewer proved the shape: with the variable on a 256 KiB
# tmpfs filled to 100%, the probe passed, the gate proceeded, `cargo` failed
# inside a step and the gate reported **1** - a violation of a tree it never
# read, the misreading the cannot-run contract exists to prevent.
#
# The shim reports 1024 KiB for the path the gate is expected to resolve and
# ample space for every other, so 2 here is the build filesystem and nothing
# else. The first case gives an absolute value. The second gives a relative one
# and expects the same filesystem: cargo resolves it against the directory it
# runs in, which is `$ROOT` because the gate `cd`s there before any step, so a
# gate that resolved it against the caller's directory - this test's, the
# checkout - would ask about a different path, get ample space, and be green.
# The refusal must also name the variable, so a reader knows whether to clear a
# build cache or the checkout.
BUILD_CACHE=$WORK/build-cache-low
expect_exit_stderr 2 "offline: low build cache headroom" "$SHIM_LOW_BUILD_DISK" \
    "$BUILD_CACHE" \
    env CARGO_TARGET_DIR="$BUILD_CACHE" REPLEN_BUILD_PROBE_PATH="$BUILD_CACHE" \
    sh "$FIX/scripts/gates/offline.sh"
if ! grep -F -- "CARGO_TARGET_DIR" "$WORK/err.log" >/dev/null 2>&1; then
    printf 'FAIL  offline: low build cache headroom\n' >&2
    printf '      exit 2 named the path, but not the variable that put it there\n' >&2
    sed 's/^/      | /' "$WORK/err.log" >&2 || true
    exit 1
fi
printf '  %-32s measured the build filesystem\n' "offline: build headroom"
expect_exit_stderr 2 "offline: relative build cache" "$SHIM_LOW_BUILD_DISK" \
    "$FIX/relative-build-cache" \
    env CARGO_TARGET_DIR=relative-build-cache \
    REPLEN_BUILD_PROBE_PATH="$FIX/relative-build-cache" \
    sh "$FIX/scripts/gates/offline.sh"
if [ ! -d "$FIX/relative-build-cache" ]; then
    printf 'FAIL  offline: relative build cache\n' >&2
    printf '      the gate did not resolve the relative value under its own directory\n' >&2
    sed 's/^/      | /' "$WORK/err.log" >&2 || true
    exit 1
fi
printf '  %-32s resolved under the gate root\n' "offline: relative build"

expect_exit_stderr 2 "offline: low test temp headroom" "$SHIM_LOW_TEMP_DISK" \
    "has 1024 KiB free" \
    env -u TMPDIR -u REPLEN_TEST_TMPDIR sh "$FIX/scripts/gates/offline.sh"
if ! grep -F -- "the gate requires" "$WORK/err.log" >/dev/null 2>&1; then
    printf 'FAIL  offline: low test temp headroom\n' >&2
    printf '      exit 2 named 1024 KiB free, but not the threshold it is below\n' >&2
    sed 's/^/      | /' "$WORK/err.log" >&2 || true
    exit 1
fi
printf '  %-32s measured 1024, threshold named\n' "offline: temp headroom"
# `REPLEN_TEST_TMPDIR` is what moves the test root, so the probe must follow it
# rather than the shell's TMPDIR. Here TMPDIR is a real path on the fixture
# (ample) and the test root reports 1024 KiB: a probe that read TMPDIR would
# pass, and this case would see 0 instead of 2. The root does not exist yet,
# so the case also proves the gate creates it before asking df, as the
# testkit's `root()` would.
expect_exit_stderr 2 "offline: test root low" "$SHIM_LOW_REPLEN_TMPDIR" \
    "has 1024 KiB free" \
    env TMPDIR="$FIX" REPLEN_TEST_TMPDIR="$WORK/replen-test-root-low" \
    sh "$FIX/scripts/gates/offline.sh"
if [ ! -d "$WORK/replen-test-root-low" ]; then
    printf 'FAIL  offline: test root low\n' >&2
    printf '      REPLEN_TEST_TMPDIR was not created before the probe\n' >&2
    exit 1
fi
printf '  %-32s REPLEN_TEST_TMPDIR drives the probe\n' "offline: test root"
# And the reverse: TMPDIR names the low shim's directory while the test root
# is ample. The headroom step must pass and the rest of the gate must run, so
# this is the clean control with TMPDIR set; a probe that read TMPDIR would
# exit 2 here.
mkdir -p "$WORK/replen-test-root-ample"
expect_exit 0 "offline: TMPDIR is ignored" "$SHIM_LOW_TMPDIR" \
    env TMPDIR="$SHIM_LOW_TMPDIR" REPLEN_TEST_TMPDIR="$WORK/replen-test-root-ample" \
    sh "$FIX/scripts/gates/offline.sh"
# A missing `df` is the probe's own cannot-run, not the first step's 127.
expect_exit_stderr 2 "offline: missing df" "$SHIM_NO_DF" \
    "df is not installed" sh "$FIX/scripts/gates/offline.sh"
# A missing python3 is the floor's branch, not `require`'s: the message must
# carry the 3.14 wording, or a pre-emptive `require python3` has taken the
# branch back without changing the exit code.
expect_exit_stderr 2 "offline: missing python3" "$SHIM_NO_PYTHON" \
    "Python 3.14 or newer" sh "$FIX/scripts/gates/offline.sh"
expect_exit_stderr 2 "integration: missing python3" "$SHIM_NO_PYTHON" \
    "Python 3.14 or newer" sh "$FIX/scripts/gates/integration.sh"
REPLEN_LIVE=1
export REPLEN_LIVE
expect_exit_stderr 2 "live: missing python3" "$SHIM_NO_PYTHON" \
    "Python 3.14 or newer" sh "$FIX/scripts/gates/live.sh"
unset REPLEN_LIVE
expect_exit 2 "offline: missing git" "$SHIM_NO_GIT" \
    sh "$FIX/scripts/gates/offline.sh"
expect_exit 2 "offline: missing grep" "$SHIM_NO_GREP" \
    sh "$FIX/scripts/gates/offline.sh"
expect_exit_stderr 2 "offline: missing uv" "$SHIM_NO_UV" "uv is not installed" \
    sh "$FIX/scripts/gates/offline.sh"
# `flock` is the environment lock's own prerequisite, and it is checked inside
# the step rather than by the gate's `require` list: a host without it cannot
# serialise two runs on one checkout's `.venv`, and a sync that ran anyway would
# be the race this item removes. The message names the lock file, because that is
# what a reader has to move or free.
expect_exit_stderr 2 "offline: missing flock" "$SHIM_NO_FLOCK" \
    "flock is not installed" sh "$FIX/scripts/gates/offline.sh"
# `setpriv` is the capability drop the isolated test step runs under, and its
# absence is the gate's cannot-run rather than the 127 a step would exit with.
expect_exit_stderr 2 "offline: missing setpriv" "$SHIM_NO_SETPRIV" \
    "setpriv is not installed" sh "$FIX/scripts/gates/offline.sh"

# --- 2: the gate cannot write its log. A shell reports a failed redirection as
# status 1, so a bare `"$@" >"$step_log"` reports a full disk, a read-only
# `target/` or a removed `gates/` directory as a tree violation - which is how
# the same defect was read three times in one afternoon (H8.119). Five cases
# follow: the log directory itself cannot be created, a step's log cannot be
# written, the skills step's scratch directory cannot be made, a log that
# cannot take a byte at all, and - the case this item's first fix missed - a log
# left by a previous run that truncates cleanly and then refuses the step's
# output.
#
# Neither case uses chmod. `target` as a regular file fails `mkdir -p` for any
# uid, root included, and a step's log path that is a directory fails the write
# the same way; a read-only mode would pass on a root host and prove nothing.
# The needle is the path the gate could not write, because the message has to
# name the log rather than only the step.
rm -rf "$FIX/target"
printf 'not a directory\n' >"$FIX/target"
expect_exit_stderr 2 "offline: log directory cannot be made" "$SHIM" \
    "$FIX/target/gates" sh "$FIX/scripts/gates/offline.sh"
rm "$FIX/target"
mkdir -p "$FIX/target/gates/census.log"
expect_exit_stderr 2 "offline: step log cannot be written" "$SHIM" \
    "$FIX/target/gates/census.log" sh "$FIX/scripts/gates/offline.sh"
rm -rf "$FIX/target"

# The skills step's scratch directory is the same shape one level down: the gate
# creates `target/gates/skills-home` and points `XDG_CONFIG_HOME` at it, so the
# operator's global skill layer cannot decide this tree's answer. A path that
# exists but is not a directory is the gate unable to make its scratch space,
# which is 2 and never the 1 a bare `mkdir -p` under `set -e` reports: nothing
# was proven about a skill. The guard above is the log directory, this one is
# the directory below it, and the needle is the path neither could create.
mkdir -p "$FIX/target/gates"
printf 'not a directory\n' >"$FIX/target/gates/skills-home"
expect_exit_stderr 2 "offline: skills scratch cannot be made" "$SHIM" \
    "$FIX/target/gates/skills-home" sh "$FIX/scripts/gates/offline.sh"
rm -rf "$FIX/target"

# A log that cannot take a byte at all is the first of the two disk cases.
# `/dev/full` is the witness: a real ENOSPC on every write, with no mount to
# arrange. The step is the real unsafe census, which prints a line when the tree
# is clean, so the only thing wrong in this run is the log it cannot write.
[ -c /dev/full ] ||
    cannot_run "the exit-code test needs /dev/full to witness a full disk"
mkdir -p "$FIX/target/gates"
ln -s /dev/full "$FIX/target/gates/unsafe_census.log"
expect_exit_stderr 2 "offline: full disk behind a log" "$SHIM" \
    "$FIX/target/gates/unsafe_census.log" sh "$FIX/scripts/gates/offline.sh"
rm -rf "$FIX/target"

# The second is the shape the first fix missed. A log left by a previous run is
# the normal state: `target/gates` keeps its logs by design. Opening that log
# for writing truncates it, which frees the space a probe's own byte then
# reuses - so a probe before the step passes on a full disk, the step's output
# is what runs out of room, and the gate reports FAIL 1 for a full disk. That is
# the misreading this item exists to remove, so the gate asks the log after the
# step instead.
#
# The witness is a file-size limit, not a mount: the gate runs under
# `ulimit -f 8` (4 KiB) with a log left by a previous run, 4000 bytes - below
# the limit on purpose, so a probe before the step can still append its byte and
# the case can tell before from after. The step's truncation frees the seeded
# bytes, the stand-in writes exactly 4 KiB - the limit - and its next write is
# refused mid-stream, so the log is short of what the step produced and the
# step's status is nonzero. A probe before the step sees a log it can write to
# and the gate reads that status as a violation - 1 - off a log that lost its
# tail. The probe after the step finds the log at the limit and says 2. A
# file-size limit is used rather than a mount because the case has to run on any
# host, and it is the same question a full filesystem asks - does the log take
# what the step writes? - with a refusal that needs no privilege to arrange.
cp "$ROOT/scripts/gates/unsafe.py" "$WORK/unsafe.py.keep"
cat >"$FIX/scripts/gates/unsafe.py" <<'PY'
import sys

# 2048 lines of one character is exactly the 4 KiB the case's limit allows;
# the line after it is the one that cannot be written, so the output is refused
# mid-stream and the step's status is nonzero. Short lines on purpose: the
# failure report prints the log's tail, and a long one would put that report
# over the same limit.
for _ in range(2048):
    print("x")
print("the rest of the report")
sys.exit(1)
PY
mkdir -p "$FIX/target/gates"
printf '%04000d' 0 >"$FIX/target/gates/unsafe_census.log"
# shellcheck disable=SC2016
expect_exit_stderr 2 "offline: full disk behind an old log" "$SHIM" \
    "$FIX/target/gates/unsafe_census.log" \
    sh -c 'ulimit -f 8 || exit 125; exec "$@"' _ \
    sh "$FIX/scripts/gates/offline.sh"
cp "$WORK/unsafe.py.keep" "$FIX/scripts/gates/unsafe.py"
rm -rf "$FIX/target"

# --- the release gate and the pre-merge-commit hook (T0.2) -------------------
#
# release.sh is the free half of the release act: offline then integration, and
# it refuses on either red. The hook binds it to a merge into `main` and to
# nothing else. The cases below prove the script's three verdicts and, above all,
# that the hook is installed by the real installer and *invoked* by a real
# `git merge` - a call to release.sh directly would prove the script and leave
# the hook, the actual seam, unproven.

# 0. The release gate is clean over the clean fixture: offline then integration.
expect_exit 0 "release: clean" "$SHIM" sh "$FIX/scripts/gates/release.sh"

# 1. A red offline gate refuses the release gate on its own step. The
#    integration gate is a green stub here so the chain cannot mask a release.sh
#    that skipped its offline step: with offline red and integration green, only
#    running offline first makes this 1. The step is shell, because release.sh
#    invokes it with `sh`.
printf '#!/bin/sh\nprintf "deliberate offline failure\\n" >&2\nexit 1\n' \
    >"$FIX/scripts/gates/offline.sh"
printf '#!/bin/sh\nexit 0\n' >"$FIX/scripts/gates/integration.sh"
expect_exit 1 "release: red offline" "$SHIM" sh "$FIX/scripts/gates/release.sh"
cp "$ROOT/scripts/gates/offline.sh" "$FIX/scripts/gates/offline.sh"
cp "$ROOT/scripts/gates/integration.sh" "$FIX/scripts/gates/integration.sh"

# 2. A red integration gate refuses the release gate even with a clean offline
#    gate, so the refusal is not the offline step's borrowed verdict.
printf '#!/bin/sh\nprintf "deliberate integration failure\\n" >&2\nexit 1\n' \
    >"$FIX/scripts/gates/integration.sh"
expect_exit 1 "release: red integration" "$SHIM" sh "$FIX/scripts/gates/release.sh"
cp "$ROOT/scripts/gates/integration.sh" "$FIX/scripts/gates/integration.sh"

# 3. A missing chained script is the gate that cannot run (2), never the
#    violation (1) `sh`'s 127 would be read as. The profile's rule: a missing
#    script is not a clean one. Both halves of the chain are checked.
rm "$FIX/scripts/gates/integration.sh"
expect_exit 2 "release: missing integration.sh" "$SHIM" sh "$FIX/scripts/gates/release.sh"
cp "$ROOT/scripts/gates/integration.sh" "$FIX/scripts/gates/integration.sh"
rm "$FIX/scripts/gates/offline.sh"
expect_exit 2 "release: missing offline.sh" "$SHIM" sh "$FIX/scripts/gates/release.sh"
cp "$ROOT/scripts/gates/offline.sh" "$FIX/scripts/gates/offline.sh"

# 4. The hook's seam, proven with a real `git merge` in a throwaway repository.
#    A red gate on `main` refuses the merge commit; the sentinel proves the hook
#    ran the gate; the unchanged HEAD and the abort-then-retry prove the refusal
#    left the repository mergeable.
HOOK_MAIN=$WORK/hook-main
make_hook_repo "$HOOK_MAIN"
write_release_stub "$HOOK_MAIN" "$HOOK_MAIN/ran" 1
(
    cd "$HOOK_MAIN" || exit 125
    echo a >a && git add a && git commit -qm one || exit 125
    git checkout -qb feature && echo b >b && git add b && git commit -qm two || exit 125
    git checkout -q main && echo c >c && git add c && git commit -qm three || exit 125
) || cannot_run "the hook fixture could not build its branches"
head_before=$(git -C "$HOOK_MAIN" rev-parse HEAD)
set +e
git -C "$HOOK_MAIN" merge --no-ff feature -m "merge feature" \
    >"$WORK/hook-main-red.out" 2>&1
merge_status=$?
set -e
if [ "$merge_status" -eq 0 ]; then
    printf 'FAIL  hook: main red refused\n      git merge exited 0; the merge into main was not refused\n' >&2
    sed 's/^/      | /' "$WORK/hook-main-red.out" >&2 || true
    exit 1
fi
if [ ! -f "$HOOK_MAIN/ran" ]; then
    printf 'FAIL  hook: main red refused\n      the merge was refused, but the release gate never ran (no sentinel)\n' >&2
    sed 's/^/      | /' "$WORK/hook-main-red.out" >&2 || true
    exit 1
fi
if [ "$(git -C "$HOOK_MAIN" rev-parse HEAD)" != "$head_before" ]; then
    printf 'FAIL  hook: main red refused\n      HEAD moved despite the refusal\n' >&2
    exit 1
fi
printf '  %-32s exit %s, gate ran, merge refused\n' "hook: main red refused" "$merge_status"
# A refused merge must leave the repository mergeable: abort restores it, and
# the same merge with a green gate lands as a real merge commit.
git -C "$HOOK_MAIN" merge --abort >/dev/null 2>&1 ||
    cannot_run "the refused merge could not be aborted in $HOOK_MAIN"
write_release_stub "$HOOK_MAIN" "$HOOK_MAIN/ran" 0
if ! git -C "$HOOK_MAIN" merge --no-ff feature -m "merge feature" \
    >"$WORK/hook-main-green.out" 2>&1; then
    printf 'FAIL  hook: main green lands\n      the merge was refused with a green gate\n' >&2
    sed 's/^/      | /' "$WORK/hook-main-green.out" >&2 || true
    exit 1
fi
parents=$(git -C "$HOOK_MAIN" rev-list --parents -n1 HEAD | wc -w)
if [ "$parents" -ne 3 ]; then
    printf 'FAIL  hook: main green lands\n      no merge commit was created (parent words: %s)\n' "$parents" >&2
    exit 1
fi
printf '  %-32s merge commit created\n' "hook: main green lands"

# 5. A merge into `replen/dev` never runs the gate. The stub writes a sentinel and
#    exits 1, so a hook that ran it would refuse the merge; the merge lands and
#    the sentinel is absent, which is the no-gate-elsewhere proof.
HOOK_DEV=$WORK/hook-dev
make_hook_repo "$HOOK_DEV"
git -C "$HOOK_DEV" checkout -qb replen/dev
write_release_stub "$HOOK_DEV" "$HOOK_DEV/ran" 1
(
    cd "$HOOK_DEV" || exit 125
    echo a >a && git add a && git commit -qm one || exit 125
    git checkout -qb feature && echo b >b && git add b && git commit -qm two || exit 125
    git checkout -q replen/dev && echo c >c && git add c && git commit -qm three || exit 125
) || cannot_run "the hook fixture could not build its dev branches"
if ! git -C "$HOOK_DEV" merge --no-ff feature -m "merge feature" \
    >"$WORK/hook-dev.out" 2>&1; then
    printf 'FAIL  hook: dev never runs gate\n      the merge into replen/dev was refused\n' >&2
    sed 's/^/      | /' "$WORK/hook-dev.out" >&2 || true
    exit 1
fi
if [ -f "$HOOK_DEV/ran" ]; then
    printf 'FAIL  hook: dev never runs gate\n      the release gate ran on a merge into replen/dev\n' >&2
    exit 1
fi
printf '  %-32s merge landed, gate not run\n' "hook: dev never runs gate"

# Advisory a: the hook's "cannot find release.sh" arm is not left untested. A
# repository the installer prepared but which carries no scripts/gates/release.sh
# is what a tree cut before this item looks like; a merge into main there must
# refuse with the missing script named, not run a gate that is not there. The
# sentinel is absent because there is no stub to write one: the refusal is the
# hook's own, before any gate.
HOOK_NOREL=$WORK/hook-no-release
make_hook_repo "$HOOK_NOREL"
rm -f "$HOOK_NOREL/scripts/gates/release.sh"
(
    cd "$HOOK_NOREL" || exit 125
    echo a >a && git add a && git commit -qm one || exit 125
    git checkout -qb feature && echo b >b && git add b && git commit -qm two || exit 125
    git checkout -q main && echo c >c && git add c && git commit -qm three || exit 125
) || cannot_run "the hook fixture could not build its no-release branches"
set +e
git -C "$HOOK_NOREL" merge --no-ff feature -m "merge feature" \
    >"$WORK/hook-no-release.out" 2>&1
norel_status=$?
set -e
if [ "$norel_status" -eq 0 ]; then
    printf 'FAIL  hook: no release script\n      git merge exited 0 with no release.sh to run\n' >&2
    sed 's/^/      | /' "$WORK/hook-no-release.out" >&2 || true
    exit 1
fi
if ! grep -qF "cannot find scripts/gates/release.sh" "$WORK/hook-no-release.out" 2>/dev/null; then
    printf 'FAIL  hook: no release script\n      the merge was refused, but not for the missing release.sh\n' >&2
    sed 's/^/      | /' "$WORK/hook-no-release.out" >&2 || true
    exit 1
fi
printf '  %-32s exit %s, missing script named\n' "hook: no release script" "$norel_status"

# The limits this hook exists under are stated, and a stated limit a later edit
# deletes in silence is exactly the defect the T0.2 review found: removing every
# honest-limits paragraph from AGENTS.md and the hook installer left this whole
# suite green, so a doc could keep claiming the release gate is the default path
# with nothing saying it is not airtight. This case holds the two limits - the
# --no-verify bypass and the fast-forward non-invocation - in the two places a
# reader looks: AGENTS.md and the hook body in scripts/install-hooks.sh. Each
# check is `grep -F` on a literal sentence, because a limit reworded into
# nothing is the removal this case exists to catch, and each of the four reds
# when its sentence is deleted.
bypass_ok=1
# The needles are literals, not patterns; the single quotes are the point.
# shellcheck disable=SC2016
if ! grep -qF -- 'bypassable with `--no-verify`' "$ROOT/AGENTS.md" 2>/dev/null; then
    printf 'FAIL  hook: bypass limits\n      AGENTS.md does not state the --no-verify bypass\n' >&2
    bypass_ok=0
fi
if ! grep -qF -- 'does not run on a fast-forward merge' "$ROOT/AGENTS.md" 2>/dev/null; then
    printf 'FAIL  hook: bypass limits\n      AGENTS.md does not state the fast-forward limit\n' >&2
    bypass_ok=0
fi
# shellcheck disable=SC2016
if ! grep -qF -- 'bypassable with `--no-verify`' "$ROOT/scripts/install-hooks.sh" 2>/dev/null; then
    printf 'FAIL  hook: bypass limits\n      scripts/install-hooks.sh does not state the --no-verify bypass\n' >&2
    bypass_ok=0
fi
if ! grep -qF -- 'does not run on a fast-forward merge' "$ROOT/scripts/install-hooks.sh" 2>/dev/null; then
    printf 'FAIL  hook: bypass limits\n      scripts/install-hooks.sh does not state the fast-forward limit\n' >&2
    bypass_ok=0
fi
if [ "$bypass_ok" -ne 1 ]; then
    exit 1
fi
printf '  %-32s both limits in doc and hook\n' "hook: bypass limits"

# --- the design loop's stopping rule is a claim the loop keeps, not a paragraph
# a later edit can drop (U10d). The plateau clause is the one that stops a loop
# gaming its own score: a round that improves nothing twice goes back to the
# item that owns the finding instead of trying a third time. Removing it from
# `docs/design/loop.md` reds here the way a deleted gate step does, so the rule
# is guarded by the same file that guards the gate. `grep -F` because the clause
# is a literal, not a pattern.
if ! grep -qF "two rounds pass with no axis improving" "$ROOT/docs/design/loop.md" 2>/dev/null; then
    printf 'FAIL  design loop: stopping rule\n      docs/design/loop.md does not state the plateau clause\n' >&2
    exit 1
fi
printf '  %-32s plateau clause present\n' "design loop: stopping rule"

# --- and the rule that makes the loop's diff steps get run at all: a change that
# moves a TUI frame carries a frame diff, and a change that moves a surface
# carries a jury tally (U10d). The rule lives in AGENTS.md, and a rule stated in
# prose is a rule a later edit deletes in silence - the reviewer deleted the
# whole paragraph and this suite stayed green. It is a policy about a *report*,
# so no gate can read the report a lane writes; what this check can hold is that
# the rule is still written down, the same way the plateau clause is. `grep -F`
# because the sentence is a literal, not a pattern.
if ! grep -qF "A change that moves a TUI frame carries a frame diff" "$ROOT/AGENTS.md" 2>/dev/null; then
    printf 'FAIL  design loop: frame diff rule\n      AGENTS.md does not carry the frame-moving-change rule\n' >&2
    exit 1
fi
printf '  %-32s frame diff rule present\n' "design loop: frame diff rule"

printf '\nOK  exit code contract proven   (0 clean, 1 violation, 2 cannot run)\n'
