#!/usr/bin/env bash
# SPDX-License-Identifier: MIT OR Apache-2.0
# One-line bootstrap installer for a signed Replen release.
#
# Example:
#   curl -fsSL https://raw.githubusercontent.com/replen-harness/replen-base/main/packaging/bootstrap-release.sh \
#     | bash -s -- --base-url https://releases.example/replen/v0.2.0 \
#         --public-key /secure/replen-release-pub.pem
#
# The updater helper is fetched over HTTPS from the pinned script base URL
# unless it exists beside this script (local checkout or local release smoke).
# The release itself is verified against the owner-pinned Ed25519 public key,
# checksums, CycloneDX SBOM and SLSA provenance before any file is installed.
set -euo pipefail

say() { printf 'bootstrap-release: %s\n' "$*"; }
die() {
    local code=$1
    shift
    printf 'bootstrap-release: %s\n' "$*" >&2
    exit "$code"
}

SCRIPT_DIR=
if [ -n "${BASH_SOURCE[0]:-}" ] && [ -f "${BASH_SOURCE[0]}" ]; then
    SCRIPT_DIR=$(CDPATH='' cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)
fi

PREFIX=${REPLEN_PREFIX:-$HOME/.local}
RELEASE_DIR=
BASE_URL=
PUBLIC_KEY=${REPLEN_RELEASE_PUBKEY:-}
TARGET=
SCRIPT_BASE_URL=${REPLEN_SCRIPT_BASE_URL:-}
SCRIPT_TAG=${REPLEN_RELEASE_TAG:-main}

usage() {
    cat <<'USAGE'
usage: bootstrap-release.sh [options]

One-line install/update bootstrap for a signed Replen release.

  --release-dir <dir>    local signed release directory (no network)
  --base-url <https://>  signed release channel base URL
  --public-key <file>    owner-pinned Ed25519 public key (or REPLEN_RELEASE_PUBKEY)
  --prefix <dir>         install prefix (default: $REPLEN_PREFIX or ~/.local)
  --target <target>      artifact target (default: this host, e.g. linux-x86_64)
  --script-base-url <url> HTTPS base URL holding updater.py and release_common.py
  --script-tag <ref>     GitHub ref for the default script base URL (default: main)
  -h, --help             this text

Install proxy variables (HTTPS_PROXY, HTTP_PROXY, NO_PROXY) are honored by curl.
USAGE
}

while [ "$#" -gt 0 ]; do
    case $1 in
    --release-dir)
        [ "$#" -ge 2 ] || die 2 "--release-dir needs a value"
        RELEASE_DIR=$2
        shift
        ;;
    --release-dir=*) RELEASE_DIR=${1#--release-dir=} ;;
    --base-url)
        [ "$#" -ge 2 ] || die 2 "--base-url needs a value"
        BASE_URL=$2
        shift
        ;;
    --base-url=*) BASE_URL=${1#--base-url=} ;;
    --public-key)
        [ "$#" -ge 2 ] || die 2 "--public-key needs a value"
        PUBLIC_KEY=$2
        shift
        ;;
    --public-key=*) PUBLIC_KEY=${1#--public-key=} ;;
    --prefix)
        [ "$#" -ge 2 ] || die 2 "--prefix needs a value"
        PREFIX=$2
        shift
        ;;
    --prefix=*) PREFIX=${1#--prefix=} ;;
    --target)
        [ "$#" -ge 2 ] || die 2 "--target needs a value"
        TARGET=$2
        shift
        ;;
    --target=*) TARGET=${1#--target=} ;;
    --script-base-url)
        [ "$#" -ge 2 ] || die 2 "--script-base-url needs a value"
        SCRIPT_BASE_URL=$2
        shift
        ;;
    --script-base-url=*) SCRIPT_BASE_URL=${1#--script-base-url=} ;;
    --script-tag)
        [ "$#" -ge 2 ] || die 2 "--script-tag needs a value"
        SCRIPT_TAG=$2
        shift
        ;;
    --script-tag=*) SCRIPT_TAG=${1#--script-tag=} ;;
    -h | --help)
        usage
        exit 0
        ;;
    *) die 2 "unknown argument: $1" ;;
    esac
    shift
done

[ -n "$PUBLIC_KEY" ] || die 2 "--public-key or REPLEN_RELEASE_PUBKEY is required"
[ -f "$PUBLIC_KEY" ] || die 2 "public key file not found: $PUBLIC_KEY"
if [ -z "$RELEASE_DIR" ] && [ -z "$BASE_URL" ]; then
    die 2 "--release-dir or --base-url is required"
fi
if [ -n "$RELEASE_DIR" ] && [ -n "$BASE_URL" ]; then
    die 2 "--release-dir and --base-url cannot be combined"
fi
if [ -n "$BASE_URL" ]; then
    case "$BASE_URL" in
    https://*) ;;
    *) die 2 "--base-url must use https://" ;;
    esac
fi

SCRATCH=
cleanup() {
    if [ -n "$SCRATCH" ] && [ -d "$SCRATCH" ]; then
        rm -rf -- "$SCRATCH"
    fi
}
trap cleanup EXIT

UPDATER=
if [ -n "$SCRIPT_DIR" ] && [ -f "$SCRIPT_DIR/updater.py" ] && [ -f "$SCRIPT_DIR/release_common.py" ]; then
    UPDATER="$SCRIPT_DIR/updater.py"
else
    command -v curl >/dev/null 2>&1 || die 2 "curl is required for the remote bootstrap"
    command -v python3 >/dev/null 2>&1 || die 2 "python3 is required"
    if [ -z "$SCRIPT_BASE_URL" ]; then
        SCRIPT_BASE_URL="https://raw.githubusercontent.com/replen-harness/replen-base/${SCRIPT_TAG}/packaging"
    fi
    case "$SCRIPT_BASE_URL" in
    https://*) ;;
    *) die 2 "--script-base-url must use https://" ;;
    esac
    SCRATCH=$(mktemp -d "${TMPDIR:-/tmp}/replen-bootstrap-XXXXXX") || die 2 "cannot create scratch directory"
    chmod 0700 "$SCRATCH"
    for file in updater.py release_common.py; do
        curl --proto '=https' --tlsv1.2 -fsSL "$SCRIPT_BASE_URL/$file" -o "$SCRATCH/$file" ||
            die 2 "cannot fetch $file from $SCRIPT_BASE_URL"
    done
    UPDATER="$SCRATCH/updater.py"
fi

command -v python3 >/dev/null 2>&1 || die 2 "python3 is required"
args=(install --prefix "$PREFIX" --public-key "$PUBLIC_KEY")
if [ -n "$RELEASE_DIR" ]; then
    args+=(--release-dir "$RELEASE_DIR")
else
    args+=(--base-url "$BASE_URL")
fi
if [ -n "$TARGET" ]; then
    args+=(--target "$TARGET")
fi
python3 "$UPDATER" "${args[@]}"
say "installed into $PREFIX"
