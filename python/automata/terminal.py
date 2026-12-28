# SPDX-License-Identifier: MIT OR Apache-2.0
"""Canonical automata.terminal tools (generated; do not edit)."""

from __future__ import annotations

from typing import TYPE_CHECKING, cast

from automata_runtime.automata_api import (
    invoke as _invoke,
)
from automata_runtime.automata_api import (
    module_attribute_error as _module_attribute_error,
)

if TYPE_CHECKING:
    import builtins
    from collections.abc import Sequence

__all__ = [
    "create",
    "interrupt",
    "list",
    "notify",
    "read",
    "run",
    "start",
    "status",
    "terminate",
    "update",
    "wait",
]


def create(
    id: str,  # noqa: A002
    kind: str = "python",
    purpose: str = "",
    environment: str | dict[str, object] | None = None,
) -> dict[str, object]:
    """Create a sibling terminal.

    Signature:
        automata.terminal.create(id: str, kind: str = "python", purpose: str = "", environment: str | dict[str, object] | None = None) -> dict[str, object]

    Args:
        id: Terminal slug.
        kind: Terminal kind.
        purpose: Purpose metadata.
        environment: Named classic environment profile or typed profile parameters.

    """
    return cast(
        "dict[str, object]",
        _invoke(
            "automata.terminal.create",
            {
                "id": id,
                "kind": kind,
                "purpose": purpose,
                "environment": environment,
            },
        ),
    )


def start(  # noqa: PLR0913, PLR0917
    id: str,  # noqa: A002
    argv: Sequence[str],
    cwd: str = ".",
    env: dict[str, str] | None = None,
    stdin: str | None = None,
    environment: str | dict[str, object] | None = None,
) -> dict[str, object]:
    """Start a direct-argv program terminal.

    Signature:
        automata.terminal.start(id: str, argv: Sequence[str], cwd: str = ".", env: dict[str, str] | None = None, stdin: str | None = None, environment: str | dict[str, object] | None = None) -> dict[str, object]

    Args:
        id: Terminal slug.
        argv: Direct argv without a shell.
        cwd: Workspace-relative virtual cwd.
        env: Allowlisted environment overrides.
        stdin: Optional initial stdin text.
        environment: Named classic environment profile for this program run.

    """
    return cast(
        "dict[str, object]",
        _invoke(
            "automata.terminal.start",
            {
                "id": id,
                "argv": argv,
                "cwd": cwd,
                "env": env,
                "stdin": stdin,
                "environment": environment,
            },
        ),
    )


def run(code: str, id: str = "main", timeout_ms: int = 30000) -> dict[str, object]:  # noqa: A002
    """Run Python code in a terminal.

    Signature:
        automata.terminal.run(code: str, id: str = "main", timeout_ms: int = 30000) -> dict[str, object]

    Args:
        code: Python source.
        id: Terminal id.
        timeout_ms: Run timeout.

    """
    return cast(
        "dict[str, object]",
        _invoke(
            "automata.terminal.run",
            {
                "code": code,
                "id": id,
                "timeout_ms": timeout_ms,
            },
        ),
    )


def read(
    id: str = "main",  # noqa: A002
    cursor: str | None = None,
    limit: int = 16384,
) -> dict[str, object]:
    """Read bounded terminal output from a cursor.

    Signature:
        automata.terminal.read(id: str = "main", cursor: str | None = None, limit: int = 16384) -> dict[str, object]

    Args:
        id: Terminal id.
        cursor: Opaque cursor.
        limit: Byte bound.

    """
    return cast(
        "dict[str, object]",
        _invoke(
            "automata.terminal.read",
            {
                "id": id,
                "cursor": cursor,
                "limit": limit,
            },
        ),
    )


def wait(
    id: str = "main",  # noqa: A002
    cursor: str | None = None,
    timeout_ms: int = 30000,
) -> dict[str, object]:
    """Wait for terminal state or output at a cursor.

    Signature:
        automata.terminal.wait(id: str = "main", cursor: str | None = None, timeout_ms: int = 30000) -> dict[str, object]

    Args:
        id: Terminal id.
        cursor: Opaque cursor.
        timeout_ms: Wait timeout.

    """
    return cast(
        "dict[str, object]",
        _invoke(
            "automata.terminal.wait",
            {
                "id": id,
                "cursor": cursor,
                "timeout_ms": timeout_ms,
            },
        ),
    )


def notify(
    id: str,  # noqa: A002
    cursor: str | None = None,
    run_id: str | None = None,
) -> dict[str, object]:
    """Register a bounded notification subscription.

    Signature:
        automata.terminal.notify(id: str, cursor: str | None = None, run_id: str | None = None) -> dict[str, object]

    Args:
        id: Terminal id.
        cursor: Opaque cursor.
        run_id: Optional known run id target.

    """
    return cast(
        "dict[str, object]",
        _invoke(
            "automata.terminal.notify",
            {
                "id": id,
                "cursor": cursor,
                "run_id": run_id,
            },
        ),
    )


def status(id: str) -> dict[str, object]:  # noqa: A002
    """Read one terminal status projection.

    Signature:
        automata.terminal.status(id: str) -> dict[str, object]

    Args:
        id: Terminal id.

    """
    return cast("dict[str, object]", _invoke("automata.terminal.status", {"id": id}))


def list() -> Sequence[dict[str, object]]:  # noqa: A001
    """List visible terminals for the caller.

    Signature:
        automata.terminal.list() -> Sequence[dict[str, object]]

    """
    return cast("Sequence[dict[str, object]]", _invoke("automata.terminal.list", {}))


def interrupt(id: str) -> dict[str, object]:  # noqa: A002
    """Interrupt the active run.

    Signature:
        automata.terminal.interrupt(id: str) -> dict[str, object]

    Args:
        id: Terminal id.

    """
    return cast("dict[str, object]", _invoke("automata.terminal.interrupt", {"id": id}))


def terminate(id: str, reason: str, transcript_ref: str) -> dict[str, object]:  # noqa: A002
    """Retire a terminal into a tombstone.

    Signature:
        automata.terminal.terminate(id: str, reason: str, transcript_ref: str) -> dict[str, object]

    Args:
        id: Terminal id.
        reason: Termination reason.
        transcript_ref: Transcript reference.

    """
    return cast(
        "dict[str, object]",
        _invoke(
            "automata.terminal.terminate",
            {
                "id": id,
                "reason": reason,
                "transcript_ref": transcript_ref,
            },
        ),
    )


def update(id: str, purpose: str) -> dict[str, object]:  # noqa: A002
    """Update terminal purpose metadata.

    Signature:
        automata.terminal.update(id: str, purpose: str) -> dict[str, object]

    Args:
        id: Terminal id.
        purpose: New purpose.

    """
    return cast(
        "dict[str, object]",
        _invoke(
            "automata.terminal.update",
            {
                "id": id,
                "purpose": purpose,
            },
        ),
    )


def __getattr__(name: str) -> object:
    """Refuse an unknown tool with the module catalog."""
    module_name = "terminal"
    raise _module_attribute_error(module_name, name)


def __dir__() -> builtins.list[str]:
    """Return the module's canonical tool names."""
    return sorted(__all__)
