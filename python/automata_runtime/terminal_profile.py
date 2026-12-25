# SPDX-License-Identifier: MIT OR Apache-2.0
# ruff: noqa: B023, S101, S603, SLF001
"""T-18 reproducible terminal lifecycle, snapshot, journal and RPC profiler."""

from __future__ import annotations

import argparse
import cProfile
import json
import os
import pathlib
import platform
import pstats
import shutil
import statistics
import subprocess
import sys
import tempfile
import time
import tracemalloc
from typing import TYPE_CHECKING, Any, cast

from automata_runtime.terminal_host import TerminalHost
from automata_runtime.terminal_rpc import SocketTransport, TerminalRpcServer

if TYPE_CHECKING:
    from collections.abc import Callable

SCHEMA = "automata.terminal-profile.v1"
MIN_STATUS_PARTS = 2


def _as_dict(value: object) -> dict[str, object]:
    assert isinstance(value, dict)
    return cast("dict[str, object]", value)


def _as_list(value: object) -> list[object]:
    assert isinstance(value, list)
    return cast("list[object]", value)


def _percentile(sorted_values: list[float], fraction: float) -> float:
    if not sorted_values:
        return 0.0
    index = min(
        len(sorted_values) - 1, max(0, round((len(sorted_values) - 1) * fraction))
    )
    return sorted_values[index]


def summarize_samples(samples_ms: list[float]) -> dict[str, object]:
    """Return count/percentiles/mean/stddev/min/max for millisecond samples."""
    if not samples_ms:
        return {
            "n": 0,
            "p50_ms": 0.0,
            "p95_ms": 0.0,
            "p99_ms": 0.0,
            "mean_ms": 0.0,
            "stddev_ms": 0.0,
            "min_ms": 0.0,
            "max_ms": 0.0,
            "samples_ms": [],
        }
    ordered = sorted(samples_ms)
    mean = statistics.fmean(ordered)
    return {
        "n": len(ordered),
        "p50_ms": round(_percentile(ordered, 0.50), 4),
        "p95_ms": round(_percentile(ordered, 0.95), 4),
        "p99_ms": round(_percentile(ordered, 0.99), 4),
        "mean_ms": round(mean, 4),
        "stddev_ms": round(statistics.pstdev(ordered), 4) if len(ordered) > 1 else 0.0,
        "min_ms": round(ordered[0], 4),
        "max_ms": round(ordered[-1], 4),
        "samples_ms": [round(value, 4) for value in samples_ms],
    }


def _timed_ms(call: Callable[[], object]) -> float:
    start = time.perf_counter_ns()
    call()
    return (time.perf_counter_ns() - start) / 1_000_000.0


def _measure_ms(
    call: Callable[[], object], samples: int, *, warmup: int = 2
) -> tuple[list[float], dict[str, object]]:
    for _ in range(warmup):
        call()
    values = [_timed_ms(call) for _ in range(samples)]
    return values, summarize_samples(values)


def _read_text(path: str) -> str:
    try:
        return pathlib.Path(path).read_text(encoding="utf-8").strip()
    except OSError:
        return ""


def _tool_version(command: list[str]) -> str:
    try:
        completed = subprocess.run(
            command,
            capture_output=True,
            text=True,
            timeout=10,
            check=False,
        )
    except OSError:
        return "unavailable"
    return (
        (completed.stdout or completed.stderr).strip().splitlines()[0]
        if (completed.stdout or completed.stderr).strip()
        else "unavailable"
    )


def environment_metadata(repo_root: pathlib.Path) -> dict[str, object]:
    """Record hardware, OS, toolchain and repository revision metadata."""
    cpu_model = "unknown"
    for line in _read_text("/proc/cpuinfo").splitlines():
        if line.lower().startswith("model name"):
            cpu_model = line.split(":", 1)[1].strip()
            break
    mem_total = ""
    for line in _read_text("/proc/meminfo").splitlines():
        if line.startswith("MemTotal:"):
            mem_total = line.split(":", 1)[1].strip()
            break
    commit = _tool_version(["git", "-C", str(repo_root), "rev-parse", "HEAD"])
    return {
        "platform": platform.platform(),
        "system": platform.system(),
        "release": platform.release(),
        "machine": platform.machine(),
        "processor": platform.processor(),
        "cpu_model": cpu_model,
        "cpu_count": os.cpu_count(),
        "memory_total": mem_total,
        "python": sys.version.split()[0],
        "python_executable": sys.executable,
        "rustc": _tool_version(["rustc", "--version"]),
        "cargo": _tool_version(["cargo", "--version"]),
        "git_commit": commit,
        "cwd": str(pathlib.Path.cwd()),
        "timestamp_utc": time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime()),
    }


def _rss_bytes() -> int:
    for line in _read_text("/proc/self/status").splitlines():
        if line.startswith("VmRSS:"):
            parts = line.split()
            if len(parts) >= MIN_STATUS_PARTS:
                return int(parts[1]) * 1024
    return 0


def _json_chars(value: object) -> int:
    return len(json.dumps(value, sort_keys=True, separators=(",", ":")))


def _make_fixture(
    root: pathlib.Path,
    *,
    yield_ms: int = 0,
    pending_limit: int = 128,
    create_worker: bool = True,
    persist: bool = True,
) -> tuple[pathlib.Path, pathlib.Path, TerminalHost]:
    ws = root / "ws"
    ws.mkdir(parents=True, exist_ok=True)
    (ws / "data.txt").write_text("profile line\n" * 200, encoding="utf-8")
    state = root / "state"
    session = root / "session"
    session.mkdir(parents=True, exist_ok=True)
    host = TerminalHost(
        ws,
        state_dir=state if persist else None,
        session_dir=session,
        yield_ms=yield_ms,
        pending_notification_limit=pending_limit,
    )
    if create_worker:
        host.call_json_tool("chat", "main", "terminal_create", {"id": "worker"})
    return ws, state, host


def _lifecycle_metrics(root: pathlib.Path, samples: int) -> dict[str, object]:
    _ws, _state, host = _make_fixture(root / "lifecycle")
    try:
        create_values = [
            _timed_ms(
                lambda index=index: host.call_json_tool(
                    "chat",
                    "main",
                    "terminal_create",
                    {"id": f"extra_{index}"},
                )
            )
            for index in range(min(samples, 14))
        ]
        run_ids: list[str] = []
        run_values: list[float] = []
        for index in range(samples):
            start = time.perf_counter_ns()
            result = _as_dict(
                host.call_json_tool(
                    "chat",
                    "main",
                    "terminal_run",
                    {"id": "worker", "code": f"print('profile-{index}')"},
                )
            )
            run_values.append((time.perf_counter_ns() - start) / 1_000_000.0)
            run_ids.append(str(result.get("run_id")))
        read_values = [
            _timed_ms(
                lambda: host.call_json_tool(
                    "chat", "main", "terminal_read", {"id": "worker", "cursor": None}
                )
            )
            for _ in range(samples)
        ]
        wait_values = [
            _timed_ms(
                lambda: host.call_json_tool(
                    "chat",
                    "main",
                    "terminal_wait",
                    {"id": "worker", "timeout_ms": 0},
                )
            )
            for _ in range(samples)
        ]
        notify_values: list[float] = []
        for index in range(samples):
            run_id = run_ids[index % len(run_ids)]
            notify_values.append(
                _timed_ms(
                    lambda run_id=run_id: host.call_json_tool(
                        "chat",
                        "main",
                        "terminal_notify",
                        {"id": "worker", "run_id": run_id},
                    )
                )
            )
    finally:
        host.close()

    stream_root = root / "stream"
    _stream_ws, _stream_state, stream_host = _make_fixture(stream_root, yield_ms=5)
    try:
        first_output_values: list[float] = []
        for _ in range(max(3, samples // 2)):
            start = time.perf_counter_ns()
            result = _as_dict(
                stream_host.call_json_tool(
                    "chat",
                    "main",
                    "terminal_run",
                    {
                        "id": "worker",
                        "code": "print('first', flush=True)\nwhile True:\n    pass",
                        "timeout_ms": 5000,
                    },
                )
            )
            first_output_values.append((time.perf_counter_ns() - start) / 1_000_000.0)
            if "first" not in str(result.get("stdout_text")):
                deadline = time.perf_counter() + 1.0
                while time.perf_counter() < deadline:
                    read = _as_dict(
                        stream_host.call_json_tool(
                            "chat",
                            "main",
                            "terminal_read",
                            {"id": "worker", "cursor": None},
                        )
                    )
                    if "first" in str(read.get("text")):
                        break
                first_output_values[-1] = (time.perf_counter_ns() - start) / 1_000_000.0
            stream_host.call_json_tool(
                "chat", "main", "terminal_interrupt", {"id": "worker"}
            )
            stream_host.call_json_tool(
                "chat",
                "main",
                "terminal_wait",
                {"id": "worker", "timeout_ms": 2000},
            )
    finally:
        stream_host.close()

    return {
        "terminal_create": {
            "samples": create_values,
            "summary": summarize_samples(create_values),
        },
        "terminal_run": {
            "samples": run_values,
            "summary": summarize_samples(run_values),
        },
        "terminal_read": {
            "samples": read_values,
            "summary": summarize_samples(read_values),
        },
        "terminal_wait": {
            "samples": wait_values,
            "summary": summarize_samples(wait_values),
        },
        "terminal_notify": {
            "samples": notify_values,
            "summary": summarize_samples(notify_values),
        },
        "first_output": {
            "samples": first_output_values,
            "summary": summarize_samples(first_output_values),
        },
    }


def _rpc_and_tool_metrics(root: pathlib.Path, samples: int) -> dict[str, object]:
    rpc_samples = max(5, min(samples, 12))
    tool_samples = max(3, min(samples, 10))
    _ws, _state, host = _make_fixture(root / "rpc", persist=False)
    socket_path = root / "rpc.sock"
    server = TerminalRpcServer(host, "chat", "main", socket_path)
    server.start()
    try:

        def direct_call() -> object:
            return host.dispatch("chat", "main", "automata.fs.stat", {"path": "."})

        transport = SocketTransport(socket_path)

        def rpc_call() -> object:
            return transport(canonical="automata.fs.stat", arguments={"path": "."})

        direct_values, direct_summary = _measure_ms(direct_call, rpc_samples)
        rpc_values, rpc_summary = _measure_ms(rpc_call, rpc_samples)
        transport.close()
    finally:
        server.stop()
        host.close()

    def tool_samples_for(code: str, count: int) -> tuple[list[float], str]:
        _tool_ws, _tool_state, tool_host = _make_fixture(
            root / f"tool-{abs(hash(code))}", persist=False
        )
        values: list[float] = []
        error = ""
        try:
            for _ in range(count):
                try:
                    values.append(
                        _timed_ms(
                            lambda code=code: tool_host.call_json_tool(
                                "chat",
                                "main",
                                "terminal_run",
                                {"id": "worker", "code": code},
                            )
                        )
                    )
                except Exception as caught:  # noqa: BLE001 - recorded in profile
                    error = f"{type(caught).__name__}: {caught}"
                    break
        finally:
            tool_host.close()
        return values, error

    tool_stat_values, stat_error = tool_samples_for(
        "automata.fs.stat('.')", tool_samples
    )
    tool_read_values, read_error = tool_samples_for(
        "automata.fs.read('data.txt', limit=10)", tool_samples
    )
    todo_values, todo_error = tool_samples_for(
        "automata.todo.list_items()", min(3, tool_samples)
    )
    return {
        "direct_dispatch": {
            "samples": direct_values,
            "summary": direct_summary,
        },
        "rpc_socket": {
            "samples": rpc_values,
            "summary": rpc_summary,
        },
        "rpc_overhead_ms": round(
            float(cast("float", rpc_summary["p50_ms"]))
            - float(cast("float", direct_summary["p50_ms"])),
            4,
        ),
        "tool_fs_stat": {
            "samples": tool_stat_values,
            "summary": summarize_samples(tool_stat_values),
            "error": stat_error,
        },
        "tool_fs_read": {
            "samples": tool_read_values,
            "summary": summarize_samples(tool_read_values),
            "error": read_error,
        },
        "tool_todo_list_items": {
            "samples": todo_values,
            "summary": summarize_samples(todo_values),
            "error": todo_error,
        },
    }


def _populate_transcript(
    host: TerminalHost, chat: str, events_per_terminal: int
) -> None:
    with host._lock:
        host._ensure_chat(chat)
        for session in host._chats[chat].terminals.values():
            for index in range(events_per_terminal):
                host._append_event(
                    session,
                    "output",
                    None,
                    text=f"terminal {session.id} line {index} " + "x" * 180,
                )
        host._persist()


def _snapshot_metrics(
    root: pathlib.Path, samples: int, events: int
) -> dict[str, object]:
    table: list[dict[str, object]] = []
    for count in (1, 8, 16):
        _ws, _state, host = _make_fixture(
            root / f"snapshot-{count}", create_worker=False, persist=False
        )
        try:
            for index in range(1, count):
                host.call_json_tool(
                    "chat",
                    "main",
                    "terminal_create",
                    {"id": f"t{index}"},
                )
            _populate_transcript(host, "chat", events)
            values, summary = _measure_ms(
                lambda: host.snapshot("chat", max_chars=500_000), samples
            )
            full = host.snapshot("chat", max_chars=500_000)
            default = host.snapshot("chat", max_chars=8000)
            chars = _json_chars(full)
            transcript_chars = sum(
                len(str(_as_dict(event.get("payload")).get("text", "")))
                for session in host._chats["chat"].terminals.values()
                for event in session.events
            )
            table.append(
                {
                    "terminals": count,
                    "events_per_terminal": events,
                    "transcript_text_chars": transcript_chars,
                    "snapshot_ms": summary,
                    "snapshot_chars": chars,
                    "approx_tokens_chars_div_4": (chars + 3) // 4,
                    "default_budget": _as_dict(default.get("budget") or {}),
                    "samples": values,
                }
            )
        finally:
            host.close()
    return {"table": table}


def _journal_and_reload_metrics(
    root: pathlib.Path, samples: int, actions: int
) -> dict[str, object]:
    ws, state, host = _make_fixture(root / "journal")
    try:
        values: list[float] = [
            _timed_ms(
                lambda index=index: host.call_json_tool(
                    "chat",
                    "main",
                    "terminal_run",
                    {"id": "worker", "code": f"print('journal-{index}')"},
                )
            )
            for index in range(actions)
        ]
        journal_records = len(host.journal)
        state_file = state / "terminal-registry.json"
        state_bytes = state_file.stat().st_size if state_file.is_file() else 0
        host.begin_compaction("chat")
        hook_values, hook_summary = _measure_ms(
            lambda: (
                host.begin_compaction("chat"),
                host.compaction_restore("chat"),
                host.end_compaction("chat"),
            ),
            max(3, samples // 2),
        )
    finally:
        host.close()
    reload_values: list[float] = []
    for index in range(3):
        copy_state = root / f"reload-state-{index}"
        shutil.copytree(state, copy_state)
        start = time.perf_counter_ns()
        reloaded = TerminalHost(
            ws,
            state_dir=copy_state,
            yield_ms=0,
            pending_notification_limit=128,
        )
        reload_values.append((time.perf_counter_ns() - start) / 1_000_000.0)
        reloaded.close()
    return {
        "journal_append": {
            "samples": values,
            "summary": summarize_samples(values),
            "actions": actions,
            "journal_records": journal_records,
            "state_file_bytes": state_bytes,
        },
        "compaction_hook": {
            "samples": hook_values,
            "summary": hook_summary,
        },
        "restart_reload": {
            "samples": reload_values,
            "summary": summarize_samples(reload_values),
        },
    }


MEMORY_CHILD = r"""
import json, pathlib, sys, tempfile
from automata_runtime.terminal_host import TerminalHost

total = int(sys.argv[1])
extra = max(0, total - 1)
with tempfile.TemporaryDirectory() as temp:
    root = pathlib.Path(temp)
    ws = root / "ws"
    ws.mkdir()
    host = TerminalHost(ws, state_dir=root / "state", yield_ms=0)
    for index in range(extra):
        host.call_json_tool("chat", "main", "terminal_create", {"id": f"t{index}"})
    rss = 0
    for line in pathlib.Path("/proc/self/status").read_text(encoding="utf-8").splitlines():
        if line.startswith("VmRSS:"):
            rss = int(line.split()[1]) * 1024
            break
    print(json.dumps({"rss_bytes": rss, "total_terminals": total, "extra_terminals": extra}))
    host.close()
"""


def _memory_metrics(root: pathlib.Path, count: int) -> dict[str, object]:
    env = os.environ.copy()
    env["PYTHONPATH"] = str(pathlib.Path(__file__).resolve().parents[1])
    env["PYTHONDONTWRITEBYTECODE"] = "1"
    rows: list[dict[str, object]] = []
    for total in (1, 2, count):
        completed = subprocess.run(
            [sys.executable, "-c", MEMORY_CHILD, str(total)],
            cwd=root,
            env=env,
            capture_output=True,
            text=True,
            timeout=60,
            check=False,
        )
        row = _as_dict(json.loads(completed.stdout.strip().splitlines()[-1]))
        rows.append(row)
    base = int(str(rows[0]["rss_bytes"]))
    one = int(str(rows[1]["rss_bytes"]))
    many = int(str(rows[-1]["rss_bytes"]))
    return {
        "rows": rows,
        "baseline_rss_bytes": base,
        "baseline_terminals": 1,
        "per_terminal_bytes": max(0, one - base),
        "many_terminals": count,
        "many_rss_bytes": many,
        "many_per_terminal_bytes": max(0, (many - base) // max(1, count - 1)),
    }


def _cpu_hotspots(call: Callable[[], object], repeats: int) -> list[dict[str, object]]:
    profiler = cProfile.Profile()
    profiler.enable()
    for _ in range(repeats):
        call()
    profiler.disable()
    stats = cast(
        "dict[tuple[str, int, str], tuple[object, ...]]",
        cast("Any", pstats.Stats(profiler)).stats,
    )
    rows: list[dict[str, object]] = []
    for (filename, line, function), values in stats.items():
        if function.startswith("<method") or filename == "~":
            continue
        call_count, _ncalls, _tottime, cumtime = values[:4]
        rows.append(
            {
                "function": function,
                "file": filename,
                "line": line,
                "calls": call_count,
                "cumtime_ms": round(float(cast("float", cumtime)) * 1000.0, 4),
            }
        )
    rows.sort(key=lambda item: float(cast("float", item["cumtime_ms"])), reverse=True)
    return rows[:8]


def _memory_hotspots(call: Callable[[], object]) -> list[dict[str, object]]:
    tracemalloc.start()
    try:
        call()
        snapshot = tracemalloc.take_snapshot()
        rows: list[dict[str, object]] = []
        for stat in snapshot.statistics("lineno")[:8]:
            frame = stat.traceback[0] if stat.traceback else None
            rows.append(
                {
                    "file": frame.filename if frame is not None else "",
                    "line": frame.lineno if frame is not None else 0,
                    "size_bytes": stat.size,
                    "blocks": stat.count,
                }
            )
        return rows
    finally:
        tracemalloc.stop()


def _hotspot_metrics(
    root: pathlib.Path, samples: int, events: int
) -> dict[str, object]:
    _ws, _state, host = _make_fixture(
        root / "hotspots", create_worker=False, persist=False
    )
    try:
        for index in range(1, 16):
            host.call_json_tool("chat", "main", "terminal_create", {"id": f"t{index}"})
        _populate_transcript(host, "chat", events)
        snapshot_cpu = _cpu_hotspots(
            lambda: host.snapshot("chat", max_chars=500_000), max(2, samples // 4)
        )
        snapshot_memory = _memory_hotspots(
            lambda: host.snapshot("chat", max_chars=500_000)
        )
    finally:
        host.close()
    persist_ws = root / "persist-hotspots" / "ws"
    persist_ws.mkdir(parents=True, exist_ok=True)
    persist_host = TerminalHost(
        persist_ws,
        state_dir=root / "persist-hotspots" / "state",
        yield_ms=0,
    )
    try:
        _populate_transcript(persist_host, "chat", min(events, 20))
        persist_cpu = _cpu_hotspots(persist_host._persist, max(2, samples // 4))
        return {
            "snapshot_cpu_top": snapshot_cpu,
            "snapshot_memory_top": snapshot_memory,
            "persist_cpu_top": persist_cpu,
        }
    finally:
        persist_host.close()


def _rank_bottlenecks(report: dict[str, object]) -> list[dict[str, object]]:
    metrics = _as_dict(report["metrics"])
    lifecycle = _as_dict(metrics["lifecycle"])
    rpc = _as_dict(metrics["rpc_tools"])
    snapshot = _as_dict(metrics["snapshot"])
    journal = _as_dict(metrics["journal"])
    hotspots = _as_dict(metrics["hotspots"])
    candidates: list[dict[str, object]] = []

    def add(
        name: str,
        summary: dict[str, object],
        evidence: str,
        proposed_target: str,
    ) -> None:
        candidates.append(
            {
                "metric": name,
                "p50_ms": summary.get("p50_ms"),
                "p95_ms": summary.get("p95_ms"),
                "p99_ms": summary.get("p99_ms"),
                "evidence": evidence,
                "proposed_target": proposed_target,
            }
        )

    add(
        "terminal_run",
        _as_dict(_as_dict(lifecycle["terminal_run"])["summary"]),
        "journal append + Python worker thread + full registry persist/redaction",
        "incremental journal/state persistence and lazy redaction",
    )
    add(
        "terminal_notify",
        _as_dict(_as_dict(lifecycle["terminal_notify"])["summary"]),
        "full registry persist/redaction per notification queue",
        "append-only notification persistence",
    )
    add(
        "snapshot_16_terminals",
        _as_dict(_as_dict(_as_list(snapshot["table"])[2])["snapshot_ms"]),
        "snapshot_cpu_top: " + json.dumps(_as_list(hotspots["snapshot_cpu_top"])[:2]),
        "incremental/bounded snapshot serialization and transcript trimming",
    )
    add(
        "journal_append",
        _as_dict(_as_dict(journal["journal_append"])["summary"]),
        "journal append + persist_cpu_top: "
        + json.dumps(_as_list(hotspots["persist_cpu_top"])[:2]),
        "avoid full-history journal/state re-encode on each append",
    )
    add(
        "compaction_hook",
        _as_dict(_as_dict(journal["compaction_hook"])["summary"]),
        "begin_compaction snapshot + compaction_restore + end_compaction",
        "reuse bounded snapshot cache within compaction window",
    )
    add(
        "restart_reload",
        _as_dict(_as_dict(journal["restart_reload"])["summary"]),
        "registry JSON decode/validation + interrupted terminal events",
        "streaming registry decode and lazy journal validation",
    )
    add(
        "rpc_overhead",
        {
            "p50_ms": rpc["rpc_overhead_ms"],
            "p95_ms": None,
            "p99_ms": None,
        },
        "SocketTransport roundtrip minus direct dispatch p50",
        "keep persistent RPC connection and avoid repeated frame overhead",
    )
    if _as_list(_as_dict(rpc["tool_todo_list_items"])["samples"]):
        add(
            "tool_todo_list_items",
            _as_dict(_as_dict(rpc["tool_todo_list_items"])["summary"]),
            "REPL-Tool package worker fork/pipe call",
            "cache warm worker results and reduce worker startup overhead",
        )
    candidates.sort(
        key=lambda item: float(cast("float", item["p95_ms"] or item["p50_ms"] or 0.0)),
        reverse=True,
    )
    return candidates


def run_profile(
    *,
    quick: bool = False,
    samples: int | None = None,
    events: int | None = None,
    actions: int | None = None,
    memory_terminals: int | None = None,
) -> dict[str, object]:
    """Run the full profiling fixture and return raw + summarized metrics."""
    sample_count = samples or (5 if quick else 30)
    event_count = events or (20 if quick else 80)
    action_count = actions or (6 if quick else 30)
    memory_count = memory_terminals or (4 if quick else 16)
    repo_root = pathlib.Path(__file__).resolve().parents[2]
    environment = environment_metadata(repo_root)
    with tempfile.TemporaryDirectory(prefix="automata-profile-") as temp:
        root = pathlib.Path(temp)
        lifecycle = _lifecycle_metrics(root, sample_count)
        rpc_tools = _rpc_and_tool_metrics(root, sample_count)
        snapshot = _snapshot_metrics(root, max(3, sample_count // 2), event_count)
        journal = _journal_and_reload_metrics(root, sample_count, action_count)
        memory = _memory_metrics(root, memory_count)
        hotspots = _hotspot_metrics(root, sample_count, event_count)
    report: dict[str, object] = {
        "schema": SCHEMA,
        "quick": quick,
        "environment": environment,
        "fixtures": {
            "samples": sample_count,
            "events_per_terminal": event_count,
            "journal_actions": action_count,
            "memory_terminals": memory_count,
            "snapshot_max_chars": 500_000,
            "default_snapshot_budget": 8000,
            "token_estimate": "ceil(snapshot_chars / 4)",
        },
        "metrics": {
            "lifecycle": lifecycle,
            "rpc_tools": rpc_tools,
            "snapshot": snapshot,
            "journal": journal,
            "memory": memory,
            "hotspots": hotspots,
        },
    }
    report["ranking"] = _rank_bottlenecks(report)
    return report


def main(argv: list[str] | None = None) -> int:
    """CLI for the reproducible terminal profiling harness."""
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--output", type=pathlib.Path)
    parser.add_argument("--quick", action="store_true")
    parser.add_argument("--samples", type=int)
    parser.add_argument("--events", type=int)
    parser.add_argument("--actions", type=int)
    parser.add_argument("--memory-terminals", type=int)
    args = parser.parse_args(argv)
    report = run_profile(
        quick=args.quick,
        samples=args.samples,
        events=args.events,
        actions=args.actions,
        memory_terminals=args.memory_terminals,
    )
    payload = json.dumps(report, sort_keys=True, indent=2) + "\n"
    if args.output is not None:
        args.output.parent.mkdir(parents=True, exist_ok=True)
        args.output.write_text(payload, encoding="utf-8")
    metrics = _as_dict(report["metrics"])
    lifecycle_summary = {
        name: {
            "summary": _as_dict(value).get("summary"),
            "samples": _as_dict(value).get("samples"),
        }
        for name, value in _as_dict(metrics["lifecycle"]).items()
    }
    summary = {
        "schema": report["schema"],
        "quick": report["quick"],
        "environment": report["environment"],
        "fixtures": report["fixtures"],
        "ranking": report["ranking"],
        "metrics": {
            "lifecycle": lifecycle_summary,
            "rpc_tools": metrics["rpc_tools"],
            "snapshot": metrics["snapshot"],
            "journal": metrics["journal"],
            "memory": metrics["memory"],
        },
        "hotspots": metrics["hotspots"],
    }
    sys.stdout.write(json.dumps(summary, sort_keys=True, indent=2) + "\n")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
