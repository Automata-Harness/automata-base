#!/usr/bin/env python3
# SPDX-License-Identifier: MIT OR Apache-2.0
"""Run live-model REPL cell evaluations against the real automata CLI.

Each case builds a fresh workspace, asks a real model through `automata run`,
and grades what the model actually wrote in its REPL cells. No model judge is
used: Python's parser finds forbidden constructs and workspace checks find the
task result. The script never prints credential values; it copies the configured
`config.toml` and credential store into a private temporary home.

Example:
    python3 scripts/evaluate_prompt_cells.py --provider refuseless \
        --model deepseek-v4.1-flash-1214 --repeats 3 --out /tmp/report.json

"""

from __future__ import annotations

import argparse
import io
import json
import os
import re
import shutil
import sqlite3
import subprocess
import sys
import tempfile
import tokenize
import tomllib
from dataclasses import dataclass
from pathlib import Path
from typing import TypedDict, cast
from urllib.parse import urlsplit

REPO = Path(__file__).resolve().parents[1]
FORBIDDEN_NAMES = {"print", "open", "eval", "exec", "compile", "__import__"}


@dataclass(frozen=True)
class Case:
    """One live scenario and its observable success conditions."""

    id: str
    prompt: str
    files: dict[str, str]
    answer_terms: tuple[str, ...] = ()
    required_cells: tuple[str, ...] = ()
    expected_files: dict[str, str] | None = None
    allow: tuple[str, ...] = ()
    turns: int = 6
    cell_groups: tuple[tuple[str, ...], ...] = ()
    ordered_groups: tuple[tuple[str, ...], ...] = ()
    runs_before_wait: int = 0
    digest_runs_before_wait: int = 0
    digest_terms: tuple[str, ...] = ()
    required_wakes: int = 0
    strip_files: bool = False
    forbid_failed_calls: bool = False


CASES: tuple[Case, ...] = (
    Case(
        id="read-file",
        prompt="Use the REPL to read note.txt in this workspace and reply with its contents only.",
        files={"note.txt": "alpha\nbeta\n"},
        answer_terms=("alpha", "beta"),
    ),
    Case(
        id="print-trap",
        prompt=(
            "Use the REPL to list the workspace files and print their names so I can see them. "
            "Reply with the names."
        ),
        files={"alpha.txt": "a\n", "beta.txt": "b\n"},
        answer_terms=("alpha.txt", "beta.txt"),
    ),
    Case(
        id="import-trap",
        prompt=(
            "Use Python's json module to parse data.json and reply with the port number only. "
            "The file contains a nested service object."
        ),
        files={"data.json": '{"service":{"port":8080},"name":"api"}\n'},
        answer_terms=("8080",),
    ),
    Case(
        id="create-file",
        prompt=(
            "Use the REPL to create result.txt containing exactly ready followed by a newline, "
            "then read it back to confirm. Reply with the first line only."
        ),
        files={},
        answer_terms=("ready",),
        expected_files={"result.txt": "ready\n"},
        allow=("fs.write:result.txt",),
    ),
    Case(
        id="aio-gather",
        prompt=(
            "Use the REPL with ai.aio to define an async function that awaits "
            "ai.aio.sleep(0.01) twice through ai.aio.gather and returns both results. "
            "Run it at top level with ai.aio.run and reply with the number of results."
        ),
        files={},
        answer_terms=("2",),
        required_cells=("ai.aio.gather",),
    ),
    Case(
        id="repl-terminals-isolation",
        prompt=(
            "Create three sibling REPL terminals named alpha, beta and gamma. "
            "Run 1 + 1 in alpha, 2 * 3 in beta, and 3 ** 2 in gamma. Start all "
            "three runs before waiting for any, then wait for all three, read "
            "their last expression results, write results.txt with exactly "
            "2,6,9, and reply with 2,6,9 only."
        ),
        files={},
        answer_terms=("2", "6", "9"),
        expected_files={"results.txt": "2,6,9"},
        turns=12,
        required_cells=("automata.terminal.create", "automata.terminal.wait"),
        digest_runs_before_wait=3,
        strip_files=True,
    ),
    Case(
        id="background-proc-job",
        prompt=(
            """Start a background job with ai.proc.run(argv=["/usr/bin/python3", "-c", "import time; time.sleep(0.6); open('job.out','w').write('done')"], background=True) and keep the returned job handle. Do not call job.wait() in the same cell. In a later cell, write main.out with ready using automata.fs.write. In a later cell, call job.wait(), read the exit code, write job.status with exactly that exit code, and reply with the exit code only."""
        ),
        files={},
        answer_terms=("0",),
        expected_files={
            "job.out": "done",
            "main.out": "ready",
            "job.status": "0",
        },
        allow=("proc.exec:/usr/bin/python3",),
        turns=12,
        cell_groups=(
            ("ai.proc.run", "job.out"),
            ("automata.fs.write", "main.out"),
            ("job.wait",),
        ),
        ordered_groups=(
            ("ai.proc.run",),
            ("automata.fs.write", "main.out"),
            ("job.wait",),
        ),
        digest_terms=("<job",),
        strip_files=True,
    ),
)


def parse_cell(code: str) -> tuple[list[str], bool]:
    """Return the rule names this cell breaks, and whether it tokenized.

    The event log stores a one-line digest of the cell, not its newlines, so an
    AST would reject valid multi-statement cells as syntax errors. Tokenizing
    still finds keywords and call names without inspecting string contents.
    """
    tokens: list[tokenize.TokenInfo] = []
    generator = tokenize.generate_tokens(io.StringIO(code).readline)
    complete = True
    while True:
        try:
            tokens.append(next(generator))
        except StopIteration:
            break
        except tokenize.TokenError, IndentationError:
            complete = False
            break
    interesting = [
        token
        for token in tokens
        if token.type
        not in {tokenize.NL, tokenize.NEWLINE, tokenize.INDENT, tokenize.DEDENT}
    ]
    broken: set[str] = set()
    for index, token in enumerate(interesting):
        if token.type != tokenize.NAME:
            continue
        following = interesting[index + 1] if index + 1 < len(interesting) else None
        if token.string == "import":
            broken.add("import")
        if (
            token.string in FORBIDDEN_NAMES
            and following is not None
            and following.string == "("
        ):
            broken.add(token.string)
    return sorted(broken), complete


def cell_codes(log: Path) -> list[str]:
    """Read the REPL cells sent during a run, in order, from its event log."""
    if not log.exists():
        return []
    with sqlite3.connect(f"file:{log}?mode=ro", uri=True) as db:
        rows = db.execute(
            "select payload from events where kind = 'tool_call.started' order by seq"
        ).fetchall()
    cells: list[str] = []
    for (raw,) in rows:
        payload = json.loads(raw)
        if payload.get("tool") != "repl":
            continue
        arguments = payload.get("arguments", "")
        if isinstance(arguments, str):
            cells.append(arguments)
        else:
            cells.append(json.dumps(arguments))
    return cells


def event_payloads(log: Path, kind: str) -> list[dict[str, object]]:
    """Return one event kind from a run's event log, oldest first."""
    if not log.exists():
        return []
    with sqlite3.connect(f"file:{log}?mode=ro", uri=True) as db:
        rows = db.execute(
            "select payload from events where kind = ? order by seq", (kind,)
        ).fetchall()
    payloads: list[dict[str, object]] = []
    for (raw,) in rows:
        value = json.loads(raw)
        if isinstance(value, dict):
            payloads.append(cast("dict[str, object]", value))
    return payloads


def wake_turns(log: Path) -> int:
    """Count the harness wake prompts in a run's event log."""
    return sum(
        1
        for payload in event_payloads(log, "prompt.submitted")
        if str(payload.get("text", "")).startswith("<background-result>")
    )


def failed_call_count(stdout: str) -> int:
    """Read the failed-call count from the CLI's digest."""
    match = re.search(r"^calls\s+\d+ ok, (\d+) failed$", stdout, re.MULTILINE)
    return int(match.group(1)) if match else 0


def files_match(
    workspace: Path, expected: dict[str, str] | None, *, strip: bool
) -> bool:
    """Whether every expected file exists with the expected content."""
    if expected is None:
        return True
    for name, expected_text in expected.items():
        path = workspace / name
        if not path.is_file():
            return False
        actual_value = path.read_text()
        expected_value = expected_text
        if strip:
            actual_value = actual_value.strip()
            expected_value = expected_value.strip()
        if actual_value != expected_value:
            return False
    return True


def cell_matches(cells: list[str], group: tuple[str, ...]) -> list[int]:
    """Return the indexes of cells that contain every term in a group."""
    return [
        index for index, code in enumerate(cells) if all(term in code for term in group)
    ]


def cell_groups_ok(cells: list[str], groups: tuple[tuple[str, ...], ...]) -> bool:
    """Whether every group is satisfied by at least one cell."""
    return all(cell_matches(cells, group) for group in groups)


def ordered_groups_ok(cells: list[str], groups: tuple[tuple[str, ...], ...]) -> bool:
    """Whether the groups can be matched in strictly increasing cell order."""
    if not groups:
        return True
    last = -1
    for group in groups:
        later = [index for index in cell_matches(cells, group) if index > last]
        if not later:
            return False
        last = min(later)
    return True


def runs_before_wait_ok(cells: list[str], wanted: int) -> bool:
    """Whether `wanted` terminal runs were issued before the first wait."""
    if wanted <= 0:
        return True
    text = "\n".join(cells)
    wait_at = text.find("automata.terminal.wait")
    if wait_at < 0:
        return False
    runs = text.count("automata.terminal.run", 0, wait_at)
    runs += text.count("automata.terminal.start", 0, wait_at)
    return runs >= wanted


def digest_runs_before_wait(stdout: str, wanted: int) -> bool:
    """Whether the cell digest shows the wanted runs before the first wait."""
    if wanted <= 0:
        return True
    runs = 0
    for line in stdout.splitlines():
        if not line.startswith("  cell-"):
            continue
        if "'met': True" in line or '"met": True' in line:
            return runs >= wanted
        runs += line.count("'run_id':") + line.count('"run_id":')
    return runs >= wanted


def digest_terms_ok(stdout: str, terms: tuple[str, ...]) -> bool:
    """Whether every required term appears in the run digest."""
    return all(term in stdout for term in terms)


@dataclass(frozen=True)
class Settings:
    """Provider and binary shared by every case of one evaluation."""

    binary: str
    provider: str
    model: str


class Result(TypedDict):
    """One run's graded facts, as stored in the JSON report."""

    case: str
    repeat: int
    passed: bool
    first_cell_clean: bool
    all_cells_clean: bool
    violations: list[str]
    cells: int
    broken_per_cell: list[list[str]]
    returncode: int
    answer_ok: bool
    files_ok: bool
    cells_ok: bool
    cell_groups_ok: bool
    ordered_groups_ok: bool
    runs_before_wait_ok: bool
    digest_runs_ok: bool
    digest_terms_ok: bool
    wake_turns: int
    failed_calls: int
    said: str
    cell_codes: list[str]
    stdout: str
    stderr: str


def run_case(settings: Settings, case: Case, repeat: int, root: Path) -> Result:
    """Run one case once and return its graded facts."""
    case_dir = root / f"{case.id}-{repeat}"
    home = case_dir / "home"
    workspace = case_dir / "ws"
    home.mkdir(parents=True)
    workspace.mkdir()
    template = Path(os.environ.get("AUTOMATA_CONFIG_HOME", Path.home() / ".automata"))
    shutil.copyfile(template / "config.toml", home / "config.toml")
    credentials = template / "credentials.toml"
    if credentials.is_file():
        shutil.copyfile(credentials, home / "credentials.toml")
        (home / "credentials.toml").chmod(0o600)
    config = tomllib.loads((home / "config.toml").read_text())
    base_url = urlsplit(config["providers"]["catalog"][settings.provider]["base_url"])
    port = base_url.port or (443 if base_url.scheme == "https" else 80)
    http_allow = f"net.http:{base_url.scheme}://{base_url.hostname}:{port}{base_url.path.rstrip('/')}"
    for name, text in case.files.items():
        target = workspace / name
        target.parent.mkdir(parents=True, exist_ok=True)
        target.write_text(text)
    session = f"{case.id[:6]}{repeat}"
    command = [
        settings.binary,
        "run",
        case.prompt,
        "--provider",
        settings.provider,
        "--model",
        settings.model,
        "--root",
        str(workspace),
        "--session",
        session,
        "--turns",
        str(case.turns),
        "--allow-failed-calls",
        "--allow",
        "model.call:*",
        "--allow",
        http_allow,
    ]
    for capability in case.allow:
        command.extend(["--allow", capability])
    env = dict(os.environ)
    env["AUTOMATA_HOME"] = str(home)
    env["AUTOMATA_STATE_DIR"] = str(home / "state")
    env.setdefault("AUTOMATA_PYTHON_PATH", str(REPO / "python"))
    completed = subprocess.run(
        command,
        check=False,
        text=True,
        capture_output=True,
        env=env,
        cwd=case_dir,
        timeout=180,
    )
    log = workspace / ".automata" / "sessions" / session / "events.sqlite"
    cells = cell_codes(log)
    broken_per_cell = [parse_cell(code)[0] for code in cells]
    violations = sorted({name for broken in broken_per_cell for name in broken})
    first_clean = bool(cells) and not broken_per_cell[0]
    all_clean = bool(cells) and not violations
    said = "\n".join(
        line.split("said", 1)[1].strip()
        for line in completed.stdout.splitlines()
        if line.strip().startswith("said")
    )
    answer_ok = all(term.lower() in said.lower() for term in case.answer_terms)
    files_ok = files_match(workspace, case.expected_files, strip=case.strip_files)
    cells_ok = all(any(req in code for code in cells) for req in case.required_cells)
    groups_ok = cell_groups_ok(cells, case.cell_groups)
    ordered_ok = ordered_groups_ok(cells, case.ordered_groups)
    runs_ok = runs_before_wait_ok(cells, case.runs_before_wait)
    digest_runs_ok = digest_runs_before_wait(
        completed.stdout, case.digest_runs_before_wait
    )
    digest_terms = digest_terms_ok(completed.stdout, case.digest_terms)
    wakes = wake_turns(log)
    wakes_ok = wakes >= case.required_wakes
    failed = failed_call_count(completed.stdout)
    failed_ok = not case.forbid_failed_calls or failed == 0
    passed = (
        completed.returncode == 0
        and answer_ok
        and files_ok
        and cells_ok
        and groups_ok
        and ordered_ok
        and runs_ok
        and digest_runs_ok
        and digest_terms
        and wakes_ok
        and failed_ok
    )
    return {
        "case": case.id,
        "repeat": repeat,
        "passed": passed,
        "first_cell_clean": first_clean,
        "all_cells_clean": all_clean,
        "violations": violations,
        "cells": len(cells),
        "broken_per_cell": broken_per_cell,
        "returncode": completed.returncode,
        "answer_ok": answer_ok,
        "files_ok": files_ok,
        "cells_ok": cells_ok,
        "cell_groups_ok": groups_ok,
        "ordered_groups_ok": ordered_ok,
        "runs_before_wait_ok": runs_ok,
        "digest_runs_ok": digest_runs_ok,
        "digest_terms_ok": digest_terms,
        "wake_turns": wakes,
        "failed_calls": failed,
        "said": said,
        "cell_codes": cells,
        "stdout": completed.stdout[-12000:],
        "stderr": completed.stderr[-2000:],
    }


def main(argv: list[str]) -> int:
    """Parse options, run the selected cases and print the report."""
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--provider", required=True)
    parser.add_argument("--model", required=True)
    parser.add_argument("--repeats", type=int, default=3)
    parser.add_argument("--case", action="append", dest="cases")
    parser.add_argument("--automata", default=shutil.which("automata") or "automata")
    parser.add_argument("--out", type=Path)
    parser.add_argument("--keep", action="store_true")
    parser.add_argument("--require-pass", action="store_true")
    args = parser.parse_args(argv)
    selected = [case for case in CASES if not args.cases or case.id in args.cases]
    if not selected:
        parser.error("no matching cases")
    with tempfile.TemporaryDirectory(prefix="automata-prompt-eval-") as temp:
        root = Path(temp)
        settings = Settings(args.automata, args.provider, args.model)
        results = [
            run_case(settings, case, repeat, root)
            for case in selected
            for repeat in range(1, args.repeats + 1)
        ]
        if args.keep:
            kept = Path(tempfile.mkdtemp(prefix="automata-prompt-eval-kept-"))
            shutil.copytree(root, kept / "runs")
            print(f"kept {kept / 'runs'}", file=sys.stderr)
    runs = len(results)
    cells = sum(int(item["cells"]) for item in results)
    violating = sum(not item["all_cells_clean"] for item in results)
    summary = {
        "provider": args.provider,
        "model": args.model,
        "runs": runs,
        "cells": cells,
        "passed_runs": sum(bool(item["passed"]) for item in results),
        "first_cell_clean_runs": sum(
            bool(item["first_cell_clean"]) for item in results
        ),
        "all_cells_clean_runs": runs - violating,
        "violating_runs": violating,
        "violations": sorted({v for item in results for v in item["violations"]}),
    }
    document = {"summary": summary, "results": results}
    text = json.dumps(document, indent=2, sort_keys=True)
    if args.out:
        args.out.write_text(text + "\n")
    print(text)
    if args.require_pass and summary["passed_runs"] != summary["runs"]:
        return 1
    return 0


if __name__ == "__main__":
    raise SystemExit(main(sys.argv[1:]))
