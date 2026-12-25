# SPDX-License-Identifier: MIT OR Apache-2.0
"""Canonical automata.environment tools (generated; do not edit)."""

from __future__ import annotations

from typing import TYPE_CHECKING, cast

from automata_runtime.automata_api import (
    invoke as _invoke,
)
from automata_runtime.automata_api import (
    module_attribute_error as _module_attribute_error,
)

if TYPE_CHECKING:
    import builtins

__all__ = [
    "prepare",
]


def prepare(
    profile: str,
    parameters: dict[str, str] | None = None,
) -> dict[str, object]:
    """Prepare and cache a named classic Nix environment profile.

    Signature:
        automata.environment.prepare(profile: str, parameters: dict[str, str] | None = None) -> dict[str, object]

    Args:
        profile: Environment profile name.
        parameters: Typed extension parameters allowed by the profile.

    """
    return cast(
        "dict[str, object]",
        _invoke(
            "automata.environment.prepare",
            {
                "profile": profile,
                "parameters": parameters,
            },
        ),
    )


def __getattr__(name: str) -> object:
    """Refuse an unknown tool with the module catalog."""
    module_name = "environment"
    raise _module_attribute_error(module_name, name)


def __dir__() -> builtins.list[str]:
    """Return the module's canonical tool names."""
    return sorted(__all__)
