#!/usr/bin/env bash
# SPDX-License-Identifier: MIT OR Apache-2.0
# Package contents, metadata and API dry-run for the private Base workspace.
set -euo pipefail
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
cd "$ROOT"
command -v cargo >/dev/null || {
    echo "package: cargo missing" >&2
    exit 2
}
command -v cargo-public-api >/dev/null || {
    echo "package: cargo-public-api missing" >&2
    exit 2
}
LIST="$(mktemp)"
trap 'rm -f "$LIST"' EXIT
cargo package --locked --allow-dirty --list --workspace --offline >"$LIST"
if grep -E '(^|/)(target|\.git|\.env|__pycache__)/|credentials\.toml$|trust\.toml$|\.pyc$|\.log$|\.wasm$' "$LIST" >/dev/null; then
    echo "package: forbidden path in cargo package --list" >&2
    grep -E '(^|/)(target|\.git|\.env|__pycache__)/|credentials\.toml$|trust\.toml$|\.pyc$|\.log$|\.wasm$' "$LIST" >&2
    exit 1
fi
python3 - <<'PY'
import json, subprocess, sys
meta = json.loads(subprocess.check_output(["cargo","metadata","--format-version","1","--no-deps","--offline"], text=True))
problems=[]
for p in meta["packages"]:
    if p.get("license") != "MIT OR Apache-2.0":
        problems.append(f"{p['name']}: license metadata is {p.get('license')!r}")
    if not p.get("description"):
        problems.append(f"{p['name']}: description missing")
    for field in ("repository", "homepage", "documentation", "readme", "keywords", "categories"):
        if not p.get(field):
            problems.append(f"{p['name']}: {field} metadata missing")
    if "README.md" not in str(p.get("readme", "")):
        problems.append(f"{p['name']}: crate README.md is not the readme target")
    if p.get("publish") == []:
        problems.append(f"{p['name']}: publishing is disabled for a published crate")
    if not p.get("metadata", {}).get("docs", {}).get("rs"):
        problems.append(f"{p['name']}: docs.rs metadata missing")
if problems:
    print("\n".join("package: "+p for p in problems), file=sys.stderr)
    sys.exit(1)
print(f"package: {len(meta['packages'])} crate manifests carry publish metadata and a crate README")
PY
mkdir -p target/gates/api
CARGO_NET_OFFLINE=true cargo public-api --simplified -p automata-base >target/gates/api/automata-base.public-api.txt
if ! git describe --tags --abbrev=0 --match 'v*' >/dev/null 2>&1; then
    echo "package: no release baseline tag yet; automata-base public API captured as first-release baseline"
else
    command -v cargo-semver-checks >/dev/null || {
        echo "package: cargo-semver-checks missing" >&2
        exit 2
    }
    tag=$(git describe --tags --abbrev=0 --match 'v*')
    cargo semver-checks check-release -p automata-base --baseline-rev "$tag" --offline
fi
echo "package: package list, metadata, public API and semver policy clean"
