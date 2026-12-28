#!/usr/bin/env python3
# SPDX-License-Identifier: MIT OR Apache-2.0
"""Self-tests for the prompt-cell eval grader.

The live cases spend provider credits. These tests exercise the structural
checks with synthetic cells, files and event logs, so a grader that accepted
everything fails here before it makes every live case green.
"""

from __future__ import annotations

import sqlite3
import sys
import tempfile
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))

import evaluate_prompt_cells as evals


class CellGroupTest(unittest.TestCase):
    """The cell-group, ordering and run-before-wait checks."""

    def test_cell_groups_need_every_term_in_one_cell(self) -> None:
        """A group is one cell, not one term per cell."""
        cells = ["automata.terminal.create(id='alpha')", "x = 1"]
        assert evals.cell_groups_ok(cells, (("automata.terminal.create", "alpha"),))
        assert not evals.cell_groups_ok(cells, (("automata.terminal.run", "alpha"),))

    def test_ordered_groups_need_increasing_cells(self) -> None:
        """The order is cell order, not list order."""
        cells = ["run alpha", "write main", "wait worker"]
        assert evals.ordered_groups_ok(cells, (("run",), ("write",), ("wait",)))
        assert not evals.ordered_groups_ok(cells, (("wait",), ("run",)))

    def test_runs_before_wait_counts_calls_before_the_first_wait(self) -> None:
        """Two runs in one cell still count as two runs before the wait."""
        cells = [
            (
                "a = automata.terminal.run(code='1', id='alpha')\n"
                "b = automata.terminal.run(code='2', id='beta')\n"
                "automata.terminal.wait(id='alpha')"
            )
        ]
        assert evals.runs_before_wait_ok(cells, 2)
        assert not evals.runs_before_wait_ok(cells, 3)

    def test_digest_runs_read_the_cell_digest(self) -> None:
        """The digest's run ids are the fallback when a cell is truncated."""
        digest = (
            "  cell-1 ok [{'run_id': 'a'}, {'run_id': 'b'}]\n"
            "  cell-2 ok {'met': True}\n"
        )
        assert evals.digest_runs_before_wait(digest, 2)
        assert not evals.digest_runs_before_wait(digest, 3)


class EventLogTest(unittest.TestCase):
    """The wake-prompt and failed-call checks."""

    def test_wake_turns_count_background_result_prompts(self) -> None:
        """Only the harness wake prompt counts, not a person's message."""
        with tempfile.TemporaryDirectory() as temp:
            log = Path(temp) / "events.sqlite"
            with sqlite3.connect(log) as db:
                db.execute("create table events (kind text, payload text, seq integer)")
                db.execute(
                    "insert into events values (?, ?, ?)",
                    (
                        "prompt.submitted",
                        '{"text": "<background-result>\\ndone"}',
                        1,
                    ),
                )
                db.execute(
                    "insert into events values (?, ?, ?)",
                    ("prompt.submitted", '{"text": "a person asked"}', 2),
                )
            assert evals.wake_turns(log) == 1

    def test_failed_call_count_reads_the_digest(self) -> None:
        """The failed count is the digest's number, not a guess."""
        assert evals.failed_call_count("calls    3 ok, 2 failed\n") == 2
        assert evals.failed_call_count("no digest") == 0


class FileMatchTest(unittest.TestCase):
    """The exact and stripped file checks."""

    def test_strip_accepts_a_trailing_newline(self) -> None:
        """A stripped comparison ignores the trailing newline."""
        with tempfile.TemporaryDirectory() as temp:
            workspace = Path(temp)
            (workspace / "answer.txt").write_text("42\n")
            assert evals.files_match(workspace, {"answer.txt": "42"}, strip=True)
            assert not evals.files_match(workspace, {"answer.txt": "42"}, strip=False)


if __name__ == "__main__":
    unittest.main()
