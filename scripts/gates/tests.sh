#!/bin/sh
# The targeted test step: the crates a change touches, and the crates that
# depend on them, and no others.
#
# `cargo test --workspace` runs every suite in sixty-odd crates for a lane
# that changed one or two. The tests that can move are the changed crates and
# their reverse-dependency closure; everything else is the release gate's job.
#
# **The trade this makes, stated so nobody discovers it later.** The closure is
# the workspace dependency graph, so a dependent whose tests break on a
# behaviour change is caught, and a dependent that no longer compiles is caught
# because cargo builds it. What the graph cannot see is a change that reaches a
# crate outside the closure: a macro, a build script, a feature flag resolved
# in a manifest, a generated file. Those are exactly the changes that move the
# world, so a diff that touches `Cargo.toml`, `Cargo.lock` or
# `scripts/scaffold.py` runs `--workspace` instead and says why. A change
# the graph cannot express and those paths do not name must be run with
# `--workspace` by hand, and the item's report must say so.
#
# The closure is read from `cargo metadata` without resolving the registry:
# `--no-deps` lists every workspace member and, for each, the dependencies
# its manifest declares, which is the whole edge set among workspace crates.
# Resolving the full graph would fetch every target's crates - wasm and windows
# packages included - so the step could not run offline on a host that has only
# built for this one.
#
# Usage
#   bash scripts/gates/tests.sh --changed BASE
#   bash scripts/gates/tests.sh --staged
#   bash scripts/gates/tests.sh --workspace
#
# `--changed BASE` diffs `BASE...HEAD`; `--staged` reads the index, which is
# the merge `dispatch.py merge` stages before it gates. `--workspace` is the
# on-demand full run: the release gate and a nightly run are its callers.
#
# Exit codes follow the gate contract:
#   0  every selected suite is green
#   1  a selected suite failed, or the closure could not be built
#   2  the step could not run (a missing tool, a base that does not exist, or a
#      workspace cargo cannot describe)

set -eu

CDPATH=
# shellcheck source=scripts/gates/lib.sh
. "$(dirname -- "$0")/lib.sh"
cd "$ROOT"

require git
require cargo
require python3
require sed
require sort

usage() {
    cannot_run "usage: tests.sh --changed BASE | --staged | --workspace"
}

mode=
base=
if [ $# -eq 0 ]; then
    usage
fi
while [ $# -gt 0 ]; do
    case "$1" in
    --changed)
        [ $# -ge 2 ] || usage
        [ -z "$mode" ] || usage
        mode=changed
        base=$2
        shift 2
        ;;
    --staged)
        [ -z "$mode" ] || usage
        mode=staged
        shift
        ;;
    --workspace)
        [ -z "$mode" ] || usage
        mode=workspace
        shift
        ;;
    *)
        usage
        ;;
    esac
done

# The manifests whose change can move a crate the dependency graph cannot see.
# A feature flag or a lock entry is resolved for every crate that names it, and
# the generator decides what every manifest and first source file says. Any of
# them in the diff means the closure is not the honest set.
manifest_change=
git_error="$LOG_DIR/tests-git.err"
if [ "$mode" = changed ]; then
    if ! changed=$(git diff --name-only "$base...HEAD" 2>"$git_error"); then
        cannot_run "git diff $base...HEAD failed: $(sed -n '1p' "$git_error")"
    fi
elif [ "$mode" = staged ]; then
    if ! changed=$(git diff --cached --name-only 2>"$git_error"); then
        cannot_run "git diff --cached failed: $(sed -n '1p' "$git_error")"
    fi
else
    changed=
fi
if [ -n "$changed" ]; then
    for path in Cargo.toml Cargo.lock scripts/scaffold.py; do
        if printf '%s\n' "$changed" | grep -qx "$path"; then
            manifest_change=$path
            break
        fi
    done
fi

if [ "$mode" = workspace ] || [ -n "$manifest_change" ]; then
    if [ -n "$manifest_change" ]; then
        printf 'tests: %s changed; the dependency closure cannot see what it moves, testing the workspace\n' \
            "$manifest_change"
    fi
    printf 'tests: workspace mode: every crate\n'
    # The launcher is a bin-only crate the CLI's tests exec, so a cold target
    # needs it built before a workspace test that reaches `replen-cli`. The release
    # gate builds it incidentally; this step must not depend on that ordering.
    if [ -f crates/replen-sandbox-exec/Cargo.toml ]; then
        cargo build -p replen-sandbox-exec --locked --quiet
    fi
    exec cargo test --workspace --locked --quiet
fi

# The crates the diff touches, from `crates/<name>/...` and
# `benches/<name>/...`. A path exactly at the directory is included too, so a
# removed crate is still named rather than silently dropped.
crates=$(printf '%s\n' "$changed" |
    sed -n -e 's#^crates/\([^/]*\)/.*#\1#p' \
        -e 's#^crates/\([^/]*\)$#\1#p' \
        -e 's#^benches/\([^/]*\)/.*#\1#p' \
        -e 's#^benches/\([^/]*\)$#\1#p' |
    sort -u)

if [ -z "$crates" ]; then
    printf 'tests: no crate changed; nothing to run\n'
    exit 0
fi

metadata_file="$LOG_DIR/tests-metadata.json"
metadata_error="$LOG_DIR/tests-metadata.err"
if ! cargo metadata --format-version 1 --locked --no-deps --offline \
    >"$metadata_file" 2>"$metadata_error"; then
    printf 'tests: cargo metadata could not describe the workspace:\n' >&2
    sed -n '1,40p' "$metadata_error" >&2
    exit 2
fi

closure_file="$LOG_DIR/tests-closure.txt"
skipped_file="$LOG_DIR/tests-skipped.txt"
notes_file="$LOG_DIR/tests-notes.txt"
fixed_test_env python3 - "$metadata_file" "$crates" "$closure_file" "$skipped_file" "$notes_file" <<'PY'
import json
import sys
from pathlib import Path

metadata = json.loads(Path(sys.argv[1]).read_text(encoding="utf-8"))
changed = sys.argv[2].split()
closure_path = Path(sys.argv[3])
skipped_path = Path(sys.argv[4])
notes_path = Path(sys.argv[5])

packages = {package["id"]: package for package in metadata["packages"]}
members = list(metadata["workspace_members"])
id_by_name = {packages[package_id]["name"]: package_id for package_id in members}

roots = []
notes = []
for name in changed:
    package_id = id_by_name.get(name)
    if package_id is None:
        notes.append(f"changed crate {name} is not a workspace package (removed?)")
        continue
    roots.append(package_id)

# Reverse edges among workspace members only: a registry crate cannot depend
# on this workspace, and its tests are not ours to run.
dependents = {package_id: [] for package_id in members}
for package_id in members:
    for dependency in packages[package_id]["dependencies"]:
        target = id_by_name.get(dependency["name"])
        if target is not None:
            dependents[target].append(package_id)

seen = set(roots)
stack = list(roots)
while stack:
    current = stack.pop()
    for dependent in dependents[current]:
        if dependent not in seen:
            seen.add(dependent)
            stack.append(dependent)

closure = sorted(packages[package_id]["name"] for package_id in seen)
skipped = sorted(
    packages[package_id]["name"] for package_id in members if package_id not in seen
)
closure_path.write_text("\n".join(closure) + ("\n" if closure else ""), encoding="utf-8")
skipped_path.write_text("\n".join(skipped) + ("\n" if skipped else ""), encoding="utf-8")
notes_path.write_text("\n".join(notes) + ("\n" if notes else ""), encoding="utf-8")
PY

if [ -s "$notes_file" ]; then
    while IFS= read -r note; do
        printf 'tests: %s\n' "$note"
    done <"$notes_file"
fi

closure=$(tr '\n' ' ' <"$closure_file" | sed 's/ $//')
skipped=$(tr '\n' ' ' <"$skipped_file" | sed 's/ $//')
closure_count=$(grep -c . "$closure_file" || true)
skipped_count=$(grep -c . "$skipped_file" || true)

if [ -z "$closure" ]; then
    printf 'tests: changed crates: %s\n' "$crates"
    printf 'tests: none of the changed crates is in the workspace; nothing to run\n'
    exit 0
fi

printf 'tests: changed crates: %s\n' "$crates"
printf 'tests: closure: %s (%s crate(s))\n' "$closure" "$closure_count"
printf 'tests: skipped: %s (%s crate(s))\n' "${skipped:-none}" "$skipped_count"

# The launcher, for the same reason as the workspace branch.
if [ -f crates/replen-sandbox-exec/Cargo.toml ]; then
    cargo build -p replen-sandbox-exec --locked --quiet
fi

set -- --locked --quiet
for crate in $closure; do
    set -- "$@" -p "$crate"
done
exec cargo test "$@"
