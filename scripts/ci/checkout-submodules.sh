#!/usr/bin/env bash
set -euo pipefail
ROOT="${1:-$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)}"
cd "$ROOT"
[ -f .gitmodules ] || {
    echo "checkout-submodules: no .gitmodules" >&2
    exit 2
}
git submodule sync --quiet
# Private submodules need a token that can read every component repo; the
# default GITHUB_TOKEN only reads the umbrella. Never print the token.
if [ -n "${REPLEN_SUBMODULE_TOKEN:-}" ]; then
    git_count="${GIT_CONFIG_COUNT:-0}"
    git_next=$((git_count + 1))
    export GIT_CONFIG_COUNT="$git_next"
    export "GIT_CONFIG_KEY_${git_count}=url.https://x-access-token:${REPLEN_SUBMODULE_TOKEN}@github.com/.insteadOf"
    export "GIT_CONFIG_VALUE_${git_count}=https://github.com/"
    git config --global url."https://x-access-token:${REPLEN_SUBMODULE_TOKEN}@github.com/".insteadOf "https://github.com/"
fi
git submodule update --init --recursive
git submodule status --recursive
submodule_status=$(git submodule status)
case "$submodule_status" in
[-+U]*) nested=1 ;;
*) nested=0 ;;
esac
if [ "$nested" -eq 1 ]; then
    echo "checkout-submodules: gitlink mismatch or uninitialized submodule" >&2
    exit 1
fi
nested_files=$(find . -mindepth 2 -name .gitmodules -not -path './.git/*')
if [ -n "$nested_files" ]; then
    echo "checkout-submodules: nested .gitmodules is forbidden" >&2
    exit 1
fi
echo "checkout-submodules: pinned submodules initialized"
