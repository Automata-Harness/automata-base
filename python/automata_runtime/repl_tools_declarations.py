# SPDX-License-Identifier: MIT OR Apache-2.0
"""Validation for declarative REPL-Tool manifest fields."""

# ruff: noqa: EM102, TRY003, TRY004
from __future__ import annotations

_GLOB_CHARS = frozenset("*?[]\\")
_PREFIX = ".automata/"


def parse_bash_patterns(value: object, context: str) -> list[list[str]]:
    """Validate a list of argv prefixes banned in favour of one Python tool."""
    if not isinstance(value, list):
        raise ValueError(f"{context}: deny_bash must be a list of argv lists")
    patterns: list[list[str]] = []
    for index, raw in enumerate(value):
        if not isinstance(raw, list) or not raw:
            raise ValueError(f"{context}: deny_bash[{index}] must be a non-empty list")
        pattern: list[str] = []
        for token in raw:
            if (
                not isinstance(token, str)
                or not token
                or "\x00" in token
                or "\n" in token
                or "\r" in token
            ):
                raise ValueError(
                    f"{context}: deny_bash[{index}] tokens must be non-empty single-line strings"
                )
            pattern.append(token)
        patterns.append(pattern)
    return patterns


def parse_gitignore_paths(value: object, context: str) -> list[str]:
    """Validate concrete workspace paths below `.automata`."""
    if not isinstance(value, list):
        raise ValueError(f"{context}: gitignore must be a list of paths")
    paths: list[str] = []
    for index, raw in enumerate(value):
        if not isinstance(raw, str) or not raw.startswith(_PREFIX):
            raise ValueError(
                f"{context}: gitignore[{index}] must start with {_PREFIX!r}"
            )
        if any(character in raw for character in ("\x00", "\n", "\r", "\\")):
            raise ValueError(
                f"{context}: gitignore[{index}] contains a forbidden character"
            )
        if any(character in _GLOB_CHARS for character in raw):
            raise ValueError(
                f"{context}: gitignore[{index}] must be a concrete path, not a glob"
            )
        relative = raw[len(_PREFIX) :]
        parts = relative.split("/")
        if (
            not relative
            or any(part in {"", ".", ".."} for part in parts)
            or raw == ".automata/.gitignore"
        ):
            raise ValueError(
                f"{context}: gitignore[{index}] must name a concrete path below .automata"
            )
        paths.append(raw)
    return paths


def gitignore_rule(path: str) -> str:
    """Turn a validated workspace path into an anchored .automata rule."""
    return "/" + path.removeprefix(_PREFIX)
