#!/usr/bin/env python3
# SPDX-License-Identifier: MIT OR Apache-2.0
"""Generate protocol, plugin and schema reference pages from source/docs."""

from __future__ import annotations

import argparse
import pathlib
import re
import sys

ROOT = pathlib.Path(__file__).resolve().parents[2]
BT = chr(96)
OUT_DIR = ROOT / "docs" / "references"


def code(text: str) -> str:
    """Return a Markdown inline code span."""
    return BT + text + BT


def protocol_methods() -> list[dict[str, str]]:
    """Extract wire methods from Rust source, enriched by docs/protocol.md."""
    source = (ROOT / "src/replen-proto/src/method.rs").read_text(
        encoding="utf-8"
    )
    table = re.search(
        r"pub const fn name\(self\) -> &'static str \{(?P<table>.*?)\n    \}",
        source,
        re.DOTALL,
    )
    if table is None:
        raise RuntimeError("no method name table found in method.rs")
    names = re.findall(
        r"(?:Method|Self)::\w+\s*=>\s*\"([^\"]+)\"", table.group("table")
    )
    params: dict[str, tuple[str, str]] = {}
    protocol = (ROOT / "docs/protocol.md").read_text(encoding="utf-8")
    row = re.compile(
        r"^\|\s*" + BT + r"([^" + BT + r"]+)" + BT + r"\s*\|(.*?)\|(.*?)\|\s*$"
    )
    for line in protocol.splitlines():
        match = row.match(line)
        if match:
            params[match.group(1)] = (
                match.group(2).strip().replace(BT, ""),
                match.group(3).strip().replace(BT, ""),
            )
    rows = []
    for name in names:
        documented = params.get(name)
        rows.append(
            {
                "method": name,
                "params": documented[0] if documented else "see protocol document",
                "result": documented[1] if documented else "see protocol document",
            }
        )
    if not rows:
        raise RuntimeError("no protocol methods found in method.rs")
    return rows


def plugin_runtime() -> tuple[list[str], list[str]]:
    """Extract plugin runtime methods and host effects from authoring guide."""
    text = (ROOT / "docs/plugin-authoring.md").read_text(encoding="utf-8")
    methods: list[str] = []
    in_methods = False
    for line in text.splitlines():
        if line.startswith("Runtime methods:"):
            in_methods = True
            continue
        if in_methods:
            if not line.strip():
                if methods:
                    break
                continue
            match = re.match(r"-\s*" + BT + r"([^" + BT + r"]+)" + BT, line)
            if match:
                methods.append(match.group(1))
    effects_match = re.search(
        r"Host effects are a closed typed set \((.*?)\)", text, re.S
    )
    effects: list[str] = []
    if effects_match:
        effects = re.findall(BT + r"([^" + BT + r"]+)" + BT, effects_match.group(1))
    if not methods:
        raise RuntimeError("no plugin runtime methods found")
    return methods, effects


def schema_constants() -> list[dict[str, str]]:
    """Collect schema version constants from selected Rust source files."""
    files = [
        "src/replen-core/src/version.rs",
        "src/replen-proto/src/archive.rs",
        "src/replen-config/src/bootstrap.rs",
        "src/replen-events/src/mod.rs",
        "src/replen-net/src/notify.rs",
        "src/replen-plugins/src/registry.rs",
        "src/replen-plan/src/workflow.rs",
        "../replen-daemon/src/cli/run_schema.rs",
        "../replen-daemon/src/cli/backup.rs",
    ]
    pattern = re.compile(
        r"pub const ([A-Z0-9_]+)\s*:\s*[^=]+=\s*([^;]+);", re.MULTILINE
    )
    rows: list[dict[str, str]] = []
    for rel in files:
        path = ROOT / rel
        if not path.is_file():
            continue
        for match in pattern.finditer(path.read_text(encoding="utf-8")):
            name = match.group(1)
            if "SCHEMA" not in name and "PROTOCOL" not in name:
                continue
            value = match.group(2).strip()
            if value.startswith("Version::new"):
                numbers = re.findall(r"\d+", value)
                value = ".".join(numbers[:2])
            else:
                value = value.strip('"')
            rows.append({"name": name, "value": value, "source": rel})
    return rows


def render_protocol() -> str:
    lines = [
        "# Protocol reference",
        "",
        "Generated from src/replen-proto/src/method.rs and the",
        "protocol method table in docs/protocol.md. Do not edit by hand; run",
        code("python3 scripts/docs/generate_references.py") + ".",
        "",
        "| Method | Params | Result |",
        "| --- | --- | --- |",
    ]
    for row in protocol_methods():
        lines.append(f"| {code(row['method'])} | {row['params']} | {row['result']} |")
    return "\n".join(lines) + "\n"


def render_plugins() -> str:
    methods, effects = plugin_runtime()
    lines = [
        "# Plugin API reference",
        "",
        "Generated from docs/plugin-authoring.md. Do not edit by hand; run",
        code("python3 scripts/docs/generate_references.py") + ".",
        "",
        "## Runtime methods",
        "",
    ]
    lines.extend(f"- {code(method)}" for method in methods)
    lines.extend(["", "## Host effects", ""])
    lines.extend(f"- {code(effect)}" for effect in effects)
    return "\n".join(lines) + "\n"


def render_schemas() -> str:
    lines = [
        "# Schema reference",
        "",
        "Generated from Rust schema constants. Do not edit by hand; run",
        code("python3 scripts/docs/generate_references.py") + ".",
        "",
        "| Constant | Value | Source |",
        "| --- | --- | --- |",
    ]
    for row in schema_constants():
        lines.append(
            f"| {code(row['name'])} | {code(row['value'])} | {code(row['source'])} |"
        )
    return "\n".join(lines) + "\n"


def expected_pages() -> dict[str, str]:
    """Return generated reference pages keyed by repository-relative path."""
    return {
        "docs/references/protocol.md": render_protocol(),
        "docs/references/plugins.md": render_plugins(),
        "docs/references/schemas.md": render_schemas(),
    }


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--check", action="store_true")
    args = parser.parse_args()
    expected = expected_pages()
    if args.check:
        problems = []
        for rel, text in expected.items():
            path = ROOT / rel
            if not path.is_file():
                problems.append(f"missing {rel}")
            elif path.read_text(encoding="utf-8") != text:
                problems.append(f"stale {rel}")
        if problems:
            for problem in problems:
                print(f"docs-references: {problem}", file=sys.stderr)
            return 1
        print("docs-references: generated references match source")
        return 0
    OUT_DIR.mkdir(parents=True, exist_ok=True)
    for rel, text in expected.items():
        path = ROOT / rel
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(text, encoding="utf-8")
        print(f"docs-references: wrote {rel}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
