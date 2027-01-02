#!/usr/bin/env python3
# SPDX-License-Identifier: MIT OR Apache-2.0
"""Build the offline versioned documentation site with navigation and search."""

from __future__ import annotations

import argparse
import html
import json
import pathlib
import posixpath
import re
import shutil
import sys
from typing import Iterable

ROOT = pathlib.Path(__file__).resolve().parents[2]
sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent))
import markdown_render as markdown  # noqa: E402

DEFAULT_VERSIONS = ("stable", "next")


def page_for(rel: str) -> str:
    """Map a repository Markdown path to its site page path."""
    if rel == "README.md":
        return "index.html"
    if rel.endswith(".md"):
        return rel[:-3] + ".html"
    return rel


def collect_docs(root: pathlib.Path) -> dict[str, str]:
    """Read README and every Markdown document under docs/."""
    docs: dict[str, str] = {}
    readme = root / "README.md"
    if readme.is_file():
        docs["README.md"] = readme.read_text(encoding="utf-8")
    for path in sorted((root / "docs").rglob("*.md")):
        docs[path.relative_to(root).as_posix()] = path.read_text(encoding="utf-8")
    for extra in (
        "packaging/README.md",
        "CONTRIBUTING.md",
        "SECURITY.md",
        "SUPPORT.md",
        "GOVERNANCE.md",
        "CODE_OF_CONDUCT.md",
        "MAINTAINERS.md",
        "CHANGELOG.md",
        "ROADMAP.md",
    ):
        path = root / extra
        if path.is_file() and extra not in docs:
            docs[extra] = path.read_text(encoding="utf-8")
    if not docs:
        raise RuntimeError("no Markdown documents found")
    return docs


def title_of(source: str, fallback: str) -> str:
    """Use the first level-one heading as a document title."""
    for line in source.splitlines():
        match = re.match(r"^#\s+(.+?)\s*#*\s*$", line)
        if match:
            return markdown._plain(match.group(1))  # noqa: SLF001
    return fallback


def rewrite_factory(current_rel: str, current_page: str):
    """Build a link rewriter from Markdown source paths to site page paths."""
    base = posixpath.dirname(current_rel) or "."

    def rewrite(target: str) -> str:
        if target.startswith(("http://", "https://", "mailto:", "#")):
            return target
        path, marker, anchor = target.partition("#")
        if not path:
            return target
        resolved = posixpath.normpath(posixpath.join(base, path))
        if resolved.endswith(".md"):
            href = posixpath.relpath(
                page_for(resolved), posixpath.dirname(current_page) or "."
            )
            return href + (marker + anchor if marker else "")
        if resolved.startswith("docs/assets/"):
            return posixpath.relpath(resolved, posixpath.dirname(current_page) or ".")
        return target

    return rewrite


def nav_html(
    entries: list[tuple[str, str]], current_page: str, root_prefix: str
) -> str:
    """Render the accessible sidebar navigation."""
    items = []
    for title, page in entries:
        href = html.escape(root_prefix + page, quote=True)
        current = ' aria-current="page"' if page == current_page else ""
        items.append(f'<li><a href="{href}"{current}>{html.escape(title)}</a></li>')
    return (
        '<nav aria-label="Documentation"><h2>Documentation</h2><ul>'
        + "".join(items)
        + "</ul></nav>"
    )


def version_links(version: str, page: str, versions: Iterable[str]) -> str:
    """Render stable/next version links that preserve the current page."""
    start = posixpath.dirname(page) or "."
    links = []
    for other in versions:
        target = f"../{other}/{page}"
        href = posixpath.relpath(target, start)
        current = ' aria-current="page"' if other == version else ""
        links.append(
            f'<a href="{html.escape(href, quote=True)}"{current}>{html.escape(other)}</a>'
        )
    return "".join(links)


def render_page(
    *,
    version: str,
    versions: tuple[str, ...],
    page: str,
    title: str,
    body: str,
    nav: str,
) -> str:
    """Wrap one rendered document in the shared accessible page shell."""
    depth = page.count("/")
    prefix = "../" * depth
    versions_html = version_links(version, page, versions)
    return f"""<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>{html.escape(title)} - Replen docs ({html.escape(version)})</title>
<link rel="stylesheet" href="{prefix}assets/site.css">
<script defer src="{prefix}assets/site.js"></script>
</head>
<body data-root="{prefix}">
<a class="skip-link" href="#main-content">Skip to content</a>
<header class="topbar">
<a class="brand" href="{prefix}index.html">Replen</a>
<nav class="versions" aria-label="Documentation version">
<span>Version</span>
{versions_html}
</nav>
</header>
<div class="layout">
<aside class="sidebar">
<div class="search" role="search">
<label for="doc-search">Search documentation</label>
<input id="doc-search" type="search" placeholder="Search docs" autocomplete="off">
<ul id="search-results" aria-live="polite"></ul>
</div>
{nav}
</aside>
<main id="main-content" tabindex="-1">
<article class="content">
{body}
</article>
<footer><p>Generated locally from the repository.</p></footer>
</main>
</div>
</body>
</html>
"""


SITE_CSS = """\
:root {
  color-scheme: light dark;
  --bg: #f7f8fa;
  --panel: #ffffff;
  --text: #1b1f24;
  --muted: #52606d;
  --border: #d7dde5;
  --accent: #0b5fff;
}
@media (prefers-color-scheme: dark) {
  :root {
    --bg: #11151b;
    --panel: #181e27;
    --text: #e8edf4;
    --muted: #a5b1c2;
    --border: #2c3645;
    --accent: #7ab7ff;
  }
}
* { box-sizing: border-box; }
html { scroll-behavior: smooth; }
body { margin: 0; background: var(--bg); color: var(--text); font: 16px/1.6 system-ui, sans-serif; }
a { color: var(--accent); }
a:focus-visible, input:focus-visible { outline: 3px solid var(--accent); outline-offset: 2px; }
.skip-link { position: absolute; left: 1rem; top: -100px; padding: .6rem 1rem; background: var(--panel); z-index: 10; }
.skip-link:focus { top: 1rem; }
.topbar { display: flex; flex-wrap: wrap; gap: 1rem; align-items: center; justify-content: space-between; padding: .75rem 1.25rem; background: var(--panel); border-bottom: 1px solid var(--border); }
.brand { font-weight: 700; text-decoration: none; }
.versions { display: flex; gap: .5rem; align-items: center; }
.versions a { padding: .2rem .55rem; border: 1px solid var(--border); border-radius: 999px; text-decoration: none; }
.versions a[aria-current="page"] { background: var(--accent); color: white; border-color: var(--accent); }
.layout { display: grid; grid-template-columns: minmax(14rem, 18rem) minmax(0, 1fr); min-height: calc(100vh - 3.5rem); }
.sidebar { padding: 1rem; border-right: 1px solid var(--border); background: var(--panel); overflow-wrap: anywhere; }
.search label { display: block; font-weight: 600; margin-bottom: .35rem; }
.search input { width: 100%; padding: .5rem; border: 1px solid var(--border); border-radius: .4rem; background: var(--bg); color: var(--text); }
#search-results { list-style: none; padding: 0; margin: .5rem 0 1rem; }
#search-results li { margin: .25rem 0; }
.sidebar nav ul { list-style: none; padding: 0; margin: 0; }
.sidebar nav li { margin: .15rem 0; }
.sidebar nav a { display: block; padding: .25rem .4rem; border-radius: .3rem; text-decoration: none; }
.sidebar nav a[aria-current="page"] { background: color-mix(in srgb, var(--accent) 16%, transparent); font-weight: 700; }
main { padding: 1.5rem clamp(1rem, 4vw, 3.5rem); max-width: 72rem; }
.content h1, .content h2, .content h3 { line-height: 1.25; scroll-margin-top: 1rem; }
pre { overflow-x: auto; padding: 1rem; background: var(--panel); border: 1px solid var(--border); border-radius: .5rem; }
code { font-family: ui-monospace, SFMono-Regular, Consolas, monospace; font-size: .92em; }
.table-wrap { overflow-x: auto; }
table { border-collapse: collapse; width: 100%; margin: 1rem 0; }
th, td { text-align: left; padding: .5rem; border: 1px solid var(--border); vertical-align: top; }
blockquote { margin: 1rem 0; padding-left: 1rem; border-left: 4px solid var(--accent); color: var(--muted); }
footer { margin-top: 3rem; color: var(--muted); border-top: 1px solid var(--border); }
@media (max-width: 800px) {
  .layout { grid-template-columns: 1fr; }
  .sidebar { border-right: 0; border-bottom: 1px solid var(--border); }
}
@media (prefers-reduced-motion: reduce) {
  html { scroll-behavior: auto; }
}
"""

SITE_JS = """\
(function () {
  "use strict";
  var input = document.getElementById("doc-search");
  var list = document.getElementById("search-results");
  if (!input || !list) return;
  var root = document.body.dataset.root || "";
  var indexPromise = null;
  function loadIndex() {
    if (!indexPromise) {
      indexPromise = fetch(root + "assets/search.json").then(function (response) {
        if (!response.ok) throw new Error("search index unavailable");
        return response.json();
      }).catch(function () { return []; });
    }
    return indexPromise;
  }
  function clear() { while (list.firstChild) list.removeChild(list.firstChild); }
  input.addEventListener("input", function () {
    var query = input.value.trim().toLowerCase();
    clear();
    if (!query) return;
    loadIndex().then(function (items) {
      clear();
      var matches = items.map(function (item) {
        var title = item.title.toLowerCase();
        var headings = item.headings.join(" ").toLowerCase();
        var text = item.text.toLowerCase();
        var score = (title.indexOf(query) !== -1 ? 10 : 0) +
          (headings.indexOf(query) !== -1 ? 5 : 0) +
          (text.indexOf(query) !== -1 ? 1 : 0);
        return { item: item, score: score };
      }).filter(function (entry) { return entry.score > 0; })
        .sort(function (a, b) { return b.score - a.score || a.item.title.localeCompare(b.item.title); })
        .slice(0, 12)
        .map(function (entry) { return entry.item; });
      if (!matches.length) {
        var empty = document.createElement("li");
        empty.textContent = "No matches";
        list.appendChild(empty);
        return;
      }
      matches.forEach(function (item) {
        var li = document.createElement("li");
        var link = document.createElement("a");
        link.href = root + item.path;
        link.textContent = item.title;
        li.appendChild(link);
        list.appendChild(li);
      });
    });
  });
})();
"""


def render_landing(versions: tuple[str, ...]) -> str:
    """Render the root version chooser."""
    links = "".join(
        f'<li><a href="{html.escape(version)}/index.html">{html.escape(version)}</a></li>'
        for version in versions
    )
    return f"""<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>Replen documentation</title>
<link rel="stylesheet" href="{versions[0]}/assets/site.css">
</head>
<body>
<a class="skip-link" href="#main-content">Skip to content</a>
<header class="topbar"><span class="brand">Replen documentation</span></header>
<main id="main-content" tabindex="-1">
<h1>Replen documentation</h1>
<p>Choose a documentation version:</p>
<ul>{links}</ul>
</main>
</body>
</html>
"""


def build_docs(
    root: pathlib.Path,
    out_dir: pathlib.Path,
    versions: tuple[str, ...] = DEFAULT_VERSIONS,
) -> dict[str, object]:
    """Build all requested version trees and return a summary manifest."""
    docs = collect_docs(root)
    entries = sorted(
        ((title_of(source, rel), page_for(rel)) for rel, source in docs.items()),
        key=lambda item: (
            item[1] != "index.html",
            item[1].startswith("docs/references/"),
            item[0].lower(),
        ),
    )
    if out_dir.exists():
        shutil.rmtree(out_dir)
    out_dir.mkdir(parents=True)
    manifest: dict[str, object] = {"versions": list(versions), "pages": []}
    for version in versions:
        version_dir = out_dir / version
        version_dir.mkdir(parents=True)
        assets = version_dir / "assets"
        assets.mkdir()
        for license_name in ("LICENSE-MIT", "LICENSE-APACHE"):
            license_file = root / license_name
            if license_file.is_file():
                shutil.copy2(license_file, version_dir / license_name)
        (assets / "site.css").write_text(SITE_CSS, encoding="utf-8")
        (assets / "site.js").write_text(SITE_JS, encoding="utf-8")
        search_items = []
        for rel, source in docs.items():
            page = page_for(rel)
            title = title_of(source, rel)
            body, headings = markdown.render_markdown(
                source, rewrite_factory(rel, page)
            )
            prefix = "../" * page.count("/")
            nav = nav_html(entries, page, prefix)
            rendered = render_page(
                version=version,
                versions=versions,
                page=page,
                title=title,
                body=body,
                nav=nav,
            )
            destination = version_dir / page
            destination.parent.mkdir(parents=True, exist_ok=True)
            destination.write_text(rendered, encoding="utf-8")
            plain = re.sub(r"\s+", " ", re.sub(r"[#*|>\[\]()]", " ", source))
            search_items.append(
                {
                    "title": title,
                    "path": page,
                    "headings": [heading[2] for heading in headings],
                    "text": plain[:4000],
                }
            )
            manifest["pages"].append(f"{version}/{page}")  # type: ignore[union-attr]
        (assets / "search.json").write_text(
            json.dumps(search_items, indent=2, sort_keys=True) + "\n",
            encoding="utf-8",
        )
        source_assets = root / "docs" / "assets"
        if source_assets.is_dir():
            shutil.copytree(source_assets, version_dir / "docs" / "assets")
        source_examples = root / "examples"
        if source_examples.is_dir():
            shutil.copytree(
                source_examples, version_dir / "examples", dirs_exist_ok=True
            )
    (out_dir / "index.html").write_text(render_landing(versions), encoding="utf-8")
    manifest["search_entries"] = len(search_items)
    return manifest


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--root", type=pathlib.Path, default=ROOT)
    parser.add_argument("--out", type=pathlib.Path, required=True)
    parser.add_argument("--versions", default="stable,next")
    args = parser.parse_args()
    versions = tuple(part.strip() for part in args.versions.split(",") if part.strip())
    if not versions or any(part not in {"stable", "next"} for part in versions):
        print("docs-site: versions must be stable, next", file=sys.stderr)
        return 2
    manifest = build_docs(args.root, args.out, versions)
    print(json.dumps(manifest, indent=2, sort_keys=True))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
