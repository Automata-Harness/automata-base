"""Token accounting tests for the benchmark harness."""

from __future__ import annotations

import json
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "bench" / "harness"))
import run_harness_benchmark as harness  # noqa: E402


def test_parse_http_usage_recovers_timeout_spend_from_sse(tmp_path: Path) -> None:
    body_dir = tmp_path / "session" / "http" / "run_test"
    body_dir.mkdir(parents=True)
    usage = {
        "prompt_tokens": 1802,
        "completion_tokens": 154,
        "prompt_tokens_details": {"cached_tokens": 1280},
        "completion_tokens_details": {"reasoning_tokens": 80},
        "opencode": {
            "tokens": {
                "input": 522,
                "output": 154,
                "reasoning": 80,
                "cache_read": 1280,
                "cache_write_5m": 0,
                "cache_write_1h": 0,
            }
        },
    }
    lines = [
        "data: " + json.dumps({"choices": [{"delta": {"content": "hi"}}]}),
        "data: " + json.dumps({"choices": [], "usage": usage}),
    ]
    (body_dir / "body-0.bin").write_text("\n".join(lines) + "\n", encoding="utf-8")
    parsed = harness.parse_http_usage(tmp_path / "session")
    assert parsed is not None
    assert parsed["calls"] == 1
    assert parsed["input"] == 1802
    assert parsed["output"] == 154
    assert parsed["reasoning"] == 80
    assert parsed["cache_read"] == 1280
    assert parsed["weighted"] == (1802 - 1280) * 4 + 1280 + 154 * 12


def test_analyze_run_recovers_timeout_token_metrics_from_http(tmp_path: Path) -> None:
    session = tmp_path / "session"
    body_dir = session / "http" / "run_test"
    body_dir.mkdir(parents=True)
    usage = {
        "prompt_tokens": 1802,
        "completion_tokens": 154,
        "completion_tokens_details": {"reasoning_tokens": 80},
        "opencode": {
            "tokens": {
                "input": 522,
                "output": 154,
                "reasoning": 80,
                "cache_read": 1280,
                "cache_write_5m": 0,
                "cache_write_1h": 0,
            }
        },
    }
    body_dir.joinpath("body-0.bin").write_text(
        "data: " + json.dumps({"choices": [], "usage": usage}) + "\n",
        encoding="utf-8",
    )
    run_dir = tmp_path / "run"
    run_dir.mkdir()
    task = {"expected": {"type": "set", "items": [], "min_f1": 0.8}}
    metrics = harness.analyze_run(run_dir, session, "", "HARNESS TIMEOUT\n", task)
    assert metrics["tokens"] == 5216
    assert metrics["token_usage_source"] == "http"
    assert metrics["token_usage_complete"] is True
    assert metrics["fresh_input_tokens"] == 522
    assert metrics["weighted_input_tokens"] == 522 * 4 + 1280
    assert metrics["weighted_output_tokens"] == 154 * 12
    assert metrics["model_calls"] == 1
    assert metrics["stop"] == "timeout"
