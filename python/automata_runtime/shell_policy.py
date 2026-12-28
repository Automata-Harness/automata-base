# SPDX-License-Identifier: MIT OR Apache-2.0
"""One process and its argv, never a shell interpreter."""

from __future__ import annotations

import os
from dataclasses import dataclass
from pathlib import Path

#: Shell programs a cell must not start through a process tool.
SHELLS = frozenset(
    {
        "ash",
        "bash",
        "busybox",
        "csh",
        "dash",
        "fish",
        "ksh",
        "mksh",
        "rbash",
        "sh",
        "tcsh",
        "zsh",
    }
)

#: The refusal sentence shared by every shell entry point.
MESSAGE = (
    "shell execution is forbidden: start one program with explicit argv "
    "(for example argv=['/bin/echo', 'hi']) instead of bash/sh -c; if a "
    "shell pipeline is genuinely needed, add an equivalent Python REPL-Tool"
)


def shell_program(argv: object) -> str | None:
    """Return the shell basename an argv would run, or None for a direct program."""
    if not isinstance(argv, (list, tuple)) or not argv:
        return None
    first = argv[0]
    if not isinstance(first, str) or not first:
        return None
    name = Path(first).name
    if name in SHELLS:
        return name
    if name == "env":
        for item in argv[1:]:
            if not isinstance(item, str):
                break
            if item.startswith("-") or "=" in item:
                continue
            candidate = Path(item).name
            if candidate in SHELLS:
                return candidate
            break
    return None


@dataclass(frozen=True, slots=True)
class BashReplacement:
    """One banned argv prefix and the exact REPL-Tool callable replacing it."""

    pattern: tuple[str, ...]
    canonical: str


def _normalized_argv(argv: object) -> tuple[str, ...] | None:
    if not isinstance(argv, (list, tuple)) or not argv:
        return None
    first = argv[0]
    if not isinstance(first, str) or not first:
        return None
    rest: list[str] = []
    for item in argv[1:]:
        if not isinstance(item, str) or not item:
            return None
        rest.append(item)
    return (Path(first).name, *rest)


def bash_replacements(  # noqa: C901
    descriptors: object,
    active_canonicals: set[str],
) -> tuple[BashReplacement, ...]:
    """Compile enabled tool-level deny_bash declarations in catalog order."""
    if not isinstance(descriptors, list):
        return ()
    rules: list[BashReplacement] = []
    for descriptor in descriptors:
        if not isinstance(descriptor, dict):
            continue
        namespace = descriptor.get("namespace")
        tools = descriptor.get("tools")
        if not isinstance(namespace, str) or not isinstance(tools, list):
            continue
        for tool in tools:
            if not isinstance(tool, dict) or not isinstance(tool.get("name"), str):
                continue
            canonical = f"automata.{namespace}.{tool['name']}"
            if canonical not in active_canonicals:
                continue
            patterns = tool.get("deny_bash")
            if not isinstance(patterns, list):
                continue
            for pattern in patterns:
                normalized = _normalized_argv(pattern)
                if normalized is not None:
                    rules.append(BashReplacement(normalized, canonical))
    return tuple(rules)


def replacement_refusal(
    argv: object,
    rules: tuple[BashReplacement, ...],
) -> str | None:
    """Return a refusal for the longest matching banned command prefix."""
    normalized = _normalized_argv(argv)
    if normalized is None:
        return None
    matched: BashReplacement | None = None
    for rule in rules:
        length = len(rule.pattern)
        if length > len(normalized) or normalized[:length] != rule.pattern:
            continue
        if matched is None or length > len(matched.pattern):
            matched = rule
    if matched is None:
        return None
    command = " ".join(normalized)
    return (
        f"`{command}` is replaced by the Python tool call "
        f"`{matched.canonical}(...)`; call that REPL-Tool instead"
    )


def shell_refusal(capability: str, arguments: dict[str, object]) -> str | None:
    """Return a refusal for one shell-using capability call, or None."""
    if os.environ.get("AUTOMATA_KERNEL_TEST_BASH") == "1":
        # Legacy kernel fixtures predate the terminal-first cell surface. The
        # switch is test-only; production cells never set it.
        return None
    if capability == "proc.bash":
        return MESSAGE
    if capability not in {"proc.run", "terminal.start"}:
        return None
    argv = arguments.get("argv")
    if shell_program(argv) is None:
        return None
    return MESSAGE
