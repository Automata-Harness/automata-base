# SPDX-License-Identifier: MIT OR Apache-2.0
"""Tests for the pre-bound automata root package and canonical API contract."""

from __future__ import annotations

import importlib
import inspect
import pathlib
from typing import Any, cast

import automata
import pytest
from automata_runtime.automata_api import (
    AutomataContext,
    AutomataToolError,
    get_root,
    prompt_text,
    rpc_call,
    run_terminal_source,
)
from automata_runtime.automata_api_spec import (
    ALL_TOOLS,
    MODULE_NAMES,
    MODULES,
    ParameterSpec,
    ToolSpec,
)

ROOT = pathlib.Path(__file__).resolve().parents[2]


class FakeHost:
    """Deterministic terminal host transport recording canonical calls."""

    def __init__(self) -> None:
        """Initialize an empty call log."""
        self.calls: list[tuple[str, dict[str, object]]] = []

    def __call__(self, canonical: str, arguments: dict[str, object]) -> object:
        """Record one canonical call and return deterministic data."""
        self.calls.append((canonical, arguments))
        if canonical == "automata.fs.list":
            return ["README.md", "src"]
        if canonical == "automata.terminal.status":
            return {"id": arguments.get("id", "main"), "state": "idle"}
        return {"canonical": canonical, "arguments": arguments}


def context(
    host: FakeHost | None = None,
    *,
    modules: frozenset[str] | None = None,
    tools: frozenset[str] | None = None,
) -> tuple[AutomataContext, FakeHost]:
    fake = host or FakeHost()
    return (
        AutomataContext(
            chat_session_id="chat_1",
            terminal_id="main",
            transport=fake,
            module_filter=modules,
            tool_filter=tools,
        ),
        fake,
    )


def test_fresh_terminal_binds_automata_without_import_and_hides_tools() -> None:
    ctx, host = context()
    source = """
result = automata.fs.list(".")
print("listing", result)
import automata as imported
assert imported.fs is not None
"""
    namespace = run_terminal_source(source, ctx)
    assert "tools" not in namespace
    assert namespace["result"] == ["README.md", "src"]
    assert host.calls == [("automata.fs.list", {"path": "."})]
    assert [record.canonical for record in ctx.journal] == ["automata.fs.list"]
    assert ctx.journal[0].outcome == "ok"

    with pytest.raises(NameError, match="'tools' is not defined"):
        run_terminal_source("tools.git.repo_info()", ctx, validate=False)


def test_module_list_and_tool_calls_are_permission_filtered() -> None:
    ctx, host = context(modules=frozenset({"fs"}))
    from automata_runtime.automata_api import bind_context

    with bind_context(ctx):
        assert get_root().visible_modules() == ("fs",)
        assert "fs" in dir(automata)
        assert "git" not in dir(automata)
        git_name = "git"
        with pytest.raises(AttributeError) as forbidden_module:
            _ = getattr(automata, git_name)
        assert "permission.denied" in str(forbidden_module.value)
        fs_name = "fs"
        fs_module = getattr(automata, fs_name)
        assert fs_module.list(".") == ["README.md", "src"]
    assert host.calls == [("automata.fs.list", {"path": "."})]
    assert any(
        record.canonical == "automata.git" and record.outcome == "refused"
        for record in ctx.journal
    )

    filtered, filtered_host = context(tools=frozenset({"automata.fs.list"}))
    with bind_context(filtered):
        assert filtered.allowed_tool_names("fs") == ("automata.fs.list",)
        fs_name = "fs"
        with pytest.raises(AutomataToolError) as caught:
            _ = getattr(automata, fs_name).read("README.md")
        assert caught.value.code == "permission.denied"
        assert "automata.fs.list" in str(caught.value)
    assert filtered_host.calls == []
    assert any(
        record.canonical == "automata.fs.read" and record.outcome == "refused"
        for record in filtered.journal
    )


def test_unknown_modules_tools_and_rpc_methods_name_catalog_and_do_not_call_transport() -> (
    None
):
    ctx, host = context()
    from automata_runtime.automata_api import bind_context

    with bind_context(ctx):
        unknown_name = "unknown"
        with pytest.raises(AttributeError) as unknown_module:
            _ = getattr(automata, unknown_name)
        assert "available modules:" in str(unknown_module.value)
        assert "fs" in str(unknown_module.value)
        fs_name = "fs"
        unknown_name = "unknown"
        with pytest.raises(AttributeError) as unknown_tool:
            _ = getattr(getattr(automata, fs_name), unknown_name)
        assert "automata.fs.list" in str(unknown_tool.value)
        with pytest.raises(AutomataToolError) as unknown_rpc:
            rpc_call("daemon.shutdown", {})
        assert unknown_rpc.value.code == "tool.unknown"
        assert "automata.fs.list" in str(unknown_rpc.value)
        with pytest.raises(AutomataToolError) as unknown_direct:
            rpc_call("automata.fs.not_a_tool", {})
        assert unknown_direct.value.code == "tool.unknown"
    assert host.calls == []
    refused = {
        record.canonical for record in ctx.journal if record.outcome == "refused"
    }
    assert {
        "automata.unknown",
        "automata.fs.unknown",
        "daemon.shutdown",
        "automata.fs.not_a_tool",
    } <= refused


def test_canonical_names_appear_in_journal_when_function_is_aliased() -> None:
    ctx, host = context()
    source = """
alias = automata.fs.list
result = alias(".")
"""
    namespace = run_terminal_source(source, ctx)
    assert namespace["result"] == ["README.md", "src"]
    assert host.calls == [("automata.fs.list", {"path": "."})]
    assert [(record.canonical, record.outcome) for record in ctx.journal] == [
        ("automata.fs.list", "ok")
    ]


def test_generated_stubs_expose_signatures_defaults_docstrings_and_match_spec() -> None:
    for module in MODULE_NAMES:
        loaded = importlib.import_module(f"automata.{module}")
        assert set(loaded.__all__) == {tool.name for tool in MODULES[module]}
        for tool in MODULES[module]:
            function = getattr(loaded, tool.name)
            signature = inspect.signature(function)
            expected: list[str] = []
            for param in tool.parameters:
                if param.annotation == "bool" or param.keyword_only:
                    break
                expected.append(param.name)
            actual = [
                name
                for name, parameter in signature.parameters.items()
                if parameter.kind != inspect.Parameter.KEYWORD_ONLY
            ]
            assert actual == expected, tool.canonical
            for param in tool.parameters:
                parameter = signature.parameters[param.name]
                if not param.required:
                    assert parameter.default == param.default, tool.canonical
            assert tool.canonical in (function.__doc__ or "")
            assert "Signature:" in (function.__doc__ or "")
            if tool.parameters:
                assert "Args:" in (function.__doc__ or "")
    from automata_runtime.automata_stubgen import expected_files

    for path, expected_text in expected_files().items():
        assert path.read_text(encoding="utf-8") == expected_text, path


def test_dynamic_tools_merge_into_a_static_module_surface() -> None:
    from automata_runtime.automata_api import bind_context

    spec = ToolSpec(
        module="todo",
        name="plan_get",
        summary="Read one workspace plan.",
        returns="dict[str, object]",
        parameters=(
            ParameterSpec("plan", "str", default="default", description="Plan name."),
        ),
    )
    specs = {spec.canonical: spec}
    ctx, host = context()
    ctx.repl_tools_provider = lambda: (specs, {})
    with bind_context(ctx):
        todo = cast("Any", automata.todo)
        assert todo.list_items is not None
        assert "plan_get" in dir(todo)
        assert todo.plan_get.__name__ == "plan_get"
        assert todo.plan_get() == {
            "canonical": "automata.todo.plan_get",
            "arguments": {"plan": "default"},
        }
    assert host.calls == [("automata.todo.plan_get", {"plan": "default"})]
    assert [(record.canonical, record.outcome) for record in ctx.journal] == [
        ("automata.todo.plan_get", "ok")
    ]


def test_docs_and_prompt_use_canonical_names_without_legacy_tools_examples() -> None:
    prompt = prompt_text()
    api_doc = (ROOT / "docs" / "repl-terminal-api.md").read_text(encoding="utf-8")
    for tool in ALL_TOOLS:
        assert tool.canonical in prompt
        assert tool.canonical in api_doc
    assert "tools." not in prompt
    assert "tools." not in api_doc
    for module in MODULE_NAMES:
        stub = (ROOT / "python" / "automata" / f"{module}.py").read_text(
            encoding="utf-8"
        )
        assert "tools." not in stub
