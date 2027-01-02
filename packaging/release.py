#!/usr/bin/env python3
# SPDX-License-Identifier: MIT OR Apache-2.0
"""Build a deterministic, signed Replen release directory.

Examples:
  python3 packaging/release.py build --tag v0.1.0 --dry-run --ephemeral-key
  python3 packaging/release.py build --tag v0.1.0 --target linux-x86_64 \
      --signing-key /secure/release-ed25519.pem --out-dir dist
  python3 packaging/release.py assemble --tag v0.1.0 --fragments-dir fragments \
      --signing-key /secure/release-ed25519.pem --out-dir dist
"""

from __future__ import annotations

import argparse
import gzip
import json
import os
import pathlib
import shutil
import subprocess
import sys
import tempfile

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent))
import release_common as common  # noqa: E402

REPO = pathlib.Path(__file__).resolve().parents[1]


def derive_version(tag: str) -> str:
    if not tag.startswith("v") or len(tag) < 2:
        raise common.ReleaseError(f"release tags must start with v: {tag!r}")
    version = tag[1:]
    parts = version.split(".")
    if len(parts) != 3 or not all(part.isdigit() for part in parts):
        raise common.ReleaseError(f"release tag must be vMAJOR.MINOR.PATCH: {tag!r}")
    return version


def run_install(prefix: pathlib.Path, version: str) -> None:
    env = dict(os.environ)
    env["REPLEN_VERSION"] = version
    result = subprocess.run(
        ["bash", str(REPO / "install.sh"), "--install", "--prefix", str(prefix)],
        cwd=REPO,
        env=env,
        check=False,
    )
    if result.returncode != 0:
        raise common.ReleaseError(
            f"install.sh failed with exit code {result.returncode}"
        )


def copy_prefix(source: pathlib.Path, destination: pathlib.Path) -> None:
    if not source.is_dir():
        raise common.ReleaseError(f"--from-prefix is not a directory: {source}", 2)
    shutil.copytree(source, destination, symlinks=False)


def build_deb(
    prefix: pathlib.Path,
    version: str,
    target: str,
    tag: str,
    out_dir: pathlib.Path,
    epoch: int,
) -> pathlib.Path | None:
    arch = common.TARGET_DEB_ARCH.get(target)
    dpkg = shutil.which("dpkg-deb")
    if arch is None or dpkg is None:
        return None
    stem = f"replen_{version}_{arch}"
    with tempfile.TemporaryDirectory(prefix="replen-deb-") as tmp:
        root = pathlib.Path(tmp) / "pkg"
        (root / "DEBIAN").mkdir(parents=True)
        (root / "usr" / "bin").mkdir(parents=True)
        (root / "usr" / "lib").mkdir(parents=True)
        for binary in sorted((prefix / "bin").iterdir()):
            if binary.is_file():
                shutil.copy2(binary, root / "usr" / "bin" / binary.name)
        shutil.copytree(prefix / "lib" / "replen", root / "usr" / "lib" / "replen")
        # The installed wrapper resolves ../lib/replen relative to /usr/bin.
        describable = "replen production runtime for Linux"
        control = (
            f"Package: replen\n"
            f"Version: {version}\n"
            f"Section: utils\n"
            f"Priority: optional\n"
            f"Architecture: {arch}\n"
            f"Maintainer: Replen Maintainers <maintainers@replen.invalid>\n"
            f"Installed-Size: {sum(p.stat().st_size for p in root.rglob('*') if p.is_file()) // 1024}\n"
            f"Depends: python3 (>= 3.14)\n"
            f"Description: {describable}\n"
            f" Built from {tag} with locked toolchains; includes runtime, bundled\n"
            f" REPL-Tools, Go plugins, licenses and an update receipt.\n"
        )
        (root / "DEBIAN" / "control").write_text(control, encoding="utf-8")
        (root / "DEBIAN" / "conffiles").write_text("", encoding="utf-8")
        (root / "DEBIAN" / "md5sums").write_text("", encoding="utf-8")
        output = out_dir / f"{stem}.deb"
        env = dict(os.environ)
        env["SOURCE_DATE_EPOCH"] = str(epoch)
        result = subprocess.run(
            [
                dpkg,
                "--root-owner-group",
                "-Zgzip",
                "--build",
                str(root),
                str(output),
            ],
            env=env,
            capture_output=True,
            text=True,
            check=False,
        )
        if result.returncode != 0:
            raise common.ReleaseError(f"dpkg-deb failed: {result.stderr.strip()}")
        return output


def sign_and_index(
    out_dir: pathlib.Path,
    release: dict,
    signing_key: pathlib.Path | None,
    ephemeral_key: bool,
) -> pathlib.Path:
    out_dir.mkdir(parents=True, exist_ok=True)
    public_key: pathlib.Path
    with tempfile.TemporaryDirectory(prefix="replen-sign-") as tmp:
        temp = pathlib.Path(tmp)
        if ephemeral_key:
            private = temp / "ephemeral-key.pem"
            public = temp / "ephemeral-pub.pem"
            gen = subprocess.run(
                ["openssl", "genpkey", "-algorithm", "ED25519", "-out", str(private)],
                capture_output=True,
                text=True,
                check=False,
            )
            if gen.returncode != 0:
                raise common.ReleaseError(
                    f"openssl key generation failed: {gen.stderr.strip()}"
                )
            pub = subprocess.run(
                [
                    "openssl",
                    "pkey",
                    "-in",
                    str(private),
                    "-pubout",
                    "-out",
                    str(public),
                ],
                capture_output=True,
                text=True,
                check=False,
            )
            if pub.returncode != 0:
                raise common.ReleaseError(
                    f"openssl public key failed: {pub.stderr.strip()}"
                )
            signing_key = private
            public_key = public
            shutil.copy2(public, out_dir / "release-pubkey.pem")
        else:
            if signing_key is None or not signing_key.is_file():
                raise common.ReleaseError(
                    "a release requires --signing-key or --ephemeral-key (dry-run only)"
                )
            public = temp / "release-pub.pem"
            pub = subprocess.run(
                [
                    "openssl",
                    "pkey",
                    "-in",
                    str(signing_key),
                    "-pubout",
                    "-out",
                    str(public),
                ],
                capture_output=True,
                text=True,
                check=False,
            )
            if pub.returncode != 0:
                raise common.ReleaseError(
                    f"openssl public key failed: {pub.stderr.strip()}"
                )
            public_key = public
        release["signing"] = {
            "algorithm": common.SIGNATURE_ALGORITHM,
            "key_id": common.public_key_id(public_key),
            "mode": "ephemeral-dry-run"
            if ephemeral_key
            else ("dry-run" if release.get("dry_run") else "release-key"),
        }
        release["schema"] = common.SCHEMA
        release_path = out_dir / "release.json"
        release_path.write_bytes(common.canonical_json(release))
        names = sorted(
            path.name
            for path in out_dir.iterdir()
            if path.is_file()
            and path.name not in {"SHA256SUMS", "SHA256SUMS.sig", "release-pubkey.pem"}
        )
        lines = [f"{common.sha256_file(out_dir / name)}  {name}" for name in names]
        checksums = out_dir / "SHA256SUMS"
        checksums.write_text("\n".join(lines) + "\n", encoding="utf-8")
        common.sign_checksums(checksums, signing_key, out_dir / "SHA256SUMS.sig")
        common.verify_release(out_dir, public_key)
        return public_key


def build(args: argparse.Namespace) -> int:
    tag = args.tag
    version = args.version or derive_version(tag)
    target = args.target or common.current_target()
    if target not in common.TARGET_TRIPLES:
        raise common.ReleaseError(f"unknown release target: {target}", 2)
    out_dir = pathlib.Path(args.out_dir).resolve()
    out_dir.mkdir(parents=True, exist_ok=True)
    epoch = int(args.epoch) if args.epoch else common.epoch_from_commit(REPO)
    with tempfile.TemporaryDirectory(prefix="replen-release-stage-") as tmp:
        stage = pathlib.Path(tmp) / "prefix"
        if args.from_prefix:
            copy_prefix(pathlib.Path(args.from_prefix).resolve(), stage)
        else:
            stage.mkdir(parents=True)
            run_install(stage, version)
        stage_entries = common.verify_layout(stage, require_release_version=version)
        if "bin/replen" not in stage_entries:
            raise common.ReleaseError("staged release prefix has no bin/replen")
        name = f"replen-{tag}-{target}.tar.gz"
        artifact = out_dir / name
        common.make_tar_gz(stage, artifact, epoch)
        sbom = common.generate_sbom(REPO, stage, tag, version, target, epoch)
        sbom_file = out_dir / f"replen-{tag}-{target}.cdx.json"
        sbom_file.write_bytes(common.canonical_json(sbom))
        deb = (
            None
            if args.no_deb
            else build_deb(stage, version, target, tag, out_dir, epoch)
        )
    subjects = [artifact] + ([deb] if deb is not None else [])
    provenance = common.generate_provenance(
        REPO,
        tag,
        version,
        target,
        epoch,
        subjects,
        sbom_file,
        builder_id=os.environ.get(
            "REPLEN_RELEASE_BUILDER",
            "https://github.com/replen-harness/replen/.github/workflows/release.yml",
        ),
        invocation_id=os.environ.get("REPLEN_RELEASE_INVOCATION", "local-dry-run"),
    )
    provenance_file = out_dir / f"replen-{tag}-{target}.provenance.json"
    provenance_file.write_bytes(common.canonical_json(provenance))
    entry = {
        "file": artifact.name,
        "sha256": common.sha256_file(artifact),
        "size": artifact.stat().st_size,
        "sbom": sbom_file.name,
        "provenance": provenance_file.name,
    }
    if deb is not None:
        entry["deb"] = {
            "file": deb.name,
            "sha256": common.sha256_file(deb),
            "size": deb.stat().st_size,
        }
    commit = common.git_value(REPO, "rev-parse", "HEAD")
    release = {
        "schema": common.SCHEMA,
        "tag": tag,
        "version": version,
        "commit": commit,
        "created": common.iso_timestamp(epoch),
        "source_date_epoch": epoch,
        "dry_run": bool(args.dry_run),
        "artifacts": {target: entry},
    }
    if args.fragment_only:
        fragment = {
            "tag": tag,
            "version": version,
            "commit": commit,
            "created": release["created"],
            "source_date_epoch": epoch,
            "dry_run": bool(args.dry_run),
            "target": target,
            "entry": entry,
        }
        (out_dir / "build.json").write_bytes(common.canonical_json(fragment))
        print(f"release: built fragment {target} in {out_dir}")
        return 0
    public_key = sign_and_index(
        out_dir,
        release,
        pathlib.Path(args.signing_key).resolve() if args.signing_key else None,
        bool(args.ephemeral_key),
    )
    print(
        f"release: built {len(list(out_dir.iterdir()))} files for {tag} ({target}) in {out_dir}"
    )
    print(f"release: verified with public key {public_key}")
    return 0


def assemble(args: argparse.Namespace) -> int:
    fragments = pathlib.Path(args.fragments_dir).resolve()
    out_dir = pathlib.Path(args.out_dir).resolve()
    out_dir.mkdir(parents=True, exist_ok=True)
    files = sorted(fragments.rglob("build.json"))
    if not files:
        raise common.ReleaseError(f"no build.json fragments under {fragments}")
    artifacts: dict = {}
    base: dict | None = None
    for build_json in files:
        fragment = json.loads(build_json.read_text(encoding="utf-8"))
        if fragment.get("tag") != args.tag:
            raise common.ReleaseError(
                f"fragment tag {fragment.get('tag')!r} does not match {args.tag!r}"
            )
        target = fragment.get("target")
        if not isinstance(target, str) or target in artifacts:
            raise common.ReleaseError(
                f"invalid or duplicate fragment target: {target!r}"
            )
        directory = build_json.parent
        entry = fragment["entry"]
        names = [entry["file"], entry["sbom"], entry["provenance"]]
        if "deb" in entry:
            names.append(entry["deb"]["file"])
        for name in names:
            source = directory / name
            if not source.is_file():
                raise common.ReleaseError(f"fragment {target} is missing {name}")
            destination = out_dir / name
            if destination.exists():
                raise common.ReleaseError(f"duplicate release asset name: {name}")
            shutil.copy2(source, destination)
        if common.sha256_file(out_dir / entry["file"]) != entry["sha256"]:
            raise common.ReleaseError(
                f"fragment artifact checksum mismatch for {target}"
            )
        artifacts[target] = entry
        if base is None:
            base = fragment
        elif (
            base["version"] != fragment["version"]
            or base["commit"] != fragment["commit"]
            or base["created"] != fragment["created"]
        ):
            raise common.ReleaseError(f"fragment metadata disagreement for {target}")
    assert base is not None
    release = {
        "schema": common.SCHEMA,
        "tag": args.tag,
        "version": base["version"],
        "commit": base["commit"],
        "created": base["created"],
        "source_date_epoch": base["source_date_epoch"],
        "dry_run": bool(args.dry_run or base.get("dry_run")),
        "artifacts": artifacts,
    }
    public_key = sign_and_index(
        out_dir,
        release,
        pathlib.Path(args.signing_key).resolve() if args.signing_key else None,
        bool(args.ephemeral_key),
    )
    print(f"release: assembled {len(artifacts)} target(s) for {args.tag} in {out_dir}")
    print(f"release: verified with public key {public_key}")
    return 0


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    subparsers = parser.add_subparsers(dest="command", required=True)
    build_parser = subparsers.add_parser("build", help="build one target release")
    build_parser.add_argument("--tag", required=True)
    build_parser.add_argument("--version")
    build_parser.add_argument("--target")
    build_parser.add_argument("--out-dir", default=str(REPO / "dist"))
    build_parser.add_argument("--signing-key")
    build_parser.add_argument("--ephemeral-key", action="store_true")
    build_parser.add_argument("--dry-run", action="store_true")
    build_parser.add_argument("--fragment-only", action="store_true")
    build_parser.add_argument("--from-prefix")
    build_parser.add_argument("--no-deb", action="store_true")
    build_parser.add_argument("--epoch")
    assemble_parser = subparsers.add_parser("assemble", help="combine target fragments")
    assemble_parser.add_argument("--tag", required=True)
    assemble_parser.add_argument("--fragments-dir", required=True)
    assemble_parser.add_argument("--out-dir", default=str(REPO / "dist"))
    assemble_parser.add_argument("--signing-key")
    assemble_parser.add_argument("--ephemeral-key", action="store_true")
    assemble_parser.add_argument("--dry-run", action="store_true")
    args = parser.parse_args(argv)
    try:
        if args.command == "build":
            return build(args)
        return assemble(args)
    except common.ReleaseError as error:
        print(f"release: {error}", file=sys.stderr)
        return error.code


if __name__ == "__main__":
    sys.exit(main())
