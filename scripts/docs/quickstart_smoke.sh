#!/usr/bin/env bash
# SPDX-License-Identifier: MIT OR Apache-2.0
# Run the five-minute quickstart against a built replen binary in isolation.
set -euo pipefail

ROOT=$(cd -P -- "$(dirname -- "$0")/../.." && pwd)
if [ "$#" -ge 1 ]; then
    BIN=$1
else
    BIN=$(printenv REPLEN_BIN 2>/dev/null || true)
fi
if [ -z "$BIN" ]; then
    for candidate in \
        "$ROOT/target/debug/replen" \
        "$ROOT/../replen-daemon/target/debug/replen" \
        "$ROOT/target/debug/replen"; do
        if [ -x "$candidate" ]; then
            BIN=$candidate
            break
        fi
    done
fi
if [ -z "$BIN" ] || [ ! -x "$BIN" ]; then
    echo "quickstart-smoke: replen binary not found; pass path or set REPLEN_BIN" >&2
    exit 2
fi
command -v git >/dev/null 2>&1 || {
    echo "quickstart-smoke: git missing" >&2
    exit 2
}
command -v python3 >/dev/null 2>&1 || {
    echo "quickstart-smoke: python3 missing" >&2
    exit 2
}

TMPROOT=$(printenv TMPDIR 2>/dev/null || true)
if [ -z "$TMPROOT" ]; then
    TMPROOT=/tmp/opencode
fi
TMP=$(mktemp -d "$TMPROOT/replen-quickstart.XXXXXX")
trap 'rm -rf "$TMP"' EXIT
export HOME="$TMP/home"
export REPLEN_HOME="$HOME/.replen"
export XDG_CONFIG_HOME="$HOME/.config"
export XDG_STATE_HOME="$HOME/.state"
export REPLEN_TEST_SECRET="sk-canary-11111111111111111111"
mkdir -p "$HOME"
if [ -z "$(printenv REPLEN_PYTHON_PATH 2>/dev/null || true)" ] && [ -d "$ROOT/python" ]; then
    export REPLEN_PYTHON_PATH="$ROOT/python"
fi

WS="$TMP/workspace"
mkdir -p "$WS"
git -C "$WS" init -q

"$BIN" --version >"$TMP/version.txt"
"$BIN" init --root "$WS" >"$TMP/init.log"
"$BIN" config check --root "$WS" >"$TMP/config.log"
grep -q "configuration is valid" "$TMP/config.log"
"$BIN" config explain git.history --root "$WS" >"$TMP/explain.log"
grep -q "git.history" "$TMP/explain.log"
"$BIN" run "say hi" --provider mock --root "$WS" >"$TMP/run.log"
grep -q "turns" "$TMP/run.log"
"$BIN" automations create daily-review --root "$WS" \
    --name "Daily review" \
    --trigger '{"type":"cron","expression":"0 9 * * 1-5","timezone":"Europe/Berlin"}' \
    --action '{"type":"prompt","text":"Review open work","mode":"queue"}' \
    >"$TMP/automation.log"
"$BIN" automations list --root "$WS" --json >"$TMP/automations.json"
"$BIN" support --root "$WS" --out "$TMP/bundle" --json >"$TMP/support.json"

python3 - "$TMP" <<'PY'
import json
import pathlib
import sys

tmp = pathlib.Path(sys.argv[1])
automations = json.loads((tmp / "automations.json").read_text(encoding="utf-8"))
ids = {item.get("id") for item in automations.get("automations", [])}
if "daily-review" not in ids:
    raise SystemExit("quickstart-smoke: daily-review automation missing")
support = json.loads((tmp / "support.json").read_text(encoding="utf-8"))
bundle = pathlib.Path(support["path"])
files = {item["name"] for item in support.get("files", [])}
if not {"manifest.json", "version.txt", "doctor.jsonl"} <= files:
    raise SystemExit("quickstart-smoke: support bundle incomplete")
for path in bundle.iterdir():
    if path.is_file() and "sk-canary" in path.read_text(encoding="utf-8", errors="ignore"):
        raise SystemExit("quickstart-smoke: support bundle leaked a secret")
PY
echo "quickstart-smoke: init, config, mock run, automation, support bundle passed"
