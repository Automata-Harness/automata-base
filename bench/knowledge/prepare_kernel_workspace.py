#!/usr/bin/env python3
"""Prepare a large Linux-kernel workspace for the knowledge benchmark.

Copies a curated core-kernel slice from /tmp/opencode/linux-6.12 (downloading
linux-6.12 from kernel.org if missing) into /tmp/opencode/linux-kernel-bench.
"""

from __future__ import annotations

import argparse
import shutil
import subprocess
import tarfile
import urllib.request
from pathlib import Path

URL = "https://cdn.kernel.org/pub/linux/kernel/v6.x/linux-6.12.tar.xz"
DEFAULT_SOURCE = Path("/tmp/opencode/linux-6.12")
DEFAULT_WORKSPACE = Path("/tmp/opencode/linux-kernel-bench")
DIRS = [
    "include",
    "fs",
    "kernel",
    "mm",
    "net",
    "security",
    "lib",
    "crypto",
    "ipc",
    "init",
    "arch/x86",
]
FILES = ["Makefile", "README"]


def ensure_source(source: Path) -> None:
    if (source / "Makefile").is_file():
        return
    archive = source.parent / "linux-6.12.tar.xz"
    if not archive.is_file():
        print(f"downloading {URL}")
        urllib.request.urlretrieve(URL, archive)
    print(f"extracting {archive}")
    source.mkdir(parents=True, exist_ok=True)
    with tarfile.open(archive, "r:xz") as tar:
        for member in tar.getmembers():
            parts = Path(member.name).parts
            if len(parts) <= 1:
                continue
            member.name = str(Path(*parts[1:]))
            tar.extract(member, source, filter="data")
    archive.unlink()


def prepare(source: Path, workspace: Path) -> None:
    ensure_source(source)
    marker = workspace / ".replen" / "kernel-slice.txt"
    if marker.is_file() and marker.read_text(encoding="utf-8").strip() == str(source):
        print(f"workspace already prepared: {workspace}")
        return
    if workspace.exists():
        shutil.rmtree(workspace)
    workspace.mkdir(parents=True)
    for rel in DIRS:
        src = source / rel
        if not src.exists():
            continue
        dst = workspace / rel
        dst.parent.mkdir(parents=True, exist_ok=True)
        shutil.copytree(src, dst, symlinks=False)
    for rel in FILES:
        src = source / rel
        if src.is_file():
            shutil.copy2(src, workspace / rel)
    config = workspace / ".replen" / "knowledge" / "config.toml"
    config.parent.mkdir(parents=True, exist_ok=True)
    config.write_text(
        """[[target]]
id = "kernel-docs"
source = "url:https://docs.kernel.org/"
brief = "Linux kernel documentation index for subsystem and API references."
labels = ["kernel", "documentation", "upstream"]
fetch = "none"
""",
        encoding="utf-8",
    )
    marker.write_text(str(source) + "\n", encoding="utf-8")
    version = "unknown"
    makefile = source / "Makefile"
    if makefile.is_file():
        for line in makefile.read_text(encoding="utf-8", errors="ignore").splitlines()[
            :10
        ]:
            if line.startswith(("VERSION", "PATCHLEVEL", "SUBLEVEL")):
                version += " " + line.strip()
    print(f"prepared {workspace} from Linux Makefile:{version}")
    files = sum(
        1 for _ in workspace.rglob("*") if _.is_file() and ".replen" not in _.parts
    )
    c_h = sum(
        1 for _ in workspace.rglob("*") if _.is_file() and _.suffix in {".c", ".h"}
    )
    print(f"workspace files={files} c_h_files={c_h}")


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--source", type=Path, default=DEFAULT_SOURCE)
    parser.add_argument("--workspace", type=Path, default=DEFAULT_WORKSPACE)
    args = parser.parse_args()
    prepare(args.source, args.workspace)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
