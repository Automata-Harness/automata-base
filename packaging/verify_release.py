#!/usr/bin/env python3
# SPDX-License-Identifier: MIT OR Apache-2.0
"""Verify a signed release directory: signature, checksums, SBOM and provenance.

Exit codes: 0 verified, 1 tampered/invalid or publication gate refused, 2 the
verification could not run (missing tool, missing key or release directory).
"""

from __future__ import annotations

import argparse
import json
import pathlib
import sys

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent))
import release_common as common  # noqa: E402


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--release-dir", required=True)
    parser.add_argument("--public-key", required=True)
    parser.add_argument(
        "--metadata-only",
        action="store_true",
        help="verify signature and release.json without hashing artifacts",
    )
    parser.add_argument(
        "--allow-dry-run",
        action="store_true",
        help="accept a dry-run release index (never true for published releases)",
    )
    parser.add_argument(
        "--require-target",
        action="append",
        default=[],
        help="require an artifact for this target (repeatable)",
    )
    parser.add_argument("--json", action="store_true")
    args = parser.parse_args(argv)
    release_dir = pathlib.Path(args.release_dir).resolve()
    public_key = pathlib.Path(args.public_key).resolve()
    try:
        if not public_key.is_file():
            raise common.ReleaseError(f"public key not found: {public_key}", 2)
        release = common.verify_release(
            release_dir, public_key, metadata_only=args.metadata_only
        )
        if release.get("dry_run") and not args.allow_dry_run:
            raise common.ReleaseError(
                "release index is marked dry_run; pass --allow-dry-run only for dry-run evidence"
            )
        for target in args.require_target:
            common.find_artifact(release, target)
        summary = {
            "tag": release.get("tag"),
            "version": release.get("version"),
            "commit": release.get("commit"),
            "dry_run": bool(release.get("dry_run")),
            "key_id": release.get("signing", {}).get("key_id"),
            "targets": sorted(release.get("artifacts", {})),
            "artifacts": {
                target: {
                    "file": entry.get("file"),
                    "sha256": entry.get("sha256"),
                    "sbom": entry.get("sbom"),
                    "provenance": entry.get("provenance"),
                    **({"deb": entry["deb"]} if "deb" in entry else {}),
                }
                for target, entry in sorted(release.get("artifacts", {}).items())
            },
        }
    except common.ReleaseError as error:
        print(f"verify-release: {error}", file=sys.stderr)
        return error.code
    if args.json:
        print(json.dumps(summary, sort_keys=True))
    else:
        print(
            f"verify-release: {summary['tag']} ({summary['version']}) "
            f"commit {summary['commit']} signed by {summary['key_id']}"
        )
        for target, entry in summary["artifacts"].items():
            print(f"  {target}: {entry['file']} sha256={entry['sha256']}")
            print(f"    sbom={entry['sbom']} provenance={entry['provenance']}")
            if "deb" in entry:
                print(f"    deb={entry['deb']['file']} sha256={entry['deb']['sha256']}")
        print("verify-release: signature, checksums, SBOM and provenance verified")
    return 0


if __name__ == "__main__":
    sys.exit(main())
