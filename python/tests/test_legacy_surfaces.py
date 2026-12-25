# SPDX-License-Identifier: MIT OR Apache-2.0
"""T-14 typed removal errors for retired agent surfaces."""

from __future__ import annotations

from typing import Any, cast

import pytest
from automata_runtime.legacy import LegacySurfaceRemovedError
from automata_runtime.namespace import new_namespace


def test_tools_namespace_is_a_typed_removal_proxy() -> None:
    namespace = new_namespace()
    tools = cast("Any", namespace["tools"])
    assert repr(tools) == "<removed legacy tools namespace>"
    with pytest.raises(LegacySurfaceRemovedError) as attr:
        _ = tools.git  # type: ignore[attr-defined]
    assert attr.value.code == "tool.removed"
    assert "automata.<module>.<tool>" in str(attr.value)
    assert "automata.terminal.run" in str(attr.value)
    with pytest.raises(LegacySurfaceRemovedError) as call:
        tools()
    assert call.value.code == "tool.removed"
    assert "tools.git" in str(attr.value)
