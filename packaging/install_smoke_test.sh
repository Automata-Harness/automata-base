#!/usr/bin/env bash
# Execute the installer, rather than printing it.
#
# `install.sh --dry-run` exits 0 over a plan that never ran, which is how a
# single `-p` with five package names (now nine single-package repos) sat behind a green dry run. This test
# builds the real binaries with the real command, installs them into a prefix
# under `/tmp/opencode`, and runs `--verify` and `--uninstall` against that
# result, asserting each exit code. The prefix is removed on the way out.
#
# Usage: bash packaging/install_smoke_test.sh [--prefix <dir>] [--keep]
#
# The prefix must be absolute and either absent or empty. It is removed at
# exit unless `--keep` is given (for a failure you want to inspect).
#
# Exit codes: 0 the install, verify and uninstall all behaved; 1 a wrong
# result; 2 the test could not run (a missing tool).
set -euo pipefail

say() { printf 'install-smoke: %s\n' "$*"; }
die() {
    local code=$1
    shift
    printf 'install-smoke: %s\n' "$*" >&2
    exit "$code"
}

REPO=$(cd -P -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)
[ -f "$REPO/install.sh" ] || die 2 "$REPO is not the replen checkout: no install.sh"

PREFIX=
KEEP=0
while [ "$#" -gt 0 ]; do
    case $1 in
    --prefix)
        [ "$#" -ge 2 ] || die 2 "--prefix needs a value"
        PREFIX=$2
        shift
        ;;
    --prefix=*) PREFIX=${1#--prefix=} ;;
    --keep) KEEP=1 ;;
    *) die 2 "unknown argument: $1" ;;
    esac
    shift
done

if [ -z "$PREFIX" ]; then
    PREFIX=$(mktemp -d "${SMOKE_ROOT:-/tmp/opencode}/replen-install-smoke-XXXXXX") ||
        die 2 "cannot create a prefix under ${SMOKE_ROOT:-/tmp/opencode}"
else
    case $PREFIX in
    /*) ;;
    *) die 2 "the prefix must be an absolute path: $PREFIX" ;;
    esac
    [ "$PREFIX" = / ] && die 2 "the prefix cannot be /"
    case $PREFIX in
    "$REPO" | "$REPO"/*) die 2 "the prefix cannot be inside the checkout: $PREFIX" ;;
    esac
    if [ -e "$PREFIX" ] && [ -n "$(ls -A -- "$PREFIX" 2>/dev/null)" ]; then
        die 2 "the prefix is not empty: $PREFIX"
    fi
    mkdir -p -- "$PREFIX" || die 2 "cannot create the prefix: $PREFIX"
fi
PREFIX=${PREFIX%/}

cleanup() {
    if [ "$KEEP" -eq 1 ]; then
        say "keeping $PREFIX (--keep)"
        return 0
    fi
    rm -rf -- "$PREFIX" || {
        printf 'install-smoke: could not remove the prefix %s\n' "$PREFIX" >&2
        exit 1
    }
    [ ! -e "$PREFIX" ] || {
        printf 'install-smoke: the prefix still exists after cleanup: %s\n' "$PREFIX" >&2
        exit 1
    }
    say "removed $PREFIX"
}
trap cleanup EXIT

# One mode, one expected exit code. A mismatch is the failure this test exists
# to catch: the dry run used to exit 0 over a build cargo rejects.
run_mode() {
    local mode=$1 expected=$2 code
    set +e
    "$REPO/install.sh" "$mode" --prefix "$PREFIX"
    code=$?
    set -e
    [ "$code" -eq "$expected" ] ||
        die 1 "install.sh $mode exited $code, expected $expected"
    say "$mode exited $expected"
}

command -v cargo >/dev/null 2>&1 || die 2 "cargo is not on PATH; the smoke test builds the binaries"
command -v sha256sum >/dev/null 2>&1 || command -v shasum >/dev/null 2>&1 ||
    die 2 "no sha256sum or shasum on PATH"

say "prefix $PREFIX"

# 1. The real install: this is the build that the old single `-p` made
#    impossible. It exits 0 only when cargo accepts the package list and the
#    nine binaries land in the prefix.
run_mode --install 0
for name in replen replend replen-web replen-tui replen-tui-mcp replen-gui replen-coord replen-bench replen-sandbox-exec; do
    [ -x "$PREFIX/bin/$name" ] || die 1 "the install left no executable at $PREFIX/bin/$name"
done
[ -f "$PREFIX/lib/replen/install.sha256" ] ||
    die 1 "the install left no manifest at $PREFIX/lib/replen/install.sha256"
[ -f "$PREFIX/lib/replen/release-version" ] ||
    die 1 "the install left no release-version"
grep -q '^[0-9]' "$PREFIX/lib/replen/release-version" ||
    die 1 "release-version is not a version"
for license in LICENSE-MIT LICENSE-APACHE; do
    [ -f "$PREFIX/lib/replen/licenses/$license" ] ||
        die 1 "the install left no $license"
done
[ -f "$PREFIX/lib/replen/updater.py" ] && [ -f "$PREFIX/lib/replen/release_common.py" ] ||
    die 1 "the install left no signed-update helper"
[ -x "$PREFIX/bin/replen-update" ] ||
    die 1 "the install left no replen-update launcher"
"$PREFIX/bin/replen-update" --help >/dev/null ||
    die 1 "the installed replen-update launcher could not print help"
for tool in workspace git todo; do
    [ -f "$PREFIX/lib/replen/repl-tools/$tool/tool.toml" ] ||
        die 1 "the install left no bundled REPL-Tool $tool"
done
if command -v go >/dev/null 2>&1; then
    for plugin in replen-ui:replen-plugin-ui-panels replen-todo:replen-plugin-todo replen-goal:replen-plugin-goal; do
        name=${plugin%%:*}
        binary=${plugin#*:}
        [ -f "$PREFIX/lib/replen/plugins/$name/plugin.toml" ] ||
            die 1 "the install left no bundled plugin manifest $name"
        [ -x "$PREFIX/lib/replen/plugins/$name/$binary" ] ||
            die 1 "the install left no bundled plugin binary $name"
    done
fi

# 2. Verify the result the install just wrote.
run_mode --verify 0

# 3. Uninstall, then prove the files are gone.
run_mode --uninstall 0
for name in replen replend replen-web replen-tui replen-tui-mcp replen-gui replen-coord replen-bench replen-sandbox-exec; do
    [ ! -e "$PREFIX/bin/$name" ] || die 1 "uninstall left $PREFIX/bin/$name behind"
done
[ ! -e "$PREFIX/lib/replen/install.sha256" ] ||
    die 1 "uninstall left the manifest behind"
[ ! -e "$PREFIX/lib/replen/repl-tools" ] ||
    die 1 "uninstall left bundled REPL-Tools behind"
[ ! -e "$PREFIX/lib/replen/plugins" ] ||
    die 1 "uninstall left bundled plugins behind"
for extra in release-version licenses updater.py release_common.py; do
    [ ! -e "$PREFIX/lib/replen/$extra" ] ||
        die 1 "uninstall left $extra behind"
done
[ ! -e "$PREFIX/bin/replen-update" ] ||
    die 1 "uninstall left the replen-update launcher behind"
[ ! -e "$PREFIX/share/replen/updater" ] ||
    die 1 "uninstall left updater state behind"

say "ok: install, verify and uninstall all behaved"
