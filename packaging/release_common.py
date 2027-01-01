# SPDX-License-Identifier: MIT OR Apache-2.0
"""Shared release artifact, checksum, SBOM, provenance and verification helpers.

The release format is deliberately boring: a deterministic tar.gz tree of the
installed prefix, a CycloneDX SBOM, an in-toto SLSA v1 provenance statement, a
top-level release.json channel index, SHA256SUMS and an Ed25519 detached
signature over SHA256SUMS made with OpenSSL. Public publication is a separate
owner-gated act; this module only builds and verifies local release directories.
"""

from __future__ import annotations

import datetime
import gzip
import hashlib
import io
import json
import os
import pathlib
import platform
import re
import shutil
import subprocess
import tarfile
import tempfile
from typing import Any

SCHEMA = "replen.release.v1"
SIGNATURE_ALGORITHM = "ed25519"
CHECKSUM_PATTERN = re.compile(r"^([0-9a-f]{64})  ([A-Za-z0-9._+-]+)$")
SAFE_MEMBER = re.compile(r"^[A-Za-z0-9._+/-]+$")
TARGET_TRIPLES = {
    "linux-x86_64": "x86_64-unknown-linux-gnu",
    "linux-aarch64": "aarch64-unknown-linux-gnu",
    "macos-arm64": "aarch64-apple-darwin",
    "macos-x86_64": "x86_64-apple-darwin",
    "windows-x86_64": "x86_64-pc-windows-msvc",
}
TARGET_DEB_ARCH = {
    "linux-x86_64": "amd64",
    "linux-aarch64": "arm64",
}


class ReleaseError(Exception):
    """A release could not be built or verified."""

    def __init__(self, message: str, code: int = 1) -> None:
        super().__init__(message)
        self.code = code


def sha256_bytes(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


def sha256_file(path: pathlib.Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as handle:
        for chunk in iter(lambda: handle.read(1024 * 1024), b""):
            digest.update(chunk)
    return digest.hexdigest()


def canonical_json(value: Any) -> bytes:
    return (
        json.dumps(value, sort_keys=True, indent=2, ensure_ascii=True) + "\n"
    ).encode()


def current_target(machine: str | None = None, system: str | None = None) -> str:
    system_name = (system or platform.system()).lower()
    machine_name = (machine or platform.machine()).lower()
    if system_name == "linux":
        if machine_name in {"x86_64", "amd64"}:
            return "linux-x86_64"
        if machine_name in {"aarch64", "arm64"}:
            return "linux-aarch64"
    if system_name == "darwin":
        return "macos-arm64" if machine_name in {"arm64", "aarch64"} else "macos-x86_64"
    if system_name == "windows":
        return "windows-x86_64"
    raise ReleaseError(f"unsupported host platform: {system_name}/{machine_name}", 2)


def epoch_from_commit(root: pathlib.Path, fallback: int | None = None) -> int:
    env = os.environ.get("SOURCE_DATE_EPOCH")
    if env and env.isdigit():
        return int(env)
    result = subprocess.run(
        ["git", "-C", str(root), "show", "-s", "--format=%ct", "HEAD"],
        capture_output=True,
        text=True,
        check=False,
    )
    if result.returncode == 0 and result.stdout.strip().isdigit():
        return int(result.stdout.strip())
    if fallback is not None:
        return fallback
    return 0


def iso_timestamp(epoch: int) -> str:
    return datetime.datetime.fromtimestamp(epoch, datetime.timezone.utc).strftime(
        "%Y-%m-%dT%H:%M:%SZ"
    )


def git_value(root: pathlib.Path, *args: str, fallback: str = "") -> str:
    result = subprocess.run(
        ["git", "-C", str(root), *args], capture_output=True, text=True, check=False
    )
    if result.returncode != 0:
        return fallback
    return result.stdout.strip()


def read_manifest(prefix: pathlib.Path) -> dict[str, str]:
    manifest = prefix / "lib" / "replen" / "install.sha256"
    if not manifest.is_file():
        raise ReleaseError(f"no install manifest at {manifest}")
    entries: dict[str, str] = {}
    for line in manifest.read_text(encoding="utf-8").splitlines():
        if not line or line.startswith("#"):
            continue
        parts = line.split("  ", 1)
        if len(parts) != 2 or not re.fullmatch(r"[0-9a-f]{64}", parts[0]):
            raise ReleaseError(f"malformed install manifest line: {line!r}")
        relative = parts[1]
        if relative.startswith("/") or ".." in pathlib.PurePosixPath(relative).parts:
            raise ReleaseError(f"unsafe install manifest path: {relative}")
        entries[relative] = parts[0]
    return entries


def managed_paths(prefix: pathlib.Path) -> set[str]:
    """Return paths a manifest owns, plus the manifest itself."""
    if not (prefix / "lib" / "replen" / "install.sha256").is_file():
        return set()
    return set(read_manifest(prefix))


def verify_layout(
    prefix: pathlib.Path, require_release_version: str | None = None
) -> dict[str, str]:
    """Verify every manifest file and reject unlisted files under managed roots."""
    entries = read_manifest(prefix)
    for relative, expected in entries.items():
        path = prefix / relative
        if not path.is_file():
            raise ReleaseError(f"missing installed file: {relative}")
        actual = sha256_file(path)
        if actual != expected:
            raise ReleaseError(
                f"modified installed file: {relative} (expected {expected}, got {actual})"
            )
    if require_release_version is not None:
        version_file = prefix / "lib" / "replen" / "release-version"
        if not version_file.is_file():
            raise ReleaseError("installed prefix has no lib/replen/release-version")
        got = version_file.read_text(encoding="utf-8").strip()
        if got != require_release_version:
            raise ReleaseError(
                f"installed version {got!r} does not match expected {require_release_version!r}"
            )
    roots = [prefix / "lib" / "replen"]
    binaries = [
        "replen",
        "replend",
        "replen-web",
        "replen-tui",
        "replen-tui-mcp",
        "replen-gui",
        "replen-coord",
        "replen-bench",
        "replen-sandbox-exec",
    ]
    unlisted: list[str] = []
    for root in roots:
        if root.is_dir():
            for file in sorted(root.rglob("*")):
                if not file.is_file():
                    continue
                relative = file.relative_to(prefix).as_posix()
                if relative == "lib/replen/install.sha256":
                    continue
                if (
                    relative.startswith("lib/replen/updater/")
                    and "rollback" in relative
                ):
                    continue
                if relative not in entries:
                    unlisted.append(relative)
    for name in binaries:
        path = prefix / "bin" / name
        if path.is_file() and f"bin/{name}" not in entries:
            unlisted.append(f"bin/{name}")
    if unlisted:
        raise ReleaseError("unlisted installed files: " + ", ".join(unlisted))
    return entries


def write_manifest(prefix: pathlib.Path, entries: dict[str, str] | None = None) -> None:
    manifest = prefix / "lib" / "replen" / "install.sha256"
    manifest.parent.mkdir(parents=True, exist_ok=True)
    if entries is None:
        entries = {}
        for root in [prefix / "bin", prefix / "lib" / "replen"]:
            if not root.is_dir():
                continue
            for file in sorted(root.rglob("*")):
                if not file.is_file():
                    continue
                relative = file.relative_to(prefix).as_posix()
                if relative == "lib/replen/install.sha256":
                    continue
                if relative.startswith("share/"):
                    continue
                entries[relative] = sha256_file(file)
    lines = [
        "# replen install manifest, format 1",
        "# <sha256>  <path relative to the prefix>",
    ]
    for relative in sorted(entries):
        lines.append(f"{entries[relative]}  {relative}")
    manifest.write_text("\n".join(lines) + "\n", encoding="utf-8")


def list_stage_files(prefix: pathlib.Path) -> list[pathlib.Path]:
    files: list[pathlib.Path] = []
    for root in [prefix / "bin", prefix / "lib" / "replen"]:
        if not root.is_dir():
            continue
        for file in sorted(root.rglob("*")):
            if not file.is_file():
                continue
            relative = file.relative_to(prefix).as_posix()
            if relative == "lib/replen/install.sha256":
                continue
            files.append(file)
    return files


def generate_sbom(
    root: pathlib.Path,
    prefix: pathlib.Path,
    tag: str,
    version: str,
    target: str,
    epoch: int,
) -> dict[str, Any]:
    commit = git_value(root, "rev-parse", "HEAD")
    files = list_stage_files(prefix)
    components: list[dict[str, Any]] = []
    for file in files:
        relative = file.relative_to(prefix).as_posix()
        kind = "application" if relative.startswith("bin/") else "file"
        components.append(
            {
                "type": kind,
                "bom-ref": f"file:{relative}",
                "name": relative,
                "version": version,
                "hashes": [{"alg": "SHA-256", "content": sha256_file(file)}],
                "properties": [
                    {"name": "replen:license", "value": "MIT OR Apache-2.0"},
                    {"name": "replen:tag", "value": tag},
                ],
            }
        )
    lockfiles = sorted(root.glob("components/*/Cargo.lock")) + [root / "Cargo.lock"]
    seen: set[tuple[str, str]] = set()
    for lock in lockfiles:
        if not lock.is_file():
            continue
        text = lock.read_text(encoding="utf-8")
        for block in text.split("[[package]]")[1:]:
            name = re.search(r'^name = "([^"]+)"', block, re.MULTILINE)
            ver = re.search(r'^version = "([^"]+)"', block, re.MULTILINE)
            if not name or not ver:
                continue
            key = (name.group(1), ver.group(1))
            if key in seen:
                continue
            seen.add(key)
            components.append(
                {
                    "type": "library",
                    "bom-ref": f"pkg:cargo/{key[0]}@{key[1]}",
                    "name": key[0],
                    "version": key[1],
                    "purl": f"pkg:cargo/{key[0]}@{key[1]}",
                }
            )
    components.sort(key=lambda item: (item["bom-ref"],))
    return {
        "bomFormat": "CycloneDX",
        "specVersion": "1.5",
        "version": 1,
        "metadata": {
            "timestamp": iso_timestamp(epoch),
            "tools": {
                "components": [
                    {
                        "type": "application",
                        "name": "replen-release",
                        "version": "1",
                    }
                ]
            },
            "component": {
                "type": "application",
                "bom-ref": f"pkg:generic/replen@{version}?target={target}",
                "name": "replen",
                "version": version,
                "licenses": [
                    {"license": {"id": "MIT"}},
                    {"license": {"id": "Apache-2.0"}},
                ],
                "properties": [
                    {"name": "replen:tag", "value": tag},
                    {"name": "replen:target", "value": target},
                    {"name": "replen:git_commit", "value": commit},
                ],
            },
        },
        "components": components,
    }


def generate_provenance(
    root: pathlib.Path,
    tag: str,
    version: str,
    target: str,
    epoch: int,
    subject_files: list[pathlib.Path],
    sbom_file: pathlib.Path,
    builder_id: str,
    invocation_id: str,
) -> dict[str, Any]:
    commit = git_value(root, "rev-parse", "HEAD")
    subjects = []
    for file in subject_files:
        subjects.append({"name": file.name, "digest": {"sha256": sha256_file(file)}})
    dependencies = [
        {
            "uri": "git+https://github.com/replen-harness/replen-base.git",
            "digest": {"gitCommit": commit},
        }
    ]
    for sub in [
        "components/replen-daemon",
        "components/replen-ui-web",
        "components/replen-tui-lib",
        "components/replen-gui-lib",
        "components/replen-cli",
        "components/replend",
        "components/replen-web",
        "components/replen-tui",
        "components/replen-tui-mcp",
        "components/replen-gui",
        "components/replen-coord",
        "components/replen-bench",
        "components/replen-sandbox-exec",
        "plugins/sdk",
        "plugins/goal",
        "plugins/todo",
        "plugins/ui-panels",
        "repl-tools/git",
        "repl-tools/knowledge",
        "repl-tools/todo",
        "repl-tools/workspace",
    ]:
        sub_commit = git_value(root, "rev-parse", f"HEAD:{sub}")
        if sub_commit:
            dependencies.append(
                {
                    "uri": f"git+https://github.com/replen-harness/replen-base.git/{sub}",
                    "digest": {"gitCommit": sub_commit},
                }
            )
    return {
        "_type": "https://in-toto.io/Statement/v1",
        "subject": subjects,
        "predicateType": "https://slsa.dev/provenance/v1",
        "predicate": {
            "buildDefinition": {
                "buildType": "https://replen.local/release-build/v1",
                "externalParameters": {
                    "tag": tag,
                    "version": version,
                    "target": target,
                    "targetTriple": TARGET_TRIPLES.get(target, target),
                },
                "internalParameters": {
                    "toolchains": {
                        "rust": "1.100.0",
                        "go": "1.22",
                        "python": "3.14",
                    },
                    "reproducible": {
                        "archive": "sorted-members-fixed-mtime-uid-gid-numeric",
                        "source_date_epoch": epoch,
                    },
                    "sbom": sbom_file.name,
                    "sbom_sha256": sha256_file(sbom_file),
                },
                "resolvedDependencies": dependencies,
            },
            "runDetails": {
                "builder": {"id": builder_id},
                "metadata": {
                    "invocationId": invocation_id,
                    "startedOn": iso_timestamp(epoch),
                    "finishedOn": iso_timestamp(epoch),
                },
                "byproducts": [
                    {
                        "uri": f"file:///{sbom_file.name}",
                        "digest": {"sha256": sha256_file(sbom_file)},
                    }
                ],
            },
        },
    }


def make_tar_gz(prefix: pathlib.Path, output: pathlib.Path, epoch: int) -> None:
    """Pack a prefix deterministically, rejecting symlinks and special files."""
    output.parent.mkdir(parents=True, exist_ok=True)
    # Build in memory so headers and gzip mtime are pinned to the epoch.
    buffer = io.BytesIO()
    with tarfile.open(fileobj=buffer, mode="w", format=tarfile.PAX_FORMAT) as archive:
        entries = sorted(
            prefix.rglob("*"), key=lambda item: item.relative_to(prefix).as_posix()
        )
        for entry in entries:
            relative = entry.relative_to(prefix).as_posix()
            if not SAFE_MEMBER.match(relative):
                raise ReleaseError(f"unsafe path in archive: {relative}")
            if entry.is_symlink():
                raise ReleaseError(f"refusing symlink in release archive: {relative}")
            info = archive.gettarinfo(str(entry), arcname=relative)
            info.uid = 0
            info.gid = 0
            info.uname = ""
            info.gname = ""
            info.mtime = epoch
            if entry.is_dir():
                info.mode = 0o755
                archive.addfile(info)
            elif entry.is_file():
                info.mode = 0o755 if os.access(entry, os.X_OK) else 0o644
                with entry.open("rb") as handle:
                    archive.addfile(info, handle)
            else:
                raise ReleaseError(
                    f"refusing special file in release archive: {relative}"
                )
    compressed = gzip.compress(buffer.getvalue(), compresslevel=9, mtime=epoch)
    output.write_bytes(compressed)


def safe_extract_tar(archive: pathlib.Path, destination: pathlib.Path) -> None:
    destination.mkdir(parents=True, exist_ok=True)
    root = destination.resolve()
    with tarfile.open(archive, mode="r:gz") as handle:
        for member in handle.getmembers():
            name = member.name
            if name.startswith("/") or ".." in pathlib.PurePosixPath(name).parts:
                raise ReleaseError(f"unsafe archive member: {name}")
            if (
                member.issym()
                or member.islnk()
                or member.ischr()
                or member.isblk()
                or member.isfifo()
            ):
                raise ReleaseError(f"unsupported archive member type: {name}")
            target = (destination / name).resolve()
            if target != root and root not in target.parents:
                raise ReleaseError(f"archive member escapes staging: {name}")
        handle.extractall(destination, filter="data")


def openssl_binary() -> str:
    binary = shutil.which("openssl")
    if binary is None:
        raise ReleaseError("openssl is required for release signatures", 2)
    return binary


def public_key_id(public_key: pathlib.Path) -> str:
    openssl = openssl_binary()
    der = subprocess.run(
        [openssl, "pkey", "-pubin", "-in", str(public_key), "-outform", "DER"],
        capture_output=True,
        check=False,
    )
    if der.returncode != 0:
        raise ReleaseError(
            f"cannot parse public key {public_key}: {der.stderr.decode().strip()}"
        )
    return "sha256:" + sha256_bytes(der.stdout)


def sign_checksums(
    checksums: pathlib.Path, private_key: pathlib.Path, signature: pathlib.Path
) -> None:
    openssl = openssl_binary()
    result = subprocess.run(
        [
            openssl,
            "pkeyutl",
            "-sign",
            "-inkey",
            str(private_key),
            "-rawin",
            "-in",
            str(checksums),
            "-out",
            str(signature),
        ],
        capture_output=True,
        text=True,
        check=False,
    )
    if result.returncode != 0:
        raise ReleaseError(f"signing SHA256SUMS failed: {result.stderr.strip()}")


def verify_signature(
    checksums: pathlib.Path, signature: pathlib.Path, public_key: pathlib.Path
) -> None:
    if not checksums.is_file() or not signature.is_file():
        raise ReleaseError("missing SHA256SUMS or SHA256SUMS.sig")
    openssl = openssl_binary()
    result = subprocess.run(
        [
            openssl,
            "pkeyutl",
            "-verify",
            "-pubin",
            "-inkey",
            str(public_key),
            "-rawin",
            "-in",
            str(checksums),
            "-sigfile",
            str(signature),
        ],
        capture_output=True,
        text=True,
        check=False,
    )
    if result.returncode != 0:
        raise ReleaseError("SHA256SUMS signature verification failed")


def parse_checksums(path: pathlib.Path) -> dict[str, str]:
    entries: dict[str, str] = {}
    for index, line in enumerate(
        path.read_text(encoding="utf-8").splitlines(), start=1
    ):
        if not line:
            continue
        match = CHECKSUM_PATTERN.fullmatch(line)
        if match is None:
            raise ReleaseError(f"SHA256SUMS line {index} is malformed: {line!r}")
        digest, name = match.groups()
        if name in entries:
            raise ReleaseError(f"duplicate SHA256SUMS entry: {name}")
        entries[name] = digest
    return entries


def verify_release(
    release_dir: pathlib.Path,
    public_key: pathlib.Path,
    metadata_only: bool = False,
    required_files: list[str] | None = None,
    targets: list[str] | None = None,
) -> dict[str, Any]:
    if not release_dir.is_dir():
        raise ReleaseError(f"release directory not found: {release_dir}")
    checksums_path = release_dir / "SHA256SUMS"
    signature = release_dir / "SHA256SUMS.sig"
    release_path = release_dir / "release.json"
    for path in [checksums_path, signature, release_path]:
        if not path.is_file():
            raise ReleaseError(f"missing release file: {path.name}")
    verify_signature(checksums_path, signature, public_key)
    checksums = parse_checksums(checksums_path)
    if "release.json" not in checksums:
        raise ReleaseError("SHA256SUMS does not cover release.json")
    if metadata_only:
        if sha256_file(release_path) != checksums["release.json"]:
            raise ReleaseError("release.json does not match its signed checksum")
        wanted = {"release.json"}
    else:
        if required_files is not None:
            wanted = set(required_files) | {"release.json"}
        else:
            wanted = set(checksums)
        for name in sorted(wanted):
            if name not in checksums:
                raise ReleaseError(f"required release file is not signed: {name}")
            path = release_dir / name
            if not path.is_file():
                raise ReleaseError(f"missing signed release file: {name}")
            if sha256_file(path) != checksums[name]:
                raise ReleaseError(f"checksum mismatch for {name}")
        allowed = set(checksums)
        extras = sorted(
            path.name
            for path in release_dir.iterdir()
            if path.is_file()
            and path.name not in allowed
            and path.name not in {"SHA256SUMS", "SHA256SUMS.sig", "release-pubkey.pem"}
        )
        if extras:
            raise ReleaseError(
                "unsigned extra files in release directory: " + ", ".join(extras)
            )
    try:
        release = json.loads(release_path.read_text(encoding="utf-8"))
    except json.JSONDecodeError as error:
        raise ReleaseError(f"release.json is not JSON: {error}") from error
    if release.get("schema") != SCHEMA:
        raise ReleaseError(f"unknown release schema: {release.get('schema')!r}")
    key_id = public_key_id(public_key)
    signing = release.get("signing", {})
    if signing.get("algorithm") != SIGNATURE_ALGORITHM:
        raise ReleaseError(
            f"unsupported signature algorithm: {signing.get('algorithm')!r}"
        )
    if signing.get("key_id") != key_id:
        raise ReleaseError(
            f"release was signed by {signing.get('key_id')!r}, not the pinned key {key_id!r}"
        )
    artifacts = release.get("artifacts")
    if not isinstance(artifacts, dict) or not artifacts:
        raise ReleaseError("release.json has no artifacts map")
    if targets is not None:
        for target in targets:
            if target not in artifacts:
                raise ReleaseError(f"release has no artifact for target {target}")
    if not metadata_only:
        selected = targets if targets is not None else sorted(artifacts)
        for target in selected:
            entry = artifacts[target]
            for key in ["file", "sha256", "sbom", "provenance"]:
                if key not in entry:
                    raise ReleaseError(f"artifact {target} missing field {key}")
            for key in ["file", "sbom", "provenance"]:
                name = entry[key]
                if name not in checksums:
                    raise ReleaseError(
                        f"artifact {target} file {name} is not in SHA256SUMS"
                    )
            artifact_path = release_dir / entry["file"]
            digest = sha256_file(artifact_path)
            if digest != entry["sha256"]:
                raise ReleaseError(f"release.json digest mismatch for {entry['file']}")
            if "deb" in entry:
                deb_entry = entry["deb"]
                if deb_entry.get("file") not in checksums:
                    raise ReleaseError(f"deb for {target} is not in SHA256SUMS")
                if sha256_file(release_dir / deb_entry["file"]) != deb_entry.get(
                    "sha256"
                ):
                    raise ReleaseError(f"deb digest mismatch for {target}")
            provenance = json.loads(
                (release_dir / entry["provenance"]).read_text(encoding="utf-8")
            )
            if provenance.get("_type") != "https://in-toto.io/Statement/v1":
                raise ReleaseError(f"provenance for {target} has wrong _type")
            if provenance.get("predicateType") != "https://slsa.dev/provenance/v1":
                raise ReleaseError(f"provenance for {target} has wrong predicateType")
            subjects = provenance.get("subject", [])
            if not any(
                subject.get("name") == entry["file"]
                and subject.get("digest", {}).get("sha256") == digest
                for subject in subjects
            ):
                raise ReleaseError(
                    f"provenance subject does not match artifact for {target}"
                )
            params = (
                provenance.get("predicate", {})
                .get("buildDefinition", {})
                .get("externalParameters", {})
            )
            if (
                params.get("tag") != release.get("tag")
                or params.get("target") != target
            ):
                raise ReleaseError(f"provenance tag/target mismatch for {target}")
            sbom = json.loads((release_dir / entry["sbom"]).read_text(encoding="utf-8"))
            if sbom.get("bomFormat") != "CycloneDX" or not sbom.get("components"):
                raise ReleaseError(
                    f"SBOM for {target} is not a populated CycloneDX document"
                )
            meta = sbom.get("metadata", {}).get("component", {})
            if meta.get("version") != release.get("version"):
                raise ReleaseError(f"SBOM version mismatch for {target}")
    return release


def find_artifact(release: dict[str, Any], target: str) -> dict[str, Any]:
    artifacts = release.get("artifacts", {})
    if target not in artifacts:
        raise ReleaseError(
            f"release {release.get('tag')} has no artifact for {target}; "
            f"available: {', '.join(sorted(artifacts))}"
        )
    return artifacts[target]
