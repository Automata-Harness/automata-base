#!/usr/bin/env bash
# SPDX-License-Identifier: MIT OR Apache-2.0
# Fresh-home onboarding smoke: init -> auth fake -> doctor -> first mock run ->
# support bundle -> update opt-in/failure paths.
set -euo pipefail

BIN="${REPLEN_BIN:-replen}"
command -v "$BIN" >/dev/null 2>&1 || [ -x "$BIN" ] || {
    echo "onboard-smoke: replen binary not found: $BIN" >&2
    exit 2
}
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
LAUNCHER="${REPLEN_SANDBOX_EXEC:-$ROOT/target/debug/replen-sandbox-exec}"
PYTHON_PATH="${REPLEN_PYTHON_PATH:-$ROOT/python}"
[ -x "$LAUNCHER" ] || {
    echo "onboard-smoke: launcher missing: $LAUNCHER" >&2
    exit 2
}
[ -d "$PYTHON_PATH" ] || {
    echo "onboard-smoke: python runtime missing: $PYTHON_PATH" >&2
    exit 2
}

TMP="$(mktemp -d "${TMPDIR:-/tmp}/replen-onboard.XXXXXX")"
trap 'rm -rf "$TMP"' EXIT
export HOME="$TMP/home"
export REPLEN_HOME="$HOME/.replen"
export XDG_CONFIG_HOME="$HOME/.config"
export XDG_STATE_HOME="$HOME/.state"
export REPLEN_SANDBOX_EXEC="$LAUNCHER"
export REPLEN_PYTHON_PATH="$PYTHON_PATH"
mkdir -p "$HOME" "$TMP/ws"
git -C "$TMP/ws" init -q

"$BIN" init --root "$TMP/ws" >"$TMP/init.out"
grep -q 'next (optional)' "$TMP/init.out"
grep -q 'vault ' "$TMP/init.out"
[ -d "$TMP/ws/.replen/vault/public" ]

FAKE_KEY="sk-onboard-canary-123456"
FAKE_KEY="$FAKE_KEY" "$BIN" auth set mock --from-env FAKE_KEY >"$TMP/auth-set.out"
"$BIN" auth list >"$TMP/auth-list.out"
grep -q 'mock' "$TMP/auth-list.out"
if grep -q "$FAKE_KEY" "$TMP/auth-set.out" "$TMP/auth-list.out"; then
    echo "onboard-smoke: auth output leaked the fake key" >&2
    exit 1
fi

"$BIN" doctor --root "$TMP/ws" --json >"$TMP/doctor.jsonl"
for check in workspace config credentials kernel sandbox uv daemon providers plugins; do
    grep -q "\"check\":\"$check\"" "$TMP/doctor.jsonl" || {
        echo "onboard-smoke: doctor missing check $check" >&2
        exit 1
    }
done
if grep -q "$FAKE_KEY" "$TMP/doctor.jsonl"; then
    echo "onboard-smoke: doctor leaked the fake key" >&2
    exit 1
fi

"$BIN" run "say hi" --provider mock --root "$TMP/ws" >"$TMP/run.out" 2>"$TMP/run.err"
grep -q 'stop     stop.answer' "$TMP/run.out"
grep -q 'said     done' "$TMP/run.out"

"$BIN" support --root "$TMP/ws" --out "$TMP/bundle" --json >"$TMP/support.json"
for file in manifest.json doctor.jsonl environment.txt log-paths.txt version.txt; do
    [ -f "$TMP/bundle/$file" ] || {
        echo "onboard-smoke: bundle missing $file" >&2
        exit 1
    }
done
if grep -R -q "$FAKE_KEY" "$TMP/bundle"; then
    echo "onboard-smoke: support bundle leaked the fake key" >&2
    exit 1
fi
if "$BIN" support --root "$TMP/ws" --out "$TMP/bundle" >"$TMP/support-again.out" 2>&1; then
    echo "onboard-smoke: existing bundle directory was overwritten" >&2
    exit 1
fi

"$BIN" update >"$TMP/update.out"
grep -q 'version' "$TMP/update.out"
grep -q 'rollback' "$TMP/update.out"
set +e
env -u REPLEN_UPDATE_FEED "$BIN" update --check >"$TMP/update-check.out" 2>"$TMP/update-check.err"
rc=$?
set -e
[ "$rc" -eq 2 ] || {
    echo "onboard-smoke: update --check without opt-in must exit 2, got $rc" >&2
    exit 1
}
grep -q 'opt-in' "$TMP/update-check.err"

set +e
"$BIN" doctor --root "$TMP/missing" --json >"$TMP/missing-doctor.jsonl" 2>&1
rc=$?
set -e
[ "$rc" -eq 1 ] || {
    echo "onboard-smoke: missing workspace doctor must exit 1, got $rc" >&2
    exit 1
}
grep -q 'replen init' "$TMP/missing-doctor.jsonl"
grep -q '"check":"workspace","status":"fail"' "$TMP/missing-doctor.jsonl"

echo "onboard-smoke: fresh-home install -> init -> auth -> doctor -> first mock run -> support -> update verified"
