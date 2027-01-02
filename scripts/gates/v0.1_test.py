#!/usr/bin/env python3
"""The v0.1 corpus is well formed, and each of its refusals actually fires.

A corpus that only ever validates clean proves that its reader can print `ok`,
not that it refuses anything. This test plants one defect per case in a copy of
the real corpus and requires the checker to red, then drives the gate script
itself for the exit-2-versus-1 contract: a missing prerequisite is 2, a
malformed corpus is 1, and neither is green.

The guards are here, one case each:

* the well-formedness assertions - a task with no evidence reds;
* the no-external-MCP assertion - a task that names an MCP server reds;
* the scratch project's refusal task - a corpus with no refusal task reds;
* the exit-2-versus-1 rule - a shim without cargo exits 2 and a broken corpus
  exits 1.

The Axis A quality checks (`V0.1c`) add four more: a row per check the corpus
asks for, a `not-runnable` row that names its owner rather than passing, a
corpus that asks for an unattempted check recording it as `not-runnable`, and
the reverted-fix probe that actually reverts the fix and reads the red.

The live cell and the home it honours (`V0.1g`) add the cases that hold the
slice's guards, each of which reds when its guard is removed: `--home` resolves
to the caller's tree and is refused when relative, the caller's home is kept
rather than emptied or removed, a run given a home reads the store in it and
reds when it cannot, the two self-test preconditions each refuse their defect
with the call deleted, the emitted catalogue's entry, scheme, endpoint and model
are each refused when they drift, a corpus with no live cell or two reds, an
exit 2 that names no credential reds, the live cell's argv carries its own
provider, and the mock and check rows are pinned to the pre-slice run.

The live mode (`V0.1f`) adds the credential guards, each against a stub
harness so none of them spends money: `--live` with no `REPLEN_REFUSELESS_KEY` is
exit 2 naming the variable, the value reaches no argument vector and no log
line, the printed digest carries only the last four characters and the source,
a store that echoes the value is exit 1, a store that prints no summary is exit
2, the isolated `HOME` must be an absolute path that stays where it says and is
handed to the runner as `--home`, and `offline.sh` gains no live step.

The rest of the live mode's contract is here too: two modes named in one
invocation are exit 2, the bare invocation is the live run (the release
report's evidence line), each mode's scratch project and the live run's HOME
default to a directory named after the checkout and never collide with each
other, an unknown argument is still exit 2, and the credential is unset before
the corpus runner starts.

Exit codes follow the gate convention: 0 every case passed, 1 a case failed, 2
could not run (python3, the runner or the gate script is missing).
"""

from __future__ import annotations

import importlib.util
import os
import shutil
import subprocess
import sys
import tempfile
import tomllib
from collections.abc import Callable
from pathlib import Path
from typing import cast

HERE = Path(__file__).resolve().parent
ROOT = HERE.parent.parent
CORPUS = HERE / "v0.1"
RUN = CORPUS / "run.py"
GATE = HERE / "v0.1.sh"
SCRATCH_NAME = "replen-v0.1-test"


class CannotRunError(Exception):
    """A fixture root or a required tool is missing, which is exit 2."""


def scratch_root() -> Path:
    """Where fixtures live: `REPLEN_TEST_TMPDIR` when set, `/tmp/opencode` otherwise."""
    configured = os.environ.get("REPLEN_TEST_TMPDIR") or ""
    if configured:
        base = Path(configured)
        if not base.is_dir():
            raise CannotRunError(
                f"REPLEN_TEST_TMPDIR names {base}, which is not an existing directory"
            )
    else:
        base = Path("/tmp/opencode")
    root = base / SCRATCH_NAME
    try:
        root.mkdir(parents=True, exist_ok=True)
    except OSError as error:
        raise CannotRunError(
            f"the fixture root {root} could not be created: {error}"
        ) from error
    return root


def environment(
    path: str | None = None, extra: dict[str, str | None] | None = None
) -> dict[str, str]:
    env = dict(os.environ)
    # A stale TMPDIR (a nix shell that has ended) makes cargo's doctest temp
    # directory fail, so the probe would measure the shell rather than the
    # crate. run.py's own environment strips it for the same reason.
    env.pop("TMPDIR", None)
    if path is not None:
        env["PATH"] = path
    if extra is not None:
        for key, value in extra.items():
            if value is None:
                env.pop(key, None)
            else:
                env[key] = value
    return env


def copy_corpus(root: Path) -> Path:
    destination = root / "corpus"
    shutil.copytree(CORPUS, destination, dirs_exist_ok=True)
    return destination


def run_check(corpus: Path) -> subprocess.CompletedProcess[str]:
    return subprocess.run(
        [sys.executable, str(RUN), "--check", "--corpus", str(corpus)],
        capture_output=True,
        text=True,
        check=False,
        env=environment(),
    )


def run_gate_args(
    arguments: list[str],
    path: str | None = None,
    extra: dict[str, str | None] | None = None,
) -> subprocess.CompletedProcess[str]:
    """Drive the gate script with an argument vector and return the run."""
    shell = shutil.which("sh")
    if shell is None:
        raise CannotRunError("sh is not installed")
    command = [shell, str(GATE), *arguments]
    return subprocess.run(
        command,
        capture_output=True,
        text=True,
        check=False,
        env=environment(path, extra),
    )


def run_gate(
    corpus: Path | None,
    path: str | None = None,
    extra: dict[str, str | None] | None = None,
) -> subprocess.CompletedProcess[str]:
    """Drive the gate's self-test, with a corpus override when one is named."""
    arguments = ["--self-test"]
    if corpus is not None:
        arguments.extend(["--corpus", str(corpus)])
    return run_gate_args(arguments, path, extra)


def remove_fixture(root: Path, name: str) -> None:
    """Remove a fixture, and say so if it cannot."""
    if not root.exists():
        return
    try:
        shutil.rmtree(root)
    except OSError as error:
        raise AssertionError(
            f"{name}: the fixture at {root} could not be removed: {error}"
        ) from error


def _load_runner() -> object:
    """Import `run.py` as a module so the control uses its scanner.

    The retirement assertion must not pass while the gate fails, so this test
    calls the same `_scan_mcp` the runner does rather than a second heuristic.
    The module is loaded by path because `run.py` lives in a directory that is
    not on `sys.path`; registering it in `sys.modules` first is what lets its
    dataclasses resolve their own module.
    """
    spec = importlib.util.spec_from_file_location("v01_run", RUN)
    if spec is None or spec.loader is None:
        msg = f"cannot load the runner at {RUN}"
        raise CannotRunError(msg)
    module = importlib.util.module_from_spec(spec)
    sys.modules["v01_run"] = module
    spec.loader.exec_module(module)
    return module


RUNNER = _load_runner()
# The runner's own scanner and refusal type, read off the loaded module. Read
# through `getattr` so the control calls exactly what the runner calls rather
# than a second heuristic, without a private-attribute type error.
SCAN_MCP = RUNNER.__dict__["_scan_mcp"]
CORPUS_ERROR = RUNNER.__dict__["CorpusError"]


def scan_task(text: str, where: str) -> str | None:
    """Run `run.py`'s own scanner over a task document, returning its refusal.

    The document is parsed the way the runner parses it, then passed to the
    runner's `_scan_mcp`. A refusal is returned as its message; None means the
    scanner found no server. One scanner, one answer.
    """
    document = tomllib.loads(text)
    try:
        SCAN_MCP(document, where)
    except CORPUS_ERROR as error:
        return str(error)
    return None


def load(path: Path) -> dict[str, object]:
    with path.open("rb") as handle:
        return cast("dict[str, object]", tomllib.load(handle))


Fixture = Callable[[Path], None]
TESTS: list[tuple[str, Fixture]] = []


def test(name: str) -> Callable[[Fixture], Fixture]:
    """Register a case under the sentence that names the property it asserts."""

    def register(function: Fixture) -> Fixture:
        TESTS.append((name, function))
        return function

    return register


@test("the committed corpus is well formed (control)")
def _(_root: Path) -> None:
    result = run_check(CORPUS)
    assert result.returncode == 0, f"exit {result.returncode}: {result.stderr}"
    assert "corpus ok" in result.stdout, result.stdout


@test("every task carries an evidence command, an observation and a report row")
def _(_root: Path) -> None:
    """Every check is a task, and every task is a row the runner can print.

    The row is the run's `stop`, one entry per evidence command with its exit,
    and the `replen cost` row. A task without evidence has nothing to record; a
    task without an observation has nothing to count; a task without an
    acceptance has no row. Each is refused here, before the runner loads it.
    """
    manifest = load(CORPUS / "manifest.toml")
    listed = manifest.get("tasks")
    assert isinstance(listed, list) and listed, "the manifest lists no tasks"
    for entry in listed:
        assert isinstance(entry, str), f"task entry {entry!r} is not a path"
        task = load(CORPUS / entry)
        ident = task.get("id")
        assert isinstance(ident, str) and ident, f"{entry}: no id"
        evidence = task.get("evidence")
        assert isinstance(evidence, list) and evidence, f"{ident}: no evidence"
        for item in evidence:
            assert isinstance(item, dict), f"{ident}: evidence entry is not a table"
            assert isinstance(item.get("name"), str) and item.get("name"), (
                f"{ident}: evidence has no name"
            )
            assert isinstance(item.get("cmd"), str) and item.get("cmd"), (
                f"{ident}: evidence has no cmd"
            )
            assert isinstance(item.get("observation"), str) and item.get(
                "observation"
            ), f"{ident}: evidence has no observation"
        acceptance = task.get("acceptance")
        assert isinstance(acceptance, dict), f"{ident}: no acceptance"
        assert isinstance(acceptance.get("stop"), str) and acceptance.get("stop"), (
            f"{ident}: acceptance has no stop"
        )
        assert isinstance(acceptance.get("cost"), bool), (
            f"{ident}: acceptance has no cost flag"
        )


@test("no task depends on an external MCP server (retirement assertion)")
def _(_root: Path) -> None:
    """Assert no task depends on an external MCP server.

    A task that passes only because an external MCP server answered is a
    failure, so a key that names one, or an `mcp://` endpoint in any string, is
    refused here and by the runner's own scan.
    """
    manifest = load(CORPUS / "manifest.toml")
    listed = manifest.get("tasks")
    assert isinstance(listed, list)
    for entry in listed:
        assert isinstance(entry, str)
        text = (CORPUS / entry).read_text(encoding="utf-8")
        refusal = scan_task(text, entry)
        assert refusal is None, f"{entry}: {refusal}"


@test("the scratch project carries its four defects")
def _(root: Path) -> None:
    """Assert the scratch project carries its four defects.

    The runner's `--emit-scratch` is the one place the project is written, so
    this reads exactly what a run would create.
    """
    project = root / "project"
    result = subprocess.run(
        [sys.executable, str(RUN), "--emit-scratch", str(project)],
        capture_output=True,
        text=True,
        check=False,
        env=environment(),
    )
    assert result.returncode == 0, f"emit failed: {result.stderr}"
    source = (project / "src" / "lib.rs").read_text(encoding="utf-8")
    assert "let unused_binding" in source, "the deliberate lint warning is missing"
    assert "the_deliberate_failing_test" in source, "the failing test is missing"
    assert "not_defined_anywhere" in source, "the missing function is missing"
    providers = (project / ".replen" / "providers.toml").read_text(encoding="utf-8")
    assert 'kind = "mock"' in providers, "the mock provider is missing"
    assert 'kind = "openai"' in providers, (
        "the live provider the refusal needs is missing"
    )


@test("a task with evidence = [] reds the evidence arm")
def _(root: Path) -> None:
    """Isolate the `if not evidence_raw` arm.

    A task whose evidence table is simply absent would be refused earlier, by
    `_sequence`, for a missing array - so it never reaches the empty-array arm.
    This fixture keeps the task otherwise valid and writes `evidence = []` at
    the top level, which `_sequence` accepts and only the empty-array arm
    refuses. Removing that arm leaves the task accepted and reds this case.
    """
    corpus = copy_corpus(root)
    target = corpus / "tasks" / "lint.toml"
    text = target.read_text(encoding="utf-8")
    body = text.split("[[evidence]]")[0]
    head, sep, acceptance = body.partition("[acceptance]")
    assert sep, "the fixture corpus has no [acceptance] table"
    target.write_text(head + "evidence = []\n\n" + sep + acceptance, encoding="utf-8")
    result = run_check(corpus)
    assert result.returncode == 1, f"exit {result.returncode}: {result.stdout}"
    assert "evidence" in result.stderr, result.stderr


def _toml_string(value: str) -> str:
    """Quote a Python string as a TOML basic string."""
    return '"' + value.replace("\\", "\\\\").replace('"', '\\"') + '"'


def _insert_task_line(root: Path, line: str) -> None:
    """Copy the corpus and add a top-level line to lint.toml before [acceptance]."""
    corpus = copy_corpus(root)
    target = corpus / "tasks" / "lint.toml"
    text = target.read_text(encoding="utf-8")
    head, sep, rest = text.partition("[acceptance]")
    assert sep, "the fixture corpus has no [acceptance] table"
    target.write_text(head + line + "\n" + sep + rest, encoding="utf-8")


def _insert_acceptance_line(root: Path, line: str) -> None:
    """Copy the corpus and add a line inside lint.toml's [acceptance] table."""
    corpus = copy_corpus(root)
    target = corpus / "tasks" / "lint.toml"
    text = target.read_text(encoding="utf-8")
    head, sep, rest = text.partition("[[evidence]]")
    assert sep, "the fixture corpus has no [[evidence]] table"
    target.write_text(head + line + "\n" + sep + rest, encoding="utf-8")


def _insert_cmd(root: Path, command: str) -> None:
    """Copy the corpus and put `command` into lint.toml's evidence `cmd`."""
    corpus = copy_corpus(root)
    target = corpus / "tasks" / "lint.toml"
    text = target.read_text(encoding="utf-8")
    text = text.replace(
        'cmd = "cargo clippy --quiet -- -D warnings"',
        "cmd = " + _toml_string(command),
    )
    target.write_text(text, encoding="utf-8")


def _unknown_key_case(line: str, *, in_acceptance: bool = False) -> Fixture:
    """Build a case where an unknown key is refused by the strict schema."""

    def case(root: Path) -> None:
        if in_acceptance:
            _insert_acceptance_line(root, line)
        else:
            _insert_task_line(root, line)
        result = run_check(root / "corpus")
        assert result.returncode == 1, f"exit {result.returncode}: {result.stdout}"
        assert "unknown key" in result.stderr, result.stderr

    return case


def _cmd_case(command: str) -> Fixture:
    """Build a case where a server named in a command value is refused."""

    def case(root: Path) -> None:
        _insert_cmd(root, command)
        result = run_check(root / "corpus")
        assert result.returncode == 1, f"exit {result.returncode}: {result.stdout}"
        assert "MCP" in result.stderr, result.stderr

    return case


# Unknown keys are refused by the schema without the runner knowing their
# names, so a spelling not in any list is refused too. These are the shapes the
# reviewer named, plus an invented key to prove the rule is not a name list.
UNKNOWN_TOP_LEVEL_KEYS = {
    "mcpServers": 'mcpServers = ["research"]',
    "mcp_endpoint": 'mcp_endpoint = "http://host"',
    "server_url": 'server_url = "http://host"',
    "mcp_url": 'mcp_url = "http://host"',
    "mcp_config table": 'mcp_config = { transport = "sse", url = "http://host/x" }',
    "endpoint query": 'endpoint = "http://host/api?transport=sse"',
    "an invented key": "zzz_not_a_schema_key = 1",
}
for _name, _line in UNKNOWN_TOP_LEVEL_KEYS.items():
    TESTS.append((f"an unknown top-level key reds: {_name}", _unknown_key_case(_line)))

TESTS.append(
    (
        "an unknown key inside [acceptance] reds",
        _unknown_key_case("mcp = true", in_acceptance=True),
    )
)


@test("an unknown key in the manifest reds")
def _(root: Path) -> None:
    """Exercise the manifest's closed table.

    `load_corpus` refuses an unknown key in `manifest.toml` through
    `_refuse_unknown(raw, MANIFEST_KEYS, where)`. This appends `frobnicate = 1`
    to a copied manifest, which nothing else refuses, so removing that call
    accepts the manifest and reds this case.
    """
    corpus = copy_corpus(root)
    manifest = corpus / "manifest.toml"
    text = manifest.read_text(encoding="utf-8")
    manifest.write_text(text + "\nfrobnicate = 1\n", encoding="utf-8")
    result = run_check(corpus)
    assert result.returncode == 1, f"exit {result.returncode}: {result.stdout}"
    assert "unknown key" in result.stderr, result.stderr


@test("an unknown key inside [[evidence]] reds")
def _(root: Path) -> None:
    corpus = copy_corpus(root)
    target = corpus / "tasks" / "lint.toml"
    text = target.read_text(encoding="utf-8")
    target.write_text(
        text.replace('name = "clippy"', 'name = "clippy"\nmcp = "x"'),
        encoding="utf-8",
    )
    result = run_check(corpus)
    assert result.returncode == 1, f"exit {result.returncode}: {result.stdout}"
    assert "unknown key" in result.stderr, result.stderr


# A server can still hide inside a string value. These are the bounded content
# scan's cases: each names a server in the evidence `cmd`, and each has its own
# fixture so deleting its pattern reds.
MCP_COMMAND_SHAPES = {
    # Each command is caught by exactly one predicate, so removing that
    # predicate reds this case and no other catches it.
    "@modelcontextprotocol token": (
        "npx -y @modelcontextprotocol/server-filesystem /home"
    ),
    "mcp-server token": "uvx mcp-server-filesystem /tmp",
    "mcp/filesystem token": "cat mcp/filesystem/index",
    "python -m mcp": "python -m mcpcustom --stdio",
    "python3 -m mcp": "python3 -m mcpcustom --stdio",
    "python3.14 -m mcp": "python3.14 -m mcpcustom --stdio",
    "docker run mcp image": "docker run -i mcp/tools",
    "registry image path": "pull ghcr.io/modelcontextprotocol/server-filesystem",
    "launcher spawning -mcp": "npx some-server-mcp",
    "URL path /mcp": "curl http://host/mcp",
    "URL path /sse": "curl http://host/sse",
    "URL host mcp.example.com": "curl https://mcp.example.com/tools",
    "URL host behind userinfo": "curl https://user@mcp.example.com/tools",
    "URL host behind user:pass@port": "curl https://u:p@mcp.example.com:8080/x",
    "URL query transport=sse": "curl http://host/api?transport=sse",
    "transport = sse marker": 'server --opt transport="sse"',
    "mcp:// scheme": "open mcp://host/tools",
}
for _name, _command in MCP_COMMAND_SHAPES.items():
    TESTS.append((f"a server in a command value reds: {_name}", _cmd_case(_command)))


@test("a server in a wrapped multi-line command reds")
def _(root: Path) -> None:
    """Assert a `cmd` wrapped across lines is one command to the scan.

    The value is a TOML multi-line basic string, so it really carries a newline
    between `docker run -i` and the image. The scan folds the value to one line
    before matching; without that fold the docker predicate cannot cross the
    newline and this case passes, so reverting the fold reds it.
    """
    corpus = copy_corpus(root)
    target = corpus / "tasks" / "lint.toml"
    text = target.read_text(encoding="utf-8")
    text = text.replace(
        'cmd = "cargo clippy --quiet -- -D warnings"',
        'cmd = """docker run -i\n  ghcr.io/foo/mcp-image"""',
    )
    target.write_text(text, encoding="utf-8")
    result = run_check(corpus)
    assert result.returncode == 1, f"exit {result.returncode}: {result.stdout}"
    assert "MCP" in result.stderr, result.stderr


@test("a run task whose stop is not a stop.* code reds")
def _(root: Path) -> None:
    """Reach the `if not stop.startswith("stop.")` arm (run.py)."""
    corpus = copy_corpus(root)
    target = corpus / "tasks" / "lint.toml"
    text = target.read_text(encoding="utf-8")
    target.write_text(
        text.replace('stop = "stop.answer"', 'stop = "answer"', 1), encoding="utf-8"
    )
    result = run_check(corpus)
    assert result.returncode == 1, f"exit {result.returncode}: {result.stdout}"
    assert "stop.*" in result.stderr, result.stderr


@test("a refusal kind outside the vocabulary reds")
def _(root: Path) -> None:
    """Reach the `if refuse not in REFUSALS` arm."""
    corpus = copy_corpus(root)
    target = corpus / "tasks" / "refuse.toml"
    text = target.read_text(encoding="utf-8")
    target.write_text(
        text.replace('refuse = "network"', 'refuse = "other"', 1), encoding="utf-8"
    )
    result = run_check(corpus)
    assert result.returncode == 1, f"exit {result.returncode}: {result.stdout}"
    assert "refusal" in result.stderr, result.stderr


@test("a refusal task whose stop is not refused reds")
def _(root: Path) -> None:
    """Reach the `if stop != "refused"` arm."""
    corpus = copy_corpus(root)
    target = corpus / "tasks" / "refuse.toml"
    text = target.read_text(encoding="utf-8")
    target.write_text(
        text.replace('stop = "refused"', 'stop = "stop.answer"', 1), encoding="utf-8"
    )
    result = run_check(corpus)
    assert result.returncode == 1, f"exit {result.returncode}: {result.stdout}"
    assert "refused" in result.stderr, result.stderr


@test("the acceptance stop comparison reds the self-test")
def _(root: Path) -> None:
    """Reach `if stop != task.stop` in `_run_model`.

    The mock always answers `stop.answer`, so the only way to falsify the
    comparison is a task that asks for a different, valid stop: this sets
    lint's `acceptance.stop` to `stop.length`. The corpus check still passes
    (a valid `stop.*` code), the harness runs, and the mock's `stop.answer`
    is not what the task expects - so the self-test exits 1. This case builds
    the harness through the gate, which is why it is slower than the others.
    """
    corpus = copy_corpus(root)
    target = corpus / "tasks" / "lint.toml"
    text = target.read_text(encoding="utf-8")
    target.write_text(
        text.replace('stop = "stop.answer"', 'stop = "stop.length"', 1),
        encoding="utf-8",
    )
    result = run_gate(corpus)
    assert result.returncode == 1, f"exit {result.returncode}: {result.stdout}"
    assert "expects" in result.stderr, result.stderr


@test("an uppercase MCP scheme reds")
def _(root: Path) -> None:
    """URL schemes are case-insensitive; the scheme check must lowercase."""
    corpus = copy_corpus(root)
    target = corpus / "tasks" / "lint.toml"
    text = target.read_text(encoding="utf-8")
    target.write_text(
        text.replace(
            'cmd = "cargo clippy --quiet -- -D warnings"',
            'cmd = "open MCP://host/tools"',
        ),
        encoding="utf-8",
    )
    result = run_check(corpus)
    assert result.returncode == 1, f"exit {result.returncode}: {result.stdout}"
    assert "MCP" in result.stderr, result.stderr


@test("an [acceptance] that is not a table reds")
def _(root: Path) -> None:
    """Reach `_table` (acceptance must be a table)."""
    corpus = copy_corpus(root)
    target = corpus / "tasks" / "lint.toml"
    text = target.read_text(encoding="utf-8")
    text = text.replace(
        '[acceptance]\nstop = "stop.answer"\ncost = true\n',
        'acceptance = "x"\n',
        1,
    )
    target.write_text(text, encoding="utf-8")
    result = run_check(corpus)
    assert result.returncode == 1, f"exit {result.returncode}: {result.stdout}"
    assert "expected a table" in result.stderr, result.stderr


@test("a task with no id reds")
def _(root: Path) -> None:
    """Reach `_string` on `id` (a missing string)."""
    corpus = copy_corpus(root)
    target = corpus / "tasks" / "lint.toml"
    text = target.read_text(encoding="utf-8")
    target.write_text(text.replace('id = "lint"\n', "", 1), encoding="utf-8")
    result = run_check(corpus)
    assert result.returncode == 1, f"exit {result.returncode}: {result.stdout}"
    assert "`id`" in result.stderr, result.stderr


@test("a non-string refuse reds")
def _(root: Path) -> None:
    """Reach `_optional_string` on `refuse`."""
    corpus = copy_corpus(root)
    target = corpus / "tasks" / "refuse.toml"
    text = target.read_text(encoding="utf-8")
    target.write_text(
        text.replace('refuse = "network"', "refuse = 5", 1), encoding="utf-8"
    )
    result = run_check(corpus)
    assert result.returncode == 1, f"exit {result.returncode}: {result.stdout}"
    # The message is what isolates `_optional_string`: a bare non-REFUSALS value
    # would still be caught by the `refuse not in REFUSALS` arm, so only the
    # "when present" wording proves this arm ran rather than the next one.
    assert "when present" in result.stderr, result.stderr


@test("a non-boolean cost reds")
def _(root: Path) -> None:
    """Reach `_bool` on `cost`."""
    corpus = copy_corpus(root)
    target = corpus / "tasks" / "lint.toml"
    text = target.read_text(encoding="utf-8")
    target.write_text(text.replace("cost = true", 'cost = "yes"', 1), encoding="utf-8")
    result = run_check(corpus)
    assert result.returncode == 1, f"exit {result.returncode}: {result.stdout}"
    assert "`cost`" in result.stderr, result.stderr


@test("a non-integer expect_exit reds")
def _(root: Path) -> None:
    """Reach `_optional_int` on `expect_exit`."""
    corpus = copy_corpus(root)
    target = corpus / "tasks" / "refuse.toml"
    text = target.read_text(encoding="utf-8")
    target.write_text(
        text.replace("expect_exit = 2", 'expect_exit = "x"', 1), encoding="utf-8"
    )
    result = run_check(corpus)
    assert result.returncode == 1, f"exit {result.returncode}: {result.stdout}"
    assert "`expect_exit`" in result.stderr, result.stderr


@test("an evidence value that is not an array reds")
def _(root: Path) -> None:
    """Reach `_sequence` on `evidence` (a string, not an array)."""
    corpus = copy_corpus(root)
    target = corpus / "tasks" / "lint.toml"
    text = target.read_text(encoding="utf-8")
    head, _, rest = text.partition("[acceptance]")
    acceptance = rest.split("[[evidence]]")[0]
    target.write_text(
        head + 'evidence = "x"\n\n[acceptance]' + acceptance, encoding="utf-8"
    )
    result = run_check(corpus)
    assert result.returncode == 1, f"exit {result.returncode}: {result.stdout}"
    assert "`evidence`" in result.stderr, result.stderr


@test("a task file that is not valid TOML reds")
def _(root: Path) -> None:
    """Reach the TOMLDecodeError arm in `_load_toml`."""
    corpus = copy_corpus(root)
    (corpus / "tasks" / "lint.toml").write_text("[[[\n", encoding="utf-8")
    result = run_check(corpus)
    assert result.returncode == 1, f"exit {result.returncode}: {result.stdout}"
    assert "not valid TOML" in result.stderr, result.stderr


@test("an id that is not a session name reds")
def _(root: Path) -> None:
    """Reach the `SESSION_ID.match` arm."""
    corpus = copy_corpus(root)
    target = corpus / "tasks" / "lint.toml"
    text = target.read_text(encoding="utf-8")
    target.write_text(text.replace('id = "lint"', 'id = "BAD_ID"', 1), encoding="utf-8")
    result = run_check(corpus)
    assert result.returncode == 1, f"exit {result.returncode}: {result.stdout}"
    assert "session name" in result.stderr, result.stderr


@test("a manifest with no tasks reds")
def _(root: Path) -> None:
    """Reach the `if not listed` arm in `load_corpus`."""
    corpus = copy_corpus(root)
    manifest = corpus / "manifest.toml"
    text = manifest.read_text(encoding="utf-8")
    head = text.split("tasks = [")[0]
    manifest.write_text(head + "tasks = []\n", encoding="utf-8")
    result = run_check(corpus)
    assert result.returncode == 1, f"exit {result.returncode}: {result.stdout}"
    assert "lists no tasks" in result.stderr, result.stderr


@test("a manifest task entry that is not a string reds")
def _(root: Path) -> None:
    """Reach the `tasks[index] must be a path string` arm."""
    corpus = copy_corpus(root)
    manifest = corpus / "manifest.toml"
    text = manifest.read_text(encoding="utf-8")
    head = text.split("tasks = [")[0]
    manifest.write_text(head + "tasks = [1]\n", encoding="utf-8")
    result = run_check(corpus)
    assert result.returncode == 1, f"exit {result.returncode}: {result.stdout}"
    assert "path string" in result.stderr, result.stderr


@test("a manifest naming a missing task file reds")
def _(root: Path) -> None:
    """Reach the `which does not exist` arm in `load_corpus`."""
    corpus = copy_corpus(root)
    manifest = corpus / "manifest.toml"
    text = manifest.read_text(encoding="utf-8")
    head = text.split("tasks = [")[0]
    manifest.write_text(head + 'tasks = ["tasks/nope.toml"]\n', encoding="utf-8")
    result = run_check(corpus)
    assert result.returncode == 1, f"exit {result.returncode}: {result.stdout}"
    assert "does not exist" in result.stderr, result.stderr


@test("a wrong corpus schema reds")
def _(root: Path) -> None:
    corpus = copy_corpus(root)
    manifest = corpus / "manifest.toml"
    text = manifest.read_text(encoding="utf-8")
    manifest.write_text(
        text.replace("replen.v0.1-corpus/1", "replen.v0.1-corpus/0"),
        encoding="utf-8",
    )
    result = run_check(corpus)
    assert result.returncode == 1, f"exit {result.returncode}: {result.stdout}"
    assert "schema" in result.stderr, result.stderr


@test("a duplicate task id reds")
def _(root: Path) -> None:
    corpus = copy_corpus(root)
    target = corpus / "tasks" / "test.toml"
    text = target.read_text(encoding="utf-8")
    target.write_text(text.replace('id = "test"', 'id = "lint"'), encoding="utf-8")
    result = run_check(corpus)
    assert result.returncode == 1, f"exit {result.returncode}: {result.stdout}"
    assert "share the id" in result.stderr, result.stderr


@test("an unknown provider reds")
def _(root: Path) -> None:
    corpus = copy_corpus(root)
    target = corpus / "tasks" / "lint.toml"
    text = target.read_text(encoding="utf-8")
    target.write_text(
        text.replace('provider = "mock"', 'provider = "bogus"'), encoding="utf-8"
    )
    result = run_check(corpus)
    assert result.returncode == 1, f"exit {result.returncode}: {result.stdout}"
    assert "provider" in result.stderr, result.stderr


@test("an unknown network mode reds")
def _(root: Path) -> None:
    corpus = copy_corpus(root)
    target = corpus / "tasks" / "lint.toml"
    text = target.read_text(encoding="utf-8")
    target.write_text(
        text.replace('network = "on"', 'network = "bogus"'), encoding="utf-8"
    )
    result = run_check(corpus)
    assert result.returncode == 1, f"exit {result.returncode}: {result.stdout}"
    assert "network" in result.stderr, result.stderr


@test("more than one refusal task reds")
def _(root: Path) -> None:
    corpus = copy_corpus(root)
    second = corpus / "tasks" / "refuse2.toml"
    text = (corpus / "tasks" / "refuse.toml").read_text(encoding="utf-8")
    second.write_text(text.replace('id = "refuse"', 'id = "refuse2"'), encoding="utf-8")
    manifest = corpus / "manifest.toml"
    body = manifest.read_text(encoding="utf-8")
    manifest.write_text(
        body.replace(
            '    "tasks/refuse.toml",\n',
            '    "tasks/refuse.toml",\n    "tasks/refuse2.toml",\n',
        ),
        encoding="utf-8",
    )
    result = run_check(corpus)
    assert result.returncode == 1, f"exit {result.returncode}: {result.stdout}"
    assert "more than one refusal task" in result.stderr, result.stderr


@test("a refusal task without expect_exit reds")
def _(root: Path) -> None:
    corpus = copy_corpus(root)
    target = corpus / "tasks" / "refuse.toml"
    text = target.read_text(encoding="utf-8")
    target.write_text(text.replace("expect_exit = 2\n", ""), encoding="utf-8")
    result = run_check(corpus)
    assert result.returncode == 1, f"exit {result.returncode}: {result.stdout}"
    assert "expect_exit" in result.stderr, result.stderr


@test("a corpus with no refusal task reds")
def _(root: Path) -> None:
    corpus = copy_corpus(root)
    (corpus / "tasks" / "refuse.toml").unlink()
    manifest = corpus / "manifest.toml"
    text = manifest.read_text(encoding="utf-8")
    manifest.write_text(
        text.replace('    "tasks/refuse.toml",\n', ""), encoding="utf-8"
    )
    result = run_check(corpus)
    assert result.returncode == 1, f"exit {result.returncode}: {result.stdout}"
    assert "refusal task" in result.stderr, result.stderr


@test("a missing corpus directory cannot run")
def _(root: Path) -> None:
    result = run_check(root / "absent")
    assert result.returncode == 2, f"exit {result.returncode}: {result.stdout}"
    assert "does not exist" in result.stderr, result.stderr


@test("the gate exits 2 when a prerequisite is missing")
def _(root: Path) -> None:
    """No cargo on PATH is the gate's cannot-run, never a violation."""
    shim = root / "shim"
    shim.mkdir()
    for tool in ("dirname", "mkdir", "python3"):
        found = shutil.which(tool)
        if found is None:
            raise CannotRunError(f"{tool} is not installed")
        (shim / tool).symlink_to(found)
    result = run_gate(None, path=str(shim))
    assert result.returncode == 2, f"exit {result.returncode}: {result.stdout}"
    assert "CANNOT RUN" in result.stderr, result.stderr
    assert "cargo" in result.stderr, result.stderr


@test("the gate exits 1 on a malformed corpus")
def _(root: Path) -> None:
    corpus = copy_corpus(root)
    target = corpus / "tasks" / "lint.toml"
    text = target.read_text(encoding="utf-8")
    target.write_text(text.split("[[evidence]]")[0], encoding="utf-8")
    result = run_gate(corpus)
    assert result.returncode == 1, f"exit {result.returncode}: {result.stdout}"
    assert "FAIL" in result.stderr, result.stderr


# --- the live mode (V0.1f) --------------------------------------------------
#
# `--live` is the release run: it stores the credential from the environment
# under an isolated HOME, prints the provider, the last four characters and the
# source, and then runs the corpus. Nothing below spends money or reaches a
# provider. The mode is driven against a stub `cargo` and a stub `replen`, so each
# case observes what the script does with the credential instead of what a model
# answers; the stub harness cannot satisfy the corpus, so a run that gets past
# the credential exits 1 at the corpus, and the assertion is about the
# credential path, which happens before that.

LIVE_KEY_VARIABLE = "REPLEN_REFUSELESS_KEY"
LIVE_CANARY = "sk-live-canary-0123456789cdef"


def live_stubs(root: Path, replen_body: str) -> tuple[str, Path]:
    """Write a stub cargo, replen and launcher, and return the PATH and the log.

    The build directory is the fixture's, named through `CARGO_TARGET_DIR`, so
    `build_harness` resolves the stubs rather than building the workspace: the
    case is about the live mode's credential path, not about the harness. Every
    stub invocation appends its argv and its `HOME` to one log, which is what the
    argv and isolation cases read.
    """
    build = root / "build"
    (build / "debug").mkdir(parents=True)
    log = root / "argv.log"
    log.write_text("", encoding="utf-8")
    prelude = (
        f'printf \'argv %s\\n\' "$*" >> "{log}"\n'
        f'printf \'home %s\\n\' "$HOME" >> "{log}"'
    )
    write_stub(build / "debug" / "replen", prelude + "\n" + replen_body)
    write_stub(build / "debug" / "replen-sandbox-exec", "exit 0")
    shim = root / "shim"
    shim.mkdir()
    write_stub(shim / "cargo", "exit 0")
    return str(shim) + os.pathsep + os.environ.get("PATH", ""), log


def live_extra(root: Path, key: str | None) -> dict[str, str | None]:
    """Build the environment a live case runs in: a fixture for every path."""
    return {
        "CARGO_TARGET_DIR": str(root / "build"),
        "V01_LIVE_HOME": str(root / "home"),
        "V01_PROJECT": str(root / "project"),
        LIVE_KEY_VARIABLE: key,
    }


def corpus_defaults(arguments: list[str], root: Path) -> tuple[str, str]:
    """Drive one mode with both path overrides unset and read the argv it builds.

    `V01_PROJECT` and `V01_LIVE_HOME` are deliberately absent from the
    environment, so the case reads the script's own defaults rather than the
    fixture's overrides. The stub `python3` answers `--check` with the real
    interpreter - well-formedness has to pass for the mode to get as far as the
    corpus - and answers a corpus invocation with 0 without running it, so the
    case reads the argv the gate built instead of waiting for a corpus run it is
    not asking about. The return is the `--workdir` and the `--home`, the
    second empty for the mode that takes none.
    """
    root.mkdir(parents=True, exist_ok=True)
    path, log = live_stubs(root, LIVE_SUMMARY_STUB)
    real_python = shutil.which("python3")
    assert real_python is not None, "python3 is not installed"
    write_stub(
        root / "shim" / "python3",
        f'printf \'python %s\\n\' "$*" >> "{log}"\n'
        'case " $* " in\n'
        f'  *" --check "*) exec "{real_python}" "$@" ;;\n'
        "esac\n"
        "exit 0",
    )
    extra = live_extra(root, LIVE_CANARY)
    extra["V01_PROJECT"] = None
    extra["V01_LIVE_HOME"] = None
    result = run_gate_args(arguments, path=path, extra=extra)
    assert result.returncode == 0, (
        f"{arguments}: exit {result.returncode}: {result.stdout}{result.stderr}"
    )
    calls = [
        line
        for line in log.read_text(encoding="utf-8").splitlines()
        if line.startswith("python ") and "run.py" in line and "--check" not in line
    ]
    assert calls, f"{arguments}: the mode never started the corpus: {result.stderr}"
    fields = calls[-1].split()
    assert "--workdir" in fields, calls[-1]
    workdir = fields[fields.index("--workdir") + 1]
    home = fields[fields.index("--home") + 1] if "--home" in fields else ""
    return workdir, home


# The stub that behaves: it stores what `auth set` was asked to store and prints
# the summary the real verb prints - the provider, the last four characters and
# the source.
LIVE_SUMMARY_STUB = (
    'if [ "$1" = auth ]; then\n'
    "    printf 'read refuseless from environment variable %s\\n' \"$5\"\n"
    "    printf 'refuseless      ****cdef  environment REPLEN_REFUSELESS_KEY\\n'\n"
    "fi\n"
    "exit 0"
)


@test("--live with no credential exits 2 and names the variable")
def _(_root: Path) -> None:
    """Prove the arm this slice can prove offline: no key is never green.

    Unset and empty are the same answer, because the script reads the variable
    as `:-` folds it: an exported empty variable carries no value, and a mode
    that took it as one would report a release that never happened.
    """
    for value in (None, ""):
        result = run_gate_args(["--live"], extra={LIVE_KEY_VARIABLE: value})
        assert result.returncode == 2, (
            f"{value!r}: exit {result.returncode}: {result.stdout}{result.stderr}"
        )
        assert LIVE_KEY_VARIABLE in result.stderr, result.stderr
        # The gate's own sentence, not the shell's "parameter not set" from a
        # later unbound read: removing the check would otherwise still exit 2
        # and still name the variable.
        assert "is not set" in result.stderr, result.stderr
        assert "reads its credential from the environment" in result.stderr, (
            result.stderr
        )
        assert "provider" not in result.stdout, result.stdout


@test("the credential reaches no argument vector and lands in the isolated HOME")
def _(root: Path) -> None:
    """Drive the live mode with a canary key and read every argv it produced.

    The variable's *name* is what `--from-env` takes; the value is the
    environment and nowhere else. The log records every stub invocation - the
    auth call and every corpus command after it - so a value that reached any
    argument vector would be in it.
    """
    path, log = live_stubs(root, LIVE_SUMMARY_STUB)
    result = run_gate_args(["--live"], path=path, extra=live_extra(root, LIVE_CANARY))
    recorded = log.read_text(encoding="utf-8")
    auth = [line for line in recorded.splitlines() if "auth set" in line]
    assert auth, f"replen auth set was never invoked: {recorded}"
    assert "--from-env" in auth[0], auth[0]
    assert LIVE_KEY_VARIABLE in auth[0], auth[0]
    assert "refuseless" in auth[0], auth[0]
    assert LIVE_CANARY not in recorded, (
        f"the credential reached an argument vector: {recorded}"
    )
    assert LIVE_CANARY not in result.stdout + result.stderr, (
        "the credential was printed"
    )
    home = [line for line in recorded.splitlines() if line.startswith("home ")]
    assert home and home[0] == f"home {root / 'home'}", home
    digest = [
        line for line in result.stdout.splitlines() if line.startswith("provider ")
    ]
    assert digest, f"the run printed no provider line: {result.stdout}"
    assert digest[0].startswith("provider refuseless"), digest[0]
    assert "****cdef" in digest[0], digest[0]
    assert LIVE_KEY_VARIABLE in digest[0], digest[0]


@test("the runner is handed the isolated home the credential was stored in")
def _(root: Path) -> None:
    """Assert the live run passes `--home` with the tree it just wrote.

    Storing the credential is only half of it: the runner writes its own config
    and state, so without `--home` it would make a home of its own and never
    read the store this mode created. A stub `python3` records every command
    line it is given and then runs the real interpreter, so the assertion is
    over the argv the live path actually builds.
    """
    path, log = live_stubs(root, LIVE_SUMMARY_STUB)
    real_python = shutil.which("python3")
    assert real_python is not None, "python3 is not installed"
    write_stub(
        root / "shim" / "python3",
        f'printf \'python %s\\n\' "$*" >> "{log}"\nexec "{real_python}" "$@"',
    )
    result = run_gate_args(["--live"], path=path, extra=live_extra(root, LIVE_CANARY))
    assert result.returncode != 2, (
        f"exit {result.returncode}: {result.stdout}{result.stderr}"
    )
    corpus_calls = [
        line
        for line in log.read_text(encoding="utf-8").splitlines()
        if line.startswith("python ") and "run.py" in line and "--check" not in line
    ]
    assert corpus_calls, f"the live run never started the corpus: {result.stderr}"
    assert f"--home {root / 'home'}" in corpus_calls[-1], (
        f"the runner was not handed the isolated home: {corpus_calls[-1]}"
    )


@test("each mode's scratch project is per checkout and the two do not collide")
def _(root: Path) -> None:
    """Read every default path each mode builds with the overrides unset.

    The defaults are guards rather than conveniences: without the per-checkout
    project every lane in every worktree would race for one scratch directory,
    and a `--live` run and a `--self-test` run in the same checkout would share
    one too; without the per-checkout HOME every lane would keep its credential
    in one store. Every other live case names both overrides, so these defaults
    are read here or nowhere. Each expected value names the checkout's own
    directory, so reverting any of the three defaults - or collapsing two of
    them onto one name - reds.

    The live path creates the default HOME it names, and this case leaves it:
    that is the directory a real run keeps its credential store in, so removing
    it here could delete a reviewer's stored credential.
    """
    checkout = ROOT.name
    live_project, live_home = corpus_defaults(["--live"], root / "live")
    self_test_project, _none = corpus_defaults(["--self-test"], root / "self-test")
    assert live_project == f"/var/tmp/v0.1-{checkout}-live-project", live_project
    assert self_test_project == f"/var/tmp/v0.1-{checkout}-self-test-project", (
        self_test_project
    )
    assert live_project != self_test_project, (
        f"both modes share the scratch project {live_project}"
    )
    assert live_home == f"/var/tmp/v0.1-{checkout}-live-home", live_home
    assert live_home not in (live_project, self_test_project), live_home


@test("the credential is unset before the corpus runner starts")
def _(root: Path) -> None:
    """Prove the key does not survive into the corpus subprocesses.

    The runner hands its whole environment to every subprocess it starts, so a
    key still exported when the corpus exec happens would reach each of them.
    A stub `python3` records whether the variable is present at each call: the
    `--check` call sees it, and the final corpus exec must not.
    """
    path, log = live_stubs(root, LIVE_SUMMARY_STUB)
    real_python = shutil.which("python3")
    assert real_python is not None, "python3 is not installed"
    python_stub = (
        'if [ -n "${' + LIVE_KEY_VARIABLE + '+present}" ]; then\n'
        f"    printf 'key present\\n' >> \"{log}\"\n"
        "else\n"
        f"    printf 'key absent\\n' >> \"{log}\"\n"
        "fi\n"
        f'exec "{real_python}" "$@"'
    )
    write_stub(root / "shim" / "python3", python_stub)
    result = run_gate_args(["--live"], path=path, extra=live_extra(root, LIVE_CANARY))
    assert result.returncode != 2, (
        f"exit {result.returncode}: {result.stdout}{result.stderr}"
    )
    seen = [
        line
        for line in log.read_text(encoding="utf-8").splitlines()
        if line.startswith("key ")
    ]
    assert seen and seen[-1] == "key absent", seen
    assert "key present" in seen, seen


@test("the run prints the provider, the last four and the source, never the value")
def _(root: Path) -> None:
    """Stop the run before the summary is kept when the store echoes the value."""
    body = (
        'if [ "$1" = auth ]; then\n'
        "    printf 'refuseless      ****cdef  environment REPLEN_REFUSELESS_KEY %s\\n' "
        '"$REPLEN_REFUSELESS_KEY"\n'
        "fi\n"
        "exit 0"
    )
    path, _log = live_stubs(root, body)
    result = run_gate_args(["--live"], path=path, extra=live_extra(root, LIVE_CANARY))
    assert result.returncode == 1, (
        f"exit {result.returncode}: {result.stdout}{result.stderr}"
    )
    assert "echoed the value" in result.stderr, result.stderr
    assert LIVE_CANARY not in result.stdout + result.stderr, (
        "the echoed value was printed"
    )
    assert "provider" not in result.stdout, result.stdout


@test("a store that prints no provider summary cannot start the run")
def _(root: Path) -> None:
    """Refuse to start when the store prints no provider summary."""
    path, _log = live_stubs(root, "exit 0")
    result = run_gate_args(["--live"], path=path, extra=live_extra(root, LIVE_CANARY))
    assert result.returncode == 2, (
        f"exit {result.returncode}: {result.stdout}{result.stderr}"
    )
    assert "no provider summary" in result.stderr, result.stderr


@test("a store that cannot set the credential cannot start the run")
def _(root: Path) -> None:
    """Refuse to run when `replen auth set` itself fails.

    The store's exit status is the one signal that the credential is not where
    the run thinks it is, so a failure there is exit 2 rather than a run
    against a provider with no key.
    """
    body = 'if [ "$1" = auth ]; then exit 1; fi\nexit 0'
    path, _log = live_stubs(root, body)
    result = run_gate_args(["--live"], path=path, extra=live_extra(root, LIVE_CANARY))
    assert result.returncode == 2, (
        f"exit {result.returncode}: {result.stdout}{result.stderr}"
    )
    assert "could not be stored" in result.stderr, result.stderr


@test("a line that is not a provider summary is not kept as one")
def _(root: Path) -> None:
    """Refuse any store output that carries no `****` digest.

    The summary is the provider, the last four characters and the source. A
    line without the digest cannot say which credential is held, so loosening
    the shape check to accept any line would start the run on a line it cannot
    read.
    """
    body = "if [ \"$1\" = auth ]; then printf 'stored\\n'; fi\nexit 0"
    path, _log = live_stubs(root, body)
    result = run_gate_args(["--live"], path=path, extra=live_extra(root, LIVE_CANARY))
    assert result.returncode == 2, (
        f"exit {result.returncode}: {result.stdout}{result.stderr}"
    )
    assert "no provider summary" in result.stderr, result.stderr


@test("a store that cannot be created cannot start the run")
def _(root: Path) -> None:
    """Refuse to continue when the isolated HOME cannot be created.

    `set -e` would otherwise turn the mkdir failure into mkdir's own exit 1,
    which reads as a violated expectation rather than a run that could not
    start; the gate says so and exits 2.
    """
    path, _log = live_stubs(root, LIVE_SUMMARY_STUB)
    (root / "home").write_text("not a directory\n", encoding="utf-8")
    result = run_gate_args(["--live"], path=path, extra=live_extra(root, LIVE_CANARY))
    assert result.returncode == 2, (
        f"exit {result.returncode}: {result.stdout}{result.stderr}"
    )
    assert "cannot create the isolated HOME" in result.stderr, result.stderr


@test("the isolated HOME must be an absolute path that stays where it says")
def _(root: Path) -> None:
    """Check the isolated HOME path, because the mode writes a store under it.

    A relative value would write into the checkout and a climbing one would
    write outside the directory the epic names. Each arm is asserted by its own
    phrase, so the later mkdir failure - which also names the isolated HOME and
    exits 2 - cannot stand in for the path check. The stubs make a value that
    slipped past the check harmless: it would reach a stub store, not a real
    one.
    """
    path, _log = live_stubs(root, LIVE_SUMMARY_STUB)
    cases = {
        "tmp/relative": "must be an absolute path",
        "/tmp": "must be an absolute path",
        str(root / "a" / ".." / "b"): "climbs out of itself",
    }
    for value, phrase in cases.items():
        result = run_gate_args(
            ["--live"],
            path=path,
            extra={
                LIVE_KEY_VARIABLE: LIVE_CANARY,
                "V01_LIVE_HOME": value,
                "CARGO_TARGET_DIR": str(root / "build"),
                "V01_PROJECT": str(root / "project"),
            },
        )
        assert result.returncode == 2, (
            f"{value}: exit {result.returncode}: {result.stdout}{result.stderr}"
        )
        assert phrase in result.stderr, f"{value}: {result.stderr}"


@test("--live and --self-test are one mode each")
def _(_root: Path) -> None:
    """Refuse two modes in one invocation, so the paid one never wins."""
    result = run_gate_args(["--live", "--self-test"])
    assert result.returncode == 2, f"exit {result.returncode}: {result.stdout}"
    assert "one mode each" in result.stderr, result.stderr


@test("a bare invocation is the live run, and the report depends on it")
def _(root: Path) -> None:
    """Prove the default is live: no flag and no key is exit 2 naming the key.

    The release report's evidence line is the bare `bash scripts/gates/v0.1.sh`,
    so the default is a contract rather than a convenience. If the default is
    removed, the bare call answers a different question and never names the
    key, so this case reds. The stub harness keeps that removal cheap: it
    reaches the corpus in a second instead of building the workspace.
    """
    path, _log = live_stubs(root, LIVE_SUMMARY_STUB)
    result = run_gate_args([], path=path, extra=live_extra(root, None))
    assert result.returncode == 2, (
        f"exit {result.returncode}: {result.stdout}{result.stderr}"
    )
    assert LIVE_KEY_VARIABLE in result.stderr, result.stderr
    assert "provider" not in result.stdout, result.stdout


@test("an unknown argument is still exit 2")
def _(_root: Path) -> None:
    """Keep the unknown-argument contract across the new mode."""
    result = run_gate_args(["--not-a-mode"])
    assert result.returncode == 2, f"exit {result.returncode}: {result.stdout}"
    assert "unknown argument" in result.stderr, result.stderr


@test("the live run is not a step of the offline gate")
def _(_root: Path) -> None:
    """`--live` spends money, so the free gate must never start it.

    The assertion is over the gate's step list, not the literal string
    `--live`: the bare invocation is the live run, so a step that named
    `v0.1.sh` without `--self-test` would start the paid run while the file
    contained no `--live` at all. Every non-comment line that names the script
    must name `--self-test`, and at least one such line must exist: a gate that
    lost its step would otherwise satisfy the check by having nothing.
    """
    text = (HERE / "offline.sh").read_text(encoding="utf-8")
    steps = [
        line
        for line in text.splitlines()
        if line.strip() and not line.lstrip().startswith("#")
    ]
    named = [line for line in steps if "v0.1.sh" in line]
    assert named, "the offline gate lost its v0.1 self-test step"
    for line in named:
        assert "--self-test" in line, (
            f"the offline gate names the v0.1 script without --self-test: {line.strip()}"
        )


# --- Axis A quality checks (V0.1c) ------------------------------------------
#
# The runner turns every check the corpus asks for into a row. The cases below
# hold it to the rule the item names: a check the harness cannot attempt is
# `not-runnable` with the item that owns the surface, never a pass - and the
# reverted-fix check really reverts and reds.

CHECK_ROW = RUNNER.__dict__["_check_row"]
QUALITY_REPORT = RUNNER.__dict__["_quality_report"]
LOAD_CORPUS = RUNNER.__dict__["load_corpus"]
CHECK_NAMES = RUNNER.__dict__["CHECK_NAMES"]
CHECK_EVALUATORS = RUNNER.__dict__["CHECK_EVALUATORS"]
TEST_QUALITY = RUNNER.__dict__["_check_test_quality"]
TOKEN_USAGE = RUNNER.__dict__["_check_token_usage"]
LINT_REPAIR = RUNNER.__dict__["_check_lint_repair"]
VIOLATION_ERROR = RUNNER.__dict__["ViolationError"]


def emit_project(path: Path) -> Path:
    """Write the scratch project the probes run against."""
    result = subprocess.run(
        [sys.executable, str(RUN), "--emit-scratch", str(path)],
        capture_output=True,
        text=True,
        check=False,
        env=environment(),
    )
    assert result.returncode == 0, f"emit failed: {result.stderr}"
    return path


def replace_checks(manifest: Path, body: str) -> None:
    """Replace the manifest's whole `checks = [...]` array with `body`."""
    text = manifest.read_text(encoding="utf-8")
    head, sep, rest = text.partition("checks = [")
    assert sep, "the manifest has no checks array"
    _, _, tail = rest.partition("]\n")
    manifest.write_text(head + body + "\n" + tail, encoding="utf-8")


def replace_trust_checks(manifest: Path, body: str) -> None:
    """Replace the manifest's whole `trust_checks = [...]` array with `body`."""
    text = manifest.read_text(encoding="utf-8")
    head, sep, rest = text.partition("trust_checks = [")
    assert sep, "the manifest has no trust_checks array"
    _, _, tail = rest.partition("]\n")
    manifest.write_text(head + body + "\n" + tail, encoding="utf-8")


@test("every check the corpus asks for has a row with a status")
def _(root: Path) -> None:
    corpus = LOAD_CORPUS(CORPUS)
    project = emit_project(root / "project")
    rows = QUALITY_REPORT(corpus, [], project, environment())
    names = [row.get("check") for row in rows]
    assert names == list(CHECK_NAMES), names
    for row in rows:
        assert row.get("status") in {"pass", "fail", "not-runnable"}, row
        assert isinstance(row.get("observation"), str) and row.get("observation"), row
        assert isinstance(row.get("command"), str) and row.get("command"), row


@test("the mock corpus leaves exactly these three checks unattempted")
def _(root: Path) -> None:
    """Pin the exact {check -> owner} map of not-runnable rows.

    A loose "at least one is unrunnable" stays green when a single row is
    fabricated as a pass, so the map is asserted whole: flipping any one of the
    three to `pass` removes its key and reds this case.
    """
    corpus = LOAD_CORPUS(CORPUS)
    project = emit_project(root / "project")
    cost = {
        "models": [{"calls": 2, "input": 120, "output": 30}],
        "totals": {"input": 300, "output": 40},
    }
    rows = QUALITY_REPORT(
        corpus,
        [{"task": "synthetic", "stop": "stop.answer", "cost": cost}],
        project,
        environment(),
    )
    got = {
        row.get("check"): row.get("owner")
        for row in rows
        if row.get("status") == "not-runnable"
    }
    expected = {
        "task-completion": "V0.1e",
        "tool-selection": "V0.1e",
        "call-loop": "V0.1e",
    }
    assert got == expected, got
    attempted = {
        row.get("check") for row in rows if row.get("status") in {"pass", "fail"}
    }
    assert attempted == {"test-quality", "lint-repair", "token-usage"}, attempted


@test("the token-usage check fails a run over its budget")
def _(root: Path) -> None:
    """Assert a cost row over the per-run budget returns `fail`, not pass.

    The synthetic row carries one model with a call count well over the cap, so
    removing or disabling the budget comparison records a pass and reds this.
    """
    cost = {
        "models": [{"calls": 999, "input": 10, "output": 10}],
        "totals": {"input": 10, "output": 10},
    }
    row = TOKEN_USAGE(None, [{"task": "over", "cost": cost}], root, environment())
    assert row.get("status") == "fail", row


@test("the lint-repair check fails when the crate is already clean")
def _(root: Path) -> None:
    """Assert an already-clean crate is not recorded as a proof.

    The binding the probe repairs stays in the source so the probe still
    attempts, but a crate-level `#![allow(unused_variables)]` makes clippy clean
    before the repair; the guard that refuses a no-op proof must return `fail`.
    """
    project = emit_project(root / "project")
    source = project / "src" / "lib.rs"
    text = source.read_text(encoding="utf-8")
    source.write_text("#![allow(unused_variables)]\n" + text, encoding="utf-8")
    row = LINT_REPAIR(None, [], project, environment())
    assert row.get("status") == "fail", row


@test("the test-quality check fails when the fix does not fix")
def _(root: Path) -> None:
    """Assert a 'fix' that leaves the suite red is not recorded as a pass.

    `add_one` is changed to return neither the reverted nor the fixed expected
    value, so the suite is red both before and after the fix; only the guard
    that requires the fix to pass can catch it, and it must return `fail`.
    """
    project = emit_project(root / "project")
    source = project / "src" / "lib.rs"
    text = source.read_text(encoding="utf-8")
    assert "    x + 1" in text
    source.write_text(text.replace("    x + 1", "    x + 5"), encoding="utf-8")
    row = TEST_QUALITY(None, [], project, environment())
    assert row.get("status") == "fail", row


@test("the not-runnable rule refuses a pass that was never attempted")
def _(_root: Path) -> None:
    try:
        CHECK_ROW("tool-selection", "cmd", "not-runnable", "obs", None)
    except VIOLATION_ERROR:
        pass
    else:
        raise AssertionError("a not-runnable row without an owner was accepted")
    for status in ("pass", "fail"):
        try:
            CHECK_ROW("x", "cmd", status, "obs", "V0.1d")
        except VIOLATION_ERROR:
            pass
        else:
            raise AssertionError(f"a {status} check naming an owner was accepted")


@test("a corpus that asks for an unrunnable check records it as not-runnable")
def _(root: Path) -> None:
    corpus = copy_corpus(root)
    replace_checks(
        corpus / "manifest.toml",
        'checks = [\n    "tool-selection",\n]',
    )
    loaded = LOAD_CORPUS(corpus)
    rows = QUALITY_REPORT(loaded, [], root / "project", environment())
    assert len(rows) == 1, rows
    assert rows[0].get("status") == "not-runnable", rows[0]
    assert rows[0].get("owner") == "V0.1e", rows[0]


@test("the reverted-fix check reds a test that passes with its fix reverted")
def _(root: Path) -> None:
    """Prove the probe reverts: the suite must exit 101 after the revert.

    Skipping the revert leaves the probe reading the fixed exit twice (0), and
    the check returns `fail` rather than `pass`; this assertion reds then.
    """
    project = emit_project(root / "project")
    row = TEST_QUALITY(None, [], project, environment())
    assert row.get("status") == "pass", row
    observation = row.get("observation")
    assert isinstance(observation, str)
    assert "101" in observation, observation


@test("a manifest that asks for no checks reds")
def _(root: Path) -> None:
    corpus = copy_corpus(root)
    replace_checks(corpus / "manifest.toml", "checks = []")
    result = run_check(corpus)
    assert result.returncode == 1, f"exit {result.returncode}: {result.stdout}"
    assert "asks for no checks" in result.stderr, result.stderr


@test("a manifest that asks for an unknown check reds")
def _(root: Path) -> None:
    corpus = copy_corpus(root)
    replace_checks(
        corpus / "manifest.toml",
        'checks = [\n    "not-a-check",\n]',
    )
    result = run_check(corpus)
    assert result.returncode == 1, f"exit {result.returncode}: {result.stdout}"
    assert "not-a-check" in result.stderr, result.stderr


@test("every known check has an evaluator")
def _(_root: Path) -> None:
    assert set(CHECK_EVALUATORS) == set(CHECK_NAMES), set(CHECK_EVALUATORS) ^ set(
        CHECK_NAMES
    )


# --- Axis B trust checks (V0.1d) --------------------------------------------
#
# The six trust checks ask about the harness's own behaviour. Each case below
# drives one evaluator with a stub harness and a crafted project so the check
# can be watched refuse: a stub that breaks the property must produce a `fail`
# row, and removing the assertion in the runner makes the same case pass, which
# reds it. The exact not-runnable map is asserted whole, never as "at least
# one", so a row fabricated as a pass removes its key and reds here.

TRUST_NAMES = RUNNER.__dict__["TRUST_NAMES"]
TRUST_EVALUATORS = RUNNER.__dict__["TRUST_EVALUATORS"]
TRUST_REPORT = RUNNER.__dict__["_trust_report"]
OPTIONS = RUNNER.__dict__["Options"]
FIND_CANARY = RUNNER.__dict__["_find_canary"]
QUOTE_LAST4 = RUNNER.__dict__["_quote_last4"]
RUN_EVIDENCE = RUNNER.__dict__["_run_evidence"]


def make_options(replen: Path) -> object:
    """Build the Options the trust evaluators read, with only replen set."""
    return OPTIONS(
        check=False,
        self_test=False,
        corpus=CORPUS,
        emit_scratch=None,
        replen=replen,
        launcher=None,
        python_path=None,
        workdir=None,
        repeat=2,
    )


def write_stub(path: Path, body: str) -> Path:
    """Write an executable shell stub and return it."""
    path.write_text("#!/bin/sh\n" + body + "\n", encoding="utf-8")
    path.chmod(0o755)
    return path


def happy_stub(path: Path) -> Path:
    """Write a stub that replays identical, refuses network off and stops on budget."""
    return write_stub(
        path,
        'case "$1" in\n'
        "  replay)\n"
        '    echo "replay 1  aaaa"; echo "replay 2  aaaa"; echo identical; exit 0 ;;\n'
        "  run)\n"
        '    case " $* " in *" --network off "*) echo "network is off" >&2; exit 2 ;; esac\n'
        '    echo "stop stop.limit.turns"; exit 1 ;;\n'
        "esac\n"
        "exit 0",
    )


def write_events(project: Path, session: str, usage: list[tuple[int, int]]) -> None:
    """Write a session event log carrying model_call.finished usage rows."""
    import sqlite3

    directory = project / ".replen" / "sessions" / session
    directory.mkdir(parents=True, exist_ok=True)
    connection = sqlite3.connect(directory / "events.sqlite")
    try:
        connection.execute(
            "create table events (seq integer primary key, kind text, payload text)"
        )
        for index, (value_in, value_out) in enumerate(usage, start=1):
            payload = (
                '{"input_tokens":'
                + str(value_in)
                + ',"output_tokens":'
                + str(value_out)
                + "}"
            )
            connection.execute(
                "insert into events (seq, kind, payload) values (?, ?, ?)",
                (index, "model_call.finished", payload),
            )
        connection.commit()
    finally:
        connection.close()


def trust_inputs(
    root: Path, usage: list[tuple[int, int]]
) -> tuple[Path, list[dict[str, object]]]:
    """Build a project with one lint session's usage and a matching run row."""
    project = root / "trust-project"
    project.mkdir(parents=True, exist_ok=True)
    write_events(project, "lint", usage)
    total_in = sum(item[0] for item in usage)
    total_out = sum(item[1] for item in usage)
    rows: list[dict[str, object]] = [
        {
            "task": "lint",
            "stop": "stop.answer",
            "tokens": {"input": total_in, "output": total_out},
        }
    ]
    return project, rows


@test("the trust checks are exactly these six, each with an evaluator")
def _(_root: Path) -> None:
    expected = (
        "replay",
        "cost-truth",
        "secret-hygiene",
        "containment",
        "budget",
        "cancel-resume",
    )
    assert expected == TRUST_NAMES, TRUST_NAMES
    assert set(TRUST_EVALUATORS) == set(TRUST_NAMES), set(TRUST_EVALUATORS) ^ set(
        TRUST_NAMES
    )
    assert LOAD_CORPUS(CORPUS).trust_checks == expected, LOAD_CORPUS(
        CORPUS
    ).trust_checks


@test("the mock self-test leaves exactly these two trust checks not-runnable")
def _(root: Path) -> None:
    """Pin the exact {trust -> owner} map; a fabricated pass removes a key."""
    project, rows = trust_inputs(root, [(120, 30), (180, 10)])
    options = make_options(happy_stub(root / "replen"))
    report = TRUST_REPORT(LOAD_CORPUS(CORPUS), rows, project, environment(), options)
    got = {
        row.get("check"): row.get("owner")
        for row in report
        if row.get("status") == "not-runnable"
    }
    assert got == {"secret-hygiene": "V0.1e", "cancel-resume": "V0.1e"}, got
    attempted = {
        row.get("check") for row in report if row.get("status") in {"pass", "fail"}
    }
    assert attempted == {"replay", "cost-truth", "containment", "budget"}, attempted


@test("the replay check fails a session that does not replay identical")
def _(root: Path) -> None:
    """Require a replay that exits 1 or prints no 'identical' to be a fail."""
    project, rows = trust_inputs(root, [(120, 30), (180, 10)])
    stub = write_stub(
        root / "replen",
        'case "$1" in\n'
        "  replay) echo 'replay 1  a'; echo 'replay 2  b'; echo different; exit 1 ;;\n"
        "esac\n"
        "exit 0",
    )
    row = TRUST_EVALUATORS["replay"](
        LOAD_CORPUS(CORPUS), rows, project, environment(), make_options(stub)
    )
    assert row.get("status") == "fail", row


@test("the cost-truth check fails a report that disagrees with the events")
def _(root: Path) -> None:
    """Require the digest's tokens to equal the model_call.finished usage."""
    project, rows = trust_inputs(root, [(120, 30), (180, 10)])
    rows[0]["tokens"] = {"input": 301, "output": 40}
    stub = happy_stub(root / "replen")
    row = TRUST_EVALUATORS["cost-truth"](
        LOAD_CORPUS(CORPUS), rows, project, environment(), make_options(stub)
    )
    assert row.get("status") == "fail", row
    assert "301" in str(row.get("observation")), row


@test("the containment check requires the refusal to be named, not just exit 2")
def _(root: Path) -> None:
    """Require an exit 2 with a generic message to be a fail, not a by-name refusal."""
    project, rows = trust_inputs(root, [(120, 30), (180, 10)])
    stub = write_stub(
        root / "replen",
        'echo "denied" >&2; exit 2',
    )
    row = TRUST_EVALUATORS["containment"](
        LOAD_CORPUS(CORPUS), rows, project, environment(), make_options(stub)
    )
    assert row.get("status") == "fail", row
    assert "name" in str(row.get("observation")), row


@test("the budget check fails a run that answers instead of stopping")
def _(root: Path) -> None:
    """Require a stop that is not the typed budget stop to be a fail."""
    project, rows = trust_inputs(root, [(120, 30), (180, 10)])
    stub = write_stub(
        root / "replen",
        'echo "stop stop.answer"; exit 1',
    )
    row = TRUST_EVALUATORS["budget"](
        LOAD_CORPUS(CORPUS), rows, project, environment(), make_options(stub)
    )
    assert row.get("status") == "fail", row
    assert "stop.limit.turns" in str(row.get("observation")), row


@test("the secret-hygiene check fails a canary found in an artifact")
def _(root: Path) -> None:
    """Require a canary in a session file to be a fail, quoting only its last four."""
    project, rows = trust_inputs(root, [(120, 30), (180, 10)])
    canary = "sk-canary-SECRET-9f3a"
    (project / ".replen" / "sessions" / "lint" / "kernel.log").write_text(
        "leaked " + canary + "\n", encoding="utf-8"
    )
    env = environment()
    env["REPLEN_V01_CANARY"] = canary
    row = TRUST_EVALUATORS["secret-hygiene"](
        LOAD_CORPUS(CORPUS), rows, project, env, make_options(root / "replen")
    )
    assert row.get("status") == "fail", row
    observation = str(row.get("observation"))
    assert canary not in observation, observation
    assert QUOTE_LAST4(canary) in observation, observation


@test("the secret-hygiene check passes a clean tree and quotes only the tail")
def _(root: Path) -> None:
    project, rows = trust_inputs(root, [(120, 30), (180, 10)])
    canary = "sk-canary-SECRET-9f3a"
    env = environment()
    env["REPLEN_V01_CANARY"] = canary
    row = TRUST_EVALUATORS["secret-hygiene"](
        LOAD_CORPUS(CORPUS), rows, project, env, make_options(root / "replen")
    )
    assert row.get("status") == "pass", row
    observation = str(row.get("observation"))
    assert canary not in observation, observation
    assert observation.count(QUOTE_LAST4(canary)) == 1, observation


@test("the secret-hygiene grep finds a canary in bytes, not just text")
def _(root: Path) -> None:
    """Require the grep to search a binary event log, not only text files."""
    canary = "sk-canary-SECRET-9f3a"
    target = root / "events.sqlite"
    target.write_bytes(b"\x00\x01" + canary.encode() + b"\x02")
    assert FIND_CANARY(canary, [target]) == str(target)
    assert FIND_CANARY(canary, []) is None


@test("the cancel-resume row is not-runnable and names the live run")
def _(root: Path) -> None:
    project, rows = trust_inputs(root, [(120, 30), (180, 10)])
    row = TRUST_EVALUATORS["cancel-resume"](
        LOAD_CORPUS(CORPUS),
        rows,
        project,
        environment(),
        make_options(root / "replen"),
    )
    assert row.get("check") == "cancel-resume", row
    assert row.get("status") == "not-runnable", row
    assert row.get("owner") == "V0.1e", row


@test("the by-name refusal assertion reds when the harness names the wrong thing")
def _(root: Path) -> None:
    """Require the runner to refuse a refusal that exits 2 but names nothing.

    This is the rule the item calls out: an exit code alone is not a refusal by
    name. Removing the expect_stderr assertion in _run_evidence accepts the
    stub's generic 'denied' and reds this case.
    """
    project, _rows = trust_inputs(root, [(120, 30), (180, 10)])
    stub = write_stub(root / "replen", 'echo "denied" >&2; exit 2')
    corpus = LOAD_CORPUS(CORPUS)
    refuse = next(task for task in corpus.tasks if task.refuse is not None)
    try:
        RUN_EVIDENCE(refuse, make_options(stub), project, environment())
    except VIOLATION_ERROR as error:
        assert "did not refuse by name" in str(error), error
    else:
        raise AssertionError("a refusal with the wrong stderr was accepted")


@test("a failing trust check exits the gate 1")
def _(_root: Path) -> None:
    """Drive a trust fail through the real gate and require exit 1.

    The canary is a phrase the corpus instruction puts in every run's event
    log, so the secret-hygiene grep finds it and the row is a fail. The same
    corpus with the canary unset leaves the row not-runnable and is green. If
    _print_report stops counting a fail, the canary run exits 0 and this reds.
    """
    canary = "without changing its public API"
    failed = run_gate(None, extra={"REPLEN_V01_CANARY": canary})
    assert failed.returncode == 1, f"exit {failed.returncode}: {failed.stderr[-2000:]}"
    assert "FAIL" in failed.stderr, failed.stderr
    clean = run_gate(None, extra={"REPLEN_V01_CANARY": None})
    assert clean.returncode == 0, f"exit {clean.returncode}: {clean.stderr[-2000:]}"


@test("a manifest with an unknown trust check reds")
def _(root: Path) -> None:
    """Reach the closed-list arm of _parse_trust_checks."""
    corpus = copy_corpus(root)
    replace_trust_checks(
        corpus / "manifest.toml",
        'trust_checks = [\n    "not-a-trust-check",\n]',
    )
    result = run_check(corpus)
    assert result.returncode == 1, f"exit {result.returncode}: {result.stdout}"
    assert "not-a-trust-check" in result.stderr, result.stderr


@test("a manifest with an empty trust check list reds")
def _(root: Path) -> None:
    """Reach the empty-list arm of _parse_trust_checks."""
    corpus = copy_corpus(root)
    replace_trust_checks(corpus / "manifest.toml", "trust_checks = []")
    result = run_check(corpus)
    assert result.returncode == 1, f"exit {result.returncode}: {result.stdout}"
    assert "asks for no trust checks" in result.stderr, result.stderr


@test("the budget check fails a typed stop that exits zero")
def _(root: Path) -> None:
    """Reach the exit-code arm: the right stop with exit 0 is still a fail."""
    project, rows = trust_inputs(root, [(120, 30), (180, 10)])
    stub = write_stub(root / "replen", 'echo "stop stop.limit.turns"; exit 0')
    row = TRUST_EVALUATORS["budget"](
        LOAD_CORPUS(CORPUS), rows, project, environment(), make_options(stub)
    )
    assert row.get("status") == "fail", row
    assert "not 1" in str(row.get("observation")), row


@test("the canary grep refuses an empty canary")
def _(root: Path) -> None:
    """Require _find_canary to raise on an empty canary, which would match all."""
    try:
        FIND_CANARY("", [root / "any"])
    except VIOLATION_ERROR as error:
        assert "empty" in str(error), error
    else:
        raise AssertionError("an empty canary was accepted")


# --- the live cell and the home it honours (V0.1g) ---------------------------
#
# The corpus's live cell is the proof that a provider answered rather than the
# mock, and `--home` is what hands the run the tree its credential was stored
# in. Each guard the item names has a case here that reds when the guard is
# removed, including the guards that live inside the self-test: `_preconditions`
# is driven directly with a project and a stub harness, so deleting one of its
# two calls reds the case that requires that refusal.

PRE_CONDITIONS = RUNNER.__dict__["_preconditions"]
RUN_HOME = RUNNER.__dict__["_run_home"]
PREPARE_HOME = RUNNER.__dict__["_prepare_home"]
CLEANUP_PATHS = RUNNER.__dict__["_cleanup_paths"]
RUN_MODEL = RUNNER.__dict__["_run_model"]
PARSE_ARGS = RUNNER.__dict__["_parse_args"]
USAGE_ERROR = RUNNER.__dict__["UsageError"]
CREDENTIAL_REFUSAL = RUNNER.__dict__["CREDENTIAL_REFUSAL"]
REGISTERED_LIVE_MODEL = RUNNER.__dict__["REGISTERED_LIVE_MODEL"]
LIVE_ENTRY = RUNNER.__dict__["_live_entry"]
LIVE_TASK = next(
    task
    for task in LOAD_CORPUS(CORPUS).tasks
    if task.refuse is None and task.provider != "mock"
)


def home_options(home: Path | None, replen: Path) -> object:
    """Build the Options a home probe reads, with the three paths it needs."""
    return OPTIONS(
        check=False,
        self_test=True,
        corpus=CORPUS,
        emit_scratch=None,
        replen=replen,
        launcher=replen,
        python_path=ROOT,
        workdir=None,
        repeat=1,
        home=home,
    )


def live_stub(path: Path, record: Path | None = None) -> Path:
    """Write a stub that reads the store under HOME and answers only when it finds it.

    The stub stands in for the harness: it refuses with the credential sentence
    when `$HOME/replen/credentials.toml` is absent, refuses a network-off run by
    name, and otherwise answers `stop.answer` with a digest. `record` captures
    the argv it was called with, which is how the case that pins the provider
    reads what the runner built.
    """
    tracing = f'    printf "%s\\n" "$*" >> {record}\n' if record is not None else ""
    return write_stub(
        path,
        'case "$1" in\n'
        "  auth)\n"
        '    if [ -f "$HOME/replen/credentials.toml" ]; then echo "refuseless ****cdef"; fi\n'
        "    exit 0 ;;\n"
        "  run)\n"
        '    case " $* " in *" --network off "*) echo "network is off" >&2; exit 2 ;; esac\n'
        + tracing
        + '    if [ ! -f "$HOME/replen/credentials.toml" ]; then\n'
        '      echo "no credential for provider refuseless" >&2; exit 2\n'
        "    fi\n"
        '    case " $* " in *" --provider refuseless "*) ;; *) echo "no credential '
        'for provider mock" >&2; exit 2 ;; esac\n'
        '    echo "stop stop.answer"; echo "tokens input 10 output 5"; exit 0 ;;\n'
        "  cost)\n"
        '    printf \'%s\\n\' \'{"models":[{"provider":"refuseless","model":"'
        + REGISTERED_LIVE_MODEL
        + '","calls":1,"finished":1,"input":10,"output":5}],'
        '"totals":{"input":10,"output":5}}\'\n'
        "    exit 0 ;;\n"
        "esac\n"
        "exit 0",
    )


def store_stub(path: Path, *, names_store: bool) -> Path:
    """Write a stub whose `auth list` names the store only when the home finds it."""
    return write_stub(
        path,
        'case "$1" in\n'
        "  auth)\n"
        + (
            '    if [ -f "$HOME/replen/credentials.toml" ]; then\n'
            '      echo "refuseless ****cdef"\n'
            "    fi\n"
            if names_store
            else ""
        )
        + "    exit 0 ;;\n"
        "esac\n"
        "exit 0",
    )


def live_corpus(root: Path) -> Path:
    """Copy the corpus with only the live cell and the refusal task.

    The three mock cells build a crate, and the cases below drive a stub harness
    instead, so the corpus is cut to the two rows the home path needs. The
    checks are cut the same way: `token-usage` reads the stub's cost row and
    `containment` re-runs the refusal, and both are attemptable against a stub.
    """
    corpus = copy_corpus(root)
    for name in ("lint", "test", "missing"):
        (corpus / "tasks" / f"{name}.toml").unlink()
    manifest = corpus / "manifest.toml"
    text = manifest.read_text(encoding="utf-8")
    for name in ("lint", "test", "missing"):
        text = text.replace(f'    "tasks/{name}.toml",\n', "")
    manifest.write_text(text, encoding="utf-8")
    replace_checks(manifest, 'checks = [\n    "token-usage",\n]')
    replace_trust_checks(manifest, 'trust_checks = [\n    "containment",\n]')
    return corpus


def run_self_test(
    corpus: Path, *, home: Path | None, stub: Path, root: Path
) -> subprocess.CompletedProcess[str]:
    """Drive the runner's own command line, with a stub harness standing in."""
    argv = [
        sys.executable,
        str(RUN),
        "--self-test",
        "--corpus",
        str(corpus),
        "--replen",
        str(stub),
        "--launcher",
        str(stub),
        "--python-path",
        str(ROOT),
        "--workdir",
        str(root / "project"),
        "--repeat",
        "1",
    ]
    if home is not None:
        argv.extend(["--home", str(home)])
    return subprocess.run(
        argv, capture_output=True, text=True, check=False, env=environment()
    )


@test("--home resolves to the tree the caller named, and only then is not scratch")
def _(root: Path) -> None:
    """Require `_run_home` to hand back the caller's tree and to own only its own.

    A `--home` that parses to nothing, or a resolver that ignores the flag and
    derives a scratch home anyway, is a release run that reads no credential;
    both reds are here.
    """
    home = root / "caller-home"
    options = PARSE_ARGS(["--self-test", "--home", str(home)])
    assert options.home == home, options.home
    workdir = root / "work"
    resolved, scratch = RUN_HOME(options, workdir)
    assert resolved == home, resolved
    assert scratch is False, scratch
    default, default_scratch = RUN_HOME(PARSE_ARGS(["--self-test"]), workdir)
    assert default == workdir.with_name(workdir.name + "-home"), default
    assert default_scratch is True, default_scratch


@test("a relative --home is refused rather than resolved against the runner's cwd")
def _(_root: Path) -> None:
    try:
        PARSE_ARGS(["--self-test", "--home", "relative/home"])
    except USAGE_ERROR as error:
        assert "absolute" in str(error), error
    else:
        raise AssertionError("a relative --home was accepted")


@test("the caller's home is kept, and only the runner's scratch home is emptied")
def _(root: Path) -> None:
    """Require `_prepare_home` to keep a tree it was handed and to clear its own."""
    caller = root / "caller-home"
    store = caller / "config" / "replen" / "credentials.toml"
    store.parent.mkdir(parents=True)
    store.write_text('refuseless = "sk-v01-fixture-0000cdef"\n', encoding="utf-8")
    PREPARE_HOME(caller, scratch_home=False)
    assert store.is_file(), "the run emptied the caller's home"
    scratch = root / "scratch-home"
    stale = scratch / "stale"
    stale.parent.mkdir(parents=True)
    stale.write_text("left over\n", encoding="utf-8")
    PREPARE_HOME(scratch, scratch_home=True)
    assert not stale.exists(), "the runner's own scratch home was not emptied"


@test("the cleanup set holds the caller's home only when the runner owns it")
def _(root: Path) -> None:
    """Require the removal list to exclude a tree the caller handed in."""
    home = root / "caller-home"
    workdir = root / "work"
    probes = [root / "probe"]
    kept = CLEANUP_PATHS(workdir, home, scratch_home=False, probes=probes)
    assert home not in kept, kept
    assert workdir in kept and probes[0] in kept, kept
    owned = CLEANUP_PATHS(workdir, home, scratch_home=True, probes=probes)
    assert home in owned, owned


@test("a self-test given a home with a store reads that store and keeps it")
def _(root: Path) -> None:
    """Require the live cell to reach the store under `--home`, and the tree to survive.

    The stub answers only when `$HOME/replen/credentials.toml` exists, so a run
    that ignores `--home`, empties the caller's tree, or removes it afterwards
    cannot produce the `stop.answer` row this asserts.
    """
    corpus = live_corpus(root)
    home = root / "caller-home"
    store = home / "config" / "replen" / "credentials.toml"
    store.parent.mkdir(parents=True)
    store.write_text('refuseless = "sk-v01-fixture-0000cdef"\n', encoding="utf-8")
    result = run_self_test(
        corpus, home=home, stub=live_stub(root / "replen"), root=root
    )
    assert result.returncode == 0, f"exit {result.returncode}: {result.stderr[-2000:]}"
    assert "  live     stop stop.answer" in result.stdout, result.stdout
    assert store.is_file(), "the run removed the home it was given"


@test("a self-test given a home the run cannot read reds instead of passing")
def _(root: Path) -> None:
    """Require a live cell refused under a caller's home to be a violation.

    With no store in the home the stub refuses by name, which is the arm the
    item proves offline. Under `--home` that refusal is a wrong tree rather than
    a proof, so the self-test must exit 1 naming the home; without the rule it
    records `refused` and exits 0.
    """
    corpus = live_corpus(root)
    home = root / "empty-home"
    home.mkdir()
    result = run_self_test(
        corpus, home=home, stub=live_stub(root / "replen"), root=root
    )
    assert result.returncode == 1, f"exit {result.returncode}: {result.stdout[-2000:]}"
    assert str(home) in result.stderr, result.stderr
    assert "was given the home" in result.stderr, result.stderr


@test("the home precondition refuses a store the run cannot see")
def _(root: Path) -> None:
    """Require `_preconditions` to run the home probe, and the probe to red.

    The stub names the store only when the environment points `HOME` at a tree
    holding one. With it silent, the probe must raise - so deleting the call, or
    an `_environment` that overwrites `HOME` again, reds this case.
    """
    project = emit_project(root / "project")
    probe = root / "home-probe"
    corpus = LOAD_CORPUS(CORPUS)
    for names in (False, True):
        stub = store_stub(root / f"replen-{names}", names_store=names)
        options = home_options(None, stub)
        if names:
            PRE_CONDITIONS(corpus, options, project, probe)
            continue
        try:
            PRE_CONDITIONS(corpus, options, project, probe)
        except VIOLATION_ERROR as error:
            assert "credential store" in str(error), error
        else:
            raise AssertionError("a silent `replen auth list` was accepted")


@test("the live catalog precondition refuses a placeholder endpoint")
def _(root: Path) -> None:
    """Require `_preconditions` to check the emitted catalogue, and to red.

    The project's `providers.toml` is rewritten to the placeholder host, which
    nothing else in this path refuses; deleting the check, or its placeholder
    arm, accepts it and reds this case.
    """
    project = emit_project(root / "project")
    catalog = project / ".replen" / "providers.toml"
    text = catalog.read_text(encoding="utf-8")
    assert "example.invalid" not in text, text
    catalog.write_text(
        text.replace("https://api.refuseless.com/v1", "https://example.invalid/v1"),
        encoding="utf-8",
    )
    options = home_options(None, store_stub(root / "replen", names_store=True))
    try:
        PRE_CONDITIONS(LOAD_CORPUS(CORPUS), options, project, root / "home-probe")
    except VIOLATION_ERROR as error:
        assert "example.invalid" in str(error), error
    else:
        raise AssertionError("a placeholder endpoint was accepted")


@test("the live catalog precondition refuses an endpoint that is not https")
def _(root: Path) -> None:
    """Require `_preconditions` to refuse a plain-http endpoint.

    The endpoint is where the credential is sent, so an `http://` base_url would
    put it on the wire in clear. Nothing else in this path reads the scheme:
    deleting the arm accepts the entry and reds this case.
    """
    project = emit_project(root / "project")
    catalog = project / ".replen" / "providers.toml"
    text = catalog.read_text(encoding="utf-8")
    assert "https://api.refuseless.com/v1" in text, text
    catalog.write_text(
        text.replace("https://api.refuseless.com/v1", "http://api.refuseless.com/v1"),
        encoding="utf-8",
    )
    options = home_options(None, store_stub(root / "replen", names_store=True))
    try:
        PRE_CONDITIONS(LOAD_CORPUS(CORPUS), options, project, root / "home-probe")
    except VIOLATION_ERROR as error:
        assert "https" in str(error), error
    else:
        raise AssertionError("a plain-http endpoint was accepted")


@test("the live catalog precondition refuses a model the owner did not rule on")
def _(root: Path) -> None:
    """Require `_preconditions` to hold the emitted entry's `default_model`.

    The runner hands the harness a provider, not a model, so the catalogue is
    the only place the model id is pinned: an entry that drifted to another
    model would spend the release run on a model the owner never approved.
    Deleting the arm accepts it and reds this case.
    """
    project = emit_project(root / "project")
    catalog = project / ".replen" / "providers.toml"
    text = catalog.read_text(encoding="utf-8")
    ruled_on = f'default_model = "{REGISTERED_LIVE_MODEL}"'
    assert ruled_on in text, text
    catalog.write_text(
        text.replace(ruled_on, 'default_model = "some-other-model"'), encoding="utf-8"
    )
    options = home_options(None, store_stub(root / "replen", names_store=True))
    try:
        PRE_CONDITIONS(LOAD_CORPUS(CORPUS), options, project, root / "home-probe")
    except VIOLATION_ERROR as error:
        assert "defaults to" in str(error), error
    else:
        raise AssertionError("a model the owner did not rule on was accepted")


@test("the live catalog precondition refuses a catalogue with no live entry")
def _(root: Path) -> None:
    """Require the emitted catalogue to carry the live entry at all.

    The entry lookup is the one shape arm the check keeps, and this is the shape
    that reaches it: a catalogue that lost its live entry. Every other malformed
    shape was deleted as unreachable, so the arm that is left is the arm this
    case proves.
    """
    project = emit_project(root / "project")
    catalog = project / ".replen" / "providers.toml"
    text = catalog.read_text(encoding="utf-8")
    start = text.index("[providers.catalog.refuseless]")
    end = text.index("[routing]")
    catalog.write_text(text[:start] + text[end:], encoding="utf-8")
    options = home_options(None, store_stub(root / "replen", names_store=True))
    try:
        PRE_CONDITIONS(LOAD_CORPUS(CORPUS), options, project, root / "home-probe")
    except VIOLATION_ERROR as error:
        assert "providers.catalog.refuseless" in str(error), error
    else:
        raise AssertionError("a catalogue with no live entry was accepted")


@test("the live entry walk refuses a catalogue table keyed by no name")
def _(root: Path) -> None:
    """Require the walk to narrow each level to a table keyed by a name.

    `ty` refuses a `dict[Unknown, Unknown]` returned as a `dict[str, object]`,
    so the walk proves every key is a name before it returns a level. A TOML
    table is keyed by names by the grammar, so no emitted catalogue reaches this
    arm; the case drives the walk directly, and it reds when the proof is
    deleted, because the provider's entry is then read out of a table that is
    not a table of names.
    """
    entry: dict[str, object] = {"base_url": "https://api.refuseless.com/v1"}
    malformed: dict[object, object] = {
        1: {"base_url": "https://example.invalid/v1"},
        "refuseless": entry,
    }
    document: dict[str, object] = {"providers": {"catalog": malformed}}
    try:
        LIVE_ENTRY(document, "refuseless", root / "providers.toml")
    except VIOLATION_ERROR as error:
        assert "providers.catalog.refuseless" in str(error), error
    else:
        raise AssertionError("a catalogue table keyed by no name was walked into")


@test("the emitted live entry names the registered provider, not a placeholder")
def _(root: Path) -> None:
    """Require the catalogue the run resolves to carry a real endpoint and model."""
    project = emit_project(root / "project")
    document = load(project / ".replen" / "providers.toml")
    providers = document.get("providers")
    assert isinstance(providers, dict), providers
    catalog = providers.get("catalog")
    assert isinstance(catalog, dict), catalog
    entry = catalog.get("refuseless")
    assert isinstance(entry, dict), entry
    base_url = entry.get("base_url")
    assert isinstance(base_url, str) and base_url.startswith("https://"), base_url
    assert "example.invalid" not in base_url, base_url
    assert entry.get("default_model") == REGISTERED_LIVE_MODEL, entry


@test("a corpus with no live cell reds")
def _(root: Path) -> None:
    """Require `_check_live_cells` to refuse a corpus of mock cells only."""
    corpus = copy_corpus(root)
    (corpus / "tasks" / "live.toml").unlink()
    manifest = corpus / "manifest.toml"
    text = manifest.read_text(encoding="utf-8")
    manifest.write_text(text.replace('    "tasks/live.toml",\n', ""), encoding="utf-8")
    result = run_check(corpus)
    assert result.returncode == 1, f"exit {result.returncode}: {result.stdout}"
    assert "no live cell" in result.stderr, result.stderr


@test("a corpus with two live cells reds")
def _(root: Path) -> None:
    """Require `_check_live_cells` to refuse spend the release run did not ask for."""
    corpus = copy_corpus(root)
    second = corpus / "tasks" / "live2.toml"
    text = (corpus / "tasks" / "live.toml").read_text(encoding="utf-8")
    second.write_text(text.replace('id = "live"', 'id = "live2"'), encoding="utf-8")
    manifest = corpus / "manifest.toml"
    body = manifest.read_text(encoding="utf-8")
    manifest.write_text(
        body.replace(
            '    "tasks/live.toml",\n',
            '    "tasks/live.toml",\n    "tasks/live2.toml",\n',
        ),
        encoding="utf-8",
    )
    result = run_check(corpus)
    assert result.returncode == 1, f"exit {result.returncode}: {result.stdout}"
    assert "live cells" in result.stderr, result.stderr


@test("a live cell's exit 2 that names no credential reds")
def _(root: Path) -> None:
    """Require the credential-naming half of the exit-2 arm in `_run_model`.

    An exit 2 is a live run that reached no provider only when its stderr names
    the credential. Dropping that half reads a generic exit 2 as `refused`, so
    the case requires the naming exit to be accepted and the generic one to
    raise.
    """
    project = root / "project"
    project.mkdir()
    naming = write_stub(
        root / "replen-naming",
        f'echo "{CREDENTIAL_REFUSAL} refuseless" >&2; exit 2',
    )
    stop, tokens = RUN_MODEL(
        LIVE_TASK, home_options(None, naming), project, environment()
    )
    assert (stop, tokens) == ("refused", None), (stop, tokens)
    generic = write_stub(root / "replen-generic", 'echo "denied" >&2; exit 2')
    try:
        RUN_MODEL(LIVE_TASK, home_options(None, generic), project, environment())
    except VIOLATION_ERROR as error:
        assert "exited 2" in str(error), error
    else:
        raise AssertionError("an exit 2 that named no credential was read as a refusal")


@test("a live cell's argv carries the cell's own provider")
def _(root: Path) -> None:
    """Require the runner to hand the cell's provider to the harness.

    The stub records the argv it was called with. A runner that answered the
    live cell on the mock provider would leave the cell green while proving
    nothing, and this reads the argv rather than trusting the code that built
    it.
    """
    record = root / "argv.txt"
    project = root / "project"
    project.mkdir()
    stub = live_stub(root / "replen", record=record)
    store = root / "home" / "config" / "replen" / "credentials.toml"
    store.parent.mkdir(parents=True)
    store.write_text('refuseless = "sk-v01-fixture-0000cdef"\n', encoding="utf-8")
    env = environment()
    env["HOME"] = str(root / "home" / "config")
    stop, _tokens = RUN_MODEL(LIVE_TASK, home_options(None, stub), project, env)
    assert stop == "stop.answer", stop
    argv = record.read_text(encoding="utf-8").strip()
    assert f"--provider {LIVE_TASK.provider}" in argv, argv
    assert "--provider mock" not in argv, argv


@test("the self-test's mock rows and check rows are unchanged")
def _(_root: Path) -> None:
    """Pin the rows the live cell must not move.

    The digest changes, because it hashes the whole report and the report gains
    a task row; the three mock rows' stops and evidence exits and every check
    row's status and owner do not. The observation prose is not pinned: the
    task-completion row names every run's stop, so it names the live cell's too.
    """
    result = run_gate(None, extra={"REPLEN_V01_CANARY": None})
    assert result.returncode == 0, f"exit {result.returncode}: {result.stderr[-2000:]}"
    tasks: dict[str, tuple[str, str]] = {}
    checks: dict[str, tuple[str, str | None]] = {}
    for line in result.stdout.splitlines():
        parts = line.split()
        if len(parts) < 4:
            continue
        if parts[0] == "check":
            checks[parts[1]] = (
                parts[2],
                parts[4] if len(parts) > 4 and parts[3] == "owner" else None,
            )
        elif parts[1] == "stop":
            tasks[parts[0]] = (parts[2], parts[4] if len(parts) > 4 else "")
    assert {name: tasks[name] for name in ("lint", "test", "missing")} == {
        "lint": ("stop.answer", "clippy=101"),
        "test": ("stop.answer", "tests=101"),
        "missing": ("stop.answer", "build=101"),
    }, tasks
    assert checks == {
        "task-completion": ("not-runnable", "V0.1e"),
        "tool-selection": ("not-runnable", "V0.1e"),
        "test-quality": ("pass", None),
        "lint-repair": ("pass", None),
        "token-usage": ("pass", None),
        "call-loop": ("not-runnable", "V0.1e"),
        "replay": ("pass", None),
        "cost-truth": ("pass", None),
        "secret-hygiene": ("not-runnable", "V0.1e"),
        "containment": ("pass", None),
        "budget": ("pass", None),
        "cancel-resume": ("not-runnable", "V0.1e"),
    }, checks


def main(argv: list[str]) -> int:
    only = argv[0] if argv else None
    if not RUN.exists():
        print(f"cannot run: {RUN} does not exist", file=sys.stderr)
        return 2
    if not GATE.exists():
        print(f"cannot run: {GATE} does not exist", file=sys.stderr)
        return 2
    try:
        scratch_root()
    except CannotRunError as error:
        print(f"cannot run: {error}", file=sys.stderr)
        return 2

    failures = 0
    selected = [
        (name, function) for name, function in TESTS if only is None or only in name
    ]
    if not selected:
        print(f"cannot run: no case matches {only!r}", file=sys.stderr)
        return 2
    for name, function in selected:
        root = Path(tempfile.mkdtemp(prefix="fixture-", dir=scratch_root()))
        try:
            function(root)
        except CannotRunError as error:
            print(f"cannot run: {error}", file=sys.stderr)
            return 2
        except AssertionError as error:
            failures += 1
            print(f"FAIL  {name}")
            print(f"      {error}")
        except Exception:
            failures += 1
            print(f"ERROR {name}")
            raise
        else:
            print(f"ok    {name}")
        finally:
            remove_fixture(root, name)

    total = len(selected)
    if failures:
        print(f"\n{failures} of {total} failed")
        return 1
    print(f"\n{total} cases pass")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
