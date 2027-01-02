#!/usr/bin/env bash
# SPDX-License-Identifier: MIT OR Apache-2.0
# Verify the umbrella and every pinned component from their own gate scripts.
set -euo pipefail
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"
command -v cargo >/dev/null || {
    echo "verify: cargo missing" >&2
    exit 2
}
bash scripts/ci/gates.sh
for component in components/replen-daemon components/replen-ui-web components/replen-tui-lib components/replen-gui-lib components/replen-cli components/replend components/replen-web components/replen-tui components/replen-tui-mcp components/replen-gui components/replen-coord components/replen-bench components/replen-sandbox-exec; do
    if [ -f "$component/scripts/ci/gates.sh" ]; then
        (cd "$component" && bash scripts/ci/gates.sh)
    fi
done
for plugin in plugins/sdk plugins/goal plugins/todo plugins/ui-panels; do
    [ -f "$plugin/scripts/ci/gates.sh" ] || {
        echo "verify: $plugin is not initialized" >&2
        exit 2
    }
    (cd "$plugin" && GOWORK="$ROOT/go.work" bash scripts/ci/gates.sh)
done
for tool in repl-tools/git repl-tools/knowledge repl-tools/todo repl-tools/workspace; do
    [ -f "$tool/scripts/ci/gates.sh" ] || {
        echo "verify: $tool is not initialized" >&2
        exit 2
    }
    (cd "$tool" && bash scripts/ci/gates.sh)
done
bash tests/python/run.sh
bash packaging/install_smoke_test.sh
echo "REPLEN GATE PASS"
