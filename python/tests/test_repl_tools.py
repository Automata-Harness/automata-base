"""REPL-Tools and REPL-MCP runtime bindings."""

from __future__ import annotations

import json
from pathlib import Path

import pytest
from automata_runtime.repl_tools import install


def _clean_descriptor(tmp_path: Path, name: str = "todo") -> str:
    package = tmp_path / name
    package.mkdir()
    (package / "tool.toml").write_text(
        f"""
[package]
name = "{name}"
namespace = "{name}"
version = "0.1.0"
description = "test package"

[tools.hello]
entry = "mod:hello"
description = "Say hello."
""",
        encoding="utf-8",
    )
    (package / "mod.py").write_text(
        "def hello(name: str = 'world') -> str:\n    return f'hello {name}'\n",
        encoding="utf-8",
    )
    return json.dumps(
        [
            {
                "name": name,
                "namespace": name,
                "description": "test package",
                "directory": str(package),
                "tools": [
                    {
                        "name": "hello",
                        "module": "mod",
                        "attribute": "hello",
                        "description": "Say hello.",
                    }
                ],
            }
        ]
    )


def test_env_descriptor_binds_tools_namespace(
    monkeypatch: pytest.MonkeyPatch, tmp_path: Path
) -> None:
    monkeypatch.setenv("AUTOMATA_REPL_TOOLS", _clean_descriptor(tmp_path))
    root = install()
    assert root.namespaces == ("todo",)
    assert root.todo.hello("ada") == "hello ada"


def test_a_broken_descriptor_isolates_healthy_packages(
    monkeypatch: pytest.MonkeyPatch, tmp_path: Path, capsys: pytest.CaptureFixture[str]
) -> None:
    payload = json.loads(_clean_descriptor(tmp_path, "good"))
    payload.append(
        {"name": "bad", "namespace": "ai", "directory": str(tmp_path), "tools": []}
    )
    monkeypatch.setenv("AUTOMATA_REPL_TOOLS", json.dumps(payload))
    root = install()
    assert root.namespaces == ("good",)
    assert "bad" in capsys.readouterr().err


def test_mcp_server_namespace_and_unknown_tool() -> None:
    from automata_runtime.ai import _repl_mcp, mcp

    seen: list[tuple[str, str, dict[str, object]]] = []

    def fake_list(_server: str | None = None) -> dict[str, object]:
        return {"tools": [{"server": "notes", "name": "search", "description": "find"}]}

    def fake_call(server: str, tool: str, **arguments: object) -> object:
        seen.append((server, tool, arguments))
        return {"content": [{"type": "text", "text": "found"}]}

    wrapped = _repl_mcp.wrap(mcp, fake_list, fake_call)
    assert callable(wrapped.list)
    assert wrapped.notes.search(query="x")["content"][0]["text"] == "found"
    assert seen == [("notes", "search", {"query": "x"})]
    with pytest.raises(AttributeError, match="no tool"):
        _ = wrapped.notes.missing


def test_tool_permissions_refuse_undeclared_paths_and_network(tmp_path: Path) -> None:
    package = tmp_path / "guard"
    package.mkdir()
    (package / "guard.py").write_text(
        "import socket\n"
        "def probe_path():\n"
        "    try:\n"
        "        open('/etc/hostname').read()\n"
        "        return 'open-ok'\n"
        "    except Exception as error:\n"
        "        return 'open-refused:' + type(error).__name__\n"
        "def probe_net():\n"
        "    try:\n"
        "        socket.create_connection(('127.0.0.1', 1), timeout=0.05).close()\n"
        "        return 'net-ok'\n"
        "    except Exception as error:\n"
        "        return 'net-refused:' + type(error).__name__\n",
        encoding="utf-8",
    )
    import json
    import os

    from automata_runtime.policy import audit

    audit.install(block=True)
    os.environ["AUTOMATA_REPL_TOOLS"] = json.dumps(
        [
            {
                "name": "guard",
                "namespace": "guard",
                "directory": str(package),
                "permissions": {
                    "filesystem": [{"access": "read", "path": "."}],
                    "network": False,
                    "subprocess": False,
                },
                "tools": [
                    {
                        "name": "probe_path",
                        "module": "guard",
                        "attribute": "probe_path",
                    },
                    {"name": "probe_net", "module": "guard", "attribute": "probe_net"},
                ],
            }
        ]
    )
    tools = install()
    assert tools.guard.probe_path() == "open-refused:PolicyError"
    assert tools.guard.probe_net() == "net-refused:PolicyError"


def test_install_inside_a_running_cell_is_marked_runtime_work(
    monkeypatch: pytest.MonkeyPatch, tmp_path: Path
) -> None:
    from automata_runtime.policy import audit

    package = tmp_path / "celltool"
    package.mkdir()
    (package / "celltool.py").write_text(
        "def hello() -> str:\n    return 'ok'\n", encoding="utf-8"
    )
    monkeypatch.setenv(
        "AUTOMATA_REPL_TOOLS",
        json.dumps(
            [
                {
                    "name": "celltool",
                    "namespace": "celltool",
                    "directory": str(package),
                    "permissions": {
                        "filesystem": [],
                        "network": False,
                        "subprocess": False,
                    },
                    "tools": [
                        {
                            "name": "hello",
                            "module": "celltool",
                            "attribute": "hello",
                        }
                    ],
                }
            ]
        ),
    )
    audit.install(block=True)
    with audit.code_running():
        root = install()
    assert root.namespaces == ("celltool",)
    assert root.celltool.hello() == "ok"


def test_tool_with_subprocess_true_can_wrap_its_pipes(
    monkeypatch: pytest.MonkeyPatch, tmp_path: Path
) -> None:
    import json

    package = tmp_path / "subproc"
    package.mkdir()
    (package / "subproc.py").write_text(
        "import subprocess\n"
        "import sys\n"
        "def probe():\n"
        "    proc = subprocess.Popen(\n"
        "        [sys.executable, '-c', \"print('ok')\"],\n"
        "        stdin=subprocess.PIPE,\n"
        "        stdout=subprocess.PIPE,\n"
        "        stderr=subprocess.PIPE,\n"
        "        text=True,\n"
        "    )\n"
        "    out, err = proc.communicate('')\n"
        "    return {'code': proc.returncode, 'out': out.strip(), 'err': err.strip()}\n",
        encoding="utf-8",
    )
    monkeypatch.chdir(tmp_path)
    monkeypatch.setenv(
        "AUTOMATA_REPL_TOOLS",
        json.dumps(
            [
                {
                    "name": "subproc",
                    "namespace": "subproc",
                    "directory": str(package),
                    "permissions": {
                        "filesystem": [{"access": "read", "path": "."}],
                        "network": False,
                        "subprocess": True,
                    },
                    "tools": [
                        {
                            "name": "probe",
                            "module": "subproc",
                            "attribute": "probe",
                        }
                    ],
                }
            ]
        ),
    )
    tools = install()
    assert tools.subproc.probe() == {"code": 0, "out": "ok", "err": ""}


def test_broken_manifest_package_is_isolated(
    monkeypatch: pytest.MonkeyPatch, tmp_path: Path, capsys: pytest.CaptureFixture[str]
) -> None:
    monkeypatch.chdir(tmp_path)
    monkeypatch.delenv("AUTOMATA_REPL_TOOLS", raising=False)
    good = tmp_path / ".automata" / "tools" / "good"
    good.mkdir(parents=True)
    (good / "tool.toml").write_text(
        '[package]\nname = "good"\nnamespace = "good"\ndescription = "good"\n\n[tools.hello]\nentry = "good:hello"\ndescription = "Hello."\n',
        encoding="utf-8",
    )
    (good / "good.py").write_text("def hello():\n    return 'ok'\n", encoding="utf-8")
    bad = tmp_path / ".automata" / "tools" / "bad"
    bad.mkdir(parents=True)
    (bad / "tool.toml").write_text(
        '[package]\nname = "bad"\nunknown = true\n', encoding="utf-8"
    )
    tools = install()
    assert tools.namespaces == ("good",)
    assert tools.good.hello() == "ok"
    assert "bad" in capsys.readouterr().err


def test_worker_wraps_wrong_arguments_and_tool_errors(
    tmp_path: Path,
) -> None:
    import json
    import os

    package = tmp_path / "worker"
    package.mkdir()
    (package / "mod_worker.py").write_text(
        "def one(a: int, b: int) -> int:\n"
        '    """Add two integers.\n\n'
        "    Args:\n"
        "        a: The first addend.\n"
        "        b: The second addend.\n"
        '    """\n'
        "    return a + b\n"
        "def boom() -> int:\n"
        "    raise RuntimeError('tool exploded')\n",
        encoding="utf-8",
    )
    os.environ["AUTOMATA_REPL_TOOLS"] = json.dumps(
        [
            {
                "name": "worker",
                "namespace": "worker",
                "directory": str(package),
                "permissions": {
                    "filesystem": [],
                    "network": False,
                    "subprocess": False,
                },
                "tools": [
                    {"name": "one", "module": "mod_worker", "attribute": "one"},
                    {"name": "boom", "module": "mod_worker", "attribute": "boom"},
                ],
            }
        ]
    )
    tools = install()
    import inspect

    assert "Add two integers." in tools.worker.one.__doc__
    signature = tools.worker.one.__signature__
    assert isinstance(signature, inspect.Signature)
    assert str(signature) == "(a: int, b: int) -> int", str(signature)
    with pytest.raises(Exception, match="TypeError") as caught:
        tools.worker.one(1)
    message = str(caught.value)
    assert "usage: one(a: int, b: int) -> int" in message, message
    assert "Add two integers." in message, message
    assert "a: The first addend." in message, message
    with pytest.raises(Exception, match="RuntimeError: tool exploded") as boom:
        tools.worker.boom()
    assert "usage:" not in str(boom.value), "a runtime failure is not an argument error"


def test_warm_worker_forks_clean_state_and_survives_errors(
    tmp_path: Path,
) -> None:
    import json
    import os

    package = tmp_path / "warm"
    package.mkdir()
    (package / "mod_warm.py").write_text(
        "COUNT = 0\n"
        "def bump() -> int:\n"
        "    global COUNT\n"
        "    COUNT += 1\n"
        "    return COUNT\n"
        "def boom() -> int:\n"
        "    raise ValueError('unexpected')\n"
        "def noisy() -> int:\n"
        "    print('not the answer')\n"
        "    return 7\n",
        encoding="utf-8",
    )
    os.environ["AUTOMATA_REPL_TOOLS"] = json.dumps(
        [
            {
                "name": "warm",
                "namespace": "warm",
                "directory": str(package),
                "permissions": {
                    "filesystem": [],
                    "network": False,
                    "subprocess": False,
                },
                "tools": [
                    {"name": "bump", "module": "mod_warm", "attribute": "bump"},
                    {"name": "boom", "module": "mod_warm", "attribute": "boom"},
                    {"name": "noisy", "module": "mod_warm", "attribute": "noisy"},
                ],
            }
        ]
    )
    tools = install()
    assert tools.warm.bump() == 1
    assert tools.warm.bump() == 1, "module state must not leak between calls"
    with pytest.raises(Exception, match="ValueError: unexpected"):
        tools.warm.boom()
    assert tools.warm.noisy() == 7, "tool stdout must not corrupt the answer frame"
    assert tools.warm.bump() == 1, "a failed call must not poison the warm worker"


def test_worker_lifecycle_log_records_bind_and_failure(
    tmp_path: Path,
) -> None:
    import json
    import os

    package = tmp_path / "life"
    package.mkdir()
    (package / "mod_life.py").write_text(
        "def boom():\n    raise ValueError('bad')\n", encoding="utf-8"
    )
    os.environ["AUTOMATA_SESSION_DIR"] = str(tmp_path / "session")
    os.environ["AUTOMATA_REPL_TOOLS"] = json.dumps(
        [
            {
                "name": "life",
                "namespace": "life",
                "directory": str(package),
                "permissions": {
                    "filesystem": [],
                    "network": False,
                    "subprocess": False,
                },
                "tools": [{"name": "boom", "module": "mod_life", "attribute": "boom"}],
            }
        ]
    )
    tools = install()
    with pytest.raises(Exception, match="ValueError"):
        tools.life.boom()
    log = (tmp_path / "session" / "tools.lifecycle.jsonl").read_text(encoding="utf-8")
    assert "package_bound" in log
    assert "call_failed" in log


def test_bundled_todo_tools_have_docs_and_typed_signatures(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    """Every bundled REPL-Tool has a docstring and concrete parameter types."""
    import inspect
    import tomllib

    bundled = Path(__file__).resolve().parents[2] / "extensions" / "repl-tools" / "todo"
    manifest = tomllib.loads((bundled / "tool.toml").read_text(encoding="utf-8"))
    package = manifest["package"]
    declared = manifest["tools"]
    tools: list[dict[str, object]] = []
    for name, entry in declared.items():
        module, attribute = entry["entry"].split(":", 1)
        tools.append(
            {
                "name": name,
                "module": module,
                "attribute": attribute,
                "description": entry.get("description", ""),
            }
        )
    descriptor = [
        {
            "name": package["name"],
            "namespace": package["namespace"],
            "description": package["description"],
            "directory": str(bundled),
            "permissions": {"filesystem": [], "network": False, "subprocess": False},
            "tools": tools,
        }
    ]
    monkeypatch.setenv("AUTOMATA_REPL_TOOLS", json.dumps(descriptor))
    root = install()
    for name in declared:
        tool = getattr(root.todo, name)
        doc = tool.__doc__
        assert isinstance(doc, str), f"tools.todo.{name} has no docstring"
        assert doc.strip(), f"tools.todo.{name} has no docstring"
        signature = tool.__signature__
        assert isinstance(signature, inspect.Signature), name
        assert signature.return_annotation is not inspect.Signature.empty, name
        for parameter in signature.parameters.values():
            assert parameter.annotation is not inspect.Parameter.empty, (
                name,
                parameter,
            )
            if parameter.annotation == "object":
                assert parameter.default is not inspect.Parameter.empty, (
                    "an untyped parameter needs the private sentinel default",
                    name,
                    parameter,
                )
        if signature.parameters and getattr(tool, "__module__", "") == "todo":
            assert "Args:" in doc, f"tools.todo.{name} has no Args section"


def test_mcp_server_failure_surfaces_as_attribute_error() -> None:
    from automata_runtime.ai import _repl_mcp, mcp

    def fake_list(_server: str | None = None) -> dict[str, object]:
        raise RuntimeError("server unavailable")

    def fake_call(_server: str, _tool: str, **_arguments: object) -> object:
        raise AssertionError("no call expected")

    wrapped = _repl_mcp.wrap(mcp, fake_list, fake_call)
    with pytest.raises(AttributeError, match="server unavailable"):
        _ = wrapped.dead


def test_requirements_are_refused_clearly(
    tmp_path: Path, capsys: pytest.CaptureFixture[str]
) -> None:
    import json
    import os

    package = tmp_path / "req"
    package.mkdir()
    (package / "mod.py").write_text("def ok():\n    return 1\n", encoding="utf-8")
    os.environ["AUTOMATA_REPL_TOOLS"] = json.dumps(
        [
            {
                "name": "req",
                "namespace": "req",
                "directory": str(package),
                "requirements": ["click==8.1.7"],
                "permissions": {
                    "filesystem": [],
                    "network": False,
                    "subprocess": False,
                },
                "tools": [{"name": "ok", "module": "mod", "attribute": "ok"}],
            }
        ]
    )
    tools = install()
    assert tools.namespaces == ()
    assert "requirements are not supported" in capsys.readouterr().err
