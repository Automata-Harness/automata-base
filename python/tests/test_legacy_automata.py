# SPDX-License-Identifier: MIT OR Apache-2.0
"""Legacy kernel canonical automata binding, knowledge autobuild and shell refusal."""

from __future__ import annotations

import shutil
import subprocess
from pathlib import Path  # noqa: TC003
from typing import cast

from automata_runtime.automata_api import prompt_text
from automata_runtime.namespace import new_namespace
from driver import RuntimeProcess


def test_new_namespace_binds_automata_without_tools_or_bash() -> None:
    namespace = new_namespace()
    assert "automata" in namespace
    assert "ai" in namespace
    assert "tools" not in namespace
    assert "bash" not in namespace


def test_prompt_documents_fs_text_budget_tokens_and_no_tools() -> None:
    prompt = prompt_text()
    assert "budget_tokens" in prompt
    assert "text" in prompt
    assert "tools." not in prompt
    assert "automata.workspace.info" in prompt


def test_legacy_cell_uses_automata_workspace_git_and_knowledge_autobuild(
    runtime_root: Path,
) -> None:
    (runtime_root / ".automata").mkdir()
    (runtime_root / ".automata" / "projects.toml").write_text(
        'version = "1.0"\n\n[[project]]\nid = "demo"\nname = "demo"\nroot = "."\nlanguages = ["python"]\n',
        encoding="utf-8",
    )
    (runtime_root / "sample.py").write_text(
        "def open_store():\n    return 1\n", encoding="utf-8"
    )
    git = shutil.which("git") or "/usr/bin/git"
    subprocess.run([git, "init", "-q", "-b", "main", str(runtime_root)], check=True)
    process = RuntimeProcess(runtime_root).start()
    try:
        info = process.execute("automata.workspace.info()")
        assert info["status"] == "ok", info
        assert "root" in str(info.get("result"))

        repo = process.execute('automata.git.repo_info(path=".")')
        assert repo["status"] == "ok", repo
        assert "toplevel" in str(repo.get("result"))

        assert not (runtime_root / ".automata" / "knowledge" / "index.sqlite").exists()
        knowledge = process.execute('automata.knowledge.search(aspects=["open_store"])')
        assert knowledge["status"] == "ok", knowledge
        assert (runtime_root / ".automata" / "knowledge" / "index.sqlite").is_file()
        assert "open_store" in str(knowledge.get("result"))
    finally:
        process.close()


def test_mirror_snapshot_is_removed_after_it_is_read(tmp_path: Path) -> None:
    from automata_runtime import snapshot
    from automata_runtime.legacy_automata import _TerminalProcess

    path = tmp_path / "mirror-main-run_1.snap"
    report = snapshot.write({"answer": 42}, str(path), ())
    namespace: dict[str, object] = {}
    process = object.__new__(_TerminalProcess)
    process._namespace = namespace

    process._mirror_namespace(report)

    assert namespace["answer"] == 42
    assert not path.exists(), "a mirror snapshot must not survive its restore"


def test_terminal_runs_use_isolated_worker_processes() -> None:
    from automata_runtime.legacy_automata import LegacyAutomataTransport

    transport = LegacyAutomataTransport()

    def call(canonical: str, arguments: dict[str, object]) -> dict[str, object]:
        return cast("dict[str, object]", transport(canonical, arguments))

    first = call("automata.terminal.run", {"code": "x = 40\nx", "id": "main"})
    assert first["run_state"] == "ok", first
    assert first["last_expression"] == "40", first
    second = call("automata.terminal.run", {"code": "x + 2", "id": "main"})
    assert second["last_expression"] == "42", second

    call("automata.terminal.create", {"id": "worker"})
    started = call(
        "automata.terminal.run",
        {"code": "import time\ntime.sleep(0.5)\n7", "id": "worker"},
    )
    assert started["state"] == "running", started
    immediate = call("automata.terminal.run", {"code": "x * 2", "id": "main"})
    assert immediate["last_expression"] == "80", immediate
    waited = call("automata.terminal.wait", {"id": "worker", "timeout_ms": 5000})
    assert waited["met"] is True, waited
    run = cast("dict[str, object]", waited["run"])
    assert run["last_expression"] == "7", waited
    call("automata.terminal.terminate", {"id": "worker"})


def test_legacy_cell_refuses_shell_and_exposes_process_argv(
    runtime_root: Path,
) -> None:
    process = RuntimeProcess(runtime_root).start()
    try:
        unbound = process.execute("bash('true')")
        assert unbound["status"] == "error", unbound
        assert "NameError" in str(unbound.get("error"))

        refused = process.execute("ai.proc.bash(script='true')")
        assert refused["status"] == "error", refused
        assert "automata.policy.shell_forbidden" in str(refused.get("error"))

        shell_run = process.execute('ai.proc.run(argv=["bash", "-c", "true"])')
        assert shell_run["status"] == "error", shell_run
        assert "automata.policy.shell_forbidden" in str(shell_run.get("error"))
    finally:
        process.close()
