#!/usr/bin/env python3
# SPDX-License-Identifier: MIT OR Apache-2.0
"""T-23 terminal supervisor end-to-end scenarios.

Runs real TerminalHost supervisor scenarios for default main, ordered batch
creation, Python fs.edit semantic diff, direct-argv program terminal, long-run
notification, compaction/resume/restart (3 consecutive runs), observer/read-only
and replay/fork immutability, shell refusal, REPL-Tool reload and permission
tightening inside one run. Writes JSON logs and journal excerpts to --out.
"""

from __future__ import annotations

import argparse
import hashlib
import json
import os
import pathlib
import shutil
import sys
import threading
import time
from typing import Any, Callable


def load_base_runtime() -> pathlib.Path:
    """Put the pinned replen-base Python runtime first on sys.path."""
    root = pathlib.Path(__file__).resolve().parents[2]
    candidates: list[pathlib.Path] = []
    env = os.environ.get("REPLEN_BASE_PYTHON")
    if env:
        candidates.append(pathlib.Path(env))
    candidates.extend(
        [
            root / "components" / "base" / "python",
            root.parent / "replen-base" / "python",
            pathlib.Path("/workspace/replen-base/python"),
        ]
    )
    for path in candidates:
        if (path / "replen_runtime" / "terminal_host.py").is_file():
            sys.path.insert(0, str(path))
            return path
    raise SystemExit("cannot locate replen-base Python runtime")


BASE_RUNTIME = load_base_runtime()

from replen_runtime.replen_api import ReplenToolError  # noqa: E402
from replen_runtime.journal import canonical_json  # noqa: E402
from replen_runtime.terminal_host import TerminalHost  # noqa: E402


def as_dict(value: object) -> dict[str, Any]:
    assert isinstance(value, dict), (
        f"expected dict, got {type(value).__name__}: {value!r}"
    )
    return value


def as_list(value: object) -> list[object]:
    assert isinstance(value, list), (
        f"expected list, got {type(value).__name__}: {value!r}"
    )
    return value


def wait_until(predicate: Callable[[], bool], timeout: float, message: str) -> None:
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        if predicate():
            return
        time.sleep(0.005)
    raise AssertionError(message)


def row_for(
    host: TerminalHost, caller: str, chat: str, terminal_id: str
) -> dict[str, Any]:
    snapshot = as_dict(host.snapshot(caller, chat, max_chars=65536))
    for raw in as_list(snapshot["terminals"]):
        row = as_dict(raw)
        if row.get("id") == terminal_id:
            return row
    raise AssertionError(f"terminal {terminal_id} missing from snapshot")


def journal_digest(host: TerminalHost) -> str:
    return canonical_json([record.to_dict() for record in host.journal])


def workspace_digest(root: pathlib.Path) -> str:
    digest = hashlib.sha256()
    for path in sorted(root.rglob("*")):
        if not path.is_file():
            continue
        relative = path.relative_to(root).as_posix()
        if relative.startswith(".replen/state/") or "__pycache__/" in relative:
            continue
        digest.update(relative.encode("utf-8"))
        digest.update(b"\0")
        digest.update(path.read_bytes())
        digest.update(b"\0")
    return digest.hexdigest()


def write_excerpt(out: pathlib.Path, name: str, host: TerminalHost) -> None:
    records = [record.to_dict() for record in host.journal]
    (out / f"{name}-journal.json").write_text(
        json.dumps(records, indent=2, sort_keys=True) + "\n", encoding="utf-8"
    )


def scenario_default_and_batch(
    workspace: pathlib.Path, out: pathlib.Path
) -> dict[str, object]:
    ws = workspace / "batch"
    ws.mkdir(parents=True)
    host = TerminalHost(ws, state_dir=workspace / "batch-state", yield_ms=0)
    try:
        snapshot = as_dict(host.snapshot("chat"))
        main = row_for(host, "chat", "chat", "main")
        assert main["state"] == "idle", main
        batch = host.process_batch(
            "chat",
            [
                {
                    "tool": "terminal_create",
                    "args": {"id": "worker", "purpose": "worker"},
                },
                {
                    "tool": "terminal_create",
                    "args": {"id": "builder", "kind": "program"},
                },
                {
                    "tool": "terminal_create",
                    "args": {"id": "batch", "purpose": "create-then-run"},
                },
                {
                    "tool": "terminal_run",
                    "args": {"id": "batch", "code": "print('batch-ok')\n6 * 7"},
                    "call_id": "batch-run",
                },
            ],
        )
        assert [entry["index"] for entry in batch] == [0, 1, 2, 3], batch
        assert all(entry["ok"] is True for entry in batch), batch
        run = as_dict(as_dict(batch[3])["result"])
        assert run["state"] == "ok", run
        assert "batch-ok" in str(run["stdout_text"]), run
        assert str(run["last_expression"]) == "42", run
        assert snapshot["schema"] == "replen.terminal-snapshot.v1", snapshot
        write_excerpt(out, "batch", host)
        return {
            "scenario": "default_and_batch",
            "default_main": main["id"],
            "batch_results": [entry["ok"] for entry in batch],
            "run_state": run["state"],
            "last_expression": run["last_expression"],
        }
    finally:
        host.close()


def scenario_python_fs_edit(
    workspace: pathlib.Path, out: pathlib.Path
) -> dict[str, object]:
    ws = workspace / "edit"
    ws.mkdir(parents=True)
    (ws / "note.txt").write_text("old\n", encoding="utf-8")
    host = TerminalHost(ws, state_dir=workspace / "edit-state", yield_ms=0)
    try:
        host.call_json_tool("chat", "main", "terminal_create", {"id": "worker"})
        run = as_dict(
            host.call_json_tool(
                "chat",
                "main",
                "terminal_run",
                {
                    "id": "worker",
                    "code": "replen.fs.edit('note.txt', 'old', 'new')",
                },
            )
        )
        assert run["state"] == "ok", run
        assert (ws / "note.txt").read_text(encoding="utf-8") == "new\n"
        session = host._chats["chat"].terminals["worker"]
        semantic = [
            event
            for event in session.events
            if event.get("kind") == "semantic_cell"
            and event.get("run_id") == run.get("run_id")
        ]
        assert semantic, session.events
        payload = as_dict(semantic[-1].get("payload"))
        assert payload.get("cell") == "diff" or "diff" in payload, payload
        result_text = json.dumps(run, sort_keys=True)
        assert len(result_text) < 32_000, len(result_text)
        assert "-old" in result_text and "+new" in result_text, result_text
        write_excerpt(out, "fs-edit", host)
        return {
            "scenario": "python_fs_edit",
            "run_id": run.get("run_id"),
            "semantic_cell": payload.get("cell"),
            "bounded_result_bytes": len(result_text),
            "event_count": len(session.events),
        }
    finally:
        host.close()


def scenario_program_terminal(
    workspace: pathlib.Path, out: pathlib.Path
) -> dict[str, object]:
    ws = workspace / "program"
    ws.mkdir(parents=True)
    (ws / "test_fixture.py").write_text(
        "import unittest\n\n"
        "class Fixture(unittest.TestCase):\n"
        "    def test_build(self):\n"
        "        self.assertEqual(sorted([3, 1, 2]), [1, 2, 3])\n",
        encoding="utf-8",
    )
    host = TerminalHost(ws, state_dir=workspace / "program-state", yield_ms=0)
    try:
        host.call_json_tool(
            "chat", "main", "terminal_create", {"id": "prog", "kind": "program"}
        )
        run = as_dict(
            host.call_json_tool(
                "chat",
                "main",
                "terminal_start",
                {
                    "id": "prog",
                    "argv": [sys.executable, "-m", "unittest", "test_fixture.py"],
                    "cwd": ".",
                },
            )
        )
        assert run["state"] == "exited", run
        assert run["run_state"] == "ok", run
        combined = str(run["stdout_text"]) + str(run["stderr_text"])
        assert "OK" in combined, run
        assert as_list(as_dict(run)["argv"])[0] == sys.executable, run
        refused = None
        try:
            host.call_json_tool(
                "chat",
                "main",
                "terminal_start",
                {"id": "prog", "argv": ["sh", "-c", "echo nope"]},
            )
        except ReplenToolError as error:
            refused = {"code": error.code, "message": error.message}
        assert refused is not None, "shell argv must be refused"
        assert refused["code"] == "replen.policy.shell_forbidden", refused
        assert (
            "replen.terminal.start" in refused["message"]
            or "argv" in refused["message"]
        ), refused
        write_excerpt(out, "program", host)
        return {
            "scenario": "program_terminal",
            "state": run["state"],
            "run_state": run["run_state"],
            "shell_refusal": refused,
        }
    finally:
        host.close()


def scenario_long_run_notify(
    workspace: pathlib.Path, out: pathlib.Path
) -> dict[str, object]:
    ws = workspace / "long"
    ws.mkdir(parents=True)
    host = TerminalHost(ws, state_dir=workspace / "long-state", yield_ms=20)
    try:
        host.call_json_tool("chat", "main", "terminal_create", {"id": "worker"})
        started = as_dict(
            host.call_json_tool(
                "chat",
                "main",
                "terminal_run",
                {
                    "id": "worker",
                    "code": "import time\ntime.sleep(0.15)\nprint('long done')",
                    "timeout_ms": 10_000,
                },
            )
        )
        assert started["state"] == "running", started
        wait_until(
            lambda: row_for(host, "chat", "chat", "worker").get("state") == "idle",
            5.0,
            "worker did not finish",
        )
        delivered: list[dict[str, object]] = []
        wait_until(
            lambda: bool(host.notifications_for("chat")),
            5.0,
            "auto notification was not queued",
        )
        delivered = [as_dict(event) for event in host.deliver_notifications("chat")]
        assert len(delivered) == 1, delivered
        payload = as_dict(delivered[0]["payload"])
        assert payload.get("state") == "ok", payload
        assert payload.get("terminal_id") == "worker", payload
        assert host.deliver_notifications("chat") == []
        snapshot = as_dict(host.snapshot("chat", max_chars=65536))
        assert snapshot["pending_notifications"] == []
        write_excerpt(out, "long-run", host)
        return {
            "scenario": "long_run_notify",
            "notification_count": len(delivered),
            "payload": payload,
        }
    finally:
        host.close()


def scenario_compaction_restart(
    workspace: pathlib.Path, out: pathlib.Path
) -> dict[str, object]:
    ws = workspace / "restart"
    ws.mkdir(parents=True)
    state_dir = workspace / "restart-state"
    state_dir.mkdir(parents=True)
    summary: list[dict[str, object]] = []
    result: dict[str, object] = {}
    orphan_pid: int | None = None
    for cycle in range(3):
        live_id = f"live{cycle}"
        host = TerminalHost(ws, state_dir=state_dir, yield_ms=20)
        host.call_json_tool("chat", "main", "terminal_create", {"id": live_id})
        if cycle == 0:
            host.call_json_tool(
                "chat", "main", "terminal_create", {"id": "orphan", "kind": "program"}
            )
            orphan_result: dict[str, object] = {}

            def orphan_run() -> None:
                orphan_result.update(
                    as_dict(
                        host.call_json_tool(
                            "chat",
                            "main",
                            "terminal_start",
                            {
                                "id": "orphan",
                                "argv": [
                                    sys.executable,
                                    "-c",
                                    "import time; time.sleep(30)",
                                ],
                            },
                        )
                    )
                )

            orphan_thread = threading.Thread(target=orphan_run)
            orphan_thread.start()
            wait_until(
                lambda: (
                    row_for(host, "chat", "chat", "orphan").get("state") == "running"
                ),
                5.0,
                "orphan program did not start",
            )
            process = host._chats["chat"].terminals["orphan"].program_process
            assert process is not None, "program process handle missing"
            orphan_pid = process.pid
            assert pathlib.Path(f"/proc/{orphan_pid}").exists(), orphan_pid
            host.call_json_tool(
                "chat",
                "main",
                "terminal_terminate",
                {"id": "orphan", "reason": "e2e cleanup", "transcript_ref": "t-orphan"},
            )
            orphan_thread.join(timeout=5.0)
            assert not orphan_thread.is_alive(), "orphan program thread did not stop"
            wait_until(
                lambda: not pathlib.Path(f"/proc/{orphan_pid}").exists(),
                3.0,
                f"orphan program {orphan_pid} still alive",
            )
        run_result: dict[str, object] = {}

        def long_run() -> None:
            run_result.update(
                as_dict(
                    host.call_json_tool(
                        "chat",
                        "main",
                        "terminal_run",
                        {
                            "id": live_id,
                            "code": "while True:\n    pass",
                            "timeout_ms": 10_000,
                        },
                    )
                )
            )

        thread = threading.Thread(target=long_run)
        thread.start()
        wait_until(
            lambda: row_for(host, "chat", "chat", live_id).get("state") == "running",
            5.0,
            f"{live_id} did not enter running",
        )
        wait_until(
            lambda: run_result.get("state") == "running",
            5.0,
            f"{live_id} run call did not yield running",
        )
        crash_state = workspace / f"restart-crash-{cycle}"
        if crash_state.exists():
            shutil.rmtree(crash_state)
        shutil.copytree(state_dir, crash_state)
        host.call_json_tool("chat", "main", "terminal_interrupt", {"id": live_id})
        thread.join(timeout=5.0)
        assert not thread.is_alive(), f"{live_id} interrupt did not stop run"
        host.close()

        restarted = TerminalHost(ws, state_dir=crash_state, yield_ms=20)
        try:
            rows = {
                str(as_dict(row)["id"]): as_dict(row)
                for row in as_list(
                    restarted.snapshot("chat", max_chars=65536)["terminals"]
                )
            }
            live_row = rows[live_id]
            assert live_row["state"] == "interrupted", live_row
            assert int(str(live_row["unread"])) >= 1, live_row
            compaction = as_dict(restarted.begin_compaction("chat"))
            assert compaction["generated_from"] == "compaction", compaction
            comp_rows = {
                str(as_dict(row)["id"]): as_dict(row)
                for row in as_list(compaction["terminals"])
            }
            assert comp_rows[live_id]["state"] == "interrupted", comp_rows[live_id]
            assert "subscriptions" in compaction, compaction
            restarted.end_compaction("chat")
            run = as_dict(
                restarted.call_json_tool(
                    "chat",
                    "main",
                    "terminal_run",
                    {
                        "id": "main",
                        "code": f"print('cycle-{cycle}')",
                    },
                )
            )
            assert run["state"] == "ok", run
            assert f"cycle-{cycle}" in str(run["stdout_text"]), run
            for row in as_list(
                restarted.snapshot("chat", max_chars=65536)["terminals"]
            ):
                row_dict = as_dict(row)
                terminal = restarted._chats["chat"].terminals[str(row_dict["id"])]
                seqs = [event.get("seq") for event in terminal.events]
                assert seqs == list(range(1, len(seqs) + 1)), (terminal.id, seqs)
                expected_cursor = f"c0:{terminal.event_seq}" if seqs else "c0"
                assert terminal.cursor == expected_cursor, (
                    terminal.id,
                    terminal.cursor,
                )
            assert not any(
                path.name.startswith("replen-live-") for path in workspace.iterdir()
            )
            summary.append(
                {
                    "cycle": cycle,
                    "terminal": live_id,
                    "after_restart_state": live_row["state"],
                    "compaction_generated_from": compaction["generated_from"],
                    "run_state": run["state"],
                    "event_count": len(
                        restarted._chats["chat"].terminals["main"].events
                    ),
                }
            )
            write_excerpt(out, f"restart-cycle-{cycle}", restarted)
        finally:
            restarted.close()
        state_dir = crash_state
    if orphan_pid is not None:
        assert not pathlib.Path(f"/proc/{orphan_pid}").exists(), orphan_pid
    result = {
        "scenario": "compaction_restart",
        "cycles": summary,
        "consecutive_runs": len(summary),
        "orphan_pid": orphan_pid,
        "orphan_cleaned": orphan_pid is not None,
    }
    return result


def scenario_observer_replay(
    workspace: pathlib.Path, out: pathlib.Path
) -> dict[str, object]:
    ws = workspace / "observer"
    ws.mkdir(parents=True)
    host = TerminalHost(
        ws,
        state_dir=workspace / "observer-state",
        workspaces={"obs": ws},
        yield_ms=0,
    )
    try:
        host.call_json_tool("chat", "main", "terminal_create", {"id": "worker"})
        run = as_dict(
            host.call_json_tool(
                "chat",
                "main",
                "terminal_run",
                {
                    "id": "worker",
                    "code": "replen.fs.write('orig.txt', 'v1')\nprint('owner-only')",
                },
            )
        )
        assert run["state"] == "ok", run
        observer_snapshot = as_dict(host.snapshot("obs", "chat", max_chars=65536))
        assert observer_snapshot["read_only"] is True, observer_snapshot
        for raw in as_list(observer_snapshot["terminals"]):
            row = as_dict(raw)
            assert row["read_only"] is True, row
        denied = None
        try:
            host.call_json_tool(
                "obs", "main", "terminal_run", {"id": "worker", "code": "print('nope')"}
            )
        except ReplenToolError as error:
            denied = {"code": error.code, "message": error.message}
        assert denied is not None, "observer mutation must be refused"
        assert denied["code"] in {"permission.denied", "terminal.read_only"}, denied
        refusals = [
            record
            for record in host.journal
            if record.chat_session_id == "obs" and record.outcome == "refused"
        ]
        assert refusals, "observer refusal was not journaled with a typed code"
        before_source = canonical_json(
            [
                record.to_dict()
                for record in host.journal
                if record.chat_session_id == "chat"
            ]
        )
        before_workspace = workspace_digest(ws)
        review = host.review_replay("chat")
        assert review["mode"] == "exact_recorded", review
        assert review["diverged"] is False, review
        assert as_list(review["results"]), review
        assert (
            canonical_json(
                [
                    record.to_dict()
                    for record in host.journal
                    if record.chat_session_id == "chat"
                ]
            )
            == before_source
        )
        assert workspace_digest(ws) == before_workspace
        fork = host.fork_recorded_replay("chat", "fork")
        assert fork["original_journal_unchanged"] is True, fork
        assert fork["diverged"] is False, fork
        terminal_map = as_dict(fork["terminal_map"])
        assert terminal_map["worker"] != "worker", terminal_map
        assert (
            canonical_json(
                [
                    record.to_dict()
                    for record in host.journal
                    if record.chat_session_id == "chat"
                ]
            )
            == before_source
        )
        assert workspace_digest(ws) == before_workspace
        assert (ws / "orig.txt").read_text(encoding="utf-8") == "v1"
        write_excerpt(out, "observer-replay", host)
        return {
            "scenario": "observer_replay",
            "observer_read_only": observer_snapshot["read_only"],
            "observer_refusal": denied,
            "review_mode": review["mode"],
            "fork_original_unchanged": fork["original_journal_unchanged"],
            "terminal_map": terminal_map,
        }
    finally:
        host.close()


def scenario_forbidden_shell(
    workspace: pathlib.Path, out: pathlib.Path
) -> dict[str, object]:
    ws = workspace / "shell"
    ws.mkdir(parents=True)
    host = TerminalHost(ws, state_dir=workspace / "shell-state", yield_ms=0)
    try:
        refused = None
        try:
            host.run_python(
                "chat",
                "main",
                "import os\nos.system('echo should-not-run')",
            )
        except ReplenToolError as error:
            refused = {"code": error.code, "message": error.message}
        assert refused is not None, "shell attempt must be refused"
        assert refused["code"] == "replen.policy.shell_forbidden", refused
        assert "replen.terminal.start" in refused["message"], refused
        assert "non-shell argv" in refused["message"], refused
        assert not (ws / "should-not-run").exists()
        write_excerpt(out, "forbidden-shell", host)
        return {
            "scenario": "forbidden_shell",
            "typed_code": refused["code"],
            "message": refused["message"],
        }
    finally:
        host.close()


def scenario_hot_reload_tools(
    workspace: pathlib.Path, out: pathlib.Path
) -> dict[str, object]:
    ws = workspace / "reload"
    ws.mkdir(parents=True)
    home = workspace / "home"
    home.mkdir()
    os.environ["REPLEN_HOME"] = str(home)
    os.environ.pop("REPLEN_REPL_TOOLS", None)
    os.environ.pop("REPLEN_BUNDLED_TOOLS", None)
    package = ws / ".replen" / "tools" / "demo"
    package.mkdir(parents=True)
    manifest = (
        "[package]\n"
        'name = "demo"\n'
        'namespace = "demo"\n'
        'version = "0.1.0"\n'
        'description = "E2E reload fixture."\n'
        "\n[permissions]\n"
        'filesystem = ["write:."]\n'
        "\n[tools.version]\n"
        'entry = "demo:version"\n'
        'description = "Report fixture version."\n'
    )
    (package / "tool.toml").write_text(manifest, encoding="utf-8")
    module_path = package / "demo.py"
    module_path.write_text(
        'VERSION = "v1"\n\n\ndef version() -> str:\n    return VERSION\n',
        encoding="utf-8",
    )
    host = TerminalHost(ws, state_dir=workspace / "reload-state", yield_ms=0)
    try:
        host.call_json_tool("chat", "main", "terminal_create", {"id": "worker"})
        first = as_dict(
            host.call_json_tool(
                "chat",
                "main",
                "terminal_run",
                {"id": "worker", "code": "replen.demo.version()"},
            )
        )
        assert first["state"] == "ok", first
        assert (
            str(first["last_expression"]) == "'v1'"
            or str(first["last_expression"]) == "v1"
        ), first
        module_path.write_text(
            'VERSION = "v2"\n\n\ndef version() -> str:\n    return VERSION\n',
            encoding="utf-8",
        )
        reloaded = host.reload_repl_tools()
        assert reloaded["generation"] == 2, reloaded
        assert reloaded.get("rejected") is not True, reloaded
        second = as_dict(
            host.call_json_tool(
                "chat",
                "main",
                "terminal_run",
                {"id": "worker", "code": "replen.demo.version()"},
            )
        )
        assert second["state"] == "ok", second
        assert "v2" in str(second["last_expression"]), second
        assert row_for(host, "chat", "chat", "worker")["id"] == "worker"
        module_path.write_text("def version(:\n", encoding="utf-8")
        rejected = host.reload_repl_tools()
        assert rejected.get("rejected") is True, rejected
        still = as_dict(
            host.call_json_tool(
                "chat",
                "main",
                "terminal_run",
                {"id": "worker", "code": "replen.demo.version()"},
            )
        )
        assert "v2" in str(still["last_expression"]), still
        generations = sorted(
            {
                record.generation
                for record in host.journal
                if record.canonical == "replen.demo.version"
            }
        )
        assert len(generations) >= 2, generations
        write_excerpt(out, "hot-reload-tools", host)
        return {
            "scenario": "hot_reload_tools",
            "initial_generation": 1,
            "reloaded_generation": reloaded["generation"],
            "rejected_generation_kept": rejected.get("generation"),
            "generations": generations,
        }
    finally:
        host.close()


def scenario_permission_tightening(
    workspace: pathlib.Path, out: pathlib.Path
) -> dict[str, object]:
    ws = workspace / "permissions"
    ws.mkdir(parents=True)
    writes = {"count": 0}

    def authorize(action: str, relative: str) -> None:
        if action == "fs.write":
            writes["count"] += 1
            if writes["count"] >= 2:
                raise ReplenToolError(
                    "permission.denied",
                    f"fs.write on {relative} denied by tightened current generation",
                )

    host = TerminalHost(
        ws,
        state_dir=workspace / "permissions-state",
        yield_ms=0,
        authorize=authorize,
    )
    try:
        code = (
            "replen.fs.write('allowed.txt', 'one')\n"
            "captured = ''\n"
            "try:\n"
            "    replen.fs.write('blocked.txt', 'two')\n"
            "except Exception as error:\n"
            "    captured = str(error)\n"
            "captured\n"
        )
        run = as_dict(
            host.call_json_tool(
                "chat", "main", "terminal_run", {"id": "main", "code": code}
            )
        )
        assert run["state"] == "ok", run
        assert "permission.denied" in str(run["last_expression"]), run
        assert (ws / "allowed.txt").read_text(encoding="utf-8") == "one"
        assert not (ws / "blocked.txt").exists()
        assert writes["count"] == 2, writes
        write_excerpt(out, "permission-tightening", host)
        return {
            "scenario": "permission_tightening",
            "writes_attempted": writes["count"],
            "second_write_refused": True,
            "result": run["last_expression"],
        }
    finally:
        host.close()


SCENARIOS = [
    ("default_and_batch", scenario_default_and_batch),
    ("python_fs_edit", scenario_python_fs_edit),
    ("program_terminal", scenario_program_terminal),
    ("long_run_notify", scenario_long_run_notify),
    ("compaction_restart", scenario_compaction_restart),
    ("observer_replay", scenario_observer_replay),
    ("forbidden_shell", scenario_forbidden_shell),
    ("hot_reload_tools", scenario_hot_reload_tools),
    ("permission_tightening", scenario_permission_tightening),
]


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--out",
        type=pathlib.Path,
        default=pathlib.Path("/tmp/opencode/evidence/T-23/supervisor"),
    )
    args = parser.parse_args()
    out = args.out.resolve()
    out.mkdir(parents=True, exist_ok=True)
    workspace = pathlib.Path(
        os.environ.get("REPLEN_E2E_WORKDIR", "/tmp/opencode/t23-e2e")
    )
    if workspace.exists():
        shutil.rmtree(workspace)
    workspace.mkdir(parents=True)
    results: dict[str, object] = {"base_runtime": str(BASE_RUNTIME), "scenarios": []}
    for name, scenario in SCENARIOS:
        started = time.monotonic()
        try:
            result = scenario(workspace, out)
        except Exception as error:  # noqa: BLE001
            result = {
                "scenario": name,
                "ok": False,
                "error": f"{type(error).__name__}: {error}",
            }
            (out / f"{name}.json").write_text(
                json.dumps(result, indent=2, sort_keys=True) + "\n", encoding="utf-8"
            )
            print(f"not ok - {name}: {error}", file=sys.stderr)
            raise
        result["ok"] = True
        result["elapsed_ms"] = round((time.monotonic() - started) * 1000.0, 2)
        (out / f"{name}.json").write_text(
            json.dumps(result, indent=2, sort_keys=True) + "\n", encoding="utf-8"
        )
        as_list(results["scenarios"]).append(result)
        print(f"ok - {name} ({result['elapsed_ms']}ms)")
    results["passed"] = len(as_list(results["scenarios"]))
    results["failed"] = 0
    (out / "summary.json").write_text(
        json.dumps(results, indent=2, sort_keys=True) + "\n", encoding="utf-8"
    )
    print(f"terminal e2e: {results['passed']} scenarios passed")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
