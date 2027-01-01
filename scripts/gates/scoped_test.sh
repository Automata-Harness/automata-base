#!/bin/sh
# The scoped gate's own controls: the landing tests a changed crate's
# consumers, and says so.
#
# `scripts/gates/scoped.sh` decides every landing, and its test step is
# `tests.sh`: the changed crates and their transitive reverse-dependency
# closure. This script builds throwaway fixtures outside the checkout and runs
# a copy of the gate over them. Every case is a rule that reds when removed:
#
#   * a two-crate workspace where `consumer` matches `base`'s error enum and
#     asserts how it maps it. Changing `base` so the mapping is wrong must red
#     the gate, and the consumer's own test must be the thing that reds. The
#     pre-change selection - `cargo test -p <changed crate>` - is run on the
#     same fixture and must stay green, so the case cannot pass for the wrong
#     reason. That is the F0.11 shape: `replen-secrets` changed
#     `SecretError::Empty`, `replen-cli` never mapped it, and the merge landed a
#     red workspace because only the changed crate was tested.
#   * the digest prints the set the step chose and states the bound, so a
#     reader knows the closure is transitive and that a change the graph
#     cannot express needs `--workspace`;
#   * a host without cargo is exit 2 naming it, never a red step;
#   * a failed reverse-dependency walk is exit 2, never a silent skip;
#   * a manifest change runs `--workspace`, because the dependency graph
#     cannot see the feature flag or generated file it moved.
#
# Usage
#   bash scripts/gates/scoped_test.sh [--gate PATH] [--only NAME]
#
# `--gate` runs the cases against a different copy of the gate. It exists for
# the before/after proof a change to the test step must carry: copy the gate
# from before the change into a scratch path and require the consumer case to
# fail there, because that gate stayed green over a broken consumer.
#
# Exit codes follow the gate contract:
#   0  every case passed
#   1  a case failed
#   2  the case set could not run (a missing tool or fixture root)

set -eu

CDPATH=
ROOT=$(CDPATH='' cd -- "$(dirname -- "$0")/../.." && pwd)
cd "$ROOT"

# shellcheck source=scripts/gates/lib.sh
. "$(dirname -- "$0")/lib.sh"

GATE="$ROOT/scripts/gates/scoped.sh"
ONLY=""

usage() {
    cannot_run "usage: scoped_test.sh [--gate PATH] [--only NAME]"
}

while [ $# -gt 0 ]; do
    case "$1" in
    --gate)
        [ $# -ge 2 ] || usage
        GATE=$2
        shift 2
        ;;
    --only)
        [ $# -ge 2 ] || usage
        ONLY=$2
        shift 2
        ;;
    *)
        usage
        ;;
    esac
done

[ -f "$GATE" ] || cannot_run "the gate under test $GATE does not exist"

# The gate and its fixtures need these; a host without one cannot answer the
# question, and that is exit 2 rather than a failed case.
for tool in git cargo rustfmt cargo-clippy rustdoc python3 sed sort grep \
    cp rm mkdir cat chmod ln dirname tr env; do
    require "$tool"
done
# The gate now refuses a host without cargo before its first step; this suite
# needs the same answer for the same reason, and `require` above gives it.

SCRATCH=${REPLEN_TEST_TMPDIR:-/tmp/opencode}/replen-scoped-test
mkdir -p "$SCRATCH" || cannot_run "the fixture root $SCRATCH could not be created"

CASE_ROOT=""
RUN=""
cleanup() {
    # A cleanup that fails silently is a leak nobody hears about, so a fixture
    # or a capture that survives removal is the harness's cannot-run, never a
    # quiet pass.
    if [ -n "$CASE_ROOT" ]; then
        rm -rf "$CASE_ROOT" ||
            cannot_run "the fixture at $CASE_ROOT survived removal"
        [ ! -e "$CASE_ROOT" ] ||
            cannot_run "the fixture at $CASE_ROOT still exists"
        CASE_ROOT=""
    fi
    if [ -n "$RUN" ]; then
        rm -rf "$RUN" || cannot_run "the run directory $RUN survived removal"
        RUN=""
    fi
}
trap cleanup EXIT

new_root() {
    CASE_ROOT=$SCRATCH/$1.$$
    RUN=$SCRATCH/run.$$.$1
    rm -rf "$CASE_ROOT" "$RUN"
    mkdir -p "$CASE_ROOT" "$RUN" ||
        cannot_run "the fixture $CASE_ROOT could not be created"
}

stub_python() {
    mkdir -p "$(dirname -- "$1")"
    printf '#!/usr/bin/env python3\nimport sys\nsys.exit(0)\n' >"$1"
}

# The tree every case shares: the gate, its helpers and its real test step,
# the workspace resolver, and one stand-in per structural step the diff can
# reach. A stub here is a step whose answer the case is not about; the steps
# under test - the selection, the cannot-run arms - are the real scripts.
make_tree() {
    root=$1
    mkdir -p "$root/scripts/gates" "$root/scripts/coord" "$root/.replen/todo"
    cp "$ROOT/scripts/gates/lib.sh" "$root/scripts/gates/"
    cp "$ROOT/scripts/gates/scoped.sh" "$root/scripts/gates/scoped.sh"
    cp "$ROOT/scripts/gates/tests.sh" "$root/scripts/gates/"
    cp "$ROOT/scripts/coord/workspace.py" "$root/scripts/coord/"
    if [ "$GATE" != "$ROOT/scripts/gates/scoped.sh" ]; then
        cp "$GATE" "$root/scripts/gates/scoped.sh"
    fi
    stub_python "$root/scripts/scaffold.py"
    stub_python "$root/scripts/gates/ownership.py"
    stub_python "$root/scripts/gates/unsafe.py"
    stub_python "$root/scripts/gates/tmpdir.py"
    stub_python "$root/scripts/gates/deps.py"
    stub_python "$root/scripts/gates/deps_test.py"
    stub_python "$root/scripts/coord/dispatch.py"
    printf 'target/\n' >"$root/.gitignore"
}

make_crates() {
    root=$1
    mkdir -p "$root/crates/base/src" "$root/crates/consumer/src"
    cat >"$root/Cargo.toml" <<'TOML'
[workspace]
resolver = "3"
members = ["crates/base", "crates/consumer"]
TOML
    cat >"$root/crates/base/Cargo.toml" <<'TOML'
[package]
name = "base"
version = "0.1.0"
edition = "2024"
TOML
    cat >"$root/crates/base/src/lib.rs" <<'RS'
#[derive(Debug, PartialEq, Eq)]
pub enum SecretError {
    Empty,
}

pub fn read_secret() -> Result<&'static str, SecretError> {
    Err(SecretError::Empty)
}
RS
    cat >"$root/crates/consumer/Cargo.toml" <<'TOML'
[package]
name = "consumer"
version = "0.1.0"
edition = "2024"

[dependencies]
base = { path = "../base" }
TOML
    cat >"$root/crates/consumer/src/lib.rs" <<'RS'
pub fn message() -> &'static str {
    match base::read_secret() {
        Err(base::SecretError::Empty) => "empty",
        Ok(_) => "present",
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_consumer_maps_the_empty_error() {
        assert_eq!(super::message(), "empty");
    }
}
RS
}

init_repo() {
    root=$1
    git -C "$root" init -q -b main
    git -C "$root" config user.email "test@example.invalid"
    git -C "$root" config user.name "test"
    git -C "$root" config maintenance.auto false
    if [ -f "$root/Cargo.toml" ]; then
        CARGO_TARGET_DIR="$root/target" cargo generate-lockfile --offline \
            --manifest-path "$root/Cargo.toml" >/dev/null 2>&1 ||
            cannot_run "cargo generate-lockfile failed in $root"
    fi
    git -C "$root" add -A
    git -C "$root" commit -qm "chore: fixture"
    git -C "$root" branch replen/dev
}

commit_change() {
    root=$1
    message=$2
    git -C "$root" add -A
    git -C "$root" commit -qm "$message"
}

# Run the gate under test inside its fixture, with the fixture's own target.
invoke_gate() {
    root=$1
    out=$2
    (cd "$root" && CARGO_TARGET_DIR="$root/target" sh scripts/gates/scoped.sh) \
        >"$out" 2>&1
}

CASE=""
CASE_FAILED=0
LAST_OUT=""
fail_case() {
    CASE_FAILED=1
    printf 'FAIL  %s: %s\n' "$CASE" "$1"
}

case_consumer() {
    root=$CASE_ROOT
    make_tree "$root"
    make_crates "$root"
    init_repo "$root"
    # The enum is unchanged; the value `read_secret` answers is not. The
    # consumer still compiles and its *test* fails - the defect a gate that
    # only builds the changed crate cannot see.
    cat >"$root/crates/base/src/lib.rs" <<'RS'
#[derive(Debug, PartialEq, Eq)]
pub enum SecretError {
    Empty,
}

pub fn read_secret() -> Result<&'static str, SecretError> {
    Ok("")
}
RS
    commit_change "$root" "feat: change the secret read"
    out=$RUN/consumer.out
    LAST_OUT=$out
    if invoke_gate "$root" "$out"; then
        status=0
    else
        status=$?
    fi
    [ "$status" -eq 1 ] ||
        fail_case "the gate exited $status over a broken consumer; expected 1"
    grep -q 'closure: base consumer' "$out" ||
        fail_case "the gate did not name base and consumer as the closure"
    grep -q 'the_consumer_maps_the_empty_error' "$out" ||
        fail_case "the consumer's failing test is not in the gate output"
    # The old selection must stay green on this fixture, or the case is not
    # proving that the closure is what caught the break.
    if (cd "$root" && CARGO_TARGET_DIR="$root/target" \
        cargo test -p base --locked --quiet) >"$RUN/legacy.out" 2>&1; then
        legacy=0
    else
        legacy=$?
    fi
    [ "$legacy" -eq 0 ] ||
        fail_case "the changed-crate-only selection exited $legacy, so this fixture would have caught itself"
}

case_bound() {
    root=$CASE_ROOT
    make_tree "$root"
    make_crates "$root"
    init_repo "$root"
    # A fake cargo keeps this case off the compiler: the subject is the set the
    # step selects and the digest's statement of it, not a red test.
    mkdir -p "$root/bin"
    meta=$RUN/metadata.json
    record=$RUN/record.txt
    : >"$record"
    cat >"$meta" <<'JSON'
{"packages":[
 {"id":"path+file:///fixture/crates/base#0.1.0","name":"base","manifest_path":"/fixture/crates/base/Cargo.toml","dependencies":[]},
 {"id":"path+file:///fixture/crates/consumer#0.1.0","name":"consumer","manifest_path":"/fixture/crates/consumer/Cargo.toml","dependencies":[{"name":"base","kind":null,"rename":null}]}
],"workspace_members":["path+file:///fixture/crates/base#0.1.0","path+file:///fixture/crates/consumer#0.1.0"],"workspace_root":"/fixture","resolve":null}
JSON
    cat >"$root/bin/cargo" <<'SH'
#!/bin/sh
printf '%s\n' "$*" >>"$FAKE_RECORD"
case "$1" in
    metadata) cat "$FAKE_METADATA"; exit 0 ;;
    *) exit 0 ;;
esac
SH
    chmod +x "$root/bin/cargo"
    printf '// touched\n' >>"$root/crates/base/src/lib.rs"
    commit_change "$root" "feat: touch base"
    out=$RUN/bound.out
    LAST_OUT=$out
    if (cd "$root" && CARGO_TARGET_DIR="$root/target" \
        PATH="$root/bin:$PATH" FAKE_RECORD="$record" FAKE_METADATA="$meta" \
        sh scripts/gates/scoped.sh) >"$out" 2>&1; then
        status=0
    else
        status=$?
    fi
    [ "$status" -eq 0 ] ||
        fail_case "the gate exited $status over a green fake workspace"
    grep -q 'closure: base consumer' "$out" ||
        fail_case "the digest does not print the set the step chose"
    grep -q 'transitive reverse-dependency' "$out" ||
        fail_case "the digest does not say the closure is transitive"
    grep -q -- '--workspace' "$out" ||
        fail_case "the digest does not state the --workspace bound"
    grep -q -- '-p base' "$record" ||
        fail_case "the changed crate was not tested"
    grep -q -- '-p consumer' "$record" ||
        fail_case "the consumer was not tested"
}

case_no_cargo() {
    root=$CASE_ROOT
    make_tree "$root"
    init_repo "$root"
    mkdir -p "$root/bin"
    for tool in sh env dirname mkdir python3; do
        ln -s "$(command -v "$tool")" "$root/bin/$tool"
    done
    out=$RUN/nocargo.out
    LAST_OUT=$out
    if (cd "$root" && PATH="$root/bin" sh scripts/gates/scoped.sh) \
        >"$out" 2>&1; then
        status=0
    else
        status=$?
    fi
    [ "$status" -eq 2 ] ||
        fail_case "a host without cargo exited $status; expected 2"
    grep -q 'cargo is not installed' "$out" ||
        fail_case "the cannot-run does not name the missing cargo"
}

case_walk_failure() {
    root=$CASE_ROOT
    make_tree "$root"
    make_crates "$root"
    init_repo "$root"
    mkdir -p "$root/bin"
    cat >"$root/bin/cargo" <<'SH'
#!/bin/sh
case "$1" in
    metadata) printf 'the dependency graph could not be read\n' >&2; exit 1 ;;
    *) exit 0 ;;
esac
SH
    chmod +x "$root/bin/cargo"
    printf '// touched\n' >>"$root/crates/base/src/lib.rs"
    commit_change "$root" "feat: touch base"
    out=$RUN/walk.out
    LAST_OUT=$out
    if (cd "$root" && CARGO_TARGET_DIR="$root/target" \
        PATH="$root/bin:$PATH" sh scripts/gates/scoped.sh) >"$out" 2>&1; then
        status=0
    else
        status=$?
    fi
    [ "$status" -eq 2 ] ||
        fail_case "a failed reverse-dependency walk exited $status; expected 2"
    grep -q 'could not describe the workspace' "$out" ||
        fail_case "the cannot-run does not name the failed walk"
}

case_workspace_fallback() {
    root=$CASE_ROOT
    make_tree "$root"
    make_crates "$root"
    init_repo "$root"
    mkdir -p "$root/bin"
    record=$RUN/fallback.record
    : >"$record"
    cat >"$root/bin/cargo" <<'SH'
#!/bin/sh
printf '%s\n' "$*" >>"$FAKE_RECORD"
exit 0
SH
    chmod +x "$root/bin/cargo"
    # A manifest change moves crates the dependency graph cannot see, so the
    # step must fall back to the workspace rather than select a closure.
    printf '# touched\n' >>"$root/Cargo.toml"
    commit_change "$root" "chore: touch the manifest"
    out=$RUN/fallback.out
    LAST_OUT=$out
    if (cd "$root" && CARGO_TARGET_DIR="$root/target" \
        PATH="$root/bin:$PATH" FAKE_RECORD="$record" \
        sh scripts/gates/scoped.sh) >"$out" 2>&1; then
        status=0
    else
        status=$?
    fi
    [ "$status" -eq 0 ] ||
        fail_case "the gate exited $status over a manifest-only change"
    grep -q '^test --workspace' "$record" ||
        fail_case "a manifest change did not run --workspace: $(cat "$record")"
    if grep -q -- '-p ' "$record"; then
        fail_case "a manifest change still selected crates: $(cat "$record")"
    fi
    grep -q 'workspace mode: every crate' "$out" ||
        fail_case "the digest does not say the workspace was tested"
}

CASES="consumer bound no_cargo walk_failure workspace_fallback"
TOTAL=0
FAILED=0
for CASE in $CASES; do
    if [ -n "$ONLY" ] && [ "$ONLY" != "$CASE" ]; then
        continue
    fi
    TOTAL=$((TOTAL + 1))
    CASE_FAILED=0
    LAST_OUT=""
    new_root "$CASE"
    "case_$CASE"
    if [ "$CASE_FAILED" -eq 0 ]; then
        printf 'ok    %s\n' "$CASE"
    else
        FAILED=$((FAILED + 1))
        if [ -n "$LAST_OUT" ] && [ -f "$LAST_OUT" ]; then
            printf -- '--- %s output (last 40 lines) ---\n' "$CASE"
            tail -n 40 "$LAST_OUT"
        fi
    fi
    cleanup
done

if [ -n "$ONLY" ] && [ "$TOTAL" -eq 0 ]; then
    cannot_run "no case matches $ONLY"
fi

if [ "$FAILED" -ne 0 ]; then
    printf '\n%s of %s case(s) failed\n' "$FAILED" "$TOTAL"
    exit 1
fi
printf '\n%s case(s) pass\n' "$TOTAL"
