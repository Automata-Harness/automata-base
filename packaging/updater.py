#!/usr/bin/env python3
# SPDX-License-Identifier: MIT OR Apache-2.0
"""Signed replen release installer, updater and rollback keeper.

Commands:
  check     verify the signed channel metadata and compare with the prefix
  install   verify and install a release artifact into a fresh prefix
  update    stage, verify and transactionally install a newer release
  rollback  restore the previous installed tree and manifest
  status    report the current/previous versions recorded in the prefix

The channel may be a local signed release directory or an https base URL
containing the same files. Remote files are fetched into a fresh 0700 staging
directory, verified before use, and removed; there is no reusable artifact
cache. Every file replacement uses a same-filesystem temp file and os.replace,
and an update keeps a verified backup so rollback can restore the previous
manifest and files even when the prefix is shared with unrelated files.
"""

from __future__ import annotations

import argparse
import contextlib
import json
import os
import pathlib
import re
import shutil
import stat
import sys
import tempfile
import urllib.parse
import urllib.request

sys.dont_write_bytecode = True
sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent))
import release_common as common  # noqa: E402

MAX_DOWNLOAD_BYTES = 2 * 1024 * 1024 * 1024
DOWNLOAD_FILES = {"SHA256SUMS", "SHA256SUMS.sig", "release.json"}


class UpdateError(Exception):
    def __init__(self, message: str, code: int = 1) -> None:
        super().__init__(message)
        self.code = code


def default_prefix() -> pathlib.Path:
    here = pathlib.Path(__file__).resolve()
    if here.parent.name == "replen" and here.parent.parent.name == "lib":
        return here.parent.parent.parent
    env = os.environ.get("REPLEN_PREFIX")
    if env:
        return pathlib.Path(env)
    return pathlib.Path.home() / ".local"


def scratch_root() -> pathlib.Path:
    env = os.environ.get("REPLEN_UPDATE_SCRATCH")
    return pathlib.Path(env) if env else pathlib.Path(tempfile.gettempdir())


def version_tuple(text: str) -> tuple[int, int, int]:
    value = text.strip().lstrip("vV")
    parts = value.split("-", 1)[0].split("+", 1)[0].split(".")
    if len(parts) != 3 or not all(part.isdigit() for part in parts):
        raise UpdateError(f"not a three-part version: {text!r}")
    return int(parts[0]), int(parts[1]), int(parts[2])


def installed_version(prefix: pathlib.Path) -> str:
    version_file = prefix / "lib" / "replen" / "release-version"
    if not version_file.is_file():
        raise UpdateError(
            f"prefix {prefix} has no lib/replen/release-version; install a release first"
        )
    return version_file.read_text(encoding="utf-8").strip()


def state_path(prefix: pathlib.Path) -> pathlib.Path:
    return prefix / "share" / "replen" / "updater" / "state.json"


def rollback_root(prefix: pathlib.Path) -> pathlib.Path:
    return prefix / "share" / "replen" / "updater" / "rollback" / "previous"


def read_state(prefix: pathlib.Path) -> dict:
    path = state_path(prefix)
    if not path.is_file():
        return {"current": None, "previous": None}
    try:
        return json.loads(path.read_text(encoding="utf-8"))
    except json.JSONDecodeError as error:
        raise UpdateError(f"updater state is corrupt: {error}") from error


def write_json_atomic(path: pathlib.Path, value: object) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    fd, temp_name = tempfile.mkstemp(prefix=f".{path.name}.", dir=path.parent)
    try:
        with os.fdopen(fd, "w", encoding="utf-8") as handle:
            json.dump(value, handle, sort_keys=True, indent=2)
            handle.write("\n")
            handle.flush()
            os.fsync(handle.fileno())
        os.replace(temp_name, path)
    except Exception:
        with contextlib.suppress(OSError):
            os.unlink(temp_name)
        raise


def fetch_url(url: str, destination: pathlib.Path) -> None:
    parsed = urllib.parse.urlparse(url)
    if parsed.scheme != "https" or not parsed.netloc:
        raise UpdateError(f"remote release URLs must be https: {url}", 2)
    request = urllib.request.Request(url, headers={"User-Agent": "replen-updater/1"})
    total = 0
    try:
        with (
            urllib.request.urlopen(request, timeout=60) as response,
            destination.open("wb") as out,
        ):
            while True:
                chunk = response.read(256 * 1024)
                if not chunk:
                    break
                total += len(chunk)
                if total > MAX_DOWNLOAD_BYTES:
                    raise UpdateError(f"download exceeds size limit: {url}")
                out.write(chunk)
            out.flush()
            os.fsync(out.fileno())
    except OSError as error:
        raise UpdateError(f"download failed for {url}: {error}", 2) from error


@contextlib.contextmanager
def verified_source(
    release_dir: pathlib.Path | None,
    base_url: str | None,
    public_key: pathlib.Path,
    for_update: bool,
    target: str | None,
):
    """Yield (release_dir, release) after signature/checksum verification."""
    if (release_dir is None) == (base_url is None):
        raise UpdateError("provide exactly one of --release-dir or --base-url", 2)
    if not public_key.is_file():
        raise UpdateError(f"public key not found: {public_key}", 2)
    if release_dir is not None:
        directory = release_dir.resolve()
        if for_update:
            release = common.verify_release(directory, public_key, metadata_only=True)
            entry = common.find_artifact(release, target or "")
            names = [entry["file"], entry["sbom"], entry["provenance"]]
            if "deb" in entry:
                names.append(entry["deb"]["file"])
            release = common.verify_release(
                directory,
                public_key,
                required_files=names,
                targets=[target or ""],
            )
        else:
            release = common.verify_release(directory, public_key, metadata_only=True)
        yield directory, release
        return
    assert base_url is not None
    parsed = urllib.parse.urlparse(base_url)
    if parsed.scheme != "https" or not parsed.netloc:
        raise UpdateError(f"--base-url must be https: {base_url}", 2)
    root = scratch_root()
    root.mkdir(parents=True, exist_ok=True)
    temp = pathlib.Path(tempfile.mkdtemp(prefix="replen-update-", dir=root))
    os.chmod(temp, 0o700)
    try:
        base = base_url.rstrip("/")
        for name in sorted(DOWNLOAD_FILES):
            fetch_url(f"{base}/{name}", temp / name)
        metadata = common.verify_release(temp, public_key, metadata_only=True)
        if not for_update:
            yield temp, metadata
            return
        entry = common.find_artifact(metadata, target or "")
        names = ["release.json", entry["file"], entry["sbom"], entry["provenance"]]
        if "deb" in entry:
            names.append(entry["deb"]["file"])
        for name in sorted(set(names) - DOWNLOAD_FILES):
            if not re.fullmatch(r"[A-Za-z0-9._+-]+", name):
                raise UpdateError(f"unsafe release file name: {name}")
            fetch_url(f"{base}/{name}", temp / name)
        release = common.verify_release(
            temp,
            public_key,
            required_files=names,
            targets=[target or ""],
        )
        yield temp, release
    finally:
        shutil.rmtree(temp, ignore_errors=True)


def extract_stage(
    archive: pathlib.Path,
    prefix: pathlib.Path,
    expected_version: str,
) -> tuple[pathlib.Path, dict[str, str]]:
    parent = prefix.parent
    parent.mkdir(parents=True, exist_ok=True)
    stage = pathlib.Path(tempfile.mkdtemp(prefix=f".{prefix.name}.stage-", dir=parent))
    os.chmod(stage, 0o700)
    try:
        common.safe_extract_tar(archive, stage)
        entries = common.verify_layout(stage, require_release_version=expected_version)
        if "bin/replen" not in entries:
            raise UpdateError("release artifact has no bin/replen")
        return stage, entries
    except Exception:
        shutil.rmtree(stage, ignore_errors=True)
        raise


def copy_atomic(source: pathlib.Path, destination: pathlib.Path) -> None:
    destination.parent.mkdir(parents=True, exist_ok=True)
    mode = stat.S_IMODE(source.stat().st_mode)
    fd, temp_name = tempfile.mkstemp(
        prefix=f".{destination.name}.", dir=destination.parent
    )
    try:
        os.close(fd)
        shutil.copyfile(source, temp_name)
        os.chmod(temp_name, mode)
        with open(temp_name, "rb") as handle:
            os.fsync(handle.fileno())
        os.replace(temp_name, destination)
    except Exception:
        with contextlib.suppress(OSError):
            os.unlink(temp_name)
        raise


def write_manifest_atomic(manifest_text: str, prefix: pathlib.Path) -> None:
    target = prefix / "lib" / "replen" / "install.sha256"
    target.parent.mkdir(parents=True, exist_ok=True)
    fd, temp_name = tempfile.mkstemp(prefix=".install.sha256.", dir=target.parent)
    try:
        with os.fdopen(fd, "w", encoding="utf-8") as handle:
            handle.write(manifest_text)
            handle.flush()
            os.fsync(handle.fileno())
        os.replace(temp_name, target)
    except Exception:
        with contextlib.suppress(OSError):
            os.unlink(temp_name)
        raise


def backup_previous(
    prefix: pathlib.Path, old_entries: dict[str, str], old_version: str
) -> dict:
    backup = rollback_root(prefix)
    if backup.exists():
        shutil.rmtree(backup)
    files_root = backup / "files"
    files_root.mkdir(parents=True)
    for relative in sorted(old_entries):
        source = prefix / relative
        if not source.is_file():
            raise UpdateError(f"cannot back up missing installed file: {relative}")
        destination = files_root / relative
        destination.parent.mkdir(parents=True, exist_ok=True)
        shutil.copy2(source, destination)
    old_manifest = prefix / "lib" / "replen" / "install.sha256"
    shutil.copy2(old_manifest, backup / "install.sha256")
    old_state = read_state(prefix)
    metadata = {
        "version": old_version,
        "tag": (old_state.get("current") or {}).get("tag") or f"v{old_version}",
        "entries": old_entries,
    }
    write_json_atomic(backup / "metadata.json", metadata)
    return metadata


def restore_backup(prefix: pathlib.Path) -> dict:
    backup = rollback_root(prefix)
    metadata_path = backup / "metadata.json"
    backup_manifest = backup / "install.sha256"
    if not metadata_path.is_file() or not backup_manifest.is_file():
        raise UpdateError("no previous version is available to roll back")
    metadata = json.loads(metadata_path.read_text(encoding="utf-8"))
    entries: dict[str, str] = metadata["entries"]
    files_root = backup / "files"
    for relative, expected in entries.items():
        source = files_root / relative
        if not source.is_file() or common.sha256_file(source) != expected:
            # The metadata records the backup manifest hashes; old release-version
            # file is in entries too, so a corrupt backup refuses rollback.
            raise UpdateError(f"rollback backup is missing or corrupt: {relative}")
    current_entries: dict[str, str] = {}
    if (prefix / "lib" / "replen" / "install.sha256").is_file():
        current_entries = common.read_manifest(prefix)
    for relative in sorted(entries):
        copy_atomic(files_root / relative, prefix / relative)
    for relative in sorted(set(current_entries) - set(entries)):
        with contextlib.suppress(FileNotFoundError):
            (prefix / relative).unlink()
    write_manifest_atomic(backup_manifest.read_text(encoding="utf-8"), prefix)
    shutil.rmtree(backup, ignore_errors=True)
    state = read_state(prefix)
    current = state.get("current") or {
        "version": metadata["version"],
        "tag": metadata["tag"],
    }
    new_state = {
        "current": {"version": metadata["version"], "tag": metadata["tag"]},
        "previous": None,
        "rolled_back_from": current,
    }
    write_json_atomic(state_path(prefix), new_state)
    common.verify_layout(prefix, require_release_version=metadata["version"])
    return new_state


def install_from_stage(
    prefix: pathlib.Path,
    stage: pathlib.Path,
    new_entries: dict[str, str],
    version: str,
    tag: str,
    update: bool,
) -> dict:
    manifest_source = stage / "lib" / "replen" / "install.sha256"
    new_manifest = manifest_source.read_text(encoding="utf-8")
    if not update:
        prefix.mkdir(parents=True, exist_ok=True)
        existing = [path for path in prefix.iterdir()] if prefix.is_dir() else []
        if existing:
            raise UpdateError(f"install prefix is not empty: {prefix}")
        created: list[pathlib.Path] = []
        try:
            for relative in sorted(new_entries):
                destination = prefix / relative
                copy_atomic(stage / relative, destination)
                created.append(destination)
            write_manifest_atomic(new_manifest, prefix)
            created.append(prefix / "lib" / "replen" / "install.sha256")
            common.verify_layout(prefix, require_release_version=version)
        except Exception:
            for path in reversed(created):
                with contextlib.suppress(OSError):
                    path.unlink()
            raise
        state = {
            "current": {"version": version, "tag": tag},
            "previous": None,
        }
        write_json_atomic(state_path(prefix), state)
        return state
    old_entries = common.verify_layout(prefix)
    old_version = installed_version(prefix)
    old_manifest = (prefix / "lib" / "replen" / "install.sha256").read_text(
        encoding="utf-8"
    )
    backup_metadata = backup_previous(prefix, old_entries, old_version)
    new_only = sorted(set(new_entries) - set(old_entries))
    installed: list[pathlib.Path] = []
    try:
        for relative in sorted(new_entries):
            destination = prefix / relative
            copy_atomic(stage / relative, destination)
            if relative in new_only:
                installed.append(destination)
        for relative in sorted(set(old_entries) - set(new_entries)):
            with contextlib.suppress(FileNotFoundError):
                (prefix / relative).unlink()
        write_manifest_atomic(new_manifest, prefix)
        common.verify_layout(prefix, require_release_version=version)
    except Exception:
        # Restore every old file and the old manifest; remove new-only files.
        for relative in sorted(old_entries):
            source = rollback_root(prefix) / "files" / relative
            if source.is_file():
                copy_atomic(source, prefix / relative)
        for relative in sorted(set(old_entries) - set(new_entries)):
            # Restore old files possibly removed just above is covered by loop.
            pass
        for path in installed:
            with contextlib.suppress(OSError):
                path.unlink()
        write_manifest_atomic(old_manifest, prefix)
        raise
    state = {
        "current": {"version": version, "tag": tag},
        "previous": {
            "version": backup_metadata["version"],
            "tag": backup_metadata["tag"],
        },
    }
    write_json_atomic(state_path(prefix), state)
    return state


def refresh_state_current(
    prefix: pathlib.Path, version: str, tag: str, state: dict
) -> dict:
    state["current"] = {"version": version, "tag": tag}
    write_json_atomic(state_path(prefix), state)
    return state


def command_check(args: argparse.Namespace, target: str) -> int:
    public_key = pathlib.Path(args.public_key).resolve()
    with verified_source(
        pathlib.Path(args.release_dir) if args.release_dir else None,
        args.base_url,
        public_key,
        for_update=False,
        target=target,
    ) as (_directory, release):
        entry = common.find_artifact(release, target)
        current = None
        update_available = None
        if (
            args.prefix
            and (
                pathlib.Path(args.prefix) / "lib" / "replen" / "release-version"
            ).is_file()
        ):
            current = installed_version(pathlib.Path(args.prefix).resolve())
            update_available = version_tuple(release["version"]) > version_tuple(
                current
            )
        report = {
            "current": current,
            "latest": release.get("version"),
            "latest_tag": release.get("tag"),
            "update_available": update_available,
            "target": target,
            "artifact": entry["file"],
            "sha256": entry["sha256"],
            "key_id": release.get("signing", {}).get("key_id"),
            "dry_run": bool(release.get("dry_run")),
        }
    if args.json:
        print(json.dumps(report, sort_keys=True))
    else:
        print(f"current    {report['current'] or 'not installed'}")
        print(f"latest     {report['latest']} ({report['latest_tag']}, {target})")
        state = "update available" if update_available else "no newer release"
        print(f"status     {state}")
        print(f"artifact   {entry['file']} sha256={entry['sha256']}")
        print(f"signed by  {report['key_id']}")
    return 0


def command_install(args: argparse.Namespace, target: str) -> int:
    prefix = pathlib.Path(args.prefix).resolve()
    public_key = pathlib.Path(args.public_key).resolve()
    if (prefix / "lib" / "replen" / "install.sha256").is_file():
        raise UpdateError(f"prefix already has an installation: {prefix}; use update")
    with verified_source(
        pathlib.Path(args.release_dir) if args.release_dir else None,
        args.base_url,
        public_key,
        for_update=True,
        target=target,
    ) as (directory, release):
        entry = common.find_artifact(release, target)
        stage, entries = extract_stage(
            directory / entry["file"], prefix, release["version"]
        )
        try:
            state = install_from_stage(
                prefix, stage, entries, release["version"], release["tag"], update=False
            )
        finally:
            shutil.rmtree(stage, ignore_errors=True)
    if args.json:
        print(json.dumps({"installed": state, "tag": release["tag"]}, sort_keys=True))
    else:
        print(
            f"updater: installed {release['tag']} for {target} into {prefix} "
            f"(signed by {release['signing']['key_id']})"
        )
    return 0


def command_update(args: argparse.Namespace, target: str) -> int:
    prefix = pathlib.Path(args.prefix).resolve()
    public_key = pathlib.Path(args.public_key).resolve()
    if not (prefix / "lib" / "replen" / "install.sha256").is_file():
        raise UpdateError(f"prefix has no installation manifest: {prefix}")
    current = installed_version(prefix)
    with verified_source(
        pathlib.Path(args.release_dir) if args.release_dir else None,
        args.base_url,
        public_key,
        for_update=True,
        target=target,
    ) as (directory, release):
        latest = release["version"]
        if not args.force and version_tuple(latest) <= version_tuple(current):
            raise UpdateError(
                f"installed version {current} is not older than {latest}; use --force to reinstall"
            )
        entry = common.find_artifact(release, target)
        stage, entries = extract_stage(directory / entry["file"], prefix, latest)
        try:
            state = install_from_stage(
                prefix, stage, entries, latest, release["tag"], update=True
            )
        finally:
            shutil.rmtree(stage, ignore_errors=True)
    if args.json:
        print(json.dumps({"updated": state, "tag": release["tag"]}, sort_keys=True))
    else:
        print(
            f"updater: updated {prefix} from {current} to {latest} "
            f"({release['tag']}, {target}); rollback is available"
        )
    return 0


def command_rollback(args: argparse.Namespace) -> int:
    prefix = pathlib.Path(args.prefix).resolve()
    state = restore_backup(prefix)
    current = state.get("current") or {}
    if args.json:
        print(json.dumps({"rolled_back": state}, sort_keys=True))
    else:
        print(
            f"updater: rolled back {prefix} to {current.get('version')} "
            f"({current.get('tag')})"
        )
    return 0


def command_status(args: argparse.Namespace) -> int:
    prefix = pathlib.Path(args.prefix).resolve()
    state = read_state(prefix)
    report = {
        "prefix": str(prefix),
        "installed": installed_version(prefix)
        if (prefix / "lib" / "replen" / "release-version").is_file()
        else None,
        "state": state,
    }
    if args.json:
        print(json.dumps(report, sort_keys=True))
    else:
        print(f"prefix     {prefix}")
        print(f"installed  {report['installed']}")
        print(f"state      {json.dumps(state, sort_keys=True)}")
    return 0


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    subparsers = parser.add_subparsers(dest="command", required=True)
    for name in ["check", "install", "update"]:
        sub = subparsers.add_parser(name)
        sub.add_argument("--release-dir")
        sub.add_argument("--base-url")
        sub.add_argument(
            "--public-key", default=os.environ.get("REPLEN_RELEASE_PUBKEY")
        )
        sub.add_argument("--prefix", default=str(default_prefix()))
        sub.add_argument("--target")
        sub.add_argument("--json", action="store_true")
        if name == "update":
            sub.add_argument("--force", action="store_true")
    rollback = subparsers.add_parser("rollback")
    rollback.add_argument("--prefix", default=str(default_prefix()))
    rollback.add_argument("--json", action="store_true")
    status = subparsers.add_parser("status")
    status.add_argument("--prefix", default=str(default_prefix()))
    status.add_argument("--json", action="store_true")
    args = parser.parse_args(argv)
    try:
        if args.command == "rollback":
            return command_rollback(args)
        if args.command == "status":
            return command_status(args)
        if not args.public_key:
            raise UpdateError("--public-key or REPLEN_RELEASE_PUBKEY is required", 2)
        target = args.target or common.current_target()
        if args.command == "check":
            return command_check(args, target)
        if args.command == "install":
            return command_install(args, target)
        return command_update(args, target)
    except common.ReleaseError as error:
        print(f"updater: {error}", file=sys.stderr)
        return error.code
    except UpdateError as error:
        print(f"updater: {error}", file=sys.stderr)
        return error.code


if __name__ == "__main__":
    sys.exit(main())
