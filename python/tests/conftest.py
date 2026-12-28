"""Fixtures for the runtime tests: one child process, one directory, one cleanup."""

from __future__ import annotations

from typing import TYPE_CHECKING

import pytest
from driver import RuntimeProcess, fixture_dir, remove_fixture

if TYPE_CHECKING:
    from collections.abc import Iterator
    from pathlib import Path


@pytest.fixture(autouse=True)
def isolate_runtime_environment() -> Iterator[None]:
    """Restore process environment variables tests may mutate directly."""
    import os

    names = (
        "AUTOMATA_REPL_TOOLS",
        "AUTOMATA_BUNDLED_TOOLS",
        "AUTOMATA_HOME",
        "AUTOMATA_SESSION_DIR",
        "AUTOMATA_AUDIT_LOG",
        "AUTOMATA_GUARDRAILS",
    )
    saved = {name: os.environ.get(name) for name in names}
    try:
        yield
    finally:
        for name, value in saved.items():
            if value is None:
                os.environ.pop(name, None)
            else:
                os.environ[name] = value


@pytest.fixture
def runtime_root() -> Iterator[Path]:
    """Yield a fixture directory and remove it, or raise saying it was not."""
    path = fixture_dir("runtime")
    try:
        yield path
    finally:
        remove_fixture(path)


@pytest.fixture
def runtime(runtime_root: Path) -> Iterator[RuntimeProcess]:
    """Yield a started runtime, drained and reaped when the test ends."""
    process = RuntimeProcess(runtime_root).start()
    try:
        yield process
    finally:
        process.close()


@pytest.fixture
def unguarded_runtime(runtime_root: Path) -> Iterator[RuntimeProcess]:
    """Yield a runtime with the cell guardrails off.

    The tests that use it are about the runtime's own guards - the writer's
    boundary, the error formatter, the snapshot - not the cell language.
    ``__getattribute__`` and ``globals`` are refused by the import policy, and
    ``AUTOMATA_GUARDRAILS=off`` is the diagnostic switch `python/automata_runtime/policy`
    documents for exactly this.
    """
    process = RuntimeProcess(runtime_root).start(
        env={"AUTOMATA_GUARDRAILS": "off", "AUTOMATA_AUDIT": "record"}
    )
    try:
        yield process
    finally:
        process.close()
