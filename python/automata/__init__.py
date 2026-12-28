# SPDX-License-Identifier: MIT OR Apache-2.0
"""Pre-bound automata namespace for Python terminal tools.

Every callable has the canonical identity `automata.<module>.<tool>`. Modules
(`fs`, `git`, `knowledge`, `todo`, `workspace`, `terminal`) load lazily on
attribute access. Unregistered modules/tools and unpermitted RPC methods are
refused with the available catalog; `tools.*` does not exist.
"""

from __future__ import annotations

import sys
import types
from typing import override

from automata_runtime.automata_api import get_root as _get_root

__all__ = ["fs", "git", "knowledge", "terminal", "todo", "workspace"]

_root = _get_root()

_PACKAGE_ATTRS = frozenset(
    {
        "__all__",
        "__builtins__",
        "__cached__",
        "__doc__",
        "__file__",
        "__loader__",
        "__name__",
        "__package__",
        "__path__",
        "__spec__",
        "_root",
    }
)


class _AutomataPackage(types.ModuleType):
    """Route package attribute access through the pre-bound root surface.

    Importing a generated submodule would otherwise bind the raw module on this
    package and bypass the permission-filtered surface with its dynamic tools.
    """

    @override
    def __getattribute__(self, name: str) -> object:
        if name in _PACKAGE_ATTRS or (name.startswith("__") and name.endswith("__")):
            return types.ModuleType.__getattribute__(self, name)
        return getattr(_root, name)


sys.modules[__name__].__class__ = _AutomataPackage


def __getattr__(name: str) -> object:
    """Load an allowed automata module lazily or name the module catalog."""
    return getattr(_root, name)


def __dir__() -> list[str]:
    """Return allowed automata module names and the root's own attributes."""
    package = {
        "__all__",
        "__doc__",
        "__file__",
        "__name__",
        "__package__",
        "__path__",
        "__spec__",
    }
    return sorted(package | set(dir(_root)))
