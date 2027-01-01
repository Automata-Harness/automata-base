#!/usr/bin/env bash
set -euo pipefail
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"
git submodule update --init --recursive
repos=(.)
while IFS= read -r path; do
    [ -n "$path" ] && repos+=("$path")
done < <(git config --file .gitmodules --get-regexp '^submodule\..*\.path$' | awk '{print $2}')
for repo in "${repos[@]}"; do
    if [ -x "$repo/scripts/install-hooks.sh" ]; then
        (cd "$repo" && bash scripts/install-hooks.sh >/dev/null) || echo "bootstrap: hooks skipped in $repo" >&2
    fi
done
echo "bootstrap-dev: submodules checked out; install project hooks per repository"
