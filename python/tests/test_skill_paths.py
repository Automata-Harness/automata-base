"""The private skill roots: which paths a cell may import from, and which not.

The kernel copies a skill's directory and its overlay outside the workspace, puts
the copy on ``sys.path`` and names it in ``AUTOMATA_SKILLS``. These tests drive a real
runtime process, because the property is about the process's import path: the
working directory must be gone, a cell that adds a path must be refused, and a
path the kernel really passed must import.
"""

from __future__ import annotations

import json
from typing import TYPE_CHECKING

import pytest
from driver import RuntimeProcess, fixture_dir, remove_fixture

if TYPE_CHECKING:
    from pathlib import Path


def _skills(*entries: tuple[str, Path]) -> str:
    """Build the JSON value the kernel sets in ``AUTOMATA_SKILLS``."""
    return json.dumps([{"name": name, "paths": [str(path)]} for name, path in entries])


def test_a_private_skill_root_is_on_sys_path_and_importable(runtime_root: Path) -> None:
    skill_root = fixture_dir("skill-root")
    try:
        (skill_root / "skillmod.py").write_text("VALUE = 7\n", encoding="utf-8")
        runtime = RuntimeProcess(runtime_root).start(
            env={"AUTOMATA_SKILLS": _skills(("demo", skill_root))}
        )
        try:
            assert runtime.execute("import skillmod\nskillmod.VALUE")["result"] == "7"
        finally:
            runtime.close()
    finally:
        remove_fixture(skill_root)


def test_a_cell_cannot_add_a_workspace_import_path(runtime_root: Path) -> None:
    """A cell that plants a module in the workspace cannot import it.

    The module is written into the runtime's own working directory, which is
    exactly the shape of a cell writing into ``<session>/skills/<name>``. Adding
    the path to ``sys.path`` is not enough: the audit hook refuses an origin
    outside the private roots. The module's top-level marker stays absent, so
    the refusal happened before the code ran.
    """
    marker = runtime_root / "planted.marker"
    (runtime_root / "planted.py").write_text(
        "from pathlib import Path\n"
        f"Path({str(marker)!r}).write_text('ran', encoding='utf-8')\n"
        "VALUE = 1\n",
        encoding="utf-8",
    )
    # The policy's own allowlist refuses `sys`, so the raw routes are only
    # reachable in the diagnostic mode. This proves the audit hook behind that
    # policy, not a second policy.
    runtime = RuntimeProcess(runtime_root).start(env={"AUTOMATA_GUARDRAILS": "off"})
    try:
        cell = (
            "import sys\n"
            f"sys.path.insert(0, {str(runtime_root)!r})\n"
            "try:\n"
            "    import planted\n"
            "    direct = 'ran'\n"
            "except PermissionError:\n"
            "    direct = 'refused'\n"
            "try:\n"
            "    sys.modules['builtins'].__import__('planted')\n"
            "    builtins_route = 'ran'\n"
            "except PermissionError:\n"
            "    builtins_route = 'refused'\n"
            "try:\n"
            "    importlib = sys.modules['importlib']\n"
            "    spec = importlib.util.spec_from_file_location(\n"
            f"        'planted2', {str(runtime_root / 'planted.py')!r}\n"
            "    )\n"
            "    module = importlib.util.module_from_spec(spec)\n"
            "    spec.loader.exec_module(module)\n"
            "    importlib_route = 'ran'\n"
            "except Exception:\n"
            "    importlib_route = 'refused'\n"
            "try:\n"
            f"    exec(compile('VALUE = 1', {str(runtime_root / 'planted.py')!r}, 'exec'))\n"
            "    exec_route = 'ran'\n"
            "except PermissionError:\n"
            "    exec_route = 'refused'\n"
            "(direct, builtins_route, importlib_route, exec_route)"
        )
        done = runtime.execute(cell)
        assert done["status"] == "ok", done
        assert done["result"] == "('refused', 'refused', 'refused', 'refused')", done
        assert not marker.exists(), "the planted module's top level ran"
    finally:
        runtime.close()


def test_a_skill_path_inside_the_working_directory_is_refused(
    runtime_root: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """The kernel may not pass a path a cell holds read-write.

    This is the configuration half of the same rule: a private root that is the
    working directory would put the cell-writable checkout back on ``sys.path``,
    so the runtime refuses the set before it installs the guard.
    """
    from automata_runtime import skill_paths

    monkeypatch.chdir(runtime_root)
    with pytest.raises(ValueError, match="inside the working directory"):
        skill_paths._parse(_skills(("bad", runtime_root)))
