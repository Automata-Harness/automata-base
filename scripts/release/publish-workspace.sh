#!/usr/bin/env bash
# SPDX-License-Identifier: MIT OR Apache-2.0
# Publish the 68 Replen crates to crates.io in paced dependency order.
#
# Exit codes: 0 complete (or dry-run), 1 publishing failed, 2 could not run.
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
command -v python3 >/dev/null 2>&1 || {
    echo "publish-workspace: python3 missing" >&2
    exit 2
}
exec python3 "$SCRIPT_DIR/publish_workspace.py" "$@"
