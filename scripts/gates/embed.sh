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
root=$(cargo metadata --format-version 1 --no-deps --manifest-path examples/embed/Cargo.toml --offline | python3 -c 'import json,sys; print(json.load(sys.stdin)["workspace_root"])')
[ "$root" = "$ROOT/examples/embed" ] || {
    echo "embed: consumer unexpectedly joined workspace: $root" >&2
    exit 1
}
cargo run --locked --offline --manifest-path examples/embed/Cargo.toml
