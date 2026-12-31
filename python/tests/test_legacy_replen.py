# SPDX-License-Identifier: MIT OR Apache-2.0
"""Legacy kernel canonical replen binding, knowledge autobuild and shell refusal."""

from __future__ import annotations

import shutil
import subprocess
from pathlib import Path  # noqa: TC003
from typing import cast

from driver import RuntimeProcess
from replen_runtime.namespace import new_namespace
from replen_runtime.replen_api import prompt_text


def test_new_namespace_binds_replen_without_tools_or_bash() -> None:
    namespace = new_namespace()
    assert "replen" in namespace
    assert "ai" in namespace
    assert "tools" not in namespace
    assert "bash" not in namespace


def test_prompt_documents_fs_text_budget_tokens_and_no_tools() -> None:
    prompt = prompt_text()
    assert "budget_tokens" in prompt
    assert "text" in prompt
    assert "tools." not in prompt
    assert "replen.workspace.info" in prompt


def test_legacy_cell_uses_replen_workspace_git_and_knowledge_autobuild(
    runtime_root: Path,
) -> None:
    (runtime_root / ".replen").mkdir()
    (runtime_root / ".replen" / "projects.toml").write_text(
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
        info = process.execute("replen.workspace.info()")
        assert info["status"] == "ok", info
        assert "root" in str(info.get("result"))

        repo = process.execute('replen.git.repo_info(path=".")')
        assert repo["status"] == "ok", repo
        assert "toplevel" in str(repo.get("result"))

        assert not (runtime_root / ".replen" / "knowledge" / "index.sqlite").exists()
        knowledge = process.execute('replen.knowledge.search(aspects=["open_store"])')
        assert knowledge["status"] == "ok", knowledge
        assert (runtime_root / ".replen" / "knowledge" / "index.sqlite").is_file()
        assert "open_store" in str(knowledge.get("result"))
    finally:
        process.close()


def test_mirror_snapshot_is_removed_after_it_is_read(tmp_path: Path) -> None:
    from replen_runtime import snapshot
    from replen_runtime.legacy_replen import _TerminalProcess

    path = tmp_path / "mirror-main-run_1.snap"
    report = snapshot.write({"answer": 42}, str(path), ())
    namespace: dict[str, object] = {}
    process = object.__new__(_TerminalProcess)
    process._namespace = namespace

    process._mirror_namespace(report)

    assert namespace["answer"] == 42
    assert not path.exists(), "a mirror snapshot must not survive its restore"


def test_terminal_runs_use_isolated_worker_processes() -> None:
    from replen_runtime.legacy_replen import LegacyReplenTransport

    transport = LegacyReplenTransport()

    def call(canonical: str, arguments: dict[str, object]) -> dict[str, object]:
        return cast("dict[str, object]", transport(canonical, arguments))

    first = call("replen.terminal.run", {"code": "x = 40\nx", "id": "main"})
    assert first["run_state"] == "ok", first
    assert first["last_expression"] == "40", first
    second = call("replen.terminal.run", {"code": "x + 2", "id": "main"})
    assert second["last_expression"] == "42", second

    call("replen.terminal.create", {"id": "worker"})
    started = call(
        "replen.terminal.run",
        {"code": "import time\ntime.sleep(0.5)\n7", "id": "worker"},
    )
    assert started["state"] == "running", started
    immediate = call("replen.terminal.run", {"code": "x * 2", "id": "main"})
    assert immediate["last_expression"] == "80", immediate
    waited = call("replen.terminal.wait", {"id": "worker", "timeout_ms": 5000})
    assert waited["met"] is True, waited
    run = cast("dict[str, object]", waited["run"])
    assert run["last_expression"] == "7", waited
    call("replen.terminal.terminate", {"id": "worker"})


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
        assert "replen.policy.shell_forbidden" in str(refused.get("error"))

        shell_run = process.execute('ai.proc.run(argv=["bash", "-c", "true"])')
        assert shell_run["status"] == "error", shell_run
        assert "replen.policy.shell_forbidden" in str(shell_run.get("error"))
    finally:
        process.close()
