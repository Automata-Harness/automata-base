#!/usr/bin/env bash
# SPDX-License-Identifier: MIT OR Apache-2.0
# T-23 terminal end-to-end orchestration: supervisor scenarios, UI clients,
# hot reload, journal excerpts, screenshots and golden frames.
set -uo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
OUT="${1:-/tmp/opencode/evidence/T-23/run}"
mkdir -p "$OUT"

pick_repo() {
    local override="$1" sibling="$2" component="$3"
    if [ -n "$override" ]; then
        printf '%s\n' "$override"
    elif [ -d "$ROOT/../$sibling" ]; then
        printf '%s\n' "$ROOT/../$sibling"
    else
        printf '%s\n' "$ROOT/$component"
    fi
}

BASE_REPO="$(pick_repo "${REPLEN_BASE_REPO:-}" replen-base components/base)"
DAEMON_REPO="$(pick_repo "${REPLEN_DAEMON_REPO:-}" replen-daemon components/daemon)"
TUI_REPO="$(pick_repo "${REPLEN_TUI_REPO:-}" replen-tui components/tui)"
echo "base=$BASE_REPO daemon=$DAEMON_REPO tui=$TUI_REPO out=$OUT"

failed=0
run_step() {
    local name="$1"
    shift
    echo "==> $name: $*"
    if "$@" >"$OUT/$name.log" 2>&1; then
        printf '0\n' >"$OUT/$name.exit"
        echo "ok - $name"
    else
        local code=$?
        printf '%s\n' "$code" >"$OUT/$name.exit"
        failed=1
        echo "not ok - $name (exit $code); tail:"
        tail -n 20 "$OUT/$name.log" || true
    fi
}

run_step supervisor env "REPLEN_BASE_PYTHON=$BASE_REPO/python" \
    python3 "$ROOT/scripts/e2e/terminal_e2e.py" --out "$OUT/supervisor"

if [ -f "$DAEMON_REPO/target/debug/replen-web" ]; then
    run_step web-playwright bash -c "cd '$DAEMON_REPO' && node tests/web/run.mjs"
    run_step web-daemon-playwright bash -c "cd '$DAEMON_REPO' && node tests/web/daemon.mjs"
else
    echo "skip web-playwright: $DAEMON_REPO/target/debug/replen-web missing (build replen-web and static web assets first)" >"$OUT/web-playwright.log"
    printf '2\n' >"$OUT/web-playwright.exit"
    failed=1
fi

if [ -x "$TUI_REPO/target/debug/replen-tui" ]; then
    run_step tui-mcp python3 "$TUI_REPO/tests/tui/mcp_terminal.py"
else
    echo "skip tui-mcp: $TUI_REPO/target/debug/replen-tui missing (build replen-tui first)" >"$OUT/tui-mcp.log"
    printf '2\n' >"$OUT/tui-mcp.exit"
    failed=1
fi

run_step hot-reload-daemon bash -c "cd '$DAEMON_REPO' && cargo test --locked -p replen-daemon --bin replend generation::tests::"
run_step hot-reload-plugins bash -c "cd '$BASE_REPO' && cargo test --locked -p replen-plugins --test staged_reload"
run_step hot-reload-python bash -c "cd '$BASE_REPO' && uv run --frozen pytest python/tests/test_repl_tools_generation.py python/tests/test_environment_profiles.py::test_environment_hot_reload_keeps_existing_terminal_environment python/tests/test_terminal_stress.py::test_reload_under_load_stress_covers_failure_swap_permissions_and_drain -q"

mkdir -p "$OUT/web-artifacts" "$OUT/tui-artifacts" "$OUT/goldens"
if [ -d "$DAEMON_REPO/tests/web/artifacts" ]; then
    cp -a "$DAEMON_REPO/tests/web/artifacts/." "$OUT/web-artifacts/" 2>/dev/null || true
fi
if [ -d "$TUI_REPO/tests/tui/artifacts/mcp-terminal" ]; then
    cp -a "$TUI_REPO/tests/tui/artifacts/mcp-terminal/." "$OUT/tui-artifacts/" 2>/dev/null || true
fi
if [ -d "$TUI_REPO/crates/replen-tui/tests/golden" ]; then
    cp -a "$TUI_REPO/crates/replen-tui/tests/golden/." "$OUT/goldens/" 2>/dev/null || true
fi

{
    echo "T-23 terminal e2e run"
    echo "base=$BASE_REPO"
    echo "daemon=$DAEMON_REPO"
    echo "tui=$TUI_REPO"
    echo "failed=$failed"
    for f in "$OUT"/*.exit; do
        [ -f "$f" ] || continue
        printf '%s=%s\n' "$(basename "$f" .exit)" "$(cat "$f")"
    done
} >"$OUT/summary.txt"

cat "$OUT/summary.txt"
exit "$failed"
