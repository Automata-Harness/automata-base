#!/usr/bin/env bash
# SPDX-License-Identifier: MIT OR Apache-2.0
# Compatibility rollback drill: migrate legacy config, prove newer-schema
# refusal, restore the pre-upgrade state snapshot, and verify the old config
# still resolves without corruption.
set -euo pipefail

BIN="${REPLEN_BIN:-replen}"
command -v "$BIN" >/dev/null 2>&1 || [ -x "$BIN" ] || {
    echo "rollback-drill: replen binary not found: $BIN" >&2
    exit 2
}

TMP="$(mktemp -d "${TMPDIR:-/tmp}/replen-rollback.XXXXXX")"
trap 'rm -rf "$TMP"' EXIT
export HOME="$TMP/home"
export REPLEN_HOME="$HOME/.replen"
export XDG_CONFIG_HOME="$HOME/.config"
export XDG_STATE_HOME="$HOME/.state"
mkdir -p "$HOME"
WS="$TMP/workspace"
mkdir -p "$WS/.replen"
cat >"$WS/.replen/git.toml" <<'EOF'
# legacy operator comment
[git]
history = "rebase"
EOF
cp -a "$WS/.replen" "$TMP/previous-replen"

"$BIN" init --root "$WS" >"$TMP/init.log"
test -n "$(find "$WS/.replen/state/backups" -type f -print -quit)" || {
    echo "rollback-drill: migration wrote no backup" >&2
    exit 1
}
grep -q 'history = "rebase"' "$WS/.replen/config.toml" || {
    echo "rollback-drill: migrated config lost the legacy value" >&2
    exit 1
}
"$BIN" config explain git.history --root "$WS" >"$TMP/explain.log"
grep -q 'rebase' "$TMP/explain.log"

printf 'schema_version = 99\n' >"$WS/.replen/config.toml"
if "$BIN" config check --root "$WS" >"$TMP/newer.log" 2>&1; then
    echo "rollback-drill: newer schema was accepted" >&2
    exit 1
fi
grep -q 'newer than supported' "$TMP/newer.log" || {
    echo "rollback-drill: newer schema refusal was not actionable" >&2
    cat "$TMP/newer.log" >&2
    exit 1
}

rm -rf "$WS/.replen"
cp -a "$TMP/previous-replen" "$WS/.replen"
"$BIN" config check --root "$WS" >"$TMP/restored.log" 2>&1
grep -q 'history' "$WS/.replen/git.toml"
echo "rollback-drill: migration backups, newer-schema refusal and snapshot restore verified"
