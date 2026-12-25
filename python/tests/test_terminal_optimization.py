# SPDX-License-Identifier: MIT OR Apache-2.0
"""T-19 optimization guard tests for persistence, snapshots and package loading."""

from __future__ import annotations

import json
from typing import TYPE_CHECKING, cast

from automata_runtime.terminal_host import TerminalHost

if TYPE_CHECKING:
    import pathlib

    import pytest


def as_dict(value: object) -> dict[str, object]:
    assert isinstance(value, dict)
    return cast("dict[str, object]", value)


def test_state_persist_and_snapshot_redact_tombstones_and_generated_from(
    tmp_path: pathlib.Path,
) -> None:
    ws = tmp_path / "ws"
    ws.mkdir()
    secret = "canary-t19-secret-67890"  # noqa: S105
    state = tmp_path / "state"
    host = TerminalHost(ws, state_dir=state, secrets=[secret], yield_ms=0)
    host.call_json_tool("chat", "main", "terminal_create", {"id": "dead"})
    terminated = as_dict(
        host.call_json_tool(
            "chat",
            "main",
            "terminal_terminate",
            {
                "id": "dead",
                "reason": "reason " + secret,
                "transcript_ref": "ref-" + secret,
            },
        )
    )
    assert secret not in json.dumps(terminated)
    snapshot = as_dict(host.snapshot("chat", generated_from="compaction " + secret))
    assert secret not in json.dumps(snapshot)
    ref = str(as_dict(terminated["tombstone"])["transcript_ref"])
    assert host.transcript(ref) == []
    state_bytes = (state / "terminal-registry.json").read_bytes()
    assert secret.encode("utf-8") not in state_bytes
    assert b"[REDACTED]" in state_bytes
    host.close()


def test_persist_does_not_reinvoke_recursive_redaction_on_redacted_state(
    tmp_path: pathlib.Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    ws = tmp_path / "ws"
    ws.mkdir()
    host = TerminalHost(ws, state_dir=tmp_path / "state", yield_ms=0)
    host.call_json_tool("chat", "main", "terminal_run", {"code": "print('ok')"})

    def forbidden(_value: object) -> object:
        raise AssertionError("persist must not re-redact already redacted state")

    monkeypatch.setattr(host.redactor, "redact", forbidden)
    host._persist()
    host.close()


def test_package_loading_is_namespace_lazy_and_cache_reused(
    tmp_path: pathlib.Path,
) -> None:
    ws = tmp_path / "ws"
    ws.mkdir()
    host = TerminalHost(ws, yield_ms=0)
    todo = host._packages_or_load(namespace="todo")
    assert "todo" in todo
    assert set(todo) == {"todo"}
    full = host._packages_or_load()
    assert {"git", "knowledge", "todo", "workspace"} <= set(full)
    host.close()
