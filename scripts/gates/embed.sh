#!/usr/bin/env bash
# SPDX-License-Identifier: MIT OR Apache-2.0
# Build and run the external consumer crate outside the workspace membership.
set -euo pipefail
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
cd "$ROOT"
command -v cargo >/dev/null || {
    echo "embed: cargo missing" >&2
    exit 2
}
cargo run --locked --offline --example embed
