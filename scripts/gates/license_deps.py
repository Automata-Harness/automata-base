#!/usr/bin/env python3
# SPDX-License-Identifier: MIT OR Apache-2.0
"""Scan runtime Python dependency licenses from the frozen uv environment."""

from __future__ import annotations

import email
import pathlib
import sys

ROOT = pathlib.Path(__file__).resolve().parents[2]
ALLOWED = {
    "MIT",
    "MIT License",
    "Apache-2.0",
    "Apache License 2.0",
    "BSD-3-Clause",
    "BSD-2-Clause",
    "ISC",
    "PSF-2.0",
    "Python-2.0",
    "MPL-2.0",
    "Unicode-3.0",
    "OFL-1.1",
}


def license_name(meta: pathlib.Path) -> tuple[str, str]:
    """Return distribution name and normalized license label from metadata."""
    message = email.message_from_string(
        meta.read_text(encoding="utf-8", errors="ignore")
    )
    name = message.get("Name", meta.parent.name)
    expression = message.get("License-Expression")
    raw = message.get("License") or ""
    source = expression if expression is not None else raw
    label = source.splitlines()[0].strip() if source else ""
    if not label:
        for classifier in message.get_all("Classifier") or []:
            if classifier.startswith("License ::"):
                label = classifier.rsplit("::", 1)[-1].strip().replace(" License", "")
                break
    if label == "MIT License":
        label = "MIT"
    return name, label


def approved(label: str) -> bool:
    """Whether a license label is in the allowlist."""
    return bool(label) and (
        label in ALLOWED or any(token in label for token in ALLOWED)
    )


def main() -> int:
    """Scan every installed distribution license."""
    site = ROOT / ".venv/lib/python3.14/site-packages"
    if not site.is_dir():
        print(
            "python-license: .venv is missing; run uv sync --frozen first",
            file=sys.stderr,
        )
        return 2
    problems = 0
    count = 0
    for meta in sorted(site.glob("*.dist-info/METADATA")):
        name, label = license_name(meta)
        if not approved(label):
            print(
                f"python-license: {name}: unapproved or missing license ({label!r})",
                file=sys.stderr,
            )
            problems += 1
        count += 1
    if problems:
        return 1
    print(f"python-license: {count} installed distribution(s) carry approved licenses")
    return 0


if __name__ == "__main__":
    sys.exit(main())
