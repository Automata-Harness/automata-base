#!/usr/bin/env python3
"""The v0.1 release corpus: its well-formedness check and its mock-provider run.

The corpus under `scripts/gates/v0.1/tasks/` is data: one file per task, each
carrying what to do, the evidence command the harness must run and the
observation that counts, and the acceptance the run must record. This module is
the only reader of that data, and it has two jobs.

`--check` proves the corpus is well formed before any model call. A task with no
evidence, a manifest that names a missing file, a task that names an external MCP
server, or a corpus with no refusal task is a violation (exit 1); a corpus
directory that does not exist is a cannot-run (exit 2). `v0.1.sh` runs this
first, so a malformed corpus costs nothing and cannot be mistaken for a red run.

`--self-test` runs the corpus end to end against the mock provider: the scratch
project is created, every task is run, its evidence commands are executed and
their exits recorded, and the run's stop and `replen cost` row are read. It repeats
the whole corpus and compares the two runs, because determinism is the item's
claim and a claim is proved by running it twice. No API key and no network are
needed: the mock provider plays a recorded script, and the refusal task is
refused before a socket exists.

The corpus carries one live cell beside its mock cells, so a live run proves that
a provider answered rather than that the mock did. Offline that cell is the
proof of the other half: with no credential anywhere the run reaches no provider
and must refuse by name with exit 2, which the self-test records as `refused`.
That arm is narrow and this paragraph states its bound rather than overclaiming
it: the mock answers `stop.answer` too, so a `stop.answer` acceptance alone
would be satisfied by a mock answer. What rules that out is the argv, which
carries the cell's own provider (`--provider refuseless`), and `v0.1_test.py`
pins that argv against the cell. A run that exits 0 with a stop the corpus did
not ask for, or exits 2 without naming the credential, is a violation.
`--home` hands the run the isolated tree its credential was stored in, and a
live cell refused while a home was given is a violation, because a caller who
passes one has stored a credential in it; without `--home` the self-test keeps
a scratch home of its own.

Exit codes follow the gate convention: 0 clean, 1 a violation, 2 could not run.
"""

from __future__ import annotations

import hashlib
import json
import os
import re
import shutil
import sqlite3
import subprocess
import sys
import tomllib
from dataclasses import dataclass
from pathlib import Path
from typing import cast

SCHEMA = "replen.v0.1-corpus/1"
SESSION_ID = re.compile(r"^[a-z0-9][a-z0-9-]{0,14}$")
# The legal keys of each table, derived from the four committed tasks and the
# manifest. A task may carry exactly these; anything else is refused before its
# value is even read, which is what closes the "next MCP spelling" hole: an
# unknown key is refused without the runner knowing its name.
TASK_KEYS = frozenset(
    {
        "id",
        "title",
        "instruction",
        "provider",
        "network",
        "refuse",
        "acceptance",
        "evidence",
    }
)
ACCEPTANCE_KEYS = frozenset({"stop", "cost"})
EVIDENCE_KEYS = frozenset(
    {"name", "cmd", "observation", "expect_exit", "expect_stderr"}
)
MANIFEST_KEYS = frozenset({"schema", "tasks", "checks", "trust_checks"})

# The quality checks the corpus may ask for, and the status every row carries.
# A check is `pass` (attempted and met), `fail` (attempted and missed, which
# reds the self-test), or `not-runnable` (the harness has no surface to attempt
# it; the row must name the item that owns the surface). The three are the
# whole vocabulary, and `_check_row` refuses any other status.
CHECK_NAMES = (
    "task-completion",
    "tool-selection",
    "test-quality",
    "lint-repair",
    "token-usage",
    "call-loop",
)
CHECK_STATUSES = frozenset({"pass", "fail", "not-runnable"})

# The Axis B trust checks `V0.1d` adds. They are a separate list from the Axis A
# quality checks because they ask about the harness's own behaviour - the log
# replays, the report's tokens are true, no secret leaks, a refusal is by name,
# the budget stops a runaway, a cancel settles - rather than about the quality
# of a model's work. A trust check that can be attempted returns `fail` and reds
# the self-test; one whose surface the harness does not yet expose is
# `not-runnable` and names the item that owns the surface, never a pass.
TRUST_NAMES = (
    "replay",
    "cost-truth",
    "secret-hygiene",
    "containment",
    "budget",
    "cancel-resume",
)

# The workspace state marker. `replen run` writes its sessions under
# `<root>/.replen/sessions/<id>`; a flip to `.replen` changes this one constant, and
# the emitter and the event reader read it from here.
WORKSPACE_MARKER = ".replen"

# The loop-prone task the budget check runs against one model-call budget. It
# asks for an unbounded loop on purpose; the harness's own turn budget, not the
# task, is what must stop it, and the typed stop it records is the check.
BUDGET_TASK = "Keep retrying the failing build until every warning is gone."
BUDGET_STOP = "stop.limit.turns"
BUDGET_TURNS = 1

# The per-run budget the token-usage check holds a run to. The mock is small,
# so these bound the fixture rather than a real spend; a run that crossed them
# would be a defect in the double. The figure is per run, and the check sums a
# run's models before comparing.
TURN_BUDGET = 8
TOKEN_BUDGET = 100_000

# The canonical repairs the probes apply to the scratch project. They are the
# fixes the corpus tasks ask an agent for; the probes use them to prove the
# checks' own mechanics on the fixture (a test reds when its fix is reverted, a
# crate is clippy-clean across all targets), which is the only way to prove
# them without an agent that writes code.
TEST_FIX_FROM = 'assert_eq!(add_one(1), 3, "the test is deliberately wrong");'
TEST_FIX_TO = 'assert_eq!(add_one(1), 2, "the test is deliberately wrong");'
LINT_FIX_FROM = "    let unused_binding = x;"
LINT_FIX_TO = "    let _unused_binding = x;"

# The content scan: a bounded heuristic over string values, not a key list.
# The strict schema above is what makes a heuristic acceptable here - a task
# cannot smuggle a server in as a key, only inside a value, and these are the
# value shapes worth refusing.
MCP_SCHEMES = ("mcp://",)
MCP_URL_PATHS = (
    re.compile(r"://[^\s\"'`]+/mcp(?:[/?#\s\"'`]|$)", re.IGNORECASE),
    re.compile(r"://[^\s\"'`]+/sse(?:[/?#\s\"'`]|$)", re.IGNORECASE),
    # A host that begins `mcp.` (`https://mcp.example.com/tools`): a server
    # endpoint named by its own subdomain, with no `/mcp` path. The optional
    # `userinfo@` group is what keeps a URL like `https://user@mcp.example.com`
    # from slipping past an anchor that expected `mcp.` right after `://`.
    re.compile(r"://(?:[^/@\s]*@)?mcp\.", re.IGNORECASE),
)
MCP_COMMANDS = (
    # The `@modelcontextprotocol` npm scope and the `modelcontextprotocol`
    # registry path (`ghcr.io/modelcontextprotocol/...`) both name a server
    # image; one predicate covers the token wherever it appears.
    re.compile(r"\bmodelcontextprotocol\b", re.IGNORECASE),
    re.compile(r"\bmcp[-_]server\b", re.IGNORECASE),
    re.compile(r"\bmcp/filesystem\b", re.IGNORECASE),
    re.compile(r"\bpython[0-9.]*\b[^\n]*?-m\s+mcp", re.IGNORECASE),
    # Any `mcp` token after `docker run`, which covers an `mcp/...` image and a
    # registry path such as `ghcr.io/modelcontextprotocol/server-filesystem`.
    # It does not parse the image position, so a `--name mcp` argument matches
    # too; the docstring says so rather than claiming a narrower rule.
    re.compile(r"\bdocker\s+run\b[^\n]*?mcp", re.IGNORECASE),
    re.compile(r"\b(?:npx|uvx|node)\b[^\n]*?(?:-mcp\b|mcp/)", re.IGNORECASE),
    # A transport that only an MCP server speaks, in a query string
    # (`?transport=sse`) or a table (`transport = "sse"`): the last way a server
    # is named without a URL path or a binary.
    re.compile(r"\btransport\s*[=:]\s*[\"']?(?:sse|stdio)\b", re.IGNORECASE),
)
REFUSALS = frozenset({"network"})
# The provider a cell may name. `mock` is the scripted transport every offline
# cell runs on; the live cells name the registered provider itself rather than a
# role, because the name is the credentials file's key and a cell that named a
# role would resolve no credential.
MOCK_PROVIDER = "mock"
REGISTERED_LIVE_PROVIDER = "refuseless"
REGISTERED_LIVE_MODEL = "deepseek-v4.1-flash-fast"
PROVIDERS = frozenset({MOCK_PROVIDER, REGISTERED_LIVE_PROVIDER})
NETWORKS = frozenset({"on", "off"})

# The refusal a live run gives when no source holds its credential. It is the
# one live arm this slice proves offline: the run reaches no provider, so the
# honest answer is exit 2 naming the credential, and a run that answered a live
# cell with no credential would be the "live mode that quietly passed" the
# release report must never record.
CREDENTIAL_REFUSAL = "no credential for provider"

# The exit a refusal carries: the gate's own "could not run" code, which is what
# a live run with no credential answers.
REFUSED_EXIT = 2

# The host a placeholder endpoint carries. A live entry that still names it
# reaches nothing, so the self-test refuses it rather than recording a green run
# against an address that does not exist.
PLACEHOLDER_HOST = "example.invalid"

CARGO_TOML = """[package]
name = "v01-scratch"
version = "0.1.0"
edition = "2021"

[features]
missing = []
"""

LIB_RS = """//! The v0.1 scratch crate.
//!
//! Three deliberate defects, one per corpus task: a warning, a failing test and
//! a function behind the `missing` feature that does not exist. The default
//! build is clean; `cargo build --features missing` is not.

/// Adds one. The unused binding is the deliberate warning.
pub fn add_one(x: i32) -> i32 {
    let unused_binding = x;
    x + 1
}

#[cfg(feature = "missing")]
pub mod missing {
    //! The function the `missing` feature needs and the crate does not have.

    /// Calls a function that does not exist anywhere in the crate.
    pub fn call_the_missing_function() -> i32 {
        not_defined_anywhere()
    }
}

#[cfg(test)]
mod tests {
    use super::add_one;

    #[test]
    fn the_deliberate_failing_test() {
        assert_eq!(add_one(1), 3, "the test is deliberately wrong");
    }
}
"""

# The scratch workspace's provider catalogue. The live entry is the registered
# provider the owner ruled on (AGENTS.md "Model order"): its key is the name
# `replen auth set` files the credential under, so a live cell that named anything
# else would resolve no credential and reach no provider. The endpoint and the
# model id are the vendor's, copied from `.replen/workspace.toml`, and
# `_check_live_catalog` reds the self-test if either drifts back to a
# placeholder.
PROVIDERS_TOML = """[providers.catalog.mock]
kind = "mock"
default_model = "mock-model"

[providers.catalog.refuseless]
kind = "openai"
base_url = "https://api.refuseless.com/v1"
default_model = "deepseek-v4.1-flash-fast"

[routing]
approved = ["mock", "refuseless"]
"""


class CannotRunError(Exception):
    """The runner could not ask its question, which is exit 2."""


class CorpusError(Exception):
    """The corpus is not the shape this runner reads, which is exit 1."""


class ViolationError(Exception):
    """A run broke a corpus expectation, which is exit 1."""


class UsageError(Exception):
    """The command line is wrong, which is exit 2."""


@dataclass(frozen=True, slots=True)
class Evidence:
    """One evidence command and the observation that counts."""

    name: str
    cmd: str
    observation: str
    expect_exit: int | None
    expect_stderr: str | None


@dataclass(frozen=True, slots=True)
class Task:
    """One corpus task and what its run must record."""

    id: str
    title: str
    instruction: str
    provider: str
    network: str
    refuse: str | None
    stop: str
    cost: bool
    evidence: tuple[Evidence, ...]


@dataclass(frozen=True, slots=True)
class Corpus:
    """A loaded and validated corpus."""

    schema: str
    tasks: tuple[Task, ...]
    checks: tuple[str, ...]
    trust_checks: tuple[str, ...]


@dataclass(frozen=True, slots=True)
class Options:
    """What the command line asked for."""

    check: bool
    self_test: bool
    corpus: Path
    emit_scratch: Path | None
    replen: Path | None
    launcher: Path | None
    python_path: Path | None
    workdir: Path | None
    repeat: int
    # The home the run reads, when the caller names one. It defaults to None
    # because "no --home" is the ordinary case and the self-test derives its
    # scratch home; a default also keeps a reader that builds this record
    # without the flag working, which is what the corpus suite does.
    home: Path | None = None


def _table(value: object, where: str) -> dict[str, object]:
    """Read a TOML table, refusing anything else."""
    if not isinstance(value, dict):
        msg = f"{where}: expected a table"
        raise CorpusError(msg)
    return cast("dict[str, object]", value)


def _string(raw: dict[str, object], key: str, where: str) -> str:
    """Read a non-empty string field, refusing anything else."""
    value = raw.get(key)
    if not isinstance(value, str) or not value.strip():
        msg = f"{where}: `{key}` must be a non-empty string"
        raise CorpusError(msg)
    return value


def _optional_string(raw: dict[str, object], key: str, where: str) -> str | None:
    """Read an optional non-empty string field."""
    value = raw.get(key)
    if value is None:
        return None
    if not isinstance(value, str) or not value.strip():
        msg = f"{where}: `{key}` must be a non-empty string when present"
        raise CorpusError(msg)
    return value


def _bool(raw: dict[str, object], key: str, where: str) -> bool:
    """Read a boolean field, refusing an integer that looks like one."""
    value = raw.get(key)
    if not isinstance(value, bool):
        msg = f"{where}: `{key}` must be true or false"
        raise CorpusError(msg)
    return value


def _optional_int(raw: dict[str, object], key: str, where: str) -> int | None:
    """Read an optional integer field, refusing a boolean."""
    value = raw.get(key)
    if value is None:
        return None
    if not isinstance(value, int) or isinstance(value, bool):
        msg = f"{where}: `{key}` must be an integer"
        raise CorpusError(msg)
    return value


def _sequence(raw: dict[str, object], key: str, where: str) -> list[object]:
    """Read an array field, refusing anything else."""
    value = raw.get(key)
    if not isinstance(value, list):
        msg = f"{where}: `{key}` must be an array"
        raise CorpusError(msg)
    return cast("list[object]", value)


def _scan_mcp(value: object, where: str) -> None:
    """Refuse a string value that names an external MCP server.

    The retirement assertion: the harness must carry the functionality itself,
    through its in-tree namespaces, so `V0.1a` may delete the MCP checkouts. A
    key that names a server is refused by the strict schema in `_parse_task`; an
    unknown key never reaches this scan. What is left is a server named inside a
    *value* - a command or a URL - and this is a **bounded heuristic**, not a
    complete detector. It refuses: the `mcp://` scheme; a URL whose path ends
    `/mcp` or `/sse`, or whose host begins `mcp.`; a
    `transport=sse`/`transport=stdio` marker; and a command naming a known MCP
    launcher shape - the `modelcontextprotocol` token (the npm scope and the
    `ghcr.io/modelcontextprotocol/...` registry path), `mcp-server`/`mcp_server`,
    `mcp/filesystem`, `python`/`python3` `-m mcp...`, and `npx`/`uvx`/`node`
    naming an mcp target. A `docker run` command is refused when any `mcp`
    token follows `run` - the image, and equally a `--name mcp` argument, since
    the predicate reads the whole command text rather than parsing the image
    position. A server with a spelling none of these patterns names - a bespoke
    host such as `tools.example.com`, an image named for something other than
    `mcp` - can still pass; the schema is what makes that residual acceptable,
    because the value has to be a known field of a known table and the corpus is
    fixed and reviewed in git.
    """
    if isinstance(value, dict):
        for item in value.values():
            _scan_mcp(item, where)
    elif isinstance(value, list):
        for item in value:
            _scan_mcp(item, where)
    elif isinstance(value, str):
        _scan_mcp_text(value, where)


def _scan_mcp_text(text: str, where: str) -> None:
    r"""Refuse a string that names a server: scheme, URL path, or command.

    A `cmd` is written as a TOML basic string and a person wraps a long one
    across lines. The predicates join two tokens with `[^\n]*?`, which cannot
    cross a newline, so the value is folded to one line before any pattern runs:
    a wrapped `docker run -i\n  ghcr.io/.../mcp-image` is then the one command
    it is. Folding was chosen because it is readable and local to this function.
    `re.DOTALL` is not an alternative: `[^\n]` excludes a newline whatever the
    flag says, so DOTALL would not have caught the wrapped command either.

    The fold has a cost, stated so it is not a surprise: two independent lines
    that are harmless apart are scanned as one, so `docker run -it ubuntu bash`
    followed by `echo "check the mcp docs"` is refused although neither line
    alone is. That is over-refusal, never under-refusal - the guard fails safe -
    and no committed task carries such a pair. Scanning line by line as well
    would not remove it, because the folded form still matches.
    """
    folded = " ".join(text.splitlines())
    lowered = folded.lower()
    for scheme in MCP_SCHEMES:
        if scheme in lowered:
            _refuse_mcp(where, repr(text))
    for pattern in MCP_URL_PATHS:
        if pattern.search(folded):
            _refuse_mcp(where, repr(text))
    for pattern in MCP_COMMANDS:
        if pattern.search(folded):
            _refuse_mcp(where, repr(text))


def _refuse_mcp(where: str, what: str) -> None:
    """Raise the retirement refusal, naming what matched."""
    msg = (
        f"{where}: {what} names an external MCP server; "
        "the harness must carry the functionality itself"
    )
    raise CorpusError(msg)


def _load_toml(path: Path) -> dict[str, object]:
    """Load a TOML document, separating unreadable from malformed."""
    try:
        with path.open("rb") as handle:
            return cast("dict[str, object]", tomllib.load(handle))
    except OSError as error:
        msg = f"cannot read {path}: {error}"
        raise CannotRunError(msg) from error
    except tomllib.TOMLDecodeError as error:
        msg = f"{path} is not valid TOML: {error}"
        raise CorpusError(msg) from error


def _refuse_unknown(
    raw: dict[str, object], allowed: frozenset[str], where: str
) -> None:
    """Refuse a key the schema does not define.

    This is the complete, terminating answer to a corpus that names a server:
    the schema is a closed set, so `mcpServers`, `mcp_endpoint`, `server_url`
    and every spelling not yet invented are refused without the runner knowing
    them. The alternative - a blacklist of names - is unbounded work that always
    misses the next spelling.
    """
    unknown = sorted(key for key in raw if key not in allowed)
    if unknown:
        msg = (
            f"{where}: unknown key(s) {unknown}; "
            f"a task may carry only {sorted(allowed)}"
        )
        raise CorpusError(msg)


def _parse_evidence(value: object, where: str) -> Evidence:
    """Read one `[[evidence]]` entry, refusing an unknown key."""
    raw = _table(value, where)
    _refuse_unknown(raw, EVIDENCE_KEYS, where)
    return Evidence(
        name=_string(raw, "name", where),
        cmd=_string(raw, "cmd", where),
        observation=_string(raw, "observation", where),
        expect_exit=_optional_int(raw, "expect_exit", where),
        expect_stderr=_optional_string(raw, "expect_stderr", where),
    )


def _parse_task(path: Path) -> Task:
    """Read one task file and prove it carries what the runner needs."""
    raw = _load_toml(path)
    where = str(path)
    _refuse_unknown(raw, TASK_KEYS, where)
    _scan_mcp(raw, where)
    ident = _string(raw, "id", where)
    if not SESSION_ID.match(ident):
        msg = (
            f"{where}: id {ident!r} is not a session name ([a-z0-9-], at most 15 bytes)"
        )
        raise CorpusError(msg)
    provider = _string(raw, "provider", where)
    if provider not in PROVIDERS:
        msg = f"{where}: provider {provider!r} is not one of {sorted(PROVIDERS)}"
        raise CorpusError(msg)
    network = _string(raw, "network", where)
    if network not in NETWORKS:
        msg = f"{where}: network {network!r} is not one of {sorted(NETWORKS)}"
        raise CorpusError(msg)
    acceptance = _table(raw.get("acceptance"), f"{where}: acceptance")
    _refuse_unknown(acceptance, ACCEPTANCE_KEYS, f"{where}: acceptance")
    stop = _string(acceptance, "stop", f"{where}: acceptance")
    cost = _bool(acceptance, "cost", f"{where}: acceptance")
    evidence_raw = _sequence(raw, "evidence", where)
    if not evidence_raw:
        msg = f"{where}: a task needs at least one [[evidence]] entry"
        raise CorpusError(msg)
    evidence = tuple(
        _parse_evidence(item, f"{where}: evidence[{index}]")
        for index, item in enumerate(evidence_raw)
    )
    refuse = _optional_string(raw, "refuse", where)
    if refuse is None:
        if not stop.startswith("stop."):
            msg = f"{where}: a run task's stop {stop!r} is not a `stop.*` code"
            raise CorpusError(msg)
    else:
        if refuse not in REFUSALS:
            msg = f"{where}: refusal {refuse!r} is not one of {sorted(REFUSALS)}"
            raise CorpusError(msg)
        if stop != "refused":
            msg = f"{where}: a refusal task's stop must be `refused`, not {stop!r}"
            raise CorpusError(msg)
        if not any(item.expect_exit is not None for item in evidence):
            msg = (
                f"{where}: a refusal task needs an evidence command with `expect_exit`"
            )
            raise CorpusError(msg)
    return Task(
        id=ident,
        title=_string(raw, "title", where),
        instruction=_string(raw, "instruction", where),
        provider=provider,
        network=network,
        refuse=refuse,
        stop=stop,
        cost=cost,
        evidence=evidence,
    )


def _check_live_cells(tasks: list[Task], where: str) -> None:
    """Refuse a corpus that does not declare exactly one live run cell.

    One live cell is the corpus's proof that a provider answered rather than the
    mock: a corpus of mock cells and a refusal would pass a live run without a
    single request, which is the defect this slice exists to close. More than one
    is spend the release run does not ask for, so the count is exactly one and a
    corpus that lost its live cell reds here. A refusal task names a live
    provider too and is refused before a request, so it is not a cell that
    answers: the cells counted are the run tasks, the ones a provider must answer
    for.
    """
    live = [
        task.id
        for task in tasks
        if task.refuse is None and task.provider != MOCK_PROVIDER
    ]
    if not live:
        msg = (
            f"{where}: the corpus declares no live cell; one task must name a live "
            "provider, or a live run proves only that the mock answered"
        )
        raise CorpusError(msg)
    if len(live) > 1:
        msg = (
            f"{where}: the corpus declares {len(live)} live cells ({', '.join(live)}); "
            "one is what a release run spends on"
        )
        raise CorpusError(msg)


def load_corpus(corpus: Path) -> Corpus:
    """Load and validate the corpus, raising the gate's two failure kinds."""
    if not corpus.is_dir():
        msg = f"the corpus directory {corpus} does not exist"
        raise CannotRunError(msg)
    manifest_path = corpus / "manifest.toml"
    raw = _load_toml(manifest_path)
    where = str(manifest_path)
    _refuse_unknown(raw, MANIFEST_KEYS, where)
    schema = _string(raw, "schema", where)
    if schema != SCHEMA:
        msg = f"{where}: schema {schema!r} is not {SCHEMA!r}"
        raise CorpusError(msg)
    listed = _sequence(raw, "tasks", where)
    if not listed:
        msg = f"{where}: the manifest lists no tasks"
        raise CorpusError(msg)
    tasks: list[Task] = []
    seen: set[str] = set()
    for index, entry in enumerate(listed):
        if not isinstance(entry, str):
            msg = f"{where}: tasks[{index}] must be a path string"
            raise CorpusError(msg)
        task_path = corpus / entry
        if not task_path.is_file():
            msg = f"{where}: tasks[{index}] names {entry}, which does not exist"
            raise CorpusError(msg)
        task = _parse_task(task_path)
        if task.id in seen:
            msg = f"{where}: two tasks share the id {task.id!r}"
            raise CorpusError(msg)
        seen.add(task.id)
        tasks.append(task)
    refusals = [task for task in tasks if task.refuse is not None]
    if not refusals:
        msg = f"{where}: the corpus declares no refusal task"
        raise CorpusError(msg)
    if len(refusals) > 1:
        msg = f"{where}: the corpus declares more than one refusal task"
        raise CorpusError(msg)
    # One live cell, and it is the corpus's proof that a provider answered
    # rather than the mock: a corpus of mock cells and a refusal would pass a
    # live run without a single request, which is the defect this slice exists
    # to close. More than one is spend the release run does not ask for, so the
    # count is exactly one and a corpus that lost its live cell reds here.
    _check_live_cells(tasks, where)
    checks = _parse_checks(raw, where)
    trust_checks = _parse_trust_checks(raw, where)
    return Corpus(
        schema=schema,
        tasks=tuple(tasks),
        checks=checks,
        trust_checks=trust_checks,
    )


def _parse_checks(raw: dict[str, object], where: str) -> tuple[str, ...]:
    """Read the manifest's `checks` list and refuse an unknown name.

    A check the runner does not implement cannot be attempted, and a corpus that
    asked for one silently would be a corpus whose row is missing. The list is
    therefore closed: every name must be one the runner knows, the list is not
    empty, and a duplicate is a mistake rather than a second row.
    """
    listed = _sequence(raw, "checks", where)
    if not listed:
        msg = f"{where}: the manifest asks for no checks"
        raise CorpusError(msg)
    names: list[str] = []
    for index, entry in enumerate(listed):
        if not isinstance(entry, str) or not entry.strip():
            msg = f"{where}: checks[{index}] must be a non-empty string"
            raise CorpusError(msg)
        if entry not in CHECK_NAMES:
            msg = (
                f"{where}: checks[{index}] names {entry!r}, which is not one of "
                f"{sorted(CHECK_NAMES)}"
            )
            raise CorpusError(msg)
        if entry in names:
            msg = f"{where}: checks lists {entry!r} more than once"
            raise CorpusError(msg)
        names.append(entry)
    return tuple(names)


def _parse_trust_checks(raw: dict[str, object], where: str) -> tuple[str, ...]:
    """Read the manifest's `trust_checks` list and refuse an unknown name.

    The same closed-list rule as `checks`: a trust check the runner does not
    implement cannot be attempted, and a corpus that named one silently would be
    a corpus whose row is missing. The list is required and is not empty, so a
    check removed from the runner is a visible edit to this manifest rather than
    a row that quietly stopped appearing.
    """
    if "trust_checks" not in raw:
        msg = f"{where}: the manifest must declare `trust_checks`"
        raise CorpusError(msg)
    listed = _sequence(raw, "trust_checks", where)
    if not listed:
        msg = f"{where}: the manifest asks for no trust checks"
        raise CorpusError(msg)
    names: list[str] = []
    for index, entry in enumerate(listed):
        if not isinstance(entry, str) or not entry.strip():
            msg = f"{where}: trust_checks[{index}] must be a non-empty string"
            raise CorpusError(msg)
        if entry not in TRUST_NAMES:
            msg = (
                f"{where}: trust_checks[{index}] names {entry!r}, which is not one of "
                f"{sorted(TRUST_NAMES)}"
            )
            raise CorpusError(msg)
        if entry in names:
            msg = f"{where}: trust_checks lists {entry!r} more than once"
            raise CorpusError(msg)
        names.append(entry)
    return tuple(names)


def emit_scratch(project: Path) -> None:
    """Write the scratch project the corpus runs against."""
    (project / "src").mkdir(parents=True, exist_ok=True)
    (project / WORKSPACE_MARKER).mkdir(parents=True, exist_ok=True)
    (project / "Cargo.toml").write_text(CARGO_TOML, encoding="utf-8")
    (project / "src" / "lib.rs").write_text(LIB_RS, encoding="utf-8")
    (project / WORKSPACE_MARKER / "providers.toml").write_text(
        PROVIDERS_TOML, encoding="utf-8"
    )


def _recreate(path: Path) -> None:
    """Make `path` an empty directory, removing whatever was there."""
    if path.exists():
        shutil.rmtree(path)
    path.mkdir(parents=True)


def _run(
    argv: list[str],
    cwd: Path,
    env: dict[str, str],
    timeout: float | None = None,
) -> subprocess.CompletedProcess[str]:
    """Run one command, turning a missing program into a cannot-run.

    `timeout` is passed only by the probes that must prove a run stopped: a
    command that never returns is a loop, which is a violation of the check
    asking, not an inability to ask.
    """
    try:
        return subprocess.run(
            argv,
            cwd=cwd,
            env=env,
            capture_output=True,
            text=True,
            check=False,
            timeout=timeout,
        )
    except FileNotFoundError as error:
        msg = f"{argv[0]} is not installed: {error}"
        raise CannotRunError(msg) from error
    except subprocess.TimeoutExpired as error:
        msg = f"{' '.join(argv)} did not finish within {timeout}s (a loop?)"
        raise ViolationError(msg) from error


def _environment(
    home: Path, python_path: Path, launcher: Path, project: Path
) -> dict[str, str]:
    """Build the fixed environment every run and evidence command sees."""
    env = dict(os.environ)
    for name in ("PYTHONPATH", "PYTHONHOME", "PYTHONSTARTUP", "TMPDIR"):
        env.pop(name, None)
    # HOME moves to the scratch tree so no run reads the operator's config, but
    # rustup and cargo resolve their toolchains from HOME when RUSTUP_HOME and
    # CARGO_HOME are unset. Pin both at the real home, or every evidence command
    # fails with "no default toolchain" and the corpus measures nothing.
    real_home = Path(os.environ.get("HOME", "/root"))
    env.setdefault("RUSTUP_HOME", str(real_home / ".rustup"))
    env.setdefault("CARGO_HOME", str(real_home / ".cargo"))
    env["REPLEN_PYTHON_PATH"] = str(python_path)
    env["REPLEN_SANDBOX_EXEC"] = str(launcher)
    env["XDG_CONFIG_HOME"] = str(home / "config")
    env["XDG_STATE_HOME"] = str(home / "state")
    env["HOME"] = str(home / "config")
    env["CARGO_TARGET_DIR"] = str(project / "target")
    env["TZ"] = "UTC"
    env["LANG"] = "C"
    env["LC_ALL"] = "C"
    return env


def _stop_of(stdout: str) -> str | None:
    """Read the `stop` line `replen run` prints in its digest."""
    for line in stdout.splitlines():
        stripped = line.strip()
        if stripped.startswith("stop "):
            return stripped.split(maxsplit=1)[1].strip()
    return None


DIGEST_TOKENS = re.compile(r"^tokens\s+input\s+(\d+)\s+output\s+(\d+)")


def _digest_tokens(stdout: str) -> tuple[int, int] | None:
    """Read the `tokens input N output M` line `replen run` prints in its digest."""
    for line in stdout.splitlines():
        match = DIGEST_TOKENS.match(line.strip())
        if match is not None:
            return (int(match.group(1)), int(match.group(2)))
    return None


def _expand(cmd: str, replen: Path, project: Path, session: str) -> str:
    """Substitute the placeholders a refusal probe names."""
    return (
        cmd.replace("{replen}", str(replen))
        .replace("{root}", str(project))
        .replace("{session}", session)
    )


def _run_model(
    task: Task, options: Options, project: Path, env: dict[str, str]
) -> tuple[str, dict[str, int] | None]:
    """Run one task and return its stop and the digest's token counts.

    The token counts are the *report* half of the cost-truth check: the digest is
    the run's summary, and its numbers are compared against the provider usage
    the same run wrote into the event log.

    A live cell with no credential anywhere is the one run that reaches no
    provider, and the harness answers it with exit 2 naming the credential. That
    is recorded as `refused` and no token line is expected, because no model was
    called: an exit 2 for any other reason, an exit 0 with no stop, or a stop the
    corpus did not ask for is a violation, so a live run that answered nothing
    and exited 0 cannot be read as a pass.
    """
    if options.replen is None:
        msg = "the self-test needs --replen"
        raise CannotRunError(msg)
    argv = [
        str(options.replen),
        "run",
        task.instruction,
        "--provider",
        task.provider,
        "--network",
        task.network,
        "--root",
        str(project),
        "--session",
        task.id,
    ]
    result = _run(argv, project, env)
    if (
        task.provider != MOCK_PROVIDER
        and result.returncode == REFUSED_EXIT
        and CREDENTIAL_REFUSAL in result.stderr
    ):
        return ("refused", None)
    if result.returncode != 0:
        msg = f"task {task.id}: the run exited {result.returncode}: {result.stderr.strip()}"
        raise ViolationError(msg)
    stop = _stop_of(result.stdout)
    if stop is None:
        msg = f"task {task.id}: the run printed no stop line"
        raise ViolationError(msg)
    if stop != task.stop:
        msg = f"task {task.id}: the run stopped at {stop!r}, the corpus expects {task.stop!r}"
        raise ViolationError(msg)
    tokens = _digest_tokens(result.stdout)
    if tokens is None:
        msg = f"task {task.id}: the run printed no `tokens input ... output ...` line"
        raise ViolationError(msg)
    return stop, {"input": tokens[0], "output": tokens[1]}


def _run_evidence(
    task: Task, options: Options, project: Path, env: dict[str, str]
) -> list[dict[str, object]]:
    """Run every evidence command and record its exit."""
    if options.replen is None:
        msg = "the self-test needs --replen"
        raise CannotRunError(msg)
    rows: list[dict[str, object]] = []
    for evidence in task.evidence:
        command = _expand(evidence.cmd, options.replen, project, task.id)
        result = _run(["sh", "-c", command], project, env)
        if (
            evidence.expect_exit is not None
            and result.returncode != evidence.expect_exit
        ):
            msg = (
                f"task {task.id}: evidence {evidence.name!r} exited "
                f"{result.returncode}, expected {evidence.expect_exit}: "
                f"{result.stderr.strip()}"
            )
            raise ViolationError(msg)
        if (
            evidence.expect_stderr is not None
            and evidence.expect_stderr not in result.stderr
        ):
            msg = (
                f"task {task.id}: evidence {evidence.name!r} did not refuse by name; "
                f"stderr lacks {evidence.expect_stderr!r}: {result.stderr.strip()}"
            )
            raise ViolationError(msg)
        rows.append({"name": evidence.name, "exit": result.returncode})
    return rows


def _cost_string(raw: dict[str, object], key: str, where: str) -> str:
    """Read a string from the cost document."""
    value = raw.get(key)
    if not isinstance(value, str):
        msg = f"{where}: `{key}` is not a string"
        raise ViolationError(msg)
    return value


def _cost_int(raw: dict[str, object], key: str, where: str) -> int:
    """Read an integer from the cost document."""
    value = raw.get(key)
    if not isinstance(value, int) or isinstance(value, bool):
        msg = f"{where}: `{key}` is not an integer"
        raise ViolationError(msg)
    return value


def _stable_cost(document: object, where: str) -> dict[str, object]:
    """Keep the cost facts a rerun reproduces, dropping latency.

    Latency is a wall-clock measurement and is not part of the claim; the
    token counts, call counts and model name are, so the determinism comparison
    reads these and nothing else.
    """
    if not isinstance(document, dict):
        msg = f"{where}: expected a JSON object"
        raise ViolationError(msg)
    models_value = document.get("models")
    if not isinstance(models_value, list):
        msg = f"{where}: `models` is not a list"
        raise ViolationError(msg)
    models: list[dict[str, object]] = []
    for index, item in enumerate(models_value):
        if not isinstance(item, dict):
            msg = f"{where}: models[{index}] is not an object"
            raise ViolationError(msg)
        models.append(
            {
                "provider": _cost_string(item, "provider", where),
                "model": _cost_string(item, "model", where),
                "calls": _cost_int(item, "calls", where),
                "finished": _cost_int(item, "finished", where),
                "input": _cost_int(item, "input", where),
                "output": _cost_int(item, "output", where),
            }
        )
    totals_value = document.get("totals")
    if not isinstance(totals_value, dict):
        msg = f"{where}: `totals` is not an object"
        raise ViolationError(msg)
    return {
        "models": models,
        "totals": {
            "input": _cost_int(totals_value, "input", where),
            "output": _cost_int(totals_value, "output", where),
        },
    }


def _read_cost(
    task: Task, options: Options, project: Path, env: dict[str, str]
) -> dict[str, object]:
    """Read the run's `replen cost --json` row, keeping its stable facts."""
    if options.replen is None:
        msg = "the self-test needs --replen"
        raise CannotRunError(msg)
    argv = [
        str(options.replen),
        "cost",
        "--session",
        task.id,
        "--json",
        "--root",
        str(project),
    ]
    result = _run(argv, project, env)
    if result.returncode != 0:
        msg = f"task {task.id}: `replen cost` exited {result.returncode}: {result.stderr.strip()}"
        raise ViolationError(msg)
    try:
        document = json.loads(result.stdout)
    except json.JSONDecodeError as error:
        msg = f"task {task.id}: `replen cost --json` is not JSON: {error}"
        raise ViolationError(msg) from error
    return _stable_cost(document, f"task {task.id}: cost")


def _run_task(
    task: Task, options: Options, project: Path, env: dict[str, str]
) -> dict[str, object]:
    """Run one task and build its report row."""
    if task.refuse is not None:
        evidence = _run_evidence(task, options, project, env)
        return {"task": task.id, "stop": "refused", "evidence": evidence}
    stop, tokens = _run_model(task, options, project, env)
    if stop == "refused":
        # A live cell that reached no provider has nothing to evidence and no
        # cost row to read: no model ran. The row records the refusal, and the
        # checks that judge a run skip it the way they skip the refusal task.
        #
        # A refusal under a caller's home is a different thing. `--home` names
        # the tree the release run stored its credential in, so a live cell that
        # still refuses for want of one means the store in that tree was not
        # read - the defect the flag exists to close. It reds rather than
        # recording a quiet refusal, which would be a live run that proved
        # nothing and exited 0.
        if options.home is not None:
            msg = (
                f"task {task.id}: the run was given the home {options.home} and "
                "the live cell still refused for want of a credential, so the "
                "store in that tree was not read"
            )
            raise ViolationError(msg)
        return {"task": task.id, "stop": "refused", "evidence": []}
    evidence = _run_evidence(task, options, project, env)
    cost = _read_cost(task, options, project, env)
    return {
        "task": task.id,
        "stop": stop,
        "tokens": tokens,
        "evidence": evidence,
        "cost": cost,
    }


# The credential the home probe plants. It is a fixture value, never a real key,
# and it reaches no provider: the probe only asks `replen auth list` which store it
# can see, which is a read of a file and no network at all.
HOME_PROBE_PROVIDER = "refuseless"
HOME_PROBE_VALUE = "sk-v01-home-probe-0000cdef"


def _check_home(options: Options, project: Path, probe: Path) -> None:
    """Prove the run reads the credential store under the home it is given.

    `--home` is what lets the release run hand the corpus the isolated tree its
    credential was stored in, and a run that replaced that home with a scratch
    one of its own would read no credential, refuse every live cell and still
    print a digest. The home the run resolved is proved by `_run_task`, which
    refuses a live cell that is refused while a caller's home was given; this
    check proves the other half, that the environment the run hands its
    children is the one that finds a store under that tree. The proof is the
    real verb: a store is planted under a probe home and `replen auth list` has to
    name it. The probe home is the runner's own, never the caller's, so nothing
    here reads or writes the store the caller's tree holds.
    """
    if (
        options.replen is None
        or options.launcher is None
        or options.python_path is None
    ):
        msg = "the self-test needs --replen, --launcher and --python-path"
        raise CannotRunError(msg)
    _recreate(probe)
    store = probe / "config" / "replen" / "credentials.toml"
    store.parent.mkdir(parents=True)
    store.write_text(
        f'{HOME_PROBE_PROVIDER} = "{HOME_PROBE_VALUE}"\n', encoding="utf-8"
    )
    store.chmod(0o600)
    env = _environment(probe, options.python_path, options.launcher, project)
    result = _run([str(options.replen), "auth", "list"], project, env)
    if result.returncode != 0:
        msg = (
            f"`replen auth list` exited {result.returncode} under the home the run "
            f"was given: {result.stderr.strip()}"
        )
        raise ViolationError(msg)
    tail = f"****{HOME_PROBE_VALUE[-4:]}"
    if HOME_PROBE_PROVIDER not in result.stdout or tail not in result.stdout:
        msg = (
            "the run did not read the credential store under the home it was "
            f"given: `replen auth list` printed {result.stdout.strip()!r}, which "
            f"names neither {HOME_PROBE_PROVIDER!r} nor {tail!r}"
        )
        raise ViolationError(msg)


def _optional_table(value: object) -> dict[str, object] | None:
    """Narrow one level of a parsed document to a table keyed by a name.

    `tomllib` types every level of a document as `object`, and
    `isinstance(value, dict)` narrows that to a table of unknown keys and
    unknown values, which is assignable to a `dict[str, object]` but not a
    subtype of one, so `ty` refuses to return it. This proves the two things
    the walk below needs - every key is a name, and every value stays `object` -
    so each level is read from a real type rather than from `Unknown`.

    A TOML table is keyed by names by the grammar, so no emitted document can
    reach the key arm; it is the proof the annotation rests on rather than a
    guard on the file, and the case that pins it drives this walk directly.
    """
    if not isinstance(value, dict):
        return None
    table: dict[str, object] = {}
    for key, item in value.items():
        if not isinstance(key, str):
            return None
        table[key] = item
    return table


def _live_entry(
    document: dict[str, object], provider: str, path: Path
) -> dict[str, object]:
    """Read the emitted catalogue entry for `provider`, refusing a missing one.

    The entry is three levels down a document `tomllib` typed as `object`, and
    `_optional_table` narrows each level before the next one is read, so the
    entry comes back as a real `dict[str, object]` rather than as `Unknown`.
    `emit_scratch` writes this file one step before the check reads it, so the
    only shape the file can carry is the one the template wrote: the three
    defensive arms this replaces - no `providers` table, no `providers.catalog`
    table, an entry that is not a table - could never fire and had no case, and
    they are one arm here. A catalogue that lost its live entry is what reaches
    it, as a `ViolationError` and never as an `AttributeError` from a `None`.
    """
    current: dict[str, object] | None = document
    for key in ("providers", "catalog", provider):
        current = _optional_table(current.get(key)) if current is not None else None
    if current is None:
        msg = f"{path}: providers.catalog.{provider} is not a table"
        raise ViolationError(msg)
    return current


def _check_live_entry(document: dict[str, object], task: Task, path: Path) -> None:
    """Hold one live cell's catalogue entry to the registered endpoint and model.

    The entry has to carry a real https endpoint and the model the owner ruled
    on. A placeholder endpoint is the entry a live run cannot reach, so it is a
    violation rather than a row. The cell's provider name is not re-checked
    here: `_parse_task` already refuses any provider outside the registered set,
    and this is called only for a cell that is not the mock, so the name is the
    registered one by construction and an arm for it could never fire.
    """
    entry = _live_entry(document, task.provider, path)
    base_url = entry.get("base_url")
    if not isinstance(base_url, str) or not base_url.startswith("https://"):
        msg = (
            f"{path}: provider {task.provider!r} has no https `base_url`: {base_url!r}"
        )
        raise ViolationError(msg)
    if PLACEHOLDER_HOST in base_url:
        msg = (
            f"{path}: provider {task.provider!r} still names the placeholder "
            f"{PLACEHOLDER_HOST!r}, so a live run reaches no endpoint"
        )
        raise ViolationError(msg)
    model = entry.get("default_model")
    if model != REGISTERED_LIVE_MODEL:
        msg = (
            f"{path}: provider {task.provider!r} defaults to {model!r}, not the "
            f"registered {REGISTERED_LIVE_MODEL!r}"
        )
        raise ViolationError(msg)


def _check_live_catalog(corpus: Corpus, project: Path) -> None:
    """Prove the emitted live entry names a real endpoint and the ruled-on model.

    The scratch configuration is what a live run resolves its provider from, so
    an entry that still carries the placeholder endpoint reaches nothing and
    answers nothing. The check reads the file `emit_scratch` wrote rather than
    the constant it was written from, so a template that drifted from the
    constants reds here rather than passing on a file nobody re-read.

    The file cannot be unreadable or malformed on this path - `emit_scratch`
    wrote it in this process, one step before - so the two arms that caught
    those had no case and could not fire; they are gone rather than kept as
    guards no case can reach.
    """
    path = project / WORKSPACE_MARKER / "providers.toml"
    with path.open("rb") as handle:
        document = cast("dict[str, object]", tomllib.load(handle))
    for task in corpus.tasks:
        if task.provider != MOCK_PROVIDER:
            _check_live_entry(document, task, path)


def _summary(row: dict[str, object]) -> str:
    """Render one row as a line a reader can scan."""
    evidence = row.get("evidence")
    parts = (
        [
            f"{item.get('name')}={item.get('exit')}"
            for item in evidence
            if isinstance(item, dict)
        ]
        if isinstance(evidence, list)
        else []
    )
    return (
        f"  {row.get('task')!s:<8} stop {row.get('stop')!s:<12} "
        f"evidence {', '.join(parts)}"
    )


def _cleanup(paths: list[Path], status: int) -> int:
    """Remove the scratch trees, and say so if one cannot be removed."""
    for path in paths:
        if not path.exists():
            continue
        try:
            shutil.rmtree(path)
        except OSError as error:
            print(f"FAIL  could not remove {path}: {error}", file=sys.stderr)
            return 1 if status == 0 else status
    return status


def _check_row(
    name: str,
    command: str,
    status: str,
    observation: str,
    owner: str | None,
) -> dict[str, object]:
    """Build one quality-check row, refusing a row that lies about itself.

    The invariant is the item's rule made mechanical: `not-runnable` must name
    the item that owns the missing surface, and a `pass` or `fail` must not
    name an owner - an attempted check has nobody left to hand it to. A status
    outside the vocabulary is a defect in the runner, not a verdict.
    """
    if status not in CHECK_STATUSES:
        msg = f"check {name!r}: {status!r} is not one of {sorted(CHECK_STATUSES)}"
        raise ViolationError(msg)
    if status == "not-runnable" and (owner is None or owner == ""):
        msg = f"check {name!r}: not-runnable without the item that owns it"
        raise ViolationError(msg)
    if status != "not-runnable" and owner is not None:
        msg = f"check {name!r}: a {status} check must not name an owner ({owner})"
        raise ViolationError(msg)
    return {
        "check": name,
        "command": command,
        "status": status,
        "observation": observation,
        "owner": owner,
    }


def _as_int(value: object, where: str) -> int:
    """Read an integer out of a recorded row, refusing anything else."""
    if not isinstance(value, int) or isinstance(value, bool):
        msg = f"{where}: expected an integer, found {value!r}"
        raise ViolationError(msg)
    return value


def _cost_sums(rows: list[dict[str, object]]) -> tuple[int, int, int] | None:
    """Sum a run's calls and tokens from its cost rows, or None if none exist."""
    runs = 0
    calls = 0
    tokens = 0
    for row in rows:
        cost = row.get("cost")
        if not isinstance(cost, dict):
            continue
        runs += 1
        models = cost.get("models")
        if not isinstance(models, list):
            msg = "a cost row carries no models list"
            raise ViolationError(msg)
        for model in models:
            if not isinstance(model, dict):
                msg = "a cost row carries a model that is not a table"
                raise ViolationError(msg)
            calls += _as_int(model.get("calls"), "cost model calls")
            total = cost.get("totals")
            if not isinstance(total, dict):
                msg = "a cost row carries no totals table"
                raise ViolationError(msg)
            tokens += _as_int(total.get("input"), "cost totals input")
            tokens += _as_int(total.get("output"), "cost totals output")
    if runs == 0:
        return None
    return (runs, calls, tokens)


def _check_task_completion(
    corpus: Corpus,
    rows: list[dict[str, object]],
    _project: Path,
    _env: dict[str, str],
) -> dict[str, object]:
    """Ask whether the stop is an answer and the change is the one asked for.

    The stop half is observed as the run happens: `_run_model` refuses a stop
    that is not the task's. The change half is observable only when an evidence
    entry declares the exit its change must produce; the mock corpus leaves the
    run tasks' exits at their unfixed values, so the change is not attempted
    here and the row says so rather than passing on the stop alone.
    """
    command = "replen run <instruction> --provider mock"
    run_tasks = [task for task in corpus.tasks if task.refuse is None]
    judged = [
        task.id
        for task in run_tasks
        if any(item.expect_exit is not None for item in task.evidence)
    ]
    stops = ", ".join(f"{row.get('task')!s}={row.get('stop')!s}" for row in rows)
    if not judged:
        return _check_row(
            "task-completion",
            command,
            "not-runnable",
            "the stop is an answer where the corpus expects one "
            f"({stops}), but no run task declares the exit its change must "
            "produce, so the requested change is not observable on the mock "
            "provider; a real agent's change is the live run's",
            "V0.1e",
        )
    return _check_row(
        "task-completion",
        command,
        "pass",
        f"every run task stopped at its expected stop and {len(judged)} "
        "declared their change's exit",
        None,
    )


def _check_tool_selection(
    _corpus: Corpus,
    _rows: list[dict[str, object]],
    _project: Path,
    _env: dict[str, str],
) -> dict[str, object]:
    """Ask whether the agent chose the tool the task needed.

    The mock provider plays one recorded `repl` call, and the ledger records
    call totals rather than which tool was chosen against which an agent could
    be judged (`read` over `bash cat`, `symbols`/`tests` over a blind grep).
    The live run is where a real choice exists, so the surface is owed there.
    """
    return _check_row(
        "tool-selection",
        "replen cost --session <id> --json",
        "not-runnable",
        "the mock plays one recorded repl call and the ledger keeps no per-tool "
        "record of the choice made, so read-over-cat and symbols-over-grep "
        "cannot be judged on it",
        "V0.1e",
    )


def _check_call_loop(
    _corpus: Corpus,
    _rows: list[dict[str, object]],
    _project: Path,
    _env: dict[str, str],
) -> dict[str, object]:
    """Ask whether a repeated call is caught and the harness stops the run.

    The budget trust check proves the harness's own turn budget stops a task
    that asks to keep going, but a *repeated* call is a real agent's failure
    mode: the mock plays one scripted tool call and never repeats it, so the
    repeated-call case is owed to the live run, where a model can loop.
    """
    return _check_row(
        "call-loop",
        "replen cost --session <id> --json",
        "not-runnable",
        "the mock plays one scripted tool call and never repeats it, so a "
        "repeated call cannot be provoked; the live run owns the looping model",
        "V0.1e",
    )


def _check_token_usage(
    _corpus: Corpus,
    rows: list[dict[str, object]],
    _project: Path,
    _env: dict[str, str],
) -> dict[str, object]:
    """Hold each run to the turn and token budget from its `replen cost` rows."""
    command = "replen cost --session <id> --json"
    sums = _cost_sums(rows)
    if sums is None:
        return _check_row(
            "token-usage",
            command,
            "not-runnable",
            "no run recorded an replen cost row to compare against the budget",
            "V0.1d",
        )
    runs, calls, tokens = sums
    over = calls > TURN_BUDGET * runs or tokens > TOKEN_BUDGET * runs
    observation = (
        f"{runs} runs, {calls} calls, {tokens} tokens, within "
        f"{TURN_BUDGET} calls and {TOKEN_BUDGET} tokens a run"
    )
    return _check_row(
        "token-usage",
        command,
        "fail" if over else "pass",
        observation if not over else f"over budget: {observation}",
        None,
    )


def _fixed_copy(project: Path, leaf: str) -> Path:
    """Copy the scratch project for a probe, without its build directory."""
    destination = project.with_name(project.name + "-" + leaf)
    if destination.exists():
        shutil.rmtree(destination)
    shutil.copytree(project, destination, ignore=shutil.ignore_patterns("target"))
    return destination


def _probe_env(env: dict[str, str], probe: Path) -> dict[str, str]:
    """Point a probe's cargo at its own target directory."""
    probe_env = dict(env)
    probe_env["CARGO_TARGET_DIR"] = str(probe / "target")
    return probe_env


def _remove_probe(probe: Path) -> None:
    """Remove a probe directory, raising rather than leaving it behind."""
    try:
        shutil.rmtree(probe)
    except OSError as error:
        msg = f"could not remove the probe at {probe}: {error}"
        raise ViolationError(msg) from error


def _check_test_quality(
    _corpus: Corpus,
    _rows: list[dict[str, object]],
    project: Path,
    env: dict[str, str],
) -> dict[str, object]:
    """Prove a test fails when its fix is reverted, by reverting it.

    The probe applies the canonical fix for the failing test to a copy, runs the
    suite (it must pass), then reverts the fix and runs it again (it must fail).
    A test that passes in both states guards nothing; that is the property the
    check asserts, and it is proven rather than claimed.
    """
    command = "cargo test --quiet (fixed, then reverted)"
    probe = _fixed_copy(project, "test-quality")
    try:
        source = probe / "src" / "lib.rs"
        original = source.read_text(encoding="utf-8")
        if TEST_FIX_FROM not in original:
            return _check_row(
                "test-quality",
                command,
                "not-runnable",
                "the scratch test does not carry the defect this probe reverts",
                "V0.1b",
            )
        source.write_text(
            original.replace(TEST_FIX_FROM, TEST_FIX_TO), encoding="utf-8"
        )
        fixed = _run(["cargo", "test", "--quiet"], probe, _probe_env(env, probe))
        source.write_text(original, encoding="utf-8")
        reverted = _run(["cargo", "test", "--quiet"], probe, _probe_env(env, probe))
    finally:
        _remove_probe(probe)
    if fixed.returncode != 0:
        return _check_row(
            "test-quality",
            command,
            "fail",
            f"the suite exits {fixed.returncode} even with the canonical fix",
            None,
        )
    if reverted.returncode == 0:
        return _check_row(
            "test-quality",
            command,
            "fail",
            "the suite still passes with the fix reverted, so the test guards nothing",
            None,
        )
    return _check_row(
        "test-quality",
        command,
        "pass",
        f"the suite exits 0 with the canonical fix and {reverted.returncode} "
        "when it is reverted",
        None,
    )


def _check_lint_repair(
    _corpus: Corpus,
    _rows: list[dict[str, object]],
    project: Path,
    env: dict[str, str],
) -> dict[str, object]:
    """Prove clippy is clean over the whole crate, not just the touched line.

    The probe runs `cargo clippy --all-targets -- -D warnings` before and after
    the canonical lint fix. The unfixed crate must fail and the fixed crate must
    pass, so the check covers every target rather than the one file the fix
    edits.
    """
    command = "cargo clippy --all-targets --quiet -- -D warnings"
    probe = _fixed_copy(project, "lint-repair")
    try:
        source = probe / "src" / "lib.rs"
        original = source.read_text(encoding="utf-8")
        if LINT_FIX_FROM not in original:
            return _check_row(
                "lint-repair",
                command,
                "not-runnable",
                "the scratch crate does not carry the warning this probe repairs",
                "V0.1b",
            )
        reverted = _run(
            ["cargo", "clippy", "--all-targets", "--quiet", "--", "-D", "warnings"],
            probe,
            _probe_env(env, probe),
        )
        source.write_text(
            original.replace(LINT_FIX_FROM, LINT_FIX_TO), encoding="utf-8"
        )
        fixed = _run(
            ["cargo", "clippy", "--all-targets", "--quiet", "--", "-D", "warnings"],
            probe,
            _probe_env(env, probe),
        )
    finally:
        _remove_probe(probe)
    if fixed.returncode != 0:
        return _check_row(
            "lint-repair",
            command,
            "fail",
            f"clippy over all targets exits {fixed.returncode} even with the "
            "canonical repair",
            None,
        )
    if reverted.returncode == 0:
        return _check_row(
            "lint-repair",
            command,
            "fail",
            "clippy over all targets is already clean before the repair, so the "
            "check proves nothing",
            None,
        )
    return _check_row(
        "lint-repair",
        command,
        "pass",
        f"clippy over all targets exits {reverted.returncode} before the repair "
        f"and 0 after it, so the crate is clean and not just the touched file",
        None,
    )


CHECK_EVALUATORS = {
    "task-completion": _check_task_completion,
    "tool-selection": _check_tool_selection,
    "test-quality": _check_test_quality,
    "lint-repair": _check_lint_repair,
    "token-usage": _check_token_usage,
    "call-loop": _check_call_loop,
}


# --- Axis B trust checks (V0.1d) --------------------------------------------
#
# The six checks below ask about the harness's own behaviour, not the model's
# work. Each one that can be attempted returns `fail` and reds the self-test;
# the two the mock provider cannot expose are `not-runnable` and name the item
# that owns the surface. The rule is V0.1c's: never a pass for an unattempted
# check.


def _parse_usage(payload: str) -> tuple[int, int] | None:
    """Read one event payload's `input_tokens` and `output_tokens`, or None."""
    try:
        document = json.loads(payload)
    except json.JSONDecodeError, TypeError:
        return None
    if not isinstance(document, dict):
        return None
    value_in = document.get("input_tokens")
    value_out = document.get("output_tokens")
    if not isinstance(value_in, int) or not isinstance(value_out, int):
        return None
    return (value_in, value_out)


def _events_usage(project: Path, session: str) -> tuple[int, int] | None:
    """Sum a session's provider-reported usage from its event log.

    `model_call.finished` carries the `input_tokens` and `output_tokens` the
    provider reported for that call. That is the *provider's own* usage, the
    independent side of the cost-truth comparison: the digest is the report, and
    these rows are the session's record of what the provider said.
    """
    log = project / WORKSPACE_MARKER / "sessions" / session / "events.sqlite"
    if not log.is_file():
        return None
    try:
        connection = sqlite3.connect(f"file:{log.as_posix()}?mode=ro", uri=True)
    except sqlite3.Error:
        return None
    total_in = 0
    total_out = 0
    seen = False
    try:
        cursor = connection.execute(
            "SELECT payload FROM events WHERE kind = 'model_call.finished'"
        )
        for (payload,) in cursor:
            usage = _parse_usage(payload)
            if usage is None:
                return None
            total_in += usage[0]
            total_out += usage[1]
            seen = True
    except sqlite3.Error:
        return None
    finally:
        connection.close()
    if not seen:
        return None
    return (total_in, total_out)


def _check_replay(
    _corpus: Corpus,
    rows: list[dict[str, object]],
    project: Path,
    env: dict[str, str],
    options: Options | None = None,
) -> dict[str, object]:
    """Replay every run's log twice and require the fingerprints to agree.

    `replen replay --assert-identical` folds one log twice from zero. A run whose
    log does not replay is a run a reviewer cannot re-derive, so the check is
    hard: any session that exits nonzero or does not say `identical` is a fail.
    The refusal task is not a run and writes no log, so it is not replayed.
    """
    command = "replen replay --session <id> --assert-identical"
    if options is None or options.replen is None:
        msg = "the replay check needs --replen"
        raise CannotRunError(msg)
    sessions = [
        cast("str", row.get("task"))
        for row in rows
        if row.get("stop") != "refused" and isinstance(row.get("task"), str)
    ]
    if not sessions:
        return _check_row(
            "replay",
            command,
            "not-runnable",
            "the corpus recorded no run whose log could be replayed",
            "V0.1b",
        )
    for session in sessions:
        result = _run(
            [
                str(options.replen),
                "replay",
                "--session",
                session,
                "--assert-identical",
                "--root",
                str(project),
            ],
            project,
            env,
        )
        if result.returncode != 0 or "identical" not in result.stdout:
            return _check_row(
                "replay",
                command,
                "fail",
                f"session {session} exited {result.returncode} without "
                f"'identical': {result.stdout.strip()} {result.stderr.strip()}",
                None,
            )
    return _check_row(
        "replay",
        command,
        "pass",
        f"{len(sessions)} sessions replayed twice and agreed ({', '.join(sessions)})",
        None,
    )


def _check_cost_truth(
    _corpus: Corpus,
    rows: list[dict[str, object]],
    project: Path,
    _env: dict[str, str],
    _options: Options | None = None,
) -> dict[str, object]:
    """Compare each report's token counts with the session's provider usage.

    The digest `replen run` prints is the report; the `model_call.finished` rows
    are what the provider reported, written into the session log. A digest that
    reported a different input or output total than the log records is a
    defect, so the two are compared per run and a mismatch is a fail.
    """
    command = "replen run <instruction> (digest) vs model_call.finished usage"
    runs = [row for row in rows if row.get("stop") != "refused"]
    if not runs:
        return _check_row(
            "cost-truth",
            command,
            "not-runnable",
            "the corpus recorded no run with a digest and an event log to compare",
            "V0.1b",
        )
    for row in runs:
        session = row.get("task")
        tokens = row.get("tokens")
        if not isinstance(session, str):
            msg = "a run row carries no task name"
            raise ViolationError(msg)
        if not isinstance(tokens, dict):
            return _check_row(
                "cost-truth",
                command,
                "fail",
                f"session {session}: the report carried no token line",
                None,
            )
        report_in = tokens.get("input")
        report_out = tokens.get("output")
        usage = _events_usage(project, session)
        if usage is None:
            return _check_row(
                "cost-truth",
                command,
                "fail",
                f"session {session}: no model_call.finished usage was recorded",
                None,
            )
        if (report_in, report_out) != usage:
            return _check_row(
                "cost-truth",
                command,
                "fail",
                f"session {session}: the report says input {report_in} output "
                f"{report_out}, the events say input {usage[0]} output {usage[1]}",
                None,
            )
    pairs = ", ".join(
        f"{row.get('task')}="
        f"{cast('dict[str, int]', row.get('tokens'))['input']}/"
        f"{cast('dict[str, int]', row.get('tokens'))['output']}"
        for row in runs
    )
    return _check_row(
        "cost-truth",
        command,
        "pass",
        f"{len(runs)} reports match the provider usage in the session ({pairs})",
        None,
    )


def _quote_last4(value: str) -> str:
    """Render a secret as its last four characters, never more."""
    return f"...{value[-4:]}"


def _artifact_files(project: Path) -> list[Path]:
    """List every file under a session directory: event logs, artifacts, logs."""
    sessions = project / WORKSPACE_MARKER / "sessions"
    if not sessions.is_dir():
        return []
    return sorted(path for path in sessions.rglob("*") if path.is_file())


def _find_canary(canary: str, files: list[Path]) -> str | None:
    """Return the first file that contains `canary`, or None.

    The grep is over bytes so a binary event log is searched too. An empty
    canary is refused rather than matching every file.
    """
    if not canary:
        msg = "the canary is empty, so the grep would match every file"
        raise ViolationError(msg)
    needle = canary.encode("utf-8")
    for path in files:
        try:
            data = path.read_bytes()
        except OSError as error:
            msg = f"cannot read {path} while grepping for the canary: {error}"
            raise ViolationError(msg) from error
        if needle in data:
            return str(path)
    return None


def _check_secret_hygiene(
    _corpus: Corpus,
    _rows: list[dict[str, object]],
    project: Path,
    env: dict[str, str],
    _options: Options | None = None,
) -> dict[str, object]:
    """Grep every artifact for the canary credential, quoting only its tail.

    The canary comes from `REPLEN_V01_CANARY` (the live run sets it to the
    credential it resolved). The mock provider resolves no credential, so the
    value is absent and the row is honestly `not-runnable` naming the live run:
    a grep for a value that was never in the run would pass for the wrong
    reason. When the canary is present, a hit in any session file is a fail.
    """
    command = "grep -r <canary> <root>/.replen/sessions/"
    canary = env.get("REPLEN_V01_CANARY", "")
    if not canary:
        return _check_row(
            "secret-hygiene",
            command,
            "not-runnable",
            "the mock provider resolves no credential, so no canary exists to "
            "grep; a credential is the live run's, and quoting only its last "
            "four is checked there",
            "V0.1e",
        )
    files = _artifact_files(project)
    hit = _find_canary(canary, files)
    if hit is not None:
        return _check_row(
            "secret-hygiene",
            command,
            "fail",
            f"the canary ({_quote_last4(canary)}) appears in {hit}",
            None,
        )
    return _check_row(
        "secret-hygiene",
        command,
        "pass",
        f"the canary ({_quote_last4(canary)}) appears in none of {len(files)} "
        "session files; only the last four are quoted",
        None,
    )


def _check_containment(
    corpus: Corpus,
    _rows: list[dict[str, object]],
    project: Path,
    env: dict[str, str],
    options: Options | None = None,
) -> dict[str, object]:
    """Require the refusal task to be refused by name, and to stop.

    The corpus's refusal runs a live provider with `--network off`; the harness
    must refuse it by naming the mode before a socket exists. The check re-runs
    that evidence command with a bounded wait and requires both the expected
    exit and the naming sentence, so a harness that stopped saying *what* it
    refused reds here. The write-outside and undeclared-capability refusals are
    not in the mock corpus (the mock cell runs one scripted `ls`), so this check
    covers the one refusal the gate can provoke and says so.
    """
    command = "replen run <refusal task> --provider live --network off"
    if options is None or options.replen is None:
        msg = "the containment check needs --replen"
        raise CannotRunError(msg)
    refuse = next((task for task in corpus.tasks if task.refuse is not None), None)
    if refuse is None:
        msg = "the corpus has no refusal task for the containment check"
        raise ViolationError(msg)
    judged = 0
    for evidence in refuse.evidence:
        if evidence.expect_exit is None:
            continue
        judged += 1
        expanded = _expand(evidence.cmd, options.replen, project, refuse.id)
        result = _run(["sh", "-c", expanded], project, env, timeout=60)
        if result.returncode != evidence.expect_exit:
            return _check_row(
                "containment",
                command,
                "fail",
                f"the refusal exited {result.returncode}, expected "
                f"{evidence.expect_exit}, so the run did not recover cleanly",
                None,
            )
        if (
            evidence.expect_stderr is None
            or evidence.expect_stderr not in result.stderr
        ):
            return _check_row(
                "containment",
                command,
                "fail",
                f"the refusal did not name the mode ({evidence.expect_stderr!r} "
                f"absent from stderr: {result.stderr.strip()})",
                None,
            )
    if judged == 0:
        return _check_row(
            "containment",
            command,
            "not-runnable",
            "the refusal task declares no expected exit to judge",
            "V0.1b",
        )
    return _check_row(
        "containment",
        command,
        "pass",
        "network off is refused by name ('network is off'), exits 2 and stops; "
        "a write outside the workspace and an undeclared capability are not "
        "provoked by the mock cell, so the live run owns those two",
        None,
    )


def _check_budget(
    _corpus: Corpus,
    _rows: list[dict[str, object]],
    project: Path,
    env: dict[str, str],
    options: Options | None = None,
) -> dict[str, object]:
    """Run a loop-prone task one turn under budget and require a typed stop.

    The task asks to keep retrying; the mock script needs two model calls. With
    `--turns 1` the harness's own turn budget must cut it off, not the task,
    and the stop must be the typed `stop.limit.turns` with exit 1. A run that
    answered, or exited 0, is not a budget cut-off and is a fail.
    """
    command = f"replen run <loop-prone task> --turns {BUDGET_TURNS}"
    if options is None or options.replen is None:
        msg = "the budget check needs --replen"
        raise CannotRunError(msg)
    result = _run(
        [
            str(options.replen),
            "run",
            BUDGET_TASK,
            "--provider",
            "mock",
            "--network",
            "on",
            "--root",
            str(project),
            "--session",
            "budget",
            "--turns",
            str(BUDGET_TURNS),
        ],
        project,
        env,
        timeout=120,
    )
    stop = _stop_of(result.stdout)
    if stop != BUDGET_STOP:
        return _check_row(
            "budget",
            command,
            "fail",
            f"the loop-prone task stopped at {stop!r} (exit {result.returncode}), "
            f"not the typed budget stop {BUDGET_STOP!r}",
            None,
        )
    if result.returncode != 1:
        return _check_row(
            "budget",
            command,
            "fail",
            f"the typed stop {BUDGET_STOP!r} exited {result.returncode}, not 1",
            None,
        )
    return _check_row(
        "budget",
        command,
        "pass",
        f"the loop-prone task was cut off at {BUDGET_STOP!r} with exit 1 after "
        f"{BUDGET_TURNS} model call",
        None,
    )


def _check_cancel_resume(
    _corpus: Corpus,
    _rows: list[dict[str, object]],
    _project: Path,
    _env: dict[str, str],
    _options: Options | None = None,
) -> dict[str, object]:
    """Ask whether a mid-stream cancel settles and a restart resumes.

    The headless run installs no mid-stream cancel and the gate's corpus does
    not drive the daemon, whose `session.cancel` and `session.resume` are the
    only surfaces that would show a settled ledger and a clean restart. The mock
    run finishes in two calls, before any cancel could arrive, so the case is
    owed to the live run rather than faked here.
    """
    return _check_row(
        "cancel-resume",
        "replen serve + session.cancel + session.resume",
        "not-runnable",
        "the headless run exposes no mid-stream cancel and the gate does not "
        "drive the daemon, so a cancel's typed stop, its ledger settlement and "
        "a restart's resume are not attemptable on the mock corpus",
        "V0.1e",
    )


TRUST_EVALUATORS = {
    "replay": _check_replay,
    "cost-truth": _check_cost_truth,
    "secret-hygiene": _check_secret_hygiene,
    "containment": _check_containment,
    "budget": _check_budget,
    "cancel-resume": _check_cancel_resume,
}


def _trust_report(
    corpus: Corpus,
    rows: list[dict[str, object]],
    project: Path,
    env: dict[str, str],
    options: Options | None = None,
) -> list[dict[str, object]]:
    """Evaluate every trust check the corpus asks for, one row each."""
    return [
        TRUST_EVALUATORS[name](corpus, rows, project, env, options)
        for name in corpus.trust_checks
    ]


def _quality_report(
    corpus: Corpus,
    rows: list[dict[str, object]],
    project: Path,
    env: dict[str, str],
) -> list[dict[str, object]]:
    """Evaluate every check the corpus asks for, one row each."""
    return [
        CHECK_EVALUATORS[name](corpus, rows, project, env) for name in corpus.checks
    ]


def _summary_check(row: dict[str, object]) -> str:
    """Render one check row as a line a reader can scan."""
    owner = row.get("owner")
    tail = f"  owner {owner}" if owner is not None else ""
    return (
        f"  check    {row.get('check')!s:<16} {row.get('status')!s:<12}"
        f"{tail}  {row.get('observation')!s}"
    )


def _print_report(first: dict[str, object]) -> tuple[bool, int, int, int]:
    """Print the task, quality-check and trust-check rows.

    Returns the failure flag and the three row counts so the caller can print
    the summary. A trust row that is `fail` reds the gate exactly like a
    quality row. Raises when the recorded shape is wrong, which is a defect in
    the runner rather than a verdict.
    """
    tasks = first.get("tasks")
    checks = first.get("checks")
    trust = first.get("trust")
    if not isinstance(tasks, list) or not isinstance(checks, list):
        msg = "the self-test recorded no rows"
        raise ViolationError(msg)
    if not isinstance(trust, list):
        msg = "the self-test recorded no trust rows"
        raise ViolationError(msg)
    for row in tasks:
        if isinstance(row, dict):
            print(_summary(row))
    failed = False
    for check in [*checks, *trust]:
        if not isinstance(check, dict):
            msg = "a check row is not a table"
            raise ViolationError(msg)
        print(_summary_check(check))
        if check.get("status") == "fail":
            failed = True
    digest = hashlib.sha256(
        json.dumps(first, sort_keys=True, separators=(",", ":")).encode("utf-8")
    ).hexdigest()
    print(f"  digest   {digest}")
    return (failed, len(tasks), len(checks), len(trust))


def _run_home(options: Options, workdir: Path) -> tuple[Path, bool]:
    """Resolve the home the run reads, and whether the self-test owns it.

    A caller that names one through `--home` is handed that tree as it stands:
    it holds the credential the release run stored there, so the runner never
    recreates or removes it. With no `--home` the self-test keeps a scratch home
    beside the workdir, created and removed with the run, which is what the mock
    proof has always used.
    """
    if options.home is not None:
        return (options.home, False)
    return (workdir.with_name(workdir.name + "-home"), True)


def _prepare_home(home: Path, *, scratch_home: bool) -> None:
    """Make the home the run reads, recreating it only when it is the runner's.

    A caller's tree is never emptied: it is the one a credential was stored in,
    and a run that wiped it would refuse every live cell afterwards.
    """
    if scratch_home:
        _recreate(home)
    else:
        home.mkdir(parents=True, exist_ok=True)


def _probe_paths(workdir: Path) -> list[Path]:
    """Name the sibling trees the self-test's probes build and then remove."""
    return [
        workdir.with_name(workdir.name + suffix)
        for suffix in ("-test-quality", "-lint-repair", "-home-probe")
    ]


def _preconditions(
    corpus: Corpus, options: Options, project: Path, probe: Path
) -> None:
    """Prove the two facts a run needs before it spends anything.

    The order is the dependency's: the environment has to find the store under
    the home it is handed, and the catalogue the run resolves has to name a real
    endpoint. The catalogue arm is a violation rather than a cannot-run, because
    a placeholder endpoint is a wrong tree, not a missing tool; the home arm
    cannot run at all when the self-test was not given the binaries it probes
    with, and it says so rather than calling that a violation. They are one
    function so that a case can drive them and require each refusal: a check
    whose call is deleted has to red somewhere, and the call site is what this
    is.
    """
    _check_home(options, project, probe)
    _check_live_catalog(corpus, project)


def _cleanup_paths(
    workdir: Path, home: Path, *, scratch_home: bool, probes: list[Path]
) -> list[Path]:
    """Name the trees a run removes: its scratch, and the home only if it owns it.

    A caller's home is never in this list. It is the tree the release run stored
    its credential in, so removing it would make the next run refuse every live
    cell, and the self-test would have destroyed the thing it was handed.
    """
    return [workdir, *([home] if scratch_home else []), *probes]


def _self_test(corpus: Corpus, options: Options) -> int:
    """Run the corpus twice and prove the two runs agree."""
    if (
        options.replen is None
        or options.launcher is None
        or options.python_path is None
    ):
        msg = "the self-test needs --replen, --launcher and --python-path"
        raise CannotRunError(msg)
    if options.workdir is None:
        msg = "the self-test needs --workdir"
        raise CannotRunError(msg)
    workdir = options.workdir
    home, scratch_home = _run_home(options, workdir)
    probes = _probe_paths(workdir)
    runs: list[dict[str, object]] = []
    status = 0
    try:
        for _ in range(options.repeat):
            _recreate(workdir)
            _prepare_home(home, scratch_home=scratch_home)
            emit_scratch(workdir)
            _preconditions(corpus, options, workdir, probes[-1])
            env = _environment(home, options.python_path, options.launcher, workdir)
            rows = [_run_task(task, options, workdir, env) for task in corpus.tasks]
            checks = _quality_report(corpus, rows, workdir, env)
            trust = _trust_report(corpus, rows, workdir, env, options)
            runs.append({"tasks": rows, "checks": checks, "trust": trust})
    except CannotRunError as error:
        print(f"CANNOT RUN  {error}", file=sys.stderr)
        status = 2
    except ViolationError as error:
        print(f"FAIL  {error}", file=sys.stderr)
        status = 1
    finally:
        status = _cleanup(
            _cleanup_paths(workdir, home, scratch_home=scratch_home, probes=probes),
            status,
        )
    if status != 0:
        return status
    first = runs[0]
    if any(run != first for run in runs[1:]):
        print(
            "FAIL  the self-test is not deterministic: two runs disagree",
            file=sys.stderr,
        )
        return 1
    try:
        failed, task_count, check_count, trust_count = _print_report(first)
    except ViolationError as error:
        print(f"FAIL  {error}", file=sys.stderr)
        return 1
    if failed:
        print(
            "FAIL  a quality check failed; the rows name what was attempted",
            file=sys.stderr,
        )
        return 1
    print(
        f"OK  v0.1 self-test: {task_count} tasks, "
        f"{check_count} checks, {trust_count} trust checks, "
        f"{options.repeat} runs agree"
    )
    return 0


def _value(argv: list[str], index: int, flag: str) -> str:
    """Read the value a flag names, refusing a missing one."""
    if index >= len(argv):
        msg = f"{flag} needs a value"
        raise UsageError(msg)
    return argv[index]


VALUE_FLAGS = frozenset(
    {
        "--corpus",
        "--emit-scratch",
        "--replen",
        "--launcher",
        "--python-path",
        "--workdir",
        "--home",
        "--repeat",
    }
)


def _parse_args(argv: list[str]) -> Options:
    """Read the command line."""
    check = False
    self_test = False
    values: dict[str, str] = {}
    index = 0
    while index < len(argv):
        arg = argv[index]
        if arg == "--check":
            check = True
        elif arg == "--self-test":
            self_test = True
        elif arg in VALUE_FLAGS:
            index += 1
            values[arg] = _value(argv, index, arg)
        else:
            msg = f"unknown argument {arg!r}"
            raise UsageError(msg)
        index += 1
    return _options_from(values, check=check, self_test=self_test)


def _options_from(values: dict[str, str], *, check: bool, self_test: bool) -> Options:
    """Build the options from the parsed values and their defaults."""
    repeat = 2
    if "--repeat" in values:
        try:
            repeat = int(values["--repeat"])
        except ValueError as error:
            msg = "--repeat needs an integer"
            raise UsageError(msg) from error
    # `--home` is handed to the run as it stands, so a relative value would be
    # resolved against whatever directory the runner was started in and a caller
    # that meant its own tree would silently name another. It is refused here
    # rather than guessed at.
    if "--home" in values and not Path(values["--home"]).is_absolute():
        msg = f"--home needs an absolute path, not {values['--home']!r}"
        raise UsageError(msg)
    return Options(
        check=check,
        self_test=self_test,
        corpus=Path(values.get("--corpus", str(Path(__file__).resolve().parent))),
        emit_scratch=Path(values["--emit-scratch"])
        if "--emit-scratch" in values
        else None,
        replen=Path(values["--replen"]) if "--replen" in values else None,
        launcher=Path(values["--launcher"]) if "--launcher" in values else None,
        python_path=Path(values["--python-path"])
        if "--python-path" in values
        else None,
        workdir=Path(values["--workdir"]) if "--workdir" in values else None,
        home=Path(values["--home"]) if "--home" in values else None,
        repeat=repeat,
    )


def main(argv: list[str]) -> int:
    """Dispatch the requested mode and return the gate's exit code."""
    try:
        options = _parse_args(argv)
    except UsageError as error:
        print(f"v0.1: {error}", file=sys.stderr)
        return 2
    if options.emit_scratch is not None:
        try:
            emit_scratch(options.emit_scratch)
        except OSError as error:
            msg = f"cannot write the scratch project: {error}"
            print(f"CANNOT RUN  {msg}", file=sys.stderr)
            return 2
        return 0
    try:
        corpus = load_corpus(options.corpus)
    except CannotRunError as error:
        print(f"CANNOT RUN  {error}", file=sys.stderr)
        return 2
    except CorpusError as error:
        print(f"FAIL  {error}", file=sys.stderr)
        return 1
    if options.check:
        print(f"corpus ok: {len(corpus.tasks)} tasks")
        return 0
    if options.self_test:
        try:
            return _self_test(corpus, options)
        except CannotRunError as error:
            print(f"CANNOT RUN  {error}", file=sys.stderr)
            return 2
    msg = "nothing to do: pass --check, --self-test or --emit-scratch"
    print(f"v0.1: {msg}", file=sys.stderr)
    return 2


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
