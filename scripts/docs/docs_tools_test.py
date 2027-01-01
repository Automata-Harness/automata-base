#!/usr/bin/env python3
# SPDX-License-Identifier: MIT OR Apache-2.0
"""Behavior tests for the Markdown renderer and reference generator."""

from __future__ import annotations

import pathlib
import sys

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent))
import generate_references
import markdown_render


def main() -> int:
    source = (
        "# Demo\n\n## Details\n\n"
        "Text with \x60x < y\x60 and [guide](docs/guide.md#details).\n\n"
        "![demo](assets/demo.svg)\n\n"
        "| A | B |\n| --- | --- |\n| 1 | 2 |\n"
    )
    rendered, headings = markdown_render.render_markdown(
        source, lambda target: "rewritten:" + target
    )
    if "&lt; y" not in rendered or "rewritten:docs/guide.md#details" not in rendered:
        print("docs-tools self-test: inline escaping/rewrite failed", file=sys.stderr)
        return 1
    if '<img src="rewritten:assets/demo.svg"' not in rendered:
        print("docs-tools self-test: image rendering failed", file=sys.stderr)
        return 1
    if "<table>" not in rendered or "<th>A</th>" not in rendered:
        print("docs-tools self-test: table rendering failed", file=sys.stderr)
        return 1
    ids = [item[1] for item in headings]
    if ids != ["demo", "details"]:
        print(f"docs-tools self-test: heading ids mismatch {ids}", file=sys.stderr)
        return 1
    duplicate, _ = markdown_render.render_markdown("# Same\n\n# Same\n")
    if duplicate.count('id="same"') != 1 or 'id="same-2"' not in duplicate:
        print("docs-tools self-test: duplicate anchors not unique", file=sys.stderr)
        return 1
    methods = generate_references.protocol_methods()
    names = {row["method"] for row in methods}
    if "hello" not in names or "subscribe" not in names or len(methods) < 60:
        print("docs-tools self-test: protocol methods incomplete", file=sys.stderr)
        return 1
    runtime, effects = generate_references.plugin_runtime()
    if "plugin.shutdown" not in runtime or "notify" not in effects:
        print("docs-tools self-test: plugin reference incomplete", file=sys.stderr)
        return 1
    schemas = {
        row["name"]: row["value"] for row in generate_references.schema_constants()
    }
    if schemas.get("PROTOCOL") != "1.1" or schemas.get("ARCHIVE_SCHEMA_VERSION") != "1":
        print("docs-tools self-test: schema constants incomplete", file=sys.stderr)
        return 1
    print("docs-tools self-test ok")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
