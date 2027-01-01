"""Naive SQLite FTS5 window-search baseline for the harness benchmark."""

from __future__ import annotations

import os
import re
import sqlite3
from pathlib import Path
from typing import Any

STOPWORDS = {
    "a",
    "an",
    "and",
    "are",
    "as",
    "at",
    "be",
    "by",
    "for",
    "from",
    "how",
    "in",
    "into",
    "is",
    "it",
    "of",
    "on",
    "or",
    "that",
    "the",
    "this",
    "to",
    "what",
    "when",
    "where",
    "which",
    "who",
    "why",
    "with",
    "workspace",
}


def _root() -> Path:
    env = os.environ.get("REPLEN_WORKSPACE_ROOT")
    return Path(env).resolve() if env else Path.cwd().resolve()


def _split_identifier(name: str) -> list[str]:
    parts = re.sub(r"([a-z0-9])([A-Z])", r"\1 \2", name)
    parts = re.sub(r"[^A-Za-z0-9]+", " ", parts)
    return [p.lower() for p in parts.split() if len(p) > 1 or p.isdigit()]


def _tokens(text: str) -> list[str]:
    out: list[str] = []
    for word in re.findall(r"[A-Za-z_][A-Za-z0-9_]*|[0-9]+", text):
        for token in _split_identifier(word) or [word.lower()]:
            if token not in STOPWORDS and len(token) > 1:
                out.append(token)
    seen: set[str] = set()
    unique: list[str] = []
    for token in out:
        if token not in seen:
            seen.add(token)
            unique.append(token)
    return unique


def search(
    queries: str | list[str] | None = None,
    limit: int = 5,
    query: str | None = None,
) -> dict[str, Any]:
    """Search 40-line windows with FTS5 and return path/line/snippet results."""
    if queries is None:
        queries = query if query is not None else []
    query_text = " ".join(queries) if isinstance(queries, list) else str(queries)
    terms = _tokens(query_text)
    if not terms:
        return {"query": queries, "matched": 0, "results": []}
    db_path = _root() / ".replen" / "bench" / "naive.sqlite"
    if not db_path.is_file():
        raise ValueError(f"naive database not found at {db_path}")
    match = " OR ".join('"' + term.replace('"', '""') + '"' for term in terms[:60])
    conn = sqlite3.connect(db_path)
    conn.row_factory = sqlite3.Row
    try:
        rows = conn.execute(
            "SELECT path, start, end, text, bm25(chunks) AS rank FROM chunks WHERE chunks MATCH ? ORDER BY rank LIMIT ?",
            (match, max(1, min(int(limit), 25))),
        ).fetchall()
    finally:
        conn.close()
    results = []
    for row in rows:
        lines = str(row["text"]).splitlines()
        start = int(row["start"])
        hit_idx = 0
        for idx, line in enumerate(lines):
            if any(term in line.lower() for term in terms):
                hit_idx = idx
                break
        snippet = "\n".join(lines[max(0, hit_idx - 3) : hit_idx + 6])
        results.append(
            {
                "path": str(row["path"]),
                "line": start + hit_idx,
                "end_line": start + len(lines) - 1,
                "snippet": snippet,
                "rank": float(row["rank"]),
            }
        )
    return {"query": queries, "matched": len(results), "results": results}
