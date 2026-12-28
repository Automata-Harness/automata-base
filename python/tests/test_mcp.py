"""The MCP surface: its typed binding, its names, and one call per verb.

``python/automata_runtime/ai/mcp.py`` declares the four ``mcp.*`` capabilities over
the client in ``automata_mcp``. ``install`` binds it as ``ai.mcp``; an unbound
namespace still reaches the same capability through the dynamic ``_Dynamic``,
which carries no signature and no docstring for ``help()``. That fallback is why
this test exists: without it, deleting ``_install(root, "mcp", _mcp)`` from
``automata_runtime/ai/__init__.py`` leaves ruff, ty and the whole suite green, and
``ai.mcp`` silently regresses to the dynamic binding.

``test_vault.py`` is the precedent this mirrors. ``test_ai_bridge.py`` proves the
frame's shape through a real runtime; here ``_call`` is replaced, so the
assertion is exactly which capability name and which arguments each function
writes.
"""

from __future__ import annotations

import importlib
import inspect

import pytest

MODULE = "automata_runtime.ai.mcp"

#: Every exported callable and the parameters its docstring promises.
SIGNATURES = {
    "list": ["server"],
    "search": ["query"],
    "schema": ["server", "tool"],
    "call": ["server", "tool", "arguments"],
}


def test_install_binds_the_hand_written_module_as_the_mcp_namespace() -> None:
    """``ai.mcp`` is the typed module, not the dynamic fallback.

    The identity assertion is the one that distinguishes the two: an unbound
    namespace would resolve ``list`` to ``_Dynamic``, which reaches the same
    capability but carries no signature and no docstring for ``help()``.
    """
    module = importlib.import_module(MODULE)
    package = importlib.import_module("automata_runtime.ai")
    root = package.install()
    # `Root` annotates `vault` but not `mcp`, so the binding reads as `object`
    # here; its own dict is what `install` wrote, and reading that is the same
    # assertion without an attribute ty refuses to type.
    namespace = vars(root.mcp)
    assert namespace["__name__"] == "ai.mcp"
    assert namespace["__doc__"] == module.__doc__
    assert namespace["__all__"] == module.__all__
    assert namespace["list"] is module.list
    for name in module.__all__:
        assert namespace[name] == getattr(module, name), name


@pytest.mark.parametrize("name", sorted(SIGNATURES))
def test_each_verb_has_the_documented_signature(name: str) -> None:
    """The names and the arity, so a renamed parameter is red here."""
    module = importlib.import_module(MODULE)
    function = getattr(module, name)
    assert callable(function)
    assert list(inspect.signature(function).parameters) == SIGNATURES[name]
    assert function.__doc__, f"`{name}` has no docstring"


@pytest.mark.parametrize(
    ("name", "kwargs", "capability", "arguments"),
    [
        ("list", {}, "mcp.list", {"server": ""}),
        ("list", {"server": "notes"}, "mcp.list", {"server": "notes"}),
        ("search", {"query": "vault"}, "mcp.search", {"query": "vault"}),
        (
            "schema",
            {"server": "notes", "tool": "echo"},
            "mcp.schema",
            {"server": "notes", "tool": "echo"},
        ),
    ],
)
def test_each_verb_reaches_its_capability(
    monkeypatch: pytest.MonkeyPatch,
    name: str,
    kwargs: dict[str, object],
    capability: str,
    arguments: dict[str, object],
) -> None:
    """The capability name and the argument object each verb writes."""
    module = importlib.import_module(MODULE)
    function = getattr(module, name)
    calls: list[tuple[str, dict[str, object]]] = []

    def fake(name: str, arguments: dict[str, object]) -> dict[str, object]:
        calls.append((name, arguments))
        return {"tools": []}

    monkeypatch.setattr(module, "_call", fake)
    assert function(**kwargs) == {"tools": []}
    assert calls == [(capability, arguments)]


def test_call_passes_its_keywords_as_the_argument_object(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    """``call`` names the server and the tool and wraps the rest as arguments."""
    module = importlib.import_module(MODULE)
    calls: list[tuple[str, dict[str, object]]] = []

    def fake(name: str, arguments: dict[str, object]) -> dict[str, object]:
        calls.append((name, arguments))
        return {"isError": False}

    monkeypatch.setattr(module, "_call", fake)
    assert module.call("notes", "echo", text="hi") == {"isError": False}
    assert calls == [
        (
            "mcp.call",
            {"server": "notes", "tool": "echo", "arguments": {"text": "hi"}},
        )
    ]
