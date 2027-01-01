#!/bin/sh
# The tree's own doctor, as a gate step.
#
# This is the only step that reads the repository's real workspace directory
# (`.replen`). Every other step builds crates and runs
# their tests, and a crate's tests build their own fixtures, so a manifest that
# makes this checkout's configuration invalid is invisible to all of them. K3.1
# added `workspace.toml` under it and `replen config check` refused it; the gate
# was green.
#
# Exit codes follow the gate contract:
#   0  nothing actionable (warnings and skips are allowed)
#   1  a check failed, so the tree is not usable
#   2  the check could not run

set -eu

CDPATH=
ROOT=$(CDPATH='' cd -- "$(dirname -- "$0")/../.." && pwd)
cd "$ROOT"

command -v cargo >/dev/null 2>&1 || {
    printf 'CANNOT RUN  cargo is not installed\n' >&2
    exit 2
}

LOG="${ROOT}/target/gates/doctor.log"
mkdir -p "$(dirname "$LOG")"

# `set -e` does not apply inside an `if` condition, and `$?` after the `fi` is
# the status of the `if` itself. The command's status has to be captured where
# it happens, or a red doctor reports 0 and the step becomes a lie.
#
# `doctor` reads the operator's global skills layer as well as the workspace,
# exactly as the `skills` step does, and it reports on every `[[mcp]]` server
# that layer declares. Point `XDG_CONFIG_HOME` at a scratch directory for the
# same reason that step does: an absolute value wins over `HOME` in
# `global_skills_dir`, so the global layer is absent and `HOME` is left alone
# for cargo's own cache. Without it the gate judged, and before the resolution
# fix executed, the machine's own layer on every merge.
doctor_home="${ROOT}/target/gates/doctor-home"
mkdir -p "$doctor_home" || {
    printf 'CANNOT RUN  cannot create the doctor scratch directory: %s\n' "$doctor_home" >&2
    exit 2
}

# The kernel check runs `python3 -P -m replen_runtime` with `REPLEN_PYTHON_PATH` on
# `PYTHONPATH` and refuses a runtime the workspace can write, which is why a
# bare checkout is a genuine `doctor` failure: the package exists only in
# `python/` and that directory is inside the workspace. The gate's job is to
# prove the daemon's path, so it copies the runtime outside the tree and points
# the daemon's own variable at the copy. The runtime is stdlib-only, so the copy
# needs no `uv`; `/usr/bin/python3` is 3.14 and imports it directly.
runtime_scratch=$(mktemp -d "${TMPDIR:-/tmp}/replen-doctor-runtime.XXXXXX") || {
    printf 'CANNOT RUN  cannot create the doctor runtime scratch directory\n' >&2
    exit 2
}
# A cleanup that cannot remove its scratch is a failure, not a shrug: the
# fixture leak that left thousands of directories behind was a silent removal
# that nobody heard. Preserve the step's status; a removal that fails is 2.
cleanup() {
    status=$?
    trap - EXIT
    if ! rm -rf "$runtime_scratch"; then
        printf 'CANNOT RUN  the doctor runtime scratch could not be removed: %s\n' "$runtime_scratch" >&2
        exit 2
    fi
    exit "$status"
}
trap cleanup EXIT
trap 'exit 130' INT
trap 'exit 143' TERM
cp -R "$ROOT/python" "$runtime_scratch/python" || {
    printf 'CANNOT RUN  cannot copy python/ into the doctor scratch: %s\n' "$runtime_scratch" >&2
    exit 2
}

# The kernel probe spawns the `python3` on `PATH`, and the runtime refuses to
# start when any `PATH` entry resolves inside the workspace: a cell can replace
# what a later command runs. The release gate pins an interpreter at
# `target/gates/interpreter`, which is inside the tree, so the probe would fail
# for the gate's pin rather than for the checkout. The pin is a symlink to the
# host's own interpreter; drop every workspace entry from the `PATH` this one
# invocation sees, because a daemon started with that `PATH` is refused for the
# same reason the probe is.
clean_path=
old_ifs=$IFS
IFS=:
for entry in $PATH; do
    [ -n "$entry" ] || continue
    case "$entry" in
    "$ROOT" | "$ROOT"/*) continue ;;
    esac
    clean_path="${clean_path:+${clean_path}:}$entry"
done
IFS=$old_ifs
[ -n "$clean_path" ] || {
    printf 'CANNOT RUN  every PATH entry is inside the workspace: %s\n' "$ROOT" >&2
    exit 2
}

status=0
env PATH="$clean_path" XDG_CONFIG_HOME="$doctor_home" \
    REPLEN_PYTHON_PATH="$runtime_scratch/python" \
    cargo run -q -p replen-cli --locked -- doctor >"$LOG" 2>&1 || status=$?

if [ "$status" -eq 0 ]; then
    exit 0
fi
if [ "$status" -eq 1 ]; then
    tail -n 25 "$LOG" >&2
    exit 1
fi
printf 'CANNOT RUN  replen doctor exited %s\n' "$status" >&2
tail -n 10 "$LOG" >&2
exit 2
