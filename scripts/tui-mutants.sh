#!/usr/bin/env bash
# Repeatable, scoped mutation campaign for the TUI.
set -euo pipefail
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"
EXAMINE="${1:-crates/replen-tui/src/custom.rs}"
cargo mutants --package replen-tui --file "$EXAMINE" --timeout 30 -- --lib
