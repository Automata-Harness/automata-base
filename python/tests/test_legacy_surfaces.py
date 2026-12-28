# SPDX-License-Identifier: MIT OR Apache-2.0
"""Legacy agent surfaces are absent; the canonical automata namespace is bound."""

from __future__ import annotations

import pytest
from automata_runtime.namespace import new_namespace


def test_new_namespace_binds_automata_and_not_retired_surfaces() -> None:
    namespace = new_namespace()
    assert "automata" in namespace
    assert "tools" not in namespace
    assert "bash" not in namespace
    source = "def probe():\n    return (tools, bash)\nprobe()"
    with pytest.raises(NameError):
        exec(compile(source, "<test>", "exec"), namespace)  # noqa: S102
