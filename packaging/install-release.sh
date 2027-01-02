#!/usr/bin/env bash
# SPDX-License-Identifier: MIT OR Apache-2.0
# One-command shell installer for a signed Replen release directory or channel.
#
# It verifies the pinned Ed25519 signature over SHA256SUMS, verifies the
# artifact digest, CycloneDX SBOM and SLSA provenance, verifies the extracted
# install manifest, and installs atomically into a fresh prefix.
set -euo pipefail

say() { printf 'install-release: %s\n' "$*"; }
die() {
    local code=$1
    shift
    printf 'install-release: %s\n' "$*" >&2
    exit "$code"
}

SCRIPT_DIR=$(CDPATH='' cd -- "$(dirname -- "$0")" && pwd)
UPDATER="$SCRIPT_DIR/updater.py"
[ -f "$UPDATER" ] || die 2 "updater.py was not found beside $0"

PREFIX=${REPLEN_PREFIX:-$HOME/.local}
RELEASE_DIR=
BASE_URL=
PUBLIC_KEY=${REPLEN_RELEASE_PUBKEY:-}
TARGET=
while [ "$#" -gt 0 ]; do
    case $1 in
    --prefix)
        [ "$#" -ge 2 ] || die 2 "--prefix needs a value"
        PREFIX=$2
        shift
        ;;
    --prefix=*) PREFIX=${1#--prefix=} ;;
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
    --target)
        [ "$#" -ge 2 ] || die 2 "--target needs a value"
        TARGET=$2
        shift
        ;;
    --target=*) TARGET=${1#--target=} ;;
    -h | --help)
        cat <<'USAGE'
usage: packaging/install-release.sh [options]

Install a signed release into a fresh prefix (default: ~/.local).

  --release-dir <dir>    local release directory with SHA256SUMS + signature
  --base-url <https://>  signed release channel base URL
  --public-key <file>    pinned Ed25519 public key (or REPLEN_RELEASE_PUBKEY)
  --prefix <dir>         fresh install prefix (default: $REPLEN_PREFIX or ~/.local)
  --target <target>      artifact target (default: this host, e.g. linux-x86_64)

Use <prefix>/bin/replen-update check --release-dir <dir> --public-key <key>
to check for an update, replen-update update ... to install it, and
replen-update rollback to restore the previous version.
USAGE
        exit 0
        ;;
    *) die 2 "unknown argument: $1" ;;
    esac
    shift
done

[ -n "$PUBLIC_KEY" ] || die 2 "--public-key or REPLEN_RELEASE_PUBKEY is required"
if [ -z "$RELEASE_DIR" ] && [ -z "$BASE_URL" ]; then
    die 2 "--release-dir or --base-url is required"
fi
if [ -n "$RELEASE_DIR" ] && [ -n "$BASE_URL" ]; then
    die 2 "--release-dir and --base-url cannot be combined"
fi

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
