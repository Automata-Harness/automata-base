#!/usr/bin/env python3
# SPDX-License-Identifier: MIT OR Apache-2.0
"""Validate generated docs site links, anchors and accessible landmarks."""

from __future__ import annotations

import argparse
import json
import pathlib
import sys
from html.parser import HTMLParser
from urllib.parse import unquote, urlsplit


class PageParser(HTMLParser):
    """Collect semantic facts from one generated HTML page."""

    def __init__(self) -> None:
        super().__init__(convert_charrefs=True)
        self.ids: set[str] = set()
        self.hrefs: list[str] = []
        self.lang = ""
        self.has_title = False
        self.has_viewport = False
        self.skip_link = False
        self.main_count = 0
        self.has_main = False
        self.inputs: dict[str, dict[str, str]] = {}
        self.labels: list[dict[str, str]] = []
        self.nav_labels: set[str] = set()
        self.live_regions: set[str] = set()

    def handle_starttag(self, tag: str, attrs: list[tuple[str, str | None]]) -> None:
        data = {key: value or "" for key, value in attrs}
        if "id" in data:
            self.ids.add(data["id"])
        if tag == "html":
            self.lang = data.get("lang", "")
        if tag == "title":
            self.has_title = True
        if tag == "meta" and data.get("name") == "viewport":
            self.has_viewport = True
        if tag == "a" and data.get("href") == "#main-content":
            self.skip_link = "skip-link" in data.get("class", "").split()
        if tag == "a" and data.get("href"):
            self.hrefs.append(data["href"])
        if tag == "img" and data.get("src"):
            self.hrefs.append(data["src"])
        if tag == "link" and data.get("href"):
            self.hrefs.append(data["href"])
        if tag == "script" and data.get("src"):
            self.hrefs.append(data["src"])
        if tag == "main":
            self.main_count += 1
            self.has_main = "main-content" in data.get("id", "")
        if tag == "input" and data.get("id"):
            self.inputs[data["id"]] = data
        if tag == "label":
            self.labels.append(data)
        if tag == "nav" and data.get("aria-label"):
            self.nav_labels.add(data["aria-label"])
        if data.get("aria-live"):
            self.live_regions.add(data["aria-live"])


def check_site(site: pathlib.Path, versions: tuple[str, ...]) -> list[str]:
    """Check every generated page and return semantic or link problems."""
    site = site.resolve()
    problems: list[str] = []
    pages = sorted(site.rglob("*.html"))
    if not pages:
        return ["no HTML pages generated"]
    parsed: dict[pathlib.Path, PageParser] = {}
    for page in pages:
        parser = PageParser()
        parser.feed(page.read_text(encoding="utf-8"))
        parsed[page] = parser
        rel = page.relative_to(site)
        if not parser.lang:
            problems.append(f"{rel}: missing html lang")
        if not parser.has_title:
            problems.append(f"{rel}: missing title")
        if not parser.has_viewport:
            problems.append(f"{rel}: missing viewport meta")
        if parser.main_count != 1 or not parser.has_main:
            problems.append(f"{rel}: expected one main#main-content")
        if not parser.skip_link:
            problems.append(f"{rel}: missing skip link to #main-content")
        if rel.name != "index.html" or len(rel.parts) > 1:
            if "Documentation" not in parser.nav_labels:
                problems.append(f"{rel}: missing documentation nav label")
            if "Documentation version" not in parser.nav_labels:
                problems.append(f"{rel}: missing version nav label")
            if not any("for" in label for label in parser.labels):
                problems.append(f"{rel}: missing search label")
            if "polite" not in parser.live_regions:
                problems.append(f"{rel}: missing search live region")
    for page, parser in parsed.items():
        rel = page.relative_to(site)
        for href in parser.hrefs:
            parts = urlsplit(href)
            if (
                parts.scheme in {"http", "https", "mailto"}
                or not parts.path
                and not parts.fragment
            ):
                continue
            if parts.path:
                target = (page.parent / unquote(parts.path)).resolve()
                if not target.is_file():
                    problems.append(f"{rel}: broken link {href}")
                    continue
            else:
                target = page
            if parts.fragment:
                target_parsed = parsed.get(target)
                if (
                    target_parsed is None
                    or unquote(parts.fragment) not in target_parsed.ids
                ):
                    problems.append(f"{rel}: broken anchor {href}")
    for version in versions:
        index = site / version / "assets" / "search.json"
        if not index.is_file():
            problems.append(f"{version}: missing search index")
            continue
        entries = json.loads(index.read_text(encoding="utf-8"))
        if not entries:
            problems.append(f"{version}: empty search index")
        for entry in entries:
            if not (site / version / entry.get("path", "")).is_file():
                problems.append(f"{version}: search path missing {entry.get('path')}")
    return problems


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--site", type=pathlib.Path, required=True)
    parser.add_argument("--versions", default="stable,next")
    args = parser.parse_args()
    versions = tuple(part.strip() for part in args.versions.split(",") if part.strip())
    problems = check_site(args.site, versions)
    if problems:
        for problem in problems:
            print(f"docs-site: {problem}", file=sys.stderr)
        return 1
    print("docs-site: links, anchors and accessible landmarks validate")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
