#!/usr/bin/env bash
# SPDX-License-Identifier: MIT OR Apache-2.0
# Verify locked standalone Cargo builds and the local patch override in temp clones.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
BRANCH="${REPLEN_CLEAN_CLONE_BRANCH:-$(git -C "$ROOT" rev-parse --abbrev-ref HEAD)}"
MODE="${1:-clean}"
WORK="$(mktemp -d /tmp/opencode/replen-clones-XXXXXX)"
trap 'rm -rf "$WORK"' EXIT

clone_repo() {
    local repo="$1"
    local dest="$2"
    if [ -n "${REPLEN_CLEAN_CLONE_ROOT:-}" ]; then
        git clone --depth 1 --branch "$BRANCH" "${REPLEN_CLEAN_CLONE_ROOT%/}/${repo}" "$WORK/$dest"
    else
        git clone --depth 1 --branch "$BRANCH" "git@github.com:replen-harness/${repo}.git" "$WORK/$dest"
    fi
}

run_clean() {
    local repo
    for repo in replen-base replen-daemon replen-ui-web replen-tui-lib replen-gui-lib replen-cli replend replen-web replen-tui replen-tui-mcp replen-gui replen-coord replen-bench replen-sandbox-exec; do
        clone_repo "$repo" "$repo"
        (cd "$WORK/$repo" && CARGO_TARGET_DIR="$WORK/target" cargo check --locked --all-targets --offline)
    done
}

run_override() {
    local override_work="$WORK/override"
    mkdir -p "$override_work"
    clone_repo replen-base "$override_work/replen-base"
    clone_repo replen-tui-lib "$override_work/replen-tui-lib"
    (cd "$override_work/replen-tui-lib" && CARGO_TARGET_DIR="$override_work/target" cargo check --locked --all-targets --offline)
}

case "$MODE" in
clean)
    run_clean
    ;;
override)
    run_override
    ;;
all)
    run_clean
    run_override
    ;;
*)
    echo "usage: $0 <clean|override|all>" >&2
    exit 2
    ;;
esac
