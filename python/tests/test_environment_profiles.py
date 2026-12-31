# SPDX-License-Identifier: MIT OR Apache-2.0
# ruff: noqa: PLR0915, TC003
"""T-29 classic Nix environment profiles, hot reload and program terminals."""

from __future__ import annotations

import json
import pathlib
import shutil
import sys
import time
from typing import cast

import pytest
from automata_runtime.automata_api import AutomataToolError
from automata_runtime.terminal_host import TerminalHost

pytestmark = pytest.mark.skipif(
    shutil.which("nix-shell") is None,
    reason="classic nix-shell is not available on PATH",
)


def as_dict(value: object) -> dict[str, object]:
    """Assert one JSON object and return it typed."""
    assert isinstance(value, dict)
    return cast("dict[str, object]", value)


def write_environment(workspace: pathlib.Path, text: str) -> pathlib.Path:
    """Write the workspace environments.toml."""
    marker = workspace / ".automata"
    marker.mkdir(parents=True, exist_ok=True)
    path = marker / "environments.toml"
    path.write_text(text, encoding="utf-8")
    return path


def write_shell(workspace: pathlib.Path, name: str, text: str) -> pathlib.Path:
    """Write one workspace shell.nix fixture."""
    path = workspace / name
    path.write_text(text, encoding="utf-8")
    return path


def shell_nix(hook_value: str) -> str:
    """Classic shell.nix exporting one hook variable."""
    return (
        "{ pkgs ? import <nixpkgs> {} }:\n"
        "pkgs.mkShell {\n"
        f"  shellHook = ''\n    export HOOK_VALUE=\"{hook_value}\"\n  '';\n"
        "}\n"
    )


def make_host(
    tmp_path: pathlib.Path, monkeypatch: pytest.MonkeyPatch
) -> tuple[TerminalHost, pathlib.Path]:
    """Build an isolated host with no bundled tools."""
    home = tmp_path / "home"
    home.mkdir()
    monkeypatch.setenv("AUTOMATA_HOME", str(home))
    monkeypatch.delenv("AUTOMATA_REPL_TOOLS", raising=False)
    monkeypatch.delenv("AUTOMATA_BUNDLED_TOOLS", raising=False)
    workspace = tmp_path / "workspace"
    workspace.mkdir()
    bundled = tmp_path / "bundled"
    bundled.mkdir()
    host = TerminalHost(
        workspace,
        state_dir=tmp_path / "state",
        bundled_tools=bundled,
        yield_ms=0,
    )
    return host, workspace


def create_terminal(
    host: TerminalHost,
    terminal_id: str,
    *,
    kind: str = "python",
    environment: object = None,
) -> dict[str, object]:
    """Create a terminal through the canonical dispatch path."""
    arguments: dict[str, object] = {
        "id": terminal_id,
        "kind": kind,
        "purpose": f"{terminal_id} environment terminal",
    }
    if environment is not None:
        arguments["environment"] = environment
    return as_dict(host.dispatch("chat", "main", "automata.terminal.create", arguments))


def test_classic_environment_integration_python_and_program(
    tmp_path: pathlib.Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    host, workspace = make_host(tmp_path, monkeypatch)
    monkeypatch.setenv("AUTOMATA_TEST_SECRET", "sk-supersecret123456")
    try:
        write_shell(workspace, "shell.nix", shell_nix("from-hook"))
        write_environment(
            workspace,
            "[profiles.dev]\n"
            'shell = "shell.nix"\n'
            'parameters = ["EXTRA_VALUE"]\n'
            "[profiles.dev.env]\n"
            'PROFILE_VALUE = "from-config"\n'
            'SECRET_TOKEN = { secret_ref = "AUTOMATA_TEST_SECRET" }\n'
            "\n[profiles.pkg]\n"
            'packages = ["hello"]\n'
            "[profiles.pkg.env]\n"
            'PACKAGE_VALUE = "pkg"\n',
        )
        host2 = TerminalHost(
            workspace,
            state_dir=tmp_path / "state2",
            bundled_tools=tmp_path / "bundled",
            yield_ms=0,
        )
        host.close()
        host = host2
        info = host.environments_info()
        assert info["generation"] == 1
        profiles = as_dict(info["profiles"])
        assert set(profiles) == {"dev", "pkg"}
        prepared = host.prepare_environment("dev", {"EXTRA_VALUE": "extra"})
        assert prepared["profile"] == "dev"
        assert len(str(prepared["hash"])) == 64
        assert prepared["generation"] == 1
        assert prepared["interpreter"]
        mounts = cast("list[str]", prepared["store_mounts"])
        assert mounts
        assert all(mount.startswith("/nix/store/") for mount in mounts)
        keys = cast("list[str]", prepared["env_keys"])
        assert {"HOOK_VALUE", "PROFILE_VALUE", "EXTRA_VALUE", "SECRET_TOKEN"} <= set(
            keys
        )
        serialized = json.dumps(prepared, sort_keys=True)
        assert "sk-supersecret123456" not in serialized
        assert "sk-supersecret123456" not in str(prepared["setup_output"])
        cached = host.prepare_environment("dev", {"EXTRA_VALUE": "extra"})
        assert cached["cached"] is True
        assert cached["env_hash"] == prepared["env_hash"]
        setup_parent = tmp_path / "state2" / "environments"
        if setup_parent.is_dir():
            assert not any(
                path.name.startswith("setup-") for path in setup_parent.iterdir()
            )

        dev_env = {"profile": "dev", "parameters": {"EXTRA_VALUE": "extra"}}
        work = create_terminal(host, "work", environment=dev_env)
        work_env = as_dict(work["environment"])
        assert work_env["profile"] == "dev"
        assert work_env["hash"] == prepared["hash"]
        assert work_env["generation"] == 1
        status = as_dict(
            host.dispatch("chat", "main", "automata.terminal.status", {"id": "work"})
        )
        assert as_dict(status["environment"])["env_hash"] == prepared["env_hash"]
        assert "2" in str(
            host.run_python("chat", "work", "print(1 + 1)").get("stdout_text", "")
        )
        with pytest.raises(AutomataToolError) as forbidden:
            host.run_python("chat", "work", "import subprocess")
        assert forbidden.value.code == "automata.policy.shell_forbidden"

        create_terminal(host, "prog", kind="program", environment=dev_env)
        result = as_dict(
            host.dispatch(
                "chat",
                "main",
                "automata.terminal.start",
                {
                    "id": "prog",
                    "argv": [
                        sys.executable,
                        "-c",
                        (
                            "import os; print(os.environ.get('HOOK_VALUE'), "
                            "os.environ.get('PROFILE_VALUE'), "
                            "os.environ.get('EXTRA_VALUE'), "
                            "os.environ.get('SECRET_TOKEN'))"
                        ),
                    ],
                },
            )
        )
        stdout = str(result["stdout_text"])
        assert "from-hook from-config extra" in stdout
        assert "sk-supersecret123456" not in stdout
        assert "[REDACTED]" in stdout
        assert as_dict(result["environment"])["hash"] == prepared["hash"]
        journal_start = [
            record
            for record in host.journal
            if record.canonical == "automata.terminal.start"
            and record.kind == "outcome"
        ][-1]
        assert journal_start.generations["environment"]["hash"] == prepared["hash"]
        assert journal_start.generations["environment"]["id"].startswith("environment-")
        journal_json = json.dumps(
            [record.to_dict() for record in host.journal], sort_keys=True
        )
        assert "sk-supersecret123456" not in journal_json
        snapshot = as_dict(
            host.snapshot("chat", "chat", generated_from="manual", max_chars=65_536)
        )
        assert "sk-supersecret123456" not in json.dumps(snapshot, sort_keys=True)
        terminals = cast("list[object]", snapshot["terminals"])
        work_row = next(
            as_dict(row) for row in terminals if as_dict(row)["id"] == "work"
        )
        assert as_dict(work_row["environment"])["hash"] == prepared["hash"]

        pkg = host.prepare_environment("pkg")
        assert cast("list[str]", pkg["store_mounts"])
        create_terminal(host, "pkgprog", kind="program", environment="pkg")
        pkg_result = as_dict(
            host.dispatch(
                "chat",
                "main",
                "automata.terminal.start",
                {"id": "pkgprog", "argv": ["hello"]},
            )
        )
        assert "Hello, world!" in str(pkg_result["stdout_text"])
        env_prog = as_dict(
            host.dispatch(
                "chat",
                "main",
                "automata.terminal.start",
                {
                    "id": "pkgprog",
                    "argv": [
                        sys.executable,
                        "-c",
                        "import os; print(os.environ.get('PACKAGE_VALUE'))",
                    ],
                },
            )
        )
        assert "pkg" in str(env_prog["stdout_text"])

        # Shell-refusal matrix still rejects bash/sh/nix-shell/env wrappers.
        create_terminal(host, "bad", kind="program")
        for argv in (
            ["bash", "-c", "echo hi"],
            ["/bin/sh", "-c", "echo hi"],
            ["nix-shell", "-p", "hello", "--run", "hello"],
            ["/usr/bin/env", "bash", "-c", "echo hi"],
        ):
            with pytest.raises(AutomataToolError) as refused:
                host.dispatch(
                    "chat",
                    "main",
                    "automata.terminal.start",
                    {"id": "bad", "argv": argv},
                )
            assert refused.value.code == "automata.policy.shell_forbidden"
    finally:
        host.close()


def test_failure_and_atomic_environment_profile_cases(
    tmp_path: pathlib.Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    host, workspace = make_host(tmp_path, monkeypatch)
    try:
        write_shell(workspace, "shell.nix", shell_nix("ok"))
        write_environment(
            workspace,
            '[profiles.dev]\nshell = "shell.nix"\n',
        )
        host.set_environment_trusted({"other"})
        rejected = host.reload_environments()
        assert rejected["rejected"] is True
        assert rejected["generation"] == 1
        assert "trust" in str(rejected["diagnostics"])
        assert as_dict(host.environments_info()["profiles"]) == {}
        with pytest.raises(AutomataToolError) as unknown:
            host.prepare_environment("dev")
        assert unknown.value.code == "environment.unknown_profile"
        host.set_environment_trusted({"dev"})
        accepted = host.reload_environments()
        assert accepted["rejected"] is False
        assert accepted["generation"] == 2
        assert "dev" in cast("list[str]", accepted["profiles"])
        baseline = host.environments_info()

        # Free-form setup/bash and unknown keys are refused before execution.
        for bad_env in (
            {"profile": "dev", "setup": "echo pwned"},
            {"profile": "dev", "bash": "echo pwned"},
            {"profile": "dev", "parameters": {"UNKNOWN": "x"}},
        ):
            with pytest.raises(AutomataToolError) as invalid:
                create_terminal(host, "bad-env", environment=bad_env)
            assert invalid.value.code == "environment.invalid_argument"
        listed = cast(
            "list[dict[str, object]]",
            host.dispatch("chat", "main", "automata.terminal.list", {}),
        )
        assert "bad-env" not in {row["id"] for row in listed}

        # Invalid new profile keeps old profile operable for retry.
        write_environment(
            workspace,
            '[profiles.dev]\nshell = "shell.nix"\n[profiles.bad]\nsetup = "echo hi"\n',
        )
        rejected = host.reload_environments()
        assert rejected["rejected"] is True
        assert rejected["generation"] == 2
        assert as_dict(host.environments_info()["profiles"]).keys() == {"dev"}
        assert host.prepare_environment("dev")["profile"] == "dev"
        assert host.environments_info()["hash"] == baseline["hash"]

        # Missing shell file and invalid package are rejected atomically.
        for text in (
            '[profiles.dev]\nshell = "missing.nix"\n',
            '[profiles.dev]\npackages = ["bad package;rm"]\n',
        ):
            write_environment(workspace, text)
            rejected = host.reload_environments()
            assert rejected["rejected"] is True
            assert rejected["generation"] == 2
            assert host.prepare_environment("dev")["profile"] == "dev"

        # Build/evaluation failure and timeout leave no idle terminal or setup dir.
        write_shell(workspace, "broken.nix", 'throw "broken build"\n')
        write_shell(
            workspace,
            "slow.nix",
            "{ pkgs ? import <nixpkgs> {} }:\n"
            "pkgs.mkShell { shellHook = ''sleep 5''; }\n",
        )
        write_environment(
            workspace,
            '[profiles.dev]\nshell = "shell.nix"\n'
            '[profiles.broken]\nshell = "broken.nix"\n'
            '[profiles.slow]\nshell = "slow.nix"\nsetup_timeout_ms = 150\n',
        )
        host.set_environment_trusted({"dev", "broken", "slow"})
        reloaded = host.reload_environments()
        assert reloaded["rejected"] is False
        with pytest.raises(AutomataToolError) as broken:
            host.prepare_environment("broken")
        assert broken.value.code == "environment.setup_failed"
        with pytest.raises(AutomataToolError) as broken_create:
            create_terminal(host, "broken-t", environment="broken")
        assert broken_create.value.code == "environment.setup_failed"
        started = time.monotonic()
        with pytest.raises(AutomataToolError) as timed:
            host.prepare_environment("slow")
        assert timed.value.code == "environment.timeout"
        assert time.monotonic() - started < 3.0
        with pytest.raises(AutomataToolError) as timed_create:
            create_terminal(host, "slow-t", environment="slow")
        assert timed_create.value.code == "environment.timeout"
        listed = cast(
            "list[dict[str, object]]",
            host.dispatch("chat", "main", "automata.terminal.list", {}),
        )
        ids = {row["id"] for row in listed}
        assert "broken-t" not in ids
        assert "slow-t" not in ids
        setup_parent = tmp_path / "state" / "environments"
        if setup_parent.is_dir():
            assert not any(
                path.name.startswith("setup-") for path in setup_parent.iterdir()
            )
        events = host.environment_events()
        assert any(event["rejected"] is True for event in events)
        assert any(event["event"] == "environments.changed" for event in events)
    finally:
        host.close()


def test_environment_hot_reload_keeps_existing_terminal_environment(
    tmp_path: pathlib.Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    host, workspace = make_host(tmp_path, monkeypatch)
    try:
        write_shell(workspace, "shell.nix", shell_nix("one"))
        write_environment(
            workspace,
            '[profiles.dev]\nshell = "shell.nix"\n'
            '[profiles.dev.env]\nPROFILE_VALUE = "one"\n',
        )
        reloaded = host.reload_environments()
        assert reloaded["rejected"] is False
        first = host.prepare_environment("dev")
        first_hash = str(first["hash"])
        first_generation = int(str(first["generation"]))
        t1 = create_terminal(host, "t1", environment="dev")
        assert as_dict(t1["environment"])["hash"] == first_hash
        create_terminal(host, "p1", kind="program", environment="dev")

        write_shell(workspace, "shell.nix", shell_nix("two"))
        write_environment(
            workspace,
            '[profiles.dev]\nshell = "shell.nix"\n'
            '[profiles.dev.env]\nPROFILE_VALUE = "two"\n',
        )
        changed = host.reload_environments()
        assert changed["rejected"] is False
        second = host.prepare_environment("dev")
        assert second["hash"] != first_hash
        assert int(str(second["generation"])) > first_generation
        events = host.environment_events()
        assert events[-1]["event"] == "environments.changed"
        assert events[-1]["rejected"] is False
        assert int(str(events[-1]["generation"])) == int(str(second["generation"]))

        t2 = create_terminal(host, "t2", environment="dev")
        assert as_dict(t2["environment"])["hash"] == second["hash"]
        status1 = as_dict(
            host.dispatch("chat", "main", "automata.terminal.status", {"id": "t1"})
        )
        assert as_dict(status1["environment"])["hash"] == first_hash
        assert as_dict(status1["environment"])["generation"] == first_generation

        old_program = as_dict(
            host.dispatch(
                "chat",
                "main",
                "automata.terminal.start",
                {
                    "id": "p1",
                    "argv": [
                        sys.executable,
                        "-c",
                        "import os; print(os.environ.get('PROFILE_VALUE'), os.environ.get('HOOK_VALUE'))",
                    ],
                },
            )
        )
        assert "one one" in str(old_program["stdout_text"])
        create_terminal(host, "p2", kind="program", environment="dev")
        new_program = as_dict(
            host.dispatch(
                "chat",
                "main",
                "automata.terminal.start",
                {
                    "id": "p2",
                    "argv": [
                        sys.executable,
                        "-c",
                        "import os; print(os.environ.get('PROFILE_VALUE'), os.environ.get('HOOK_VALUE'))",
                    ],
                },
            )
        )
        assert "two two" in str(new_program["stdout_text"])
        assert as_dict(new_program["environment"])["hash"] == second["hash"]

        # Snapshot and journal record environment hash/generation.
        create_journal = [
            record
            for record in host.journal
            if record.canonical == "automata.terminal.create"
            and record.kind == "outcome"
        ][-1]
        result = as_dict(create_journal.result_redacted)
        assert as_dict(result["environment"])["hash"] == second["hash"]
        start_journal = [
            record
            for record in host.journal
            if record.canonical == "automata.terminal.start"
            and record.kind == "outcome"
        ][-1]
        assert start_journal.generations["environment"]["hash"] == second["hash"]
        snapshot = as_dict(
            host.snapshot("chat", "chat", generated_from="manual", max_chars=65_536)
        )
        rows = [as_dict(row) for row in cast("list[object]", snapshot["terminals"])]
        row_t1 = next(row for row in rows if row["id"] == "t1")
        row_t2 = next(row for row in rows if row["id"] == "t2")
        assert as_dict(row_t1["environment"])["hash"] == first_hash
        assert as_dict(row_t2["environment"])["hash"] == second["hash"]

        # Invalid new profile keeps old profile operable for new creation retry.
        write_environment(workspace, "not = [valid\n")
        rejected = host.reload_environments()
        assert rejected["rejected"] is True
        assert rejected["generation"] == int(str(second["generation"]))
        retry = create_terminal(host, "t3", environment="dev")
        assert as_dict(retry["environment"])["hash"] == second["hash"]
        write_shell(workspace, "shell.nix", shell_nix("three"))
        write_environment(
            workspace,
            '[profiles.dev]\nshell = "shell.nix"\n'
            '[profiles.dev.env]\nPROFILE_VALUE = "three"\n',
        )
        fixed = host.reload_environments()
        assert fixed["rejected"] is False
        assert int(str(fixed["generation"])) > int(str(second["generation"]))
        t4 = create_terminal(host, "t4", environment="dev")
        assert as_dict(t4["environment"])["hash"] != second["hash"]
        status1 = as_dict(
            host.dispatch("chat", "main", "automata.terminal.status", {"id": "t1"})
        )
        assert as_dict(status1["environment"])["hash"] == first_hash
    finally:
        host.close()
