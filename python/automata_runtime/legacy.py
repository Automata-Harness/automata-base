# SPDX-License-Identifier: MIT OR Apache-2.0
"""Typed removal errors for retired agent surfaces."""

from __future__ import annotations

from typing import override


class LegacySurfaceRemovedError(RuntimeError):
    """Typed refusal for an invocation of a retired legacy surface."""

    code = "tool.removed"

    def __init__(self, surface: str, replacement: str) -> None:
        """Store the removed surface and its canonical replacement hint."""
        self.surface = surface
        self.replacement = replacement
        super().__init__(
            f"{self.code}: '{surface}' was removed; use '{replacement}' instead"
        )


class LegacyToolsRoot:
    """Refusing proxy for the retired tools namespace."""

    def __getattr__(self, name: str) -> object:
        """Refuse any tools.<namespace> access with a typed removal error."""
        surface = f"tools.{name}"
        raise LegacySurfaceRemovedError(
            surface,
            "automata.<module>.<tool> or automata.terminal.run",
        )

    def __call__(self, *_args: object, **_kwargs: object) -> object:
        """Refuse a direct tools() call with a typed removal error."""
        surface = "tools"
        raise LegacySurfaceRemovedError(
            surface,
            "automata.<module>.<tool> or automata.terminal.run",
        )

    @override
    def __repr__(self) -> str:
        """Describe the retired proxy without exposing any tools."""
        return "<removed legacy tools namespace>"


def install_legacy_tools() -> LegacyToolsRoot:
    """Return the refusing legacy proxy bound only for typed removal errors."""
    return LegacyToolsRoot()
