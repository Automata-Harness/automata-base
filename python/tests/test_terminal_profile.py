# SPDX-License-Identifier: MIT OR Apache-2.0
"""T-18 profiling harness smoke and statistics tests."""

from __future__ import annotations

from automata_runtime.terminal_profile import (
    SCHEMA,
    run_profile,
    summarize_samples,
)


def test_summarize_samples_reports_percentiles_and_spread() -> None:
    summary = summarize_samples([1.0, 2.0, 3.0, 4.0, 100.0])
    assert summary["n"] == 5
    assert summary["p50_ms"] == 3.0
    assert summary["p95_ms"] == 100.0
    assert summary["p99_ms"] == 100.0
    assert summary["min_ms"] == 1.0
    assert summary["max_ms"] == 100.0
    assert float(str(summary["stddev_ms"])) > 0.0


def test_quick_profile_harness_emits_environment_metrics_ranking_and_hotspots() -> None:
    report = run_profile(quick=True)
    assert report["schema"] == SCHEMA
    assert report["quick"] is True
    environment = report["environment"]
    assert isinstance(environment, dict)
    assert environment["python"]
    assert environment["machine"]
    assert "cpu_model" in environment
    metrics = report["metrics"]
    assert isinstance(metrics, dict)
    lifecycle = metrics["lifecycle"]
    assert isinstance(lifecycle, dict)
    for name in (
        "terminal_create",
        "terminal_run",
        "terminal_read",
        "terminal_wait",
        "terminal_notify",
        "first_output",
    ):
        assert name in lifecycle
        summary = lifecycle[name]["summary"]
        assert summary["n"] >= 3
        assert summary["p50_ms"] >= 0.0
    snapshot = metrics["snapshot"]
    assert isinstance(snapshot, dict)
    table = snapshot["table"]
    assert [row["terminals"] for row in table] == [1, 8, 16]
    assert all(row["snapshot_chars"] > 0 for row in table)
    assert all(row["transcript_text_chars"] > 0 for row in table)
    journal = metrics["journal"]
    assert isinstance(journal, dict)
    assert journal["journal_append"]["summary"]["n"] >= 3
    assert journal["restart_reload"]["summary"]["n"] == 3
    memory = metrics["memory"]
    assert isinstance(memory, dict)
    assert memory["many_rss_bytes"] > 0
    hotspots = metrics["hotspots"]
    assert isinstance(hotspots, dict)
    assert hotspots["snapshot_cpu_top"]
    assert hotspots["snapshot_memory_top"]
    ranking = report["ranking"]
    assert isinstance(ranking, list)
    assert ranking
    assert all("metric" in item and "proposed_target" in item for item in ranking)
