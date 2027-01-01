#!/usr/bin/env bash
# SPDX-License-Identifier: MIT OR Apache-2.0
# Build a reproducible signed release directory using packaging/release.py.
#
# Without REPLEN_RELEASE_SIGNING_KEY this is a dry-run using an ephemeral
# key, for local evidence only. CI build jobs set REPLEN_RELEASE_FRAGMENT_ONLY=1
# to produce unsigned per-target fragments; the protected release job holds the
# release signing key and assembles the signed channel.
set -euo pipefail
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
cd "$ROOT"
TAG="${1:?usage: release.sh <tag>}"
shift || true
command -v python3 >/dev/null || {
    echo "release: python3 missing" >&2
    exit 2
}
TARGET="${REPLEN_RELEASE_TARGET:-}"
if [ -z "$TARGET" ]; then
    TARGET=$(python3 -c 'import sys; sys.path.insert(0, "packaging"); import release_common as c; print(c.current_target())')
fi
OUT="${REPLEN_RELEASE_OUT_DIR:-$ROOT/dist}"
args=(python3 packaging/release.py build --tag "$TAG" --target "$TARGET" --out-dir "$OUT")
if [ "${REPLEN_RELEASE_FRAGMENT_ONLY:-0}" = "1" ]; then
    args+=(--fragment-only)
fi
if [ "${REPLEN_RELEASE_DRY_RUN:-0}" = "1" ]; then
    args+=(--dry-run)
fi
if [ "${REPLEN_RELEASE_FRAGMENT_ONLY:-0}" != "1" ]; then
    if [ -n "${REPLEN_RELEASE_SIGNING_KEY:-}" ]; then
        args+=(--signing-key "$REPLEN_RELEASE_SIGNING_KEY")
    else
        args+=(--ephemeral-key --dry-run)
    fi
fi
"${args[@]}" "$@"
