#!/usr/bin/env bash
# SPDX-License-Identifier: MIT OR Apache-2.0
# Feature-matrix check for the automata-base facade.
set -euo pipefail
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
cd "$ROOT"
command -v cargo >/dev/null || {
    echo "features: cargo missing" >&2
    exit 2
}
command -v cargo-hack >/dev/null || {
    echo "features: cargo-hack missing" >&2
    exit 2
}
before=$(sha256sum Cargo.lock)
cargo hack check -p automata-base --each-feature --locked --offline
cargo hack check -p automata-base --no-default-features --locked --offline
cargo hack check -p automata-base --each-feature --no-dev-deps --offline
after=$(sha256sum Cargo.lock)
[ "$before" = "$after" ] || {
    echo "features: lockfile changed under no-dev-deps check" >&2
    exit 1
}
echo "features: automata-base feature matrix clean"
