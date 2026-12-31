# SPDX-License-Identifier: MIT OR Apache-2.0
# ruff: noqa: EM101
"""Closed terminal and run state machine from the T-01 contract."""

from __future__ import annotations

from typing import Final

TERMINAL_STATES: Final = (
    "idle",
    "running",
    "exited",
    "interrupted",
    "terminated",
)
RUN_STATES: Final = ("running", "ok", "error", "cancelled", "killed")

TERMINAL_TRANSITIONS: Final[dict[str, frozenset[str]]] = {
    "idle": frozenset({"running", "terminated", "interrupted"}),
    "running": frozenset({"idle", "exited", "interrupted", "terminated"}),
    "exited": frozenset({"running", "terminated", "interrupted"}),
    "interrupted": frozenset({"idle", "terminated"}),
    "terminated": frozenset(),
}
RUN_TRANSITIONS: Final[dict[str, frozenset[str]]] = {
    "running": frozenset({"ok", "error", "cancelled", "killed"}),
    "ok": frozenset(),
    "error": frozenset(),
    "cancelled": frozenset(),
    "killed": frozenset(),
}


class StateTransitionError(ValueError):
    """Raised when a terminal or run transition is not allowed."""

    def __init__(self, kind: str, current: str, target: str) -> None:
        """Store the kind, current state and attempted target."""
        self.kind = kind
        self.current = current
        self.target = target
        super().__init__(f"{kind} transition {current} -> {target} is not allowed")


def can_transition(current: str, target: str) -> bool:
    """Return whether the terminal state machine allows current -> target."""
    if current not in TERMINAL_TRANSITIONS or target not in TERMINAL_STATES:
        return False
    return target in TERMINAL_TRANSITIONS[current]


def transition(current: str, target: str) -> str:
    """Validate one terminal transition and return the target state."""
    if not can_transition(current, target):
        raise StateTransitionError("terminal", current, target)
    return target


def run_can_transition(current: str, target: str) -> bool:
    """Return whether the run state machine allows current -> target."""
    if current not in RUN_TRANSITIONS or target not in RUN_STATES:
        return False
    return target in RUN_TRANSITIONS[current]


def run_transition(current: str, target: str) -> str:
    """Validate one run transition and return the target run state."""
    if not run_can_transition(current, target):
        raise StateTransitionError("run", current, target)
    return target


def valid_terminal_transitions() -> list[tuple[str, str]]:
    """Return every allowed terminal transition in deterministic order."""
    return [
        (current, target)
        for current in TERMINAL_STATES
        for target in TERMINAL_STATES
        if can_transition(current, target)
    ]


def valid_run_transitions() -> list[tuple[str, str]]:
    """Return every allowed run transition in deterministic order."""
    return [
        (current, target)
        for current in RUN_STATES
        for target in RUN_STATES
        if run_can_transition(current, target)
    ]
