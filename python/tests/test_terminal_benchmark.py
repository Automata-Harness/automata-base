# SPDX-License-Identifier: MIT OR Apache-2.0
"""T-20 three-arm benchmark harness and baseline check tests."""

from __future__ import annotations

from typing import cast

from automata_runtime.terminal_benchmark import (
    ARMS,
    SCHEMA,
    check_baseline,
    load_protocol,
    load_tasks,
    run_benchmark,
)


def test_protocol_and_task_fixtures_are_committed_and_frozen() -> None:
    protocol = load_protocol()
    tasks = load_tasks()
    assert protocol["schema"] == "automata.repl-terminals-benchmark.protocol/1"
    assert protocol["status"] == "frozen"
    assert protocol["mode"] == "offline_reference_executor"
    assert protocol["model"] == "reference-script"
    assert len(str(protocol["frozen_baseline_revision"])) == 40
    task_ids = {task["id"] for task in tasks}
    assert {
        "bug-fix-with-tests",
        "knowledge-query",
        "fs-edit-diff",
        "multi-terminal-parallel",
        "long-program-notify",
        "compaction-resume",
        "shell-forbidden-recovery",
    } <= task_ids


def test_reference_benchmark_runs_three_arms_and_implicit_reduces_explicit_calls() -> (
    None
):
    report = run_benchmark(
        repetitions=1,
        subset=["bug-fix-with-tests", "shell-forbidden-recovery"],
    )
    assert report["schema"] == SCHEMA
    aggregates = report["aggregates"]
    assert isinstance(aggregates, dict)
    arms = aggregates["arms"]
    assert set(arms) == set(ARMS)
    for arm in ARMS:
        assert arms[arm]["success_rate"] == 1.0
        assert arms[arm]["repetitions"] == 2
    comparisons = aggregates["comparisons"]
    assert comparisons["implicit_vs_explicit"]["success_rate_delta"] == 0.0
    assert float(comparisons["implicit_vs_explicit"]["tool_calls_reduction_pct"]) > 0
    analysis = cast("dict[str, object]", report["analysis"])
    assert analysis["implicit_reduces_explicit_boilerplate"] is True
    check = check_baseline(report, report)
    assert check["ok"] is True
    assert check["mismatches"] == []
