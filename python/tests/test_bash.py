# SPDX-License-Identifier: MIT OR Apache-2.0
"""Shell execution is forbidden; one direct-argv process remains."""

from __future__ import annotations

from typing import TYPE_CHECKING

from automata_runtime import shell_policy
from automata_runtime.namespace import new_namespace

if TYPE_CHECKING:
    import pytest
    from driver import RuntimeProcess


def test_bash_is_not_bound_and_shell_capabilities_are_refused(
    runtime: RuntimeProcess,
) -> None:
    assert "bash" not in new_namespace()
    unbound = runtime.execute("bash('true')")
    assert unbound["status"] == "error", unbound
    assert "NameError" in str(unbound.get("error"))
    refused = runtime.execute("ai.proc.bash(script='true')")
    assert refused["status"] == "error", refused
    assert "automata.policy.shell_forbidden" in str(refused.get("error"))


def test_kernel_test_bash_switch_allows_legacy_shell_fixtures(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    assert shell_policy.shell_refusal("proc.bash", {"script": "true"}) is not None
    monkeypatch.setenv("AUTOMATA_KERNEL_TEST_BASH", "1")
    assert shell_policy.shell_refusal("proc.bash", {"script": "true"}) is None
    assert (
        shell_policy.shell_refusal("proc.run", {"argv": ["bash", "-c", "true"]}) is None
    )


def test_shell_interpreters_are_refused_in_argv(runtime: RuntimeProcess) -> None:
    for argv in (
        ["bash", "-c", "true"],
        ["/bin/sh", "-c", "true"],
        ["/usr/bin/env", "bash", "-c", "true"],
    ):
        done = runtime.execute(f"ai.proc.run(argv={argv!r})")
        assert done["status"] == "error", done
        assert "automata.policy.shell_forbidden" in str(done.get("error"))
