#!/usr/bin/env bash
# SPDX-License-Identifier: MIT OR Apache-2.0
# Recorded fresh-contributor dry run: bootstrap prerequisites, sample DCO
# commit, hook check, docs links and community policy gate.
set -euo pipefail

ROOT=$(cd -P -- "$(dirname -- "$0")/../.." && pwd)
for required in \
    CONTRIBUTING.md \
    docs/contributing/README.md \
    scripts/bootstrap-dev.sh \
    scripts/ci/checkout-submodules.sh \
    scripts/install-hooks.sh \
    scripts/check-commit-msg \
    scripts/ci/check_docs_links.py; do
    if [ ! -f "$ROOT/$required" ]; then
        echo "contributor-dry-run: missing $required" >&2
        exit 2
    fi
done
if ! grep -q "git submodule update --init --recursive" "$ROOT/scripts/bootstrap-dev.sh"; then
    echo "contributor-dry-run: bootstrap script does not initialize submodules" >&2
    exit 1
fi

TMPROOT=$(printenv TMPDIR 2>/dev/null || true)
if [ -z "$TMPROOT" ]; then
    TMPROOT=/tmp/opencode
fi
TMP=$(mktemp -d "$TMPROOT/replen-contributor.XXXXXX")
trap 'rm -rf "$TMP"' EXIT

git -C "$ROOT" archive HEAD | tar -x -C "$TMP"
cd "$TMP"
git init -q -b feat/contributor-dry-run
git config user.name "Dry Run Contributor"
git config user.email "dry-run@example.invalid"
git add -A
git commit -q -s -m "docs(contributing): dry run baseline"

bash scripts/install-hooks.sh
printf '\nDry-run sample contribution.\n' >>docs/contributing/README.md
git add docs/contributing/README.md
git commit -q -s -m "docs(contributing): exercise contributor dry run"

scripts/check-commit-msg --message "$(git log -1 --format=%B)" --require-signoff
git diff --check HEAD~1..HEAD
python3 scripts/ci/check_docs_links.py
python3 scripts/community/community_check.py --root "$TMP"
git log -1 --format='contributor-dry-run: %h %s' >&2
echo "contributor-dry-run: bootstrap prerequisites and sample DCO commit verified"
