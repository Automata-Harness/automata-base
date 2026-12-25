# SPDX-License-Identifier: MIT OR Apache-2.0
"""T-17 replay divergence diagnostics, seeded replay and generation checks."""

from __future__ import annotations

import copy
import dataclasses
import json
import os
import pathlib
import subprocess
import sys
from typing import cast

import pytest
from automata_runtime.journal import (
    canonical_json,
    validate_journal_records,
)
from automata_runtime.replay_diagnostics import (
    DIAGNOSTICS_SCHEMA,
    diagnose_report,
    diff_values,
)
from automata_runtime.terminal_host import TerminalHost

ROOT = pathlib.Path(__file__).resolve().parents[2]


def as_dict(value: object) -> dict[str, object]:
    assert isinstance(value, dict)
    return cast("dict[str, object]", value)


def as_list(value: object) -> list[object]:
    assert isinstance(value, list)
    return cast("list[object]", value)


def as_int(value: object) -> int:
    assert isinstance(value, int)
    assert not isinstance(value, bool)
    return value


def source_records(host: TerminalHost, chat: str = "chat") -> list[dict[str, object]]:
    return [
        record.to_dict()
        for record in host.journal
        if record.chat_session_id == chat and record.replay_mode == "none"
    ]


def workspace_digest(ws: pathlib.Path) -> dict[str, bytes]:
    return {
        path.relative_to(ws).as_posix(): path.read_bytes()
        for path in sorted(ws.rglob("*"))
        if path.is_file()
    }


def test_diagnostics_tool_compares_tool_calls_hashes_outputs_and_transcripts() -> None:
    recorded = {
        "seq": 3,
        "span_id": "a3",
        "kind": "outcome",
        "status": "ok",
        "tool": "automata.terminal.run",
        "canonical": "automata.terminal.run",
        "terminal_id": "main",
        "run_id": "main-run_1",
        "args_redacted": {"id": "main", "code": "print('one')"},
        "result_redacted": {"stdout_text": "one\n", "state": "ok"},
        "result_digest": "a" * 64,
        "output_digest": "b" * 64,
        "transcript": [{"seq": 1, "text": "one"}],
        "artifacts": [],
    }
    replay: dict[str, object] = {
        "mode": "live_reexecution",
        "source_chat_session_id": "chat",
        "fork_chat_session_id": "live",
        "actions": [
            {
                "action_id": "a3",
                "source_seq": 3,
                "tool": "automata.terminal.run",
                "run_id": "main-run_1",
                "status": "diverged",
                "diverged": True,
                "reason": "output_hash_mismatch",
                "replayed_result": {"stdout_text": "two\n", "state": "ok"},
                "replayed_result_digest": "c" * 64,
                "replayed_output_digest": "d" * 64,
            }
        ],
    }
    report = diagnose_report([recorded], replay)
    assert report["schema"] == DIAGNOSTICS_SCHEMA
    assert report["diverged"] is True
    assert report["diverged_count"] == 1
    entry = as_dict(as_list(report["entries"])[0])
    assert entry["action_id"] == "a3"
    assert entry["run_id"] == "main-run_1"
    assert "output_hash_mismatch" in as_list(entry["reasons"])
    assert "result_hash_mismatch" in as_list(entry["reasons"])
    assert as_dict(entry["hash_diff"])["output"] == {
        "recorded": "b" * 64,
        "replayed": "d" * 64,
        "match": False,
    }
    assert as_list(entry["output_diff"])
    assert as_list(entry["result_diff"])
    assert diff_values({"a": 1}, {"a": 2}) == [
        {"path": "a", "kind": "changed", "recorded": 1, "replayed": 2}
    ]


def test_diagnostics_cli_reads_journal_and_replay_and_fails_on_divergence(
    tmp_path: pathlib.Path,
) -> None:
    journal_path = tmp_path / "journal.json"
    replay_path = tmp_path / "replay.json"
    journal_path.write_text(
        json.dumps(
            [
                {
                    "seq": 1,
                    "span_id": "a1",
                    "kind": "outcome",
                    "status": "ok",
                    "tool": "automata.fs.write",
                    "terminal_id": "main",
                    "run_id": None,
                    "args_redacted": {"path": "x"},
                    "result_redacted": {"path": "x", "bytes": 1},
                    "result_digest": "a" * 64,
                    "output_digest": None,
                    "transcript": [],
                    "artifacts": [],
                }
            ]
        ),
        encoding="utf-8",
    )
    replay_path.write_text(
        json.dumps(
            {
                "mode": "live_reexecution",
                "actions": [
                    {
                        "action_id": "a1",
                        "source_seq": 1,
                        "tool": "automata.fs.write",
                        "status": "matched",
                        "replayed_result": {"path": "x", "bytes": 1},
                        "replayed_result_digest": "a" * 64,
                    }
                ],
            }
        ),
        encoding="utf-8",
    )
    env = os.environ.copy()
    env["PYTHONPATH"] = str(ROOT / "python")
    command = [
        sys.executable,
        "-m",
        "automata_runtime.replay_diagnostics",
        "--journal",
        str(journal_path),
        "--replay",
        str(replay_path),
    ]
    matched = subprocess.run(
        command, env=env, capture_output=True, text=True, check=True
    )
    report = as_dict(json.loads(matched.stdout))
    assert report["diverged"] is False
    assert as_dict(as_list(report["entries"])[0])["match"] is True
    replay_path.write_text(
        replay_path.read_text(encoding="utf-8")
        .replace("matched", "diverged")
        .replace(
            '"replayed_result": {"path": "x", "bytes": 1}',
            '"replayed_result": {"path": "x", "bytes": 2}',
        ),
        encoding="utf-8",
    )
    failed = subprocess.run(
        [*command, "--fail-on-divergence"],
        env=env,
        capture_output=True,
        text=True,
        check=False,
    )
    assert failed.returncode == 1
    assert as_dict(json.loads(failed.stdout))["diverged"] is True


def test_controlled_seeded_run_matches_recorded_hashes_after_reload(
    tmp_path: pathlib.Path,
) -> None:
    ws = tmp_path / "ws"
    ws.mkdir()
    state = tmp_path / "state"
    host = TerminalHost(
        ws,
        state_dir=state,
        yield_ms=0,
        random_seed=1234,
        fixed_time_ms=1700000000000,
    )
    code = (
        "import random, time\n"
        "automata.fs.write('seed.txt', 'stable')\n"
        "print(random.randint(0, 10**9))\n"
        "print(time.time_ns())\n"
        "print(time.monotonic_ns())\n"
    )
    first = as_dict(host.call_json_tool("chat", "main", "terminal_run", {"code": code}))
    assert first["state"] == "ok"
    records = host.journal_records("chat")
    run_intent = next(
        as_dict(item)
        for item in records
        if as_dict(item)["kind"] == "intent"
        and as_dict(item)["tool"] == "automata.terminal.run"
    )
    assert run_intent["runtime_controls"] == {
        "random_seed": 1234,
        "fixed_time_ms": 1700000000000,
    }
    generations = as_dict(run_intent["generations"])
    assert set(generations) == {
        "config",
        "provider",
        "plugin",
        "tool",
        "environment",
    }
    assert all(len(str(as_dict(value)["hash"])) == 64 for value in generations.values())
    host.close()
    reloaded = TerminalHost(ws, state_dir=state, yield_ms=0)
    assert reloaded._random_seed is None
    report = reloaded.live_reexecution("chat", "live")
    assert report["diverged"] is False
    assert report["diverged_count"] == 0
    assert as_list(report["divergences"]) == []
    assert report["matched_count"] == 1
    assert report["runtime_controls"] == {
        "random_seed": 1234,
        "fixed_time_ms": 1700000000000,
    }
    action = as_dict(as_list(report["actions"])[0])
    assert action["match"] is True
    assert action["runtime_controls"] == {
        "random_seed": 1234,
        "fixed_time_ms": 1700000000000,
    }
    reloaded.close()


def test_random_time_fixture_produces_structured_divergence_with_ids(
    tmp_path: pathlib.Path,
) -> None:
    ws = tmp_path / "ws"
    ws.mkdir()
    host = TerminalHost(ws, state_dir=tmp_path / "state", yield_ms=0)
    run = as_dict(
        host.call_json_tool(
            "chat",
            "main",
            "terminal_run",
            {
                "code": (
                    "import random, time\n"
                    "print(random.random())\n"
                    "print(time.time_ns())\n"
                )
            },
        )
    )
    assert run["state"] == "ok"
    outcome = next(
        record
        for record in host.journal
        if record.kind == "outcome" and record.canonical == "automata.terminal.run"
    )
    report = host.live_reexecution("chat", "live")
    assert report["diverged"] is True
    assert report["diverged_count"] == 1
    divergence = as_dict(as_list(report["divergences"])[0])
    assert divergence["action_id"] == outcome.action_id
    assert divergence["run_id"] == outcome.run_id
    assert divergence["reason"] == "output_hash_mismatch"
    diagnostics = as_dict(divergence["diagnostics"])
    assert diagnostics["schema"] == DIAGNOSTICS_SCHEMA
    assert diagnostics["action_id"] == outcome.action_id
    assert diagnostics["run_id"] == outcome.run_id
    assert "output_hash_mismatch" in as_list(diagnostics["reasons"])
    assert as_dict(as_dict(diagnostics["hash_diff"])["output"])["match"] is False
    assert as_list(diagnostics["output_diff"])
    assert as_list(diagnostics["result_diff"])
    assert as_dict(diagnostics["tool_call"])["recorded"]
    host.close()


def test_live_reexecution_audit_appends_artifact_records(
    tmp_path: pathlib.Path,
) -> None:
    ws = tmp_path / "ws"
    ws.mkdir()
    host = TerminalHost(ws, state_dir=tmp_path / "state", yield_ms=0)
    run = as_dict(
        host.call_json_tool(
            "chat", "main", "terminal_run", {"code": "print('x' * 20000)"}
        )
    )
    assert run["artifacts"]
    report = host.live_reexecution("chat", "live")
    assert report["diverged"] is False
    assert report["matched_count"] == 1
    live_records = [
        record.to_dict() for record in host.journal if record.chat_session_id == "live"
    ]
    validate_journal_records([record.to_dict() for record in host.journal])
    artifacts = [item for item in live_records if item["kind"] == "artifact"]
    outcomes = [item for item in live_records if item["kind"] == "outcome"]
    assert outcomes
    assert artifacts
    assert all(item["layer"] == 4 for item in artifacts)
    assert all(item["parent_seq"] == outcomes[0]["seq"] for item in artifacts)
    assert artifacts[0]["replay_mode"] == "live_reexecution"
    assert artifacts[0]["generations"]
    host.close()


def test_repeated_fork_and_recorded_tool_runs_leave_source_bytes_identical(
    tmp_path: pathlib.Path,
) -> None:
    ws = tmp_path / "ws"
    ws.mkdir()
    (ws / "data.txt").write_text("original\n", encoding="utf-8")
    host = TerminalHost(ws, state_dir=tmp_path / "state", yield_ms=0)
    code = (
        "edit = automata.fs.edit('data.txt', 'original', 'changed')\n"
        "print('x' * 20000)\n"
        "print(edit['path'])\n"
    )
    run = as_dict(host.call_json_tool("chat", "main", "terminal_run", {"code": code}))
    assert run["state"] == "ok"
    original_journal = canonical_json(source_records(host))
    original_workspace = workspace_digest(ws)
    source_actions = [
        record
        for record in host.journal
        if record.chat_session_id == "chat" and record.kind == "outcome"
    ]
    for index in range(3):
        fork_chat = f"fork{index}"
        report = host.fork_recorded_replay("chat", fork_chat)
        assert report["original_journal_unchanged"] is True
        assert report["diverged"] is False
        fork_actions = [as_dict(item) for item in as_list(report["actions"])]
        assert fork_actions
        for source_record in source_actions:
            source_action_id = source_record.action_id
            matching = [
                item
                for item in fork_actions
                if item["source_action_id"] == source_action_id
            ]
            if matching:
                fixed = host.replay_recorded_tool(
                    fork_chat, fork_chat, source_action_id
                )
                assert fixed["fixed"] is True
        fork_records = [
            record.to_dict()
            for record in host.journal
            if record.chat_session_id == fork_chat
        ]
        assert any(item["kind"] == "artifact" for item in fork_records)
        assert all(item["generations"] for item in fork_records)
        assert all("runtime_controls" in item for item in fork_records)
    validate_journal_records(
        [
            record.to_dict()
            for record in host.journal
            if record.chat_session_id == "chat" or record.replay_mode != "none"
        ]
    )
    assert canonical_json(source_records(host)) == original_journal
    assert workspace_digest(ws) == original_workspace
    host.close()


def test_review_replay_invokes_no_tools_and_secret_resolution_is_explicit(
    tmp_path: pathlib.Path,
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    ws = tmp_path / "ws"
    ws.mkdir()
    secret = "canary-replay-secret-54321"  # noqa: S105
    host = TerminalHost(ws, state_dir=tmp_path / "state", yield_ms=0, secrets=[secret])
    run = as_dict(
        host.call_json_tool(
            "chat",
            "main",
            "terminal_run",
            {"code": "print('" + secret + "')"},
        )
    )
    assert run["state"] == "ok"
    assert secret not in json.dumps(host.journal_records())
    calls: list[tuple[str, str]] = []
    original_unredact = host.redactor.unredact

    def spy_unredact(value: object, refs: tuple[str, ...]) -> object | None:
        calls.append(("unredact", str(refs)))
        return original_unredact(value, refs)

    monkeypatch.setattr(host.redactor, "unredact", spy_unredact)

    def forbidden(*_args: object, **_kwargs: object) -> object:
        raise AssertionError("review/fork replay must not invoke tools")

    monkeypatch.setattr(host, "dispatch", forbidden)
    monkeypatch.setattr(host, "_call_terminal", forbidden)
    monkeypatch.setattr(host, "_call_fs", forbidden)
    review = host.review_replay("chat")
    assert review["mode"] == "exact_recorded"
    assert review["diverged"] is False
    assert as_int(review["action_count"]) >= 1
    fork = host.fork_recorded_replay("chat", "fork")
    assert fork["diverged"] is False
    assert calls == []
    denied = host.live_reexecution("chat", "live_denied")
    assert denied["diverged"] is True
    assert as_dict(as_list(denied["divergences"])[0])["reason"] == (
        "secret_ref_unauthorized"
    )
    assert calls == []
    authorized = host.live_reexecution(
        "chat", "live_authorized", authorize_secrets=True
    )
    assert authorized["diverged"] is False
    assert authorized["matched_count"] == 1
    assert authorized["authorize_secrets"] is True
    action = as_dict(as_list(authorized["actions"])[0])
    assert action["secrets_authorized"] is True
    assert len(calls) == 1
    assert secret not in json.dumps(host.journal_records())
    assert secret not in json.dumps(authorized)
    host.close()


def test_recorded_generation_components_restore_config_from_snapshot(
    tmp_path: pathlib.Path,
) -> None:
    ws = tmp_path / "ws"
    (ws / ".automata").mkdir(parents=True)
    (ws / ".automata" / "config.toml").write_text("model = 'v1'\n", encoding="utf-8")
    (ws / ".automata" / "providers.toml").write_text(
        "provider = 'v1'\n", encoding="utf-8"
    )
    host = TerminalHost(ws, state_dir=tmp_path / "state", yield_ms=0)
    run = as_dict(
        host.call_json_tool(
            "chat", "main", "terminal_run", {"code": "print('config-v1')"}
        )
    )
    assert run["state"] == "ok"
    outcome = next(
        record
        for record in host.journal
        if record.kind == "outcome" and record.canonical == "automata.terminal.run"
    )
    recorded = copy.deepcopy(outcome.generations)
    (ws / ".automata" / "config.toml").write_text("model = 'v2'\n", encoding="utf-8")
    (ws / ".automata" / "providers.toml").write_text(
        "provider = 'v2'\n", encoding="utf-8"
    )
    changed = host._generation_components()
    assert changed["config"]["hash"] != recorded["config"]["hash"]
    assert changed["provider"]["hash"] != recorded["provider"]["hash"]
    report = host.live_reexecution("chat", "live")
    assert report["diverged"] is False
    assert report["matched_count"] == 1
    action = as_dict(as_list(report["actions"])[0])
    assert action["match"] is True
    assert action["recorded_generations"] == recorded
    replayed = as_dict(action["replayed_generations"])
    assert replayed["config"] == recorded["config"]
    assert replayed["provider"] == recorded["provider"]
    assert as_dict(report["generation_components"])["config"] == changed["config"]
    host.close()


def test_missing_generation_component_reports_structured_divergence(
    tmp_path: pathlib.Path,
) -> None:
    ws = tmp_path / "ws"
    ws.mkdir()
    host = TerminalHost(ws, state_dir=tmp_path / "state", yield_ms=0)
    host.call_json_tool("chat", "main", "terminal_run", {"code": "print('ok')"})
    index = next(
        idx
        for idx, record in enumerate(host._journal)
        if record.kind == "outcome" and record.canonical == "automata.terminal.run"
    )
    outcome = host._journal[index]
    host._journal[index] = dataclasses.replace(
        outcome,
        generations={
            key: value
            for key, value in outcome.generations.items()
            if key != "provider"
        },
    )
    report = host.live_reexecution("chat", "live_missing")
    assert report["diverged"] is True
    divergence = as_dict(as_list(report["divergences"])[0])
    assert divergence["action_id"] == outcome.action_id
    assert divergence["reason"] == "generation_missing"
    component_diffs = [
        as_dict(item) for item in as_list(divergence["generation_component_diffs"])
    ]
    assert any(
        item["component"] == "provider" and item["reason"] == "missing"
        for item in component_diffs
    )
    diagnostics = as_dict(divergence["diagnostics"])
    assert "generation_missing" in as_list(diagnostics["reasons"])
    action = as_dict(as_list(report["actions"])[0])
    assert action["executed"] is False
    assert action["diverged"] is True
    host.close()


@pytest.mark.parametrize(
    "component",
    ["config", "provider", "plugin", "tool", "environment"],
)
def test_changed_generation_component_reports_structured_divergence(
    tmp_path: pathlib.Path, component: str
) -> None:
    ws = tmp_path / "ws"
    ws.mkdir()
    host = TerminalHost(ws, state_dir=tmp_path / "state", yield_ms=0)
    host.call_json_tool("chat", "main", "terminal_run", {"code": "print('ok')"})
    index = next(
        idx
        for idx, record in enumerate(host._journal)
        if record.kind == "outcome" and record.canonical == "automata.terminal.run"
    )
    outcome = host._journal[index]
    changed_generations = copy.deepcopy(outcome.generations)
    changed_generations[component] = {"id": "changed", "hash": "0" * 64}
    host._journal[index] = dataclasses.replace(outcome, generations=changed_generations)
    report = host.live_reexecution("chat", "live_changed")
    assert report["diverged"] is True
    divergence = as_dict(as_list(report["divergences"])[0])
    assert divergence["reason"] == "generation_mismatch"
    component_diffs = [
        as_dict(item) for item in as_list(divergence["generation_component_diffs"])
    ]
    assert any(
        item["component"] == component and item["reason"] == "mismatch"
        for item in component_diffs
    )
    diagnostics = as_dict(divergence["diagnostics"])
    assert "generation_mismatch" in as_list(diagnostics["reasons"])
    action = as_dict(as_list(report["actions"])[0])
    assert action["executed"] is False
    host.close()


def test_review_replay_stays_exact_after_generation_change_and_invokes_no_tools(
    tmp_path: pathlib.Path,
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    ws = tmp_path / "ws"
    (ws / ".automata").mkdir(parents=True)
    (ws / ".automata" / "config.toml").write_text("model = 'v1'\n", encoding="utf-8")
    host = TerminalHost(ws, state_dir=tmp_path / "state", yield_ms=0)
    host.call_json_tool(
        "chat",
        "main",
        "terminal_run",
        {"code": "automata.fs.write('x.txt', 'v1')\nprint('exact')"},
    )
    before = host.review_replay("chat")
    original_journal = canonical_json(source_records(host))
    (ws / ".automata" / "config.toml").write_text("model = 'v2'\n", encoding="utf-8")
    changed_workspace = workspace_digest(ws)
    monkeypatch.setenv("AUTOMATA_PROVIDER_MODEL", "changed-model")
    host._package_generation_cache = None
    host._package_descriptors = [{"namespace": "todo", "tools": [{"name": "x"}]}]
    old_generation = host._generation
    host._generation = host._compute_generation()
    assert host._generation != old_generation

    def forbidden(*_args: object, **_kwargs: object) -> object:
        raise AssertionError("exact review must not invoke current-generation tools")

    monkeypatch.setattr(host, "dispatch", forbidden)
    monkeypatch.setattr(host, "_call_terminal", forbidden)
    monkeypatch.setattr(host, "_call_fs", forbidden)
    after = host.review_replay("chat")
    assert after["diverged"] is False
    assert json.dumps(after["results"], sort_keys=True) == json.dumps(
        before["results"], sort_keys=True
    )
    assert json.dumps(after["transcript"], sort_keys=True) == json.dumps(
        before["transcript"], sort_keys=True
    )
    assert after["recorded_generations"] == before["recorded_generations"]
    assert after["generation"] == host._generation
    assert canonical_json(source_records(host)) == original_journal
    assert workspace_digest(ws) == changed_workspace
    host.close()
