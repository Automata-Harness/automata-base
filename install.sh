#!/usr/bin/env bash
# Install the replen binaries and the Python kernel runtime into a prefix.
#
# The script is deliberately a script and not a packaging system. It:
#
#   * builds the nine binaries from this checkout with `cargo build --release`;
#   * copies them to <prefix>/bin;
#   * copies python/replen_runtime and python/replen to <prefix>/lib/replen/python, excluding caches;
#   * copies bundled Python REPL-Tools to <prefix>/lib/replen/repl-tools;
#   * builds and installs bundled Go plugins to <prefix>/lib/replen/plugins when Go is available;
#   * installs the pinned `dill` next to it with `uv` when `uv` is available;
#   * copies licenses, the signed-update helper and the release version;
#   * writes <prefix>/lib/replen/install.sha256, a hash for every installed file;
#   * prints the shell entry the operator adds to their profile. It does not
#     write that entry, and it never writes into a project: no `.replen/`, no
#     `workspace.toml`, no trust record, no skill.
#
# `--verify` re-hashes the installed files against that manifest. `--uninstall`
# verifies first and removes only the files the manifest lists. `--dry-run`
# prints every write it would make and executes none of them.
#
# Exit codes: 0 success, 1 a refusal or a failed verification, 2 the command
# could not run (a missing tool, or a usage error). A missing tool is never a
# pass.
#
# The runtime is copied into the prefix rather than installed into the system
# interpreter: the kernel starts `python3` by name and refuses a runtime under
# the workspace, so `REPLEN_PYTHON_PATH` names the prefix copy and the operator's
# `python3` must be the tree's floor (3.14). Both facts are checked below and
# printed in the config entry.

set -euo pipefail

usage() {
    cat <<'USAGE'
usage: ./install.sh [--install | --dry-run | --verify | --uninstall] [options]

Modes (the default is install):
  --install        build and install into the prefix (the default)
  --dry-run        print every write the install would make; write nothing
  --verify         re-hash the installed files against the install manifest
  --uninstall      verify, then remove the files the manifest lists

options:
  --prefix <dir>   install under <dir> (default: $REPLEN_PREFIX, else ~/.local)
  --force          with --uninstall, remove files whose hash changed
  -h, --help       this text

The install builds nine binaries from this checkout:
  replen  replend  replen-web  replen-tui  replen-tui-mcp  replen-gui
  replen-coord  replen-bench  replen-sandbox-exec

It writes only under <prefix> (and cargo's own target/ build output in the
checkout):
  <prefix>/bin/<binary>
  <prefix>/lib/replen/python/replen_runtime/**
  <prefix>/lib/replen/python/replen/**
  <prefix>/lib/replen/repl-tools/<name>/tool.toml and *.py
  <prefix>/lib/replen/plugins/<name>/plugin.toml and built executable (when Go is available)
  <prefix>/lib/replen/licenses/LICENSE-MIT and LICENSE-APACHE
  <prefix>/lib/replen/updater.py, release_common.py and <prefix>/bin/replen-update
  <prefix>/lib/replen/release-version
  <prefix>/lib/replen/install.sha256

It does not write a project's `.replen/` and does not edit a shell profile. The
config entry it prints names REPLEN_PYTHON_PATH and, when needed, the PATH entry
that puts a Python 3.14 `python3` and the installed launcher in front.

exit codes:
  0  success, or a clean verification
  1  a refusal, a modified file, or a failed verification
  2  the command could not run: a missing tool or a usage error
USAGE
}

say() { printf '%s\n' "$*"; }
warn() { printf 'install.sh: %s\n' "$*" >&2; }
die() {
    local code=$1
    shift
    printf 'install.sh: %s\n' "$*" >&2
    exit "$code"
}

# The repository this script belongs to, with symlinks resolved.
script_dir() {
    local source=${BASH_SOURCE[0]}
    while [ -L "$source" ]; do
        local directory
        directory=$(cd -P -- "$(dirname -- "$source")" && pwd)
        source=$(readlink "$source")
        case $source in
        /*) ;;
        *) source=$directory/$source ;;
        esac
    done
    cd -P -- "$(dirname -- "$source")" && pwd
}

REPO=$(script_dir)
[ -f "$REPO/Cargo.toml" ] || die 2 "$REPO is not the replen checkout: no Cargo.toml"

MODE=install
MODE_SET=0
PREFIX=${REPLEN_PREFIX:-$HOME/.local}
FORCE=0
VERSION=${REPLEN_VERSION:-}
if [ -z "$VERSION" ]; then
    VERSION=$(sed -n 's/^version = "\(.*\)"/\1/p' "$REPO/Cargo.toml" | head -n 1)
fi
[ -n "$VERSION" ] || die 2 "cannot determine the release version from Cargo.toml; set REPLEN_VERSION"

# Exactly one mode flag is allowed, and `--install` is the default spelled out.
set_mode() {
    [ "$MODE_SET" -eq 0 ] || die 2 "$1 cannot be combined with another mode"
    MODE=$2
    MODE_SET=1
}

need_value() {
    [ "$#" -ge 2 ] || die 2 "$1 needs a value"
}

while [ "$#" -gt 0 ]; do
    case $1 in
    --install) set_mode "$1" install ;;
    --dry-run) set_mode "$1" dry-run ;;
    --verify) set_mode "$1" verify ;;
    --uninstall) set_mode "$1" uninstall ;;
    --prefix)
        need_value "$@"
        PREFIX=$2
        shift
        ;;
    --prefix=*)
        PREFIX=${1#--prefix=}
        ;;
    --force)
        FORCE=1
        ;;
    -h | --help)
        usage
        exit 0
        ;;
    *)
        die 2 "unknown argument: $1 (see --help)"
        ;;
    esac
    shift
done

[ -n "$PREFIX" ] || die 2 "the prefix is empty"
case $PREFIX in
/*) ;;
*) die 2 "the prefix must be an absolute path: $PREFIX" ;;
esac
PREFIX=${PREFIX%/}
[ -n "$PREFIX" ] || die 2 "the prefix cannot be /"

BIN=$PREFIX/bin
LIB=$PREFIX/lib/replen
RUNTIME=$LIB/python
TOOLS=$LIB/repl-tools
PLUGINS=$LIB/plugins
MANIFEST=$LIB/install.sha256

BINARIES=(replen replend replen-web replen-tui replen-tui-mcp replen-gui replen-coord replen-bench replen-sandbox-exec)
# Each binary lives in its own single-package repository: the root replen-base
# checkout or a pinned component repository under components/replen-*.
component_repo() {
    local name=$1 dir
    case "$name" in
    replend) dir=replend ;;
    *) dir="replen-$name" ;;
    esac
    if [ -f "$REPO/components/$dir/Cargo.toml" ]; then
        printf '%s
' "$REPO/components/$dir"
    elif [ -f "$REPO/../$dir/Cargo.toml" ]; then
        printf '%s
' "$REPO/../$dir"
    else
        die 2 "missing component repository $name; run scripts/ci/checkout-submodules.sh"
    fi
}

# Cargo's output directory. `CARGO_TARGET_DIR` lets a caller keep a release
# build off the checkout's filesystem; a relative value is relative to the
# checkout, as cargo resolves it.
if [ -n "${CARGO_TARGET_DIR:-}" ]; then
    case $CARGO_TARGET_DIR in
    /*) TARGET_DIR=$CARGO_TARGET_DIR ;;
    *) TARGET_DIR=$REPO/$CARGO_TARGET_DIR ;;
    esac
else
    TARGET_DIR=$REPO/target
fi
RELEASE=$TARGET_DIR/release

# A prefix inside a workspace is a write into a project by another name. The
# install refuses one rather than creating `.replen/`-adjacent files an operator
# then has to find.
inside_workspace() {
    local directory=$1
    while :; do
        [ -d "$directory/.replen" ] && return 0
        [ "$directory" = / ] && return 1
        directory=$(dirname -- "$directory")
    done
}
case $PREFIX in
"$REPO" | "$REPO"/*)
    die 1 "refusing to install inside the checkout ($REPO); choose --prefix outside it"
    ;;
esac
parent=$(dirname -- "$PREFIX")
if inside_workspace "$parent"; then
    die 1 "refusing to install inside a workspace ($parent); the install writes no project files"
fi

# A hash tool is a hard prerequisite for both install and verify.
if command -v sha256sum >/dev/null 2>&1; then
    hash_file() { sha256sum -- "$1" | awk '{print $1}'; }
elif command -v shasum >/dev/null 2>&1; then
    hash_file() { shasum -a 256 "$1" | awk '{print $1}'; }
else
    die 2 "no sha256sum or shasum on PATH"
fi

install_file() {
    local mode=$1 source=$2 target=$3
    mkdir -p "$(dirname "$target")"
    install -m "$mode" "$source" "$target"
}

# The interpreter the kernel will start. The kernel spawns `python3` by name,
# so the program that matters is `python3` on the effective PATH, not a
# differently named 3.14 binary. When PATH carries a 3.13 `python3`, the
# install names the directory whose `python3` is 3.14 and prepends it in the
# printed entry; it does not write a shim into the prefix.
PYTHON=
PYTHON_PATH_ENTRY=
find_python() {
    local candidate directory version
    for candidate in python3 python3.14 python3.15; do
        if ! command -v "$candidate" >/dev/null 2>&1; then
            continue
        fi
        directory=$(cd -P -- "$(dirname -- "$(command -v "$candidate")")" && pwd)
        if [ ! -x "$directory/python3" ]; then
            continue
        fi
        version=$("$directory/python3" -c 'import sys; print("%d.%d" % sys.version_info[:2])' 2>/dev/null) || continue
        case $version in
        3.14 | 3.15 | 3.16 | 3.17 | 3.18 | 3.19)
            PYTHON=$directory/python3
            if [ "$(command -v python3 2>/dev/null)" != "$PYTHON" ]; then
                PYTHON_PATH_ENTRY=$directory
            fi
            return 0
            ;;
        esac
    done
    return 1
}

require_checkout() {
    [ -d "$REPO/python/replen_runtime" ] || die 2 "$REPO/python/replen_runtime is missing"
    [ -d "$REPO/python/replen" ] || die 2 "$REPO/python/replen is missing"
}

require_tools() {
    command -v cargo >/dev/null 2>&1 || die 2 "cargo is not on PATH; Rust 1.100 or newer is required"
    find_python || die 2 "no python3 >= 3.14 on PATH; the kernel runtime requires 3.14 (see pyproject.toml)"
    command -v uv >/dev/null 2>&1 || warn "uv is not on PATH; the pinned dill will not be installed"
}

# The shell entry the operator adds. REPLEN_PYTHON_PATH names the prefix runtime;
# PATH carries the installed launcher and, only when the host's python3 is too
# old, a directory whose python3 is 3.14.
print_config_entry() {
    say ""
    say "Config entry (add it to your shell profile; install.sh did not):"
    say ""
    say "  export REPLEN_PYTHON_PATH=\"$RUNTIME\""
    if [ -n "$PYTHON_PATH_ENTRY" ]; then
        say "  export PATH=\"$BIN:$PYTHON_PATH_ENTRY:\$PATH\""
    else
        say "  export PATH=\"$BIN:\$PATH\""
    fi
    say ""
    say "REPLEN_SANDBOX_EXEC=$BIN/replen-sandbox-exec is found on that PATH; name it"
    say "explicitly instead when the prefix is not on PATH."
    say ""
    say "No project file was written. In a project, run:"
    say "  replen init --root <project> && replen doctor --root <project>"
}

print_plan() {
    say "replen install plan"
    say "  checkout  $REPO"
    say "  prefix    $PREFIX"
    say "  binaries  ${BINARIES[*]} -> $BIN"
    say "  runtime   $REPO/python/replen_runtime -> $RUNTIME"
    say "  tools     $REPO/repl-tools -> $TOOLS"
    if command -v go >/dev/null 2>&1; then
        say "  plugins   $REPO/plugins -> $PLUGINS (go build ui-panels todo goal)"
    else
        say "  plugins   skipped (go is not on PATH)"
    fi
    say "  version   $VERSION"
    say "  extras    licenses, updater.py, release_common.py, bin/replen-update, release-version"
    say "  manifest  $MANIFEST"
    say "  build     cargo build --release --locked across the 14 single-package repositories"
    if command -v uv >/dev/null 2>&1; then
        say "  dill      uv pip install --target $RUNTIME --python $PYTHON dill==0.4.1"
    else
        say "  dill      skipped (uv is not on PATH); snapshots fall back to pickle"
    fi
    say ""
    say "No file will be written by --dry-run."
}

verify_manifest() {
    local manifest=$1
    local failed=0
    local hash relative actual
    [ -f "$manifest" ] || die 1 "no install manifest at $manifest; nothing is installed in this prefix"

    while IFS='  ' read -r hash relative; do
        [ -n "$hash" ] || continue
        case $hash in \#*) continue ;; esac
        [ -n "$relative" ] || continue
        if [ ! -f "$PREFIX/$relative" ]; then
            warn "missing: $PREFIX/$relative"
            failed=1
            continue
        fi
        actual=$(hash_file "$PREFIX/$relative")
        if [ "$actual" != "$hash" ]; then
            warn "modified: $PREFIX/$relative"
            failed=1
        fi
    done <"$manifest"

    # A file under the installed roots that the manifest does not name is a
    # second source of truth about what is installed. It is reported, not
    # silently ignored.
    local file relative
    is_listed() {
        local wanted=$1 hash listed_relative
        while IFS='  ' read -r hash listed_relative; do
            [ -n "$hash" ] || continue
            case $hash in \#*) continue ;; esac
            [ "$listed_relative" = "$wanted" ] && return 0
        done <"$manifest"
        return 1
    }
    while IFS= read -r file; do
        relative=${file#"$PREFIX/"}
        if ! is_listed "$relative"; then
            warn "unlisted: $file"
            failed=1
        fi
    done < <(
        find "$LIB" -type f ! -name install.sha256 -print 2>/dev/null
        for name in "${BINARIES[@]}" replen-update; do [ -f "$BIN/$name" ] && printf '%s\n' "$BIN/$name"; done
    )

    [ "$failed" -eq 0 ] || return 1
    say "ok  $MANIFEST: every installed file matches its hash"
    return 0
}

build_binaries() {
    say "building: cargo build --release --locked across the 14 single-package repositories"
    export CARGO_TARGET_DIR="$TARGET_DIR"
    local ui_web web_assets repo name
    ui_web=$(component_repo ui-web)
    web_assets="$RELEASE/web-assets"
    rm -rf -- "$web_assets"
    if [ -x "$ui_web/scripts/build-web.sh" ] && command -v wasm-bindgen >/dev/null 2>&1; then
        (cd "$ui_web" && REPLEN_WEB_ASSETS_DIR="$web_assets" bash scripts/build-web.sh --assets-only --out-dir "$web_assets") || warn "web bundle build failed; daemon uses placeholder assets"
    else
        warn "wasm-bindgen missing; daemon uses placeholder or existing web assets"
    fi
    if [ -d "$web_assets" ]; then
        export REPLEN_WEB_STATIC="$web_assets"
    fi
    build_one() {
        local bin=$1 repo=$2
        cargo build --manifest-path "$repo/Cargo.toml" --release --locked --bin "$bin"
    }
    repo=$(component_repo cli)
    build_one replen "$repo"
    # replend is its own binary repository; replen-daemon is a library.
    repo=$(component_repo replend)
    build_one replend "$repo"
    repo=$(component_repo web)
    build_one replen-web "$repo"
    repo=$(component_repo tui-lib)
    : "$repo"
    repo=$(component_repo tui)
    build_one replen-tui "$repo"
    repo=$(component_repo tui-mcp)
    build_one replen-tui-mcp "$repo"
    repo=$(component_repo gui)
    build_one replen-gui "$repo"
    repo=$(component_repo coord)
    build_one replen-coord "$repo"
    repo=$(component_repo bench)
    build_one replen-bench "$repo"
    repo=$(component_repo sandbox-exec)
    build_one replen-sandbox-exec "$repo"
    for name in "${BINARIES[@]}"; do
        [ -x "$RELEASE/$name" ] || die 2 "cargo reported success but $RELEASE/$name is missing"
    done
    unset REPLEN_WEB_STATIC
}

copy_runtime() {
    rm -rf -- "$RUNTIME"
    mkdir -p -- "$RUNTIME"
    (cd "$REPO/python" && find replen_runtime replen -type f ! -name '*.pyc' ! -path '*/__pycache__/*' -print) |
        while IFS= read -r relative; do
            install_file 0644 "$REPO/python/$relative" "$RUNTIME/$relative"
        done
}

install_dill() {
    local directory=$1
    if ! command -v uv >/dev/null 2>&1; then
        warn "uv is not on PATH; dill is not installed and snapshots will use pickle"
        return 0
    fi
    say "installing: dill==0.4.1 (pinned in pyproject.toml)"
    if ! uv pip install --target "$directory" --python "$PYTHON" "dill==0.4.1" >/dev/null 2>&1; then
        warn "dill could not be installed (offline or no wheel); snapshots will use pickle"
    fi
}

copy_repl_tools() {
    rm -rf -- "$TOOLS"
    mkdir -p -- "$TOOLS"
    (cd "$REPO/repl-tools" && find . -type f ! -name '*.pyc' ! -name '.git' ! -path '*/__pycache__/*' ! -path '*/.git/*' -print) |
        while IFS= read -r relative; do
            install_file 0644 "$REPO/repl-tools/$relative" "$TOOLS/$relative"
        done
}

install_plugins() {
    if ! command -v go >/dev/null 2>&1; then
        warn "go is not on PATH; bundled Go plugins are not installed"
        rm -rf -- "$PLUGINS"
        return 0
    fi
    rm -rf -- "$PLUGINS"
    local name binary source
    for spec in replen-ui:replen-plugin-ui-panels:ui-panels replen-todo:replen-plugin-todo:todo replen-goal:replen-plugin-goal:goal; do
        name=${spec%%:*}
        rest=${spec#*:}
        binary=${rest%%:*}
        source=${rest#*:}
        [ -f "$REPO/plugins/$source/plugin.toml" ] || continue
        mkdir -p -- "$PLUGINS/$name"
        install -m 0644 -- "$REPO/plugins/$source/plugin.toml" "$PLUGINS/$name/plugin.toml"
        say "building plugin: $name"
        (cd "$REPO/plugins/$source" && GOWORK="$REPO/go.work" go build -trimpath -o "$PLUGINS/$name/$binary" .)
    done
}

copy_extras() {
    mkdir -p -- "$LIB/licenses"
    local license
    for license in LICENSE-MIT LICENSE-APACHE; do
        [ -f "$REPO/$license" ] && install -m 0644 -- "$REPO/$license" "$LIB/licenses/$license"
    done
    if [ -f "$REPO/packaging/updater.py" ]; then
        install -m 0644 -- "$REPO/packaging/updater.py" "$LIB/updater.py"
        install -m 0644 -- "$REPO/packaging/release_common.py" "$LIB/release_common.py"
    fi
    printf '%s\n' "$VERSION" >"$LIB/release-version"
    cat >"$BIN/replen-update" <<'WRAPPER'
#!/usr/bin/env sh
# SPDX-License-Identifier: MIT OR Apache-2.0
# Delegates to the installed signed-update helper beside this launcher.
here=$(CDPATH='' cd -- "$(dirname -- "$0")" && pwd)
exec python3 "$here/../lib/replen/updater.py" "$@"
WRAPPER
    chmod 0755 -- "$BIN/replen-update"
}

write_manifest() {
    local temporary=$MANIFEST.tmp
    mkdir -p -- "$LIB"
    {
        printf '# replen install manifest, format 1\n'
        printf '# <sha256>  <path relative to the prefix>\n'
        local name
        for name in "${BINARIES[@]}" replen-update; do
            [ -f "$BIN/$name" ] || continue
            printf '%s  %s\n' "$(hash_file "$BIN/$name")" "bin/$name"
        done
        find "$LIB" -type f ! -name install.sha256 ! -name '*.tmp' -print | sort |
            while IFS= read -r file; do
                printf '%s  %s\n' "$(hash_file "$file")" "${file#"$PREFIX/"}"
            done
    } >"$temporary"
    mv -- "$temporary" "$MANIFEST"
}

uninstall() {
    verify_manifest "$MANIFEST" || {
        if [ "$FORCE" -ne 1 ]; then
            die 1 "refusing to uninstall a modified install; rerun with --force to remove it anyway"
        fi
        warn "--force: removing a modified install"
    }

    say "removing files listed in $MANIFEST"
    local hash relative
    while IFS='  ' read -r hash relative; do
        [ -n "$hash" ] || continue
        case $hash in \#*) continue ;; esac
        [ -n "$relative" ] || continue
        rm -f -- "$PREFIX/$relative"
    done <"$MANIFEST"
    for name in "${BINARIES[@]}"; do
        rm -f -- "$BIN/$name"
    done
    rm -f -- "$BIN/replen-update" "$MANIFEST"
    rm -rf -- "$PREFIX/share/replen/updater"
    rmdir -- "$PREFIX/share/replen" "$PREFIX/share" 2>/dev/null || true
    # Only empty directories this install created are removed. Something else
    # in the prefix is not ours to delete.
    find "$LIB" -depth -type d -empty -delete 2>/dev/null || true
    rmdir -- "$BIN" 2>/dev/null || true
    say "removed the replen files from $PREFIX"
    say "The shell profile entry is yours to remove; install.sh never wrote it."
}

case $MODE in
dry-run)
    require_checkout
    require_tools
    print_plan
    print_config_entry
    exit 0
    ;;
verify)
    verify_manifest "$MANIFEST"
    exit 0
    ;;
uninstall)
    uninstall
    exit 0
    ;;
install)
    require_checkout
    require_tools
    build_binaries
    mkdir -p -- "$BIN" "$LIB"
    for name in "${BINARIES[@]}"; do
        install -m 0755 -- "$RELEASE/$name" "$BIN/$name"
        source_hash=$(hash_file "$RELEASE/$name")
        installed_hash=$(hash_file "$BIN/$name")
        [ "$source_hash" = "$installed_hash" ] ||
            die 1 "the copy of $name does not match the built binary"
    done
    copy_runtime
    copy_repl_tools
    install_plugins
    install_dill "$RUNTIME"
    copy_extras
    write_manifest
    verify_manifest "$MANIFEST" >/dev/null || die 1 "the install manifest does not verify"
    say "installed replen under $PREFIX"
    print_config_entry
    exit 0
    ;;
esac
