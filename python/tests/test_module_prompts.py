"""Module prompts on the Python REPL namespaces."""

from __future__ import annotations

import json
from typing import TYPE_CHECKING

from automata_runtime import ai
from automata_runtime.repl_tools import install as install_tools

if TYPE_CHECKING:
    from pathlib import Path

    import pytest

ENV = "AUTOMATA_MODULE_PROMPTS"


def _clear_ai_prompt_caches() -> None:
    ai.install.cache_clear()
    prompts = ai.__dict__.get("_module_prompts")
    if prompts is not None and hasattr(prompts, "cache_clear"):
        prompts.cache_clear()


def test_ai_namespace_exposes_the_host_prompt(monkeypatch: pytest.MonkeyPatch) -> None:
    prompts = {
        "fs": "### ai.fs\nNamespace: ai.fs\n",
        "aio": "### ai.aio\nNamespace: ai.aio\n",
        "stat": "### ai.stat\nNamespace: ai.stat\n",
    }
    monkeypatch.setenv(ENV, json.dumps(prompts))
    _clear_ai_prompt_caches()
    try:
        root = ai.install()
        assert getattr(root.fs, "__prompt__", None) == prompts["fs"]
        assert getattr(root.aio, "__prompt__", None) == prompts["aio"]
        assert getattr(root.stat, "__prompt__", None) == prompts["stat"]
    finally:
        _clear_ai_prompt_caches()


def test_tools_namespace_exposes_the_manifest_prompt(
    monkeypatch: pytest.MonkeyPatch, tmp_path: Path
) -> None:
    package = tmp_path / "life"
    package.mkdir()
    (package / "prompt_mod_prompt.py").write_text(
        "def status() -> str:\n    return 'ok'\n", encoding="utf-8"
    )
    descriptor = [
        {
            "name": "life",
            "namespace": "life",
            "description": "One-line description.",
            "prompt": "### tools.life\nNamespace: tools.life\n",
            "directory": str(package),
            "permissions": {"filesystem": [], "network": False, "subprocess": False},
            "tools": [
                {
                    "name": "status",
                    "module": "prompt_mod_prompt",
                    "attribute": "status",
                    "description": "Report status.",
                }
            ],
        }
    ]
    monkeypatch.setenv("AUTOMATA_REPL_TOOLS", json.dumps(descriptor))
    root = install_tools()
    assert (
        getattr(root.life, "__prompt__", None)
        == "### tools.life\nNamespace: tools.life\n"
    )


def test_tools_namespace_falls_back_to_the_description(
    monkeypatch: pytest.MonkeyPatch, tmp_path: Path
) -> None:
    package = tmp_path / "life"
    package.mkdir()
    (package / "prompt_mod_fallback.py").write_text(
        "def status() -> str:\n    return 'ok'\n", encoding="utf-8"
    )
    descriptor = [
        {
            "name": "life",
            "namespace": "life",
            "description": "One-line description.",
            "directory": str(package),
            "permissions": {"filesystem": [], "network": False, "subprocess": False},
            "tools": [
                {
                    "name": "status",
                    "module": "prompt_mod_fallback",
                    "attribute": "status",
                    "description": "Report status.",
                }
            ],
        }
    ]
    monkeypatch.setenv("AUTOMATA_REPL_TOOLS", json.dumps(descriptor))
    root = install_tools()
    assert getattr(root.life, "__prompt__", None) == "One-line description."
