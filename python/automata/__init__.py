# SPDX-License-Identifier: MIT OR Apache-2.0
"""Pre-bound automata namespace for Python terminal tools.

Every callable has the canonical identity `automata.<module>.<tool>`. Modules
(`fs`, `git`, `knowledge`, `todo`, `workspace`, `terminal`) load lazily on
attribute access. Unregistered modules/tools and unpermitted RPC methods are
refused with the available catalog; `tools.*` does not exist.
"""

from __future__ import annotations

from automata_runtime.automata_api import get_root as _get_root

__all__ = ["fs", "git", "knowledge", "terminal", "todo", "workspace"]

_root = _get_root()


def __getattr__(name: str) -> object:
    """Load an allowed automata module lazily or name the module catalog."""
    return getattr(_root, name)


def __dir__() -> list[str]:
    """Return allowed automata module names and module attributes."""
    return sorted(set(globals()) | set(dir(_root)))
