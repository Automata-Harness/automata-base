#!/usr/bin/env bash
set -euo pipefail
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
cd "$ROOT"
sh scripts/gates/shell_lint.sh
bash scripts/gates/format.sh
python3 scripts/gates/rust_deps.py
command -v python3 >/dev/null || {
    echo "gates: python3 missing" >&2
    exit 2
}
python3 scripts/ci/hygiene.py
if [ -f scripts/ci/checkout-submodules.sh ]; then bash scripts/ci/checkout-submodules.sh "$ROOT" >/dev/null; fi
if [ -f Cargo.toml ]; then
    command -v cargo >/dev/null || {
        echo "gates: cargo missing" >&2
        exit 2
    }
    cargo fmt --all -- --check
    cargo clippy --all-targets --all-features --locked -- -D warnings
    RUSTDOCFLAGS="-Dwarnings" cargo doc --no-deps --all-features --locked
    cargo test --locked
fi
if [ -f scripts/ci/integration_gate.sh ]; then bash scripts/ci/integration_gate.sh; fi
if [ -f scripts/gates/compat.sh ]; then bash scripts/gates/compat.sh; fi
