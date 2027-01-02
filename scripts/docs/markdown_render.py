#!/usr/bin/env python3
# SPDX-License-Identifier: MIT OR Apache-2.0
"""Small deterministic Markdown renderer for the offline docs site (stdlib only)."""

from __future__ import annotations

import html
import re
from typing import Callable

BT = chr(96)
CODE_SPAN = re.compile(BT + r"([^" + BT + r"]+)" + BT)
IMAGE = re.compile(r"!\[([^\]]*)\]\(([^)]+)\)")
LINK = re.compile(r"\[([^\]]+)\]\(([^)]+)\)")
HEADING = re.compile(r"^(#{1,6})\s+(.+?)\s*#*\s*$")
FENCE = re.compile(r"^\s*(" + re.escape(BT * 3) + r"+|~{3,})\s*([A-Za-z0-9_+-]*)\s*$")
LIST_ITEM = re.compile(r"^(\s*)([-*+]|\d+\.)\s+(.*)$")
TABLE_SEP = re.compile(r"^\s*\|?\s*:?-{3,}:?\s*(\|\s*:?-{3,}:?\s*)+\|?\s*$")


def slugify(text: str) -> str:
    """Return an ASCII heading anchor."""
    plain = re.sub(BT + r"([^" + BT + r"]+)" + BT, r"\1", text)
    plain = re.sub(r"\[([^\]]+)\]\([^)]+\)", r"\1", plain)
    plain = re.sub(r"[^A-Za-z0-9]+", "-", plain.lower()).strip("-")
    return plain or "section"


def _plain(text: str) -> str:
    text = CODE_SPAN.sub(r"\1", text)
    text = LINK.sub(r"\1", text)
    return html.unescape(text).strip()


def render_inline(text: str, rewrite_link: Callable[[str], str]) -> str:
    """Render inline Markdown with escaped HTML and rewritten links."""
    stash: list[str] = []

    def keep(value: str) -> str:
        stash.append(value)
        return f"\x00{len(stash) - 1}\x00"

    text = CODE_SPAN.sub(
        lambda m: keep("<code>" + html.escape(m.group(1)) + "</code>"), text
    )

    def image(match: re.Match[str]) -> str:
        alt = html.escape(match.group(1), quote=True)
        target = html.unescape(match.group(2)).strip()
        src = html.escape(rewrite_link(target), quote=True)
        return keep(f'<img src="{src}" alt="{alt}" loading="lazy">')

    text = IMAGE.sub(image, text)
    escaped = html.escape(text)

    def link(match: re.Match[str]) -> str:
        label = match.group(1)
        target = html.unescape(match.group(2)).strip()
        href = html.escape(rewrite_link(target), quote=True)
        return f'<a href="{href}">{label}</a>'

    escaped = LINK.sub(link, escaped)
    escaped = re.sub(r"\*\*([^*]+)\*\*", r"<strong>\1</strong>", escaped)
    escaped = re.sub(r"(?<!\*)\*([^*\n]+)\*(?!\*)", r"<em>\1</em>", escaped)
    for _ in range(3):
        for index, value in enumerate(stash):
            escaped = escaped.replace(f"\x00{index}\x00", value)
    return escaped


def split_table_row(line: str) -> list[str]:
    """Split a markdown table row into trimmed cell strings."""
    stripped = line.strip()
    if stripped.startswith("|"):
        stripped = stripped[1:]
    if stripped.endswith("|"):
        stripped = stripped[:-1]
    return [cell.strip() for cell in stripped.split("|")]


def render_markdown(
    source: str,
    rewrite_link: Callable[[str], str] | None = None,
    *,
    heading_offset: int = 0,
) -> tuple[str, list[tuple[int, str, str]]]:
    """Render Markdown to HTML and return (html, headings[(level, id, text)])."""
    rewrite = rewrite_link or (lambda value: value)
    lines = source.replace("\r\n", "\n").replace("\r", "\n").split("\n")
    out: list[str] = []
    headings: list[tuple[int, str, str]] = []
    used_ids: dict[str, int] = {}
    index = 0

    def unique_id(title: str) -> str:
        base = slugify(title)
        count = used_ids.get(base, 0)
        used_ids[base] = count + 1
        return base if count == 0 else f"{base}-{count + 1}"

    def is_block_start(line: str) -> bool:
        return bool(
            FENCE.match(line)
            or HEADING.match(line)
            or LIST_ITEM.match(line)
            or line.lstrip().startswith("> ")
            or line.strip() == "---"
        )

    while index < len(lines):
        line = lines[index]
        fence = FENCE.match(line)
        if fence:
            marker = fence.group(1)
            language = fence.group(2)
            buffer: list[str] = []
            index += 1
            while index < len(lines) and not lines[index].strip().startswith(
                marker[:3]
            ):
                buffer.append(lines[index])
                index += 1
            index += 1
            cls = f' class="language-{html.escape(language)}"' if language else ""
            code = html.escape("\n".join(buffer))
            out.append(f"<pre><code{cls}>{code}</code></pre>")
            continue
        heading = HEADING.match(line)
        if heading:
            level = min(6, max(1, len(heading.group(1)) + heading_offset))
            title = heading.group(2).strip()
            anchor = unique_id(title)
            headings.append((level, anchor, _plain(title)))
            out.append(
                f'<h{level} id="{anchor}">{render_inline(title, rewrite)}</h{level}>'
            )
            index += 1
            continue
        if line.strip() in {"---", "***", "___"}:
            out.append("<hr>")
            index += 1
            continue
        if line.lstrip().startswith("|") and index + 1 < len(lines):
            if TABLE_SEP.match(lines[index + 1]):
                headers = split_table_row(line)
                index += 2
                rows: list[list[str]] = []
                while index < len(lines) and lines[index].lstrip().startswith("|"):
                    rows.append(split_table_row(lines[index]))
                    index += 1
                out.append('<div class="table-wrap"><table><thead><tr>')
                out.extend(
                    f"<th>{render_inline(cell, rewrite)}</th>" for cell in headers
                )
                out.append("</tr></thead><tbody>")
                for row in rows:
                    cells = row + [""] * (len(headers) - len(row))
                    out.append("<tr>")
                    out.extend(
                        f"<td>{render_inline(cell, rewrite)}</td>"
                        for cell in cells[: len(headers)]
                    )
                    out.append("</tr>")
                out.append("</tbody></table></div>")
                continue
        if LIST_ITEM.match(line):
            ordered = bool(re.match(r"^\s*\d+\.", line))
            tag = "ol" if ordered else "ul"
            out.append(f"<{tag}>")
            while index < len(lines):
                item = LIST_ITEM.match(lines[index])
                if not item or bool(re.match(r"^\s*\d+\.", lines[index])) != ordered:
                    break
                text = item.group(3)
                index += 1
                while (
                    index < len(lines)
                    and lines[index].strip()
                    and not is_block_start(lines[index])
                    and not LIST_ITEM.match(lines[index])
                ):
                    text += " " + lines[index].strip()
                    index += 1
                out.append(f"<li>{render_inline(text, rewrite)}</li>")
            out.append(f"</{tag}>")
            continue
        if line.lstrip().startswith("> "):
            buffer = []
            while index < len(lines) and lines[index].lstrip().startswith("> "):
                buffer.append(lines[index].lstrip()[2:])
                index += 1
            body = render_inline(" ".join(buffer), rewrite)
            out.append(f"<blockquote><p>{body}</p></blockquote>")
            continue
        if not line.strip():
            index += 1
            continue
        paragraph = [line.strip()]
        index += 1
        while (
            index < len(lines)
            and lines[index].strip()
            and not is_block_start(lines[index])
            and not (
                lines[index].lstrip().startswith("|")
                and index + 1 < len(lines)
                and TABLE_SEP.match(lines[index + 1])
            )
        ):
            paragraph.append(lines[index].strip())
            index += 1
        out.append(f"<p>{render_inline(' '.join(paragraph), rewrite)}</p>")

    return "\n".join(out), headings
