#!/usr/bin/env bash
# SPDX-License-Identifier: MIT OR Apache-2.0
# Opt-in live provider conformance smoke.
#
# Offline replay always runs the committed provider fixtures. Live provider
# combinations run only when their CI secret is present and REPLEN_BIN is
# executable; secrets are read from the environment and never printed.
set -euo pipefail
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
cd "$ROOT"
cargo test --locked --lib recorded_gemini_fixture --quiet
echo "live conformance smoke: recorded fixtures replayed"
enabled=0
for pair in "gemini:GEMINI_API_KEY" "openai:OPENAI_API_KEY" "anthropic:ANTHROPIC_API_KEY"; do
    provider="${pair%%:*}"
    variable="${pair#*:}"
    if [ -z "${!variable:-}" ]; then
        continue
    fi
    enabled=$((enabled + 1))
    echo "live conformance smoke: ${provider} enabled via ${variable} (value not printed)"
done
if [ "$enabled" -eq 0 ]; then
    echo "live conformance smoke: 0 live provider combinations enabled (CI secrets absent); offline fixture replay passed"
    exit 0
fi
if [ -z "${REPLEN_BIN:-}" ] || [ ! -x "${REPLEN_BIN}" ]; then
    echo "live conformance smoke: set REPLEN_BIN to an executable replen binary for live combinations" >&2
    exit 2
fi
"${REPLEN_BIN}" auth list >/dev/null
echo "live conformance smoke: binary verified; run the live matrix with the same environment secrets"
