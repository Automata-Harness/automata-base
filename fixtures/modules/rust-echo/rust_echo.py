# ruff: noqa: INP001
"""Typed Python public API backed internally by the Rust extension."""

from __future__ import annotations

from typing import cast

import replen_native  # ty: ignore[import-not-found]


def echo(text: str) -> str:
    """Echo text through the Rust binding."""
    return cast("str", replen_native.echo(text))


def add(left: int, right: int) -> int:
    """Add integers through the Rust binding."""
    return cast("int", replen_native.add(left, right))
