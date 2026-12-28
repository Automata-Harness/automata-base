# SPDX-License-Identifier: MIT OR Apache-2.0
# ruff: noqa: PLR0915, TC003
"""T-28 generationed REPL-Tools hot reload, dynamic proxy and journal tests."""

from __future__ import annotations

import os
import pathlib
import threading
import time
from dataclasses import replace
from typing import cast

import pytest
from automata_runtime.automata_api import AutomataToolError
from automata_runtime.terminal_host import TerminalHost


def as_dict(value: object) -> dict[str, object]:
    """Assert one JSON object and return it typed."""
    assert isinstance(value, dict)
    return cast("dict[str, object]", value)


def manifest(version: str, tools: dict[str, str]) -> str:
    """Render a fixture tool.toml with entry mappings."""
    lines = [
        "[package]",
        'name = "demo"',
        'namespace = "demo"',
        f'version = "{version}"',
        'description = "Demo fixture tools."',
        "",
        "[permissions]",
        'filesystem = ["write:."]',
        "",
    ]
    for name, entry in tools.items():
        lines.extend(
            [
                f"[tools.{name}]",
                f'entry = "{entry}"',
                f'description = "{name} in {version}"',
                "",
            ]
        )
    return "\n".join(lines)


V1_MODULE = """
from pathlib import Path
import time

VERSION = "v1"


def echo(text: str = "") -> str:
    return f"{VERSION}:{text}"


def version() -> str:
    return VERSION


def slow(seconds: float = 0.3, marker: str = "slow.marker") -> str:
    Path(marker).write_text("started", encoding="utf-8")
    time.sleep(seconds)
    return f"{VERSION}:slow"


def legacy() -> str:
    return "legacy-v1"


def bump() -> int:
    path = Path("state.txt")
    value = int(path.read_text(encoding="utf-8")) if path.is_file() else 0
    value += 1
    path.write_text(str(value), encoding="utf-8")
    return value
"""

V2_MODULE = """
from pathlib import Path
import time

VERSION = "v2"


def echo(text: str = "", suffix: str = "") -> str:
    return f"{VERSION}:{text}{suffix}"


def version() -> str:
    return VERSION


def slow(seconds: float = 0.3, marker: str = "slow.marker") -> str:
    Path(marker).write_text("started", encoding="utf-8")
    time.sleep(seconds)
    return f"{VERSION}:slow"


def added() -> str:
    return "added-v2"


def bump() -> int:
    path = Path("state.txt")
    value = int(path.read_text(encoding="utf-8")) if path.is_file() else 0
    value += 1
    path.write_text(str(value), encoding="utf-8")
    return value
"""


def write_package(
    root: pathlib.Path,
    version: str,
    tools: dict[str, str],
    source: str,
) -> pathlib.Path:
    """Write the demo package under workspace .automata/tools."""
    directory = root / ".automata" / "tools" / "demo"
    directory.mkdir(parents=True, exist_ok=True)
    (directory / "tool.toml").write_text(manifest(version, tools), encoding="utf-8")
    (directory / "demo.py").write_text(source, encoding="utf-8")
    return directory


def make_host(
    tmp_path: pathlib.Path, monkeypatch: pytest.MonkeyPatch
) -> tuple[TerminalHost, pathlib.Path]:
    """Build an isolated host with one demo package and no bundled noise."""
    home = tmp_path / "home"
    home.mkdir()
    monkeypatch.setenv("AUTOMATA_HOME", str(home))
    monkeypatch.delenv("AUTOMATA_REPL_TOOLS", raising=False)
    monkeypatch.delenv("AUTOMATA_BUNDLED_TOOLS", raising=False)
    workspace = tmp_path / "workspace"
    workspace.mkdir()
    bundled = tmp_path / "bundled"
    bundled.mkdir()
    write_package(
        workspace,
        "0.1.0",
        {
            "echo": "demo:echo",
            "version": "demo:version",
            "slow": "demo:slow",
            "legacy": "demo:legacy",
            "bump": "demo:bump",
        },
        V1_MODULE,
    )
    host = TerminalHost(
        workspace,
        state_dir=tmp_path / "state",
        bundled_tools=bundled,
        yield_ms=0,
    )
    return host, workspace


def wait_for_file(path: pathlib.Path, timeout: float = 5.0) -> None:
    """Wait for a marker file without a fixed sleep."""
    deadline = time.monotonic() + timeout
    while not path.is_file():
        assert time.monotonic() < deadline, f"timed out waiting for {path}"
        time.sleep(0.01)


def test_live_reload_swaps_tools_removed_hint_signature_and_inflight(
    tmp_path: pathlib.Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    host, workspace = make_host(tmp_path, monkeypatch)
    try:
        initial = host.repl_tools_info()
        assert initial["generation"] == 1
        assert "automata.demo.echo" in as_dict(initial["tools"])
        assert "automata.demo.legacy" in as_dict(initial["tools"])
        first = host.run_python("chat", "main", 'automata.demo.echo("hello")')
        assert "v1:hello" in str(first.get("stdout_text", "")) or "v1:hello" in str(
            first.get("last_expression", "")
        )
        result = host.run_python("chat", "main", 'print(automata.demo.echo("one"))')
        assert "v1:one" in str(result.get("stdout_text", ""))
        assert host.dispatch("chat", "main", "automata.demo.bump", {}) == 1

        old_snapshot = as_dict(host.repl_tools_info())
        slow_result: dict[str, object] = {}

        def run_slow() -> None:
            slow_result["value"] = host.dispatch(
                "chat",
                "main",
                "automata.demo.slow",
                {"seconds": 0.35, "marker": "slow.marker"},
            )

        thread = threading.Thread(target=run_slow)
        thread.start()
        wait_for_file(workspace / "slow.marker")

        write_package(
            workspace,
            "0.2.0",
            {
                "echo": "demo:echo",
                "version": "demo:version",
                "slow": "demo:slow",
                "added": "demo:added",
                "bump": "demo:bump",
            },
            V2_MODULE,
        )
        report = host.reload_repl_tools()
        assert report["rejected"] is False
        assert report["generation"] == 2
        assert "automata.demo.added" in cast("list[str]", report["reloaded"])
        assert "automata.demo.legacy" in cast("list[str]", report["removed"])
        thread.join(timeout=5)
        assert slow_result.get("value") == "v1:slow", slow_result

        # The same live terminal session resolves the new generation on the next call.
        after = host.run_python("chat", "main", 'print(automata.demo.echo("two", "!"))')
        assert "v2:two!" in str(after.get("stdout_text", ""))
        assert (
            host.run_python("chat", "main", "print(automata.demo.added())")[
                "stdout_text"
            ]
            == "added-v2\n"
        )
        assert host.dispatch("chat", "main", "automata.demo.bump", {}) == 2

        with pytest.raises(AutomataToolError) as removed:
            host.dispatch("chat", "main", "automata.demo.legacy", {})
        assert removed.value.code == "tool.removed"
        assert "removed in REPL-Tools generation 2" in removed.value.message
        assert "automata.demo.echo" in removed.value.message
        removed_cell = host.run_python("chat", "main", "automata.demo.legacy()")
        assert "tool.removed" in str(removed_cell.get("exception", ""))

        # Direct proxy call reports the changed signature clearly.
        with pytest.raises(AutomataToolError) as signature:
            host.dispatch("chat", "main", "automata.demo.echo", {"unknown": 1})
        assert signature.value.code == "tool.invalid_argument"
        assert "does not take" in signature.value.message

        info = host.repl_tools_info()
        assert info["generation"] == 2
        assert info["hash"] != old_snapshot["hash"]
        tools = as_dict(info["tools"])
        assert "automata.demo.added" in tools
        assert "automata.demo.legacy" not in tools
        prompt = str(info["prompt"])
        assert "automata.demo.added" in prompt
        assert "automata.demo.legacy" not in prompt
        assert "tools." not in prompt
        stubs = as_dict(info["stubs"])
        stub = str(stubs["demo"])
        assert "def added(" in stub
        assert "def legacy(" not in stub
        assert "def echo(" in stub
        assert "suffix" in stub
        assert "automata.demo.added" in host.repl_tools_prompt()
        assert "automata.demo.legacy" not in host.repl_tools_prompt()
        assert "automata.demo.legacy" not in "".join(
            str(v) for v in host.repl_tools_stubs().values()
        )

        # Journal records the tool generation/hash used for old and new calls.
        records = host.journal
        old_call = next(
            record
            for record in records
            if record.canonical == "automata.demo.slow" and record.kind == "outcome"
        )
        assert old_call.generations["tool"]["id"] == old_snapshot["id"]
        assert old_call.generations["tool"]["hash"] == old_snapshot["hash"]
        new_call = [
            record
            for record in records
            if record.canonical == "automata.demo.added" and record.kind == "outcome"
        ][-1]
        assert new_call.generations["tool"]["id"] == info["id"]
        assert new_call.generations["tool"]["hash"] == info["hash"]
        assert new_call.generation != old_call.generation
        events = host.repl_tools_events()
        assert events[-1]["event"] == "repl_tools.reloaded"
        assert events[-1]["generation"] == 2
    finally:
        host.close()


def test_failure_matrix_keeps_old_tools_and_prompt_stubs_clean(
    tmp_path: pathlib.Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    host, workspace = make_host(tmp_path, monkeypatch)
    try:
        write_package(
            workspace,
            "0.2.0",
            {
                "echo": "demo:echo",
                "version": "demo:version",
                "slow": "demo:slow",
                "added": "demo:added",
                "bump": "demo:bump",
            },
            V2_MODULE,
        )
        assert host.reload_repl_tools()["generation"] == 2
        baseline = host.repl_tools_info()
        directory = workspace / ".automata" / "tools" / "demo"
        manifest_path = directory / "tool.toml"
        source_path = directory / "demo.py"
        valid_manifest = manifest_path.read_text(encoding="utf-8")
        valid_source = source_path.read_text(encoding="utf-8")

        def assert_old_callable() -> None:
            result = host.dispatch("chat", "main", "automata.demo.echo", {"text": "ok"})
            assert result == "v2:ok"
            info = host.repl_tools_info()
            assert info["generation"] == 2
            assert info["id"] == baseline["id"]
            assert info["hash"] == baseline["hash"]
            assert info["prompt"] == baseline["prompt"]
            assert info["stubs"] == baseline["stubs"]
            assert "automata.demo.legacy" not in str(info["prompt"])

        # Invalid TOML manifest.
        manifest_path.write_text("name = [broken\n", encoding="utf-8")
        rejected = host.reload_repl_tools()
        assert rejected["rejected"] is True
        assert rejected["generation"] == 2
        assert rejected["attempted_generation"] == 3
        diagnostics = cast("list[dict[str, object]]", rejected["diagnostics"])
        assert diagnostics
        assert "tool.toml" in str(diagnostics[0]["file"])
        assert diagnostics[0]["component"] == "repl_tools"
        assert_old_callable()
        manifest_path.write_text(valid_manifest, encoding="utf-8")

        # Syntax error and import error in the staged module.
        source_path.write_text("def echo(:\n", encoding="utf-8")
        rejected = host.reload_repl_tools()
        assert rejected["rejected"] is True
        assert (
            "syntax" in str(rejected["diagnostics"]).lower()
            or "import" in str(rejected["diagnostics"]).lower()
        )
        assert_old_callable()
        source_path.write_text("raise RuntimeError('import boom')\n", encoding="utf-8")
        rejected = host.reload_repl_tools()
        assert rejected["rejected"] is True
        assert "import boom" in str(rejected["diagnostics"])
        assert_old_callable()

        # Broken contract: missing attribute and variadic signature.
        source_path.write_text(
            "def other() -> str:\n    return 'x'\n", encoding="utf-8"
        )
        manifest_path.write_text(
            manifest("0.3.0", {"echo": "demo:missing"}),
            encoding="utf-8",
        )
        rejected = host.reload_repl_tools()
        assert rejected["rejected"] is True
        assert (
            "missing" in str(rejected["diagnostics"])
            or "attribute" in str(rejected["diagnostics"]).lower()
        )
        assert_old_callable()
        source_path.write_text("def echo(*args):\n    return 'x'\n", encoding="utf-8")
        manifest_path.write_text(valid_manifest, encoding="utf-8")
        rejected = host.reload_repl_tools()
        assert rejected["rejected"] is True
        assert "variadic" in str(rejected["diagnostics"])
        assert_old_callable()
        source_path.write_text(valid_source, encoding="utf-8")

        # Untrusted package namespace refuses until policy accepts.
        host.set_repl_tools_trusted({"other"})
        rejected = host.reload_repl_tools()
        assert rejected["rejected"] is True
        assert "not trusted" in str(rejected["diagnostics"])
        assert_old_callable()
        host.set_repl_tools_trusted({"demo"})

        # Bytecode/cache churn does not create a new generation.
        cache = directory / "__pycache__"
        cache.mkdir(exist_ok=True)
        (cache / "demo.cpython-314.pyc").write_bytes(b"cache churn")
        unchanged = host.reload_repl_tools()
        assert unchanged["rejected"] is False
        assert unchanged["generation"] == 2
        assert unchanged["unchanged"] is True
        assert host.repl_tools_generation() == 2
        assert_old_callable()

        # After fixing all inputs the next reload commits generation 3.
        manifest_path.write_text(
            manifest(
                "0.3.0",
                {
                    "echo": "demo:echo",
                    "version": "demo:version",
                    "slow": "demo:slow",
                    "added": "demo:added",
                    "bump": "demo:bump",
                },
            ),
            encoding="utf-8",
        )
        accepted = host.reload_repl_tools()
        assert accepted["rejected"] is False
        assert accepted["generation"] == 3
        assert (
            host.dispatch("chat", "main", "automata.demo.echo", {"text": "v3"})
            == "v2:v3"
        )
        events = host.repl_tools_events()
        assert any(event["rejected"] is True for event in events)
        assert any(
            event["rejected"] is False and event["generation"] == 3 for event in events
        )
    finally:
        host.close()


def test_current_generation_permission_acl_and_replay_generation(
    tmp_path: pathlib.Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    host, workspace = make_host(tmp_path, monkeypatch)
    try:
        host.set_repl_tools_allowed({"automata.demo.echo"})
        assert (
            host.dispatch("chat", "main", "automata.demo.echo", {"text": "ok"})
            == "v1:ok"
        )
        with pytest.raises(AutomataToolError) as denied:
            host.dispatch("chat", "main", "automata.demo.version", {})
        assert denied.value.code == "permission.denied"
        assert "automata.demo.echo" in denied.value.catalog
        host.set_repl_tools_allowed(None)

        host.set_read_only_chat("observer", read_only=True)
        host._ensure_chat("observer")
        with pytest.raises(AutomataToolError) as read_only:
            host.dispatch("observer", "main", "automata.demo.echo", {"text": "no"})
        assert read_only.value.code == "terminal.read_only"
        assert host.dispatch("observer", "main", "automata.fs.list", {"path": "."})
        host.set_read_only_chat("observer", read_only=False)
        assert (
            host.dispatch("observer", "main", "automata.demo.echo", {"text": "yes"})
            == "v1:yes"
        )

        host.dispatch("chat", "main", "automata.demo.echo", {"text": "recorded"})
        write_package(
            workspace,
            "0.2.0",
            {
                "echo": "demo:echo",
                "version": "demo:version",
                "slow": "demo:slow",
                "added": "demo:added",
                "bump": "demo:bump",
            },
            V2_MODULE,
        )
        assert host.reload_repl_tools()["generation"] == 2
        # Permission filter applies to the current generation without restart.
        host.set_repl_tools_allowed({"automata.demo.added"})
        assert host.dispatch("chat", "main", "automata.demo.added", {}) == "added-v2"
        with pytest.raises(AutomataToolError) as denied_old:
            host.dispatch("chat", "main", "automata.demo.echo", {"text": "x"})
        assert denied_old.value.code == "permission.denied"
        host.set_repl_tools_allowed(None)

        report = host.live_reexecution("chat", "fork")
        assert report["diverged"] is True
        divergences = cast("list[dict[str, object]]", report["divergences"])
        assert any(item["reason"] == "generation_mismatch" for item in divergences)
        assert any(
            "tool" in as_dict(item.get("generation_component_diffs", {}))
            for item in divergences
            if isinstance(item.get("generation_component_diffs"), dict)
        ) or any(item["reason"] == "generation_mismatch" for item in divergences)

        # Missing recorded generation is reported as a typed divergence refusal.
        record = next(
            item
            for item in host.journal
            if item.canonical == "automata.demo.echo"
            and item.chat_session_id == "chat"
            and item.kind == "outcome"
        )
        host._journal = [
            replace(item, generation="") if item is record else item
            for item in host._journal
        ]
        with pytest.raises(AutomataToolError) as missing:
            host.review_replay("chat")
        assert missing.value.code == "journal.missing_generation"
    finally:
        host.close()


def test_reload_ignores_same_second_same_size_bytecode_cache(
    tmp_path: pathlib.Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    host, workspace = make_host(tmp_path, monkeypatch)
    try:
        module = workspace / ".automata" / "tools" / "demo" / "demo.py"
        stat = module.stat()
        first = host.dispatch("chat", "main", "automata.demo.version", {})
        assert first == "v1"
        source = module.read_text(encoding="utf-8")
        assert '"v1"' in source
        module.write_text(source.replace('"v1"', '"v2"'), encoding="utf-8")
        os.utime(module, ns=(stat.st_atime_ns, stat.st_mtime_ns))
        assert module.stat().st_size == stat.st_size
        reloaded = host.reload_repl_tools()
        assert reloaded["generation"] == 2
        assert host.dispatch("chat", "main", "automata.demo.version", {}) == "v2"
    finally:
        host.close()
