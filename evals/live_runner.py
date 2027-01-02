#!/usr/bin/env python3
# SPDX-License-Identifier: MIT OR Apache-2.0
"""Opt-in live-provider eval runner with redaction, cost caps and promotion."""

from __future__ import annotations

import argparse
import hashlib
import json
import os
import re
import shutil
import subprocess
import sys
import time
import tomllib
from pathlib import Path

PATTERNS = [
    re.compile(r"sk-[A-Za-z0-9_-]{8,}"),
    re.compile(r"atm_[A-Za-z0-9_-]{8,}"),
    re.compile(r"pair_[A-Za-z0-9_-]{8,}"),
    re.compile(r"gh[pousr]_[A-Za-z0-9]{16,}"),
    re.compile(r"(?i)bearer\s+[A-Za-z0-9._-]{8,}"),
]


def redact(text: str, secrets: list[str]) -> str:
    out = text
    for secret in secrets:
        if secret:
            out = out.replace(secret, "[REDACTED]")
    for pattern in PATTERNS:
        out = pattern.sub("[REDACTED]", out)
    return out


def scan(text: str, secrets: list[str]) -> bool:
    if any(secret and secret in text for secret in secrets):
        return True
    return any(pattern.search(text) for pattern in PATTERNS)


def write_private(path: Path, text: str) -> None:
    path.parent.mkdir(parents=True, exist_ok=True, mode=0o700)
    fd = os.open(path, os.O_WRONLY | os.O_CREAT | os.O_TRUNC, 0o600)
    with os.fdopen(fd, "w", encoding="utf-8") as handle:
        handle.write(text)


def load_matrix(path: Path) -> dict:
    data = tomllib.loads(path.read_text(encoding="utf-8"))
    if data.get("schema_version") != 1:
        raise ValueError("matrix schema_version must be 1")
    cells = data.get("cells") or []
    if not cells:
        raise ValueError("matrix has no cells")
    seen = set()
    for cell in cells:
        for key in ("id", "provider", "model", "secret_env", "prompt"):
            if not isinstance(cell.get(key), str) or not cell[key]:
                raise ValueError(f"cell missing {key}")
        if cell["id"] in seen:
            raise ValueError(f"duplicate cell id {cell['id']}")
        seen.add(cell["id"])
        if float(cell.get("max_cost_usd", 0)) <= 0:
            raise ValueError(f"cell {cell['id']} needs max_cost_usd")
    return data


def parse_result(text: str) -> dict:
    text = text.strip()
    if not text:
        return {}
    try:
        value = json.loads(text)
        if isinstance(value, dict):
            return value
    except json.JSONDecodeError:
        pass
    for line in reversed(text.splitlines()):
        try:
            value = json.loads(line)
            if isinstance(value, dict):
                return value
        except json.JSONDecodeError:
            continue
    return {}


def run_cell(
    cell: dict,
    runner: Path,
    workspace: Path,
    budget_remaining: float,
    timeout_default: int,
) -> tuple[dict, float]:
    secret_name = cell["secret_env"]
    secret = os.environ.get(secret_name, "")
    base = {
        "id": cell["id"],
        "provider": cell["provider"],
        "model": cell["model"],
        "effort": cell.get("effort", "low"),
        "quirks": cell.get("quirks", []),
        "secret_env": secret_name,
        "expected_exit_code": int(cell.get("expected_exit_code", 0)),
    }
    if not secret:
        base.update(
            {
                "status": "skipped_missing_secret",
                "passed": False,
                "reason": f"{secret_name} is not set",
            }
        )
        return base, 0.0
    command = [
        str(runner),
        "run",
        "--provider",
        cell["provider"],
        "--model",
        cell["model"],
        "--effort",
        cell.get("effort", "low"),
        "--root",
        str(workspace),
        "--output",
        "json",
        "--max-tokens",
        str(cell.get("max_tokens", 4000)),
        "--max-time",
        str(cell.get("timeout_ms", 60000)),
        cell["prompt"],
    ]
    started = time.perf_counter()
    try:
        proc = subprocess.run(
            command,
            text=True,
            capture_output=True,
            timeout=int(cell.get("timeout_ms", timeout_default * 1000)) / 1000,
            env={**os.environ, "REPLEN_NETWORK": "on"},
        )
        stdout, stderr, code = proc.stdout, proc.stderr, proc.returncode
    except subprocess.TimeoutExpired as exc:
        stdout = exc.stdout or ""
        stderr = f"timeout after {cell.get('timeout_ms', timeout_default * 1000)} ms"
        code = 124
    except OSError as exc:
        stdout, stderr, code = "", f"runner error: {exc}", 127
    elapsed_ms = round((time.perf_counter() - started) * 1000, 1)
    parsed = parse_result(stdout)
    tokens = int(parsed.get("tokens") or parsed.get("total_tokens") or 0)
    cost = float(parsed.get("cost_usd") or parsed.get("cost") or 0.0)
    actions = parsed.get("actions") or parsed.get("tool_actions") or []
    trace_id = parsed.get("trace_id") or parsed.get("id") or ""
    passed = (
        code == int(cell.get("expected_exit_code", 0))
        and cost <= float(cell["max_cost_usd"])
        and cost <= budget_remaining
    )
    reason = (
        "ok"
        if passed
        else (
            f"cost_cap_exceeded"
            if cost > float(cell["max_cost_usd"])
            else f"budget_cap_exceeded"
            if cost > budget_remaining
            else f"exit_{code}"
        )
    )
    base.update(
        {
            "status": "pass" if passed else "fail",
            "passed": passed,
            "reason": reason,
            "exit_code": code,
            "latency_ms": elapsed_ms,
            "tokens": tokens,
            "cost_usd": cost,
            "tool_actions": actions,
            "trace_id": trace_id,
            "stdout": stdout,
            "stderr": stderr,
        }
    )
    return base, cost


def run_live(args: argparse.Namespace) -> int:
    matrix = load_matrix(Path(args.matrix))
    runner = Path(args.runner)
    out = Path(args.out)
    if not runner.exists():
        print(f"live-eval: runner missing: {runner}", file=sys.stderr)
        return 2
    workspace = Path(args.workspace) if args.workspace else out / "workspace"
    workspace.mkdir(parents=True, exist_ok=True, mode=0o700)
    budget_remaining = float(matrix.get("budget_cap_usd", 5.0))
    results = []
    secrets_seen = []
    for cell in matrix["cells"]:
        result, spent = run_cell(
            cell,
            runner,
            workspace,
            budget_remaining,
            int(matrix.get("timeout_seconds", 120)),
        )
        budget_remaining -= spent
        secret = os.environ.get(cell["secret_env"], "")
        if secret:
            secrets_seen.append(secret)
        for key in ("stdout", "stderr"):
            result[key] = redact(result.get(key, ""), secrets_seen)
        results.append(result)
    report = {
        "schema": "replen.live-eval.report.v1",
        "generated_at_unix": int(time.time()),
        "matrix_sha256": hashlib.sha256(Path(args.matrix).read_bytes()).hexdigest(),
        "runner": str(runner),
        "retention_days": int(matrix.get("retention_days", 30)),
        "budget_cap_usd": float(matrix.get("budget_cap_usd", 5.0)),
        "budget_remaining_usd": round(budget_remaining, 6),
        "cells": results,
    }
    baseline_path = Path(args.baseline) if args.baseline else None
    if baseline_path and baseline_path.is_file():
        baseline = json.loads(baseline_path.read_text(encoding="utf-8"))
        report["baseline"] = baseline
        report["baseline_comparison"] = {
            "mock_pass": baseline.get("pass"),
            "live_pass": sum(1 for item in results if item["passed"]),
            "live_fail": sum(
                1
                for item in results
                if not item["passed"] and item["status"] != "skipped_missing_secret"
            ),
            "live_skipped": sum(
                1 for item in results if item["status"] == "skipped_missing_secret"
            ),
        }
    out.mkdir(parents=True, exist_ok=True, mode=0o700)
    cell_dir = out / "cells"
    for item in results:
        tick = cell_dir / item["id"]
        stdout = item.pop("stdout", "")
        stderr = item.pop("stderr", "")
        write_private(tick / "stdout.log", stdout)
        write_private(tick / "stderr.log", stderr)
        write_private(
            tick / "result.json", json.dumps(item, indent=2, sort_keys=True) + "\n"
        )
    report_text = redact(
        json.dumps(report, indent=2, sort_keys=True) + "\n", secrets_seen
    )
    if scan(report_text, secrets_seen):
        print(
            "live-eval: redaction scan failed; refusing to write report",
            file=sys.stderr,
        )
        return 1
    write_private(out / "report.json", report_text)
    lines = ["# Live provider eval report", ""]
    for item in results:
        lines.append(
            f"- {item['id']} ({item['provider']}/{item['model']}): {item['status']} "
            f"reason={item['reason']} tokens={item.get('tokens', 0)} cost={item.get('cost_usd', 0)}"
        )
    if "baseline_comparison" in report:
        lines.append(
            f"- baseline: {json.dumps(report['baseline_comparison'], sort_keys=True)}"
        )
    write_private(out / "summary.md", "\n".join(lines) + "\n")
    checksums = []
    for path in sorted(out.rglob("*")):
        if path.is_file() and path.name != "checksums.sha256":
            checksums.append(
                f"{hashlib.sha256(path.read_bytes()).hexdigest()}  {path.relative_to(out)}"
            )
    write_private(out / "checksums.sha256", "\n".join(checksums) + "\n")
    write_private(
        out / "retention.json",
        json.dumps(
            {
                "retention_days": int(matrix.get("retention_days", 30)),
                "note": "Artifacts are redacted and stored under the CI artifact or ignored evidence path; delete after the retention window.",
            },
            indent=2,
        )
        + "\n",
    )
    # Redaction/secret scan across all emitted files.
    for path in out.rglob("*"):
        if path.is_file() and path.name != "workspace":
            text = path.read_text(encoding="utf-8", errors="ignore")
            if scan(text, secrets_seen):
                print(f"live-eval: secret scan failed in {path}", file=sys.stderr)
                return 1
    passed = [item for item in results if item["passed"]]
    failed = [
        item
        for item in results
        if not item["passed"] and item["status"] != "skipped_missing_secret"
    ]
    skipped = [item for item in results if item["status"] == "skipped_missing_secret"]
    if failed:
        return 1
    if skipped or not passed:
        print(
            f"live-eval: skipped {len(skipped)} cell(s) due to missing secrets/tools; not marking green",
            file=sys.stderr,
        )
        return 2
    return 0


def promote(args: argparse.Namespace) -> int:
    report_path = Path(args.promote_report)
    report_text = report_path.read_text(encoding="utf-8")
    if scan(report_text, []):
        print(
            "live-eval promote: report still contains secret-shaped text",
            file=sys.stderr,
        )
        return 1
    report = json.loads(report_text)
    cell = next(
        (item for item in report.get("cells", []) if item["id"] == args.cell), None
    )
    if not cell or not cell.get("passed"):
        print("live-eval promote: cell is missing or not passed", file=sys.stderr)
        return 1
    if not args.approver.strip():
        print("live-eval promote: approver is required", file=sys.stderr)
        return 1
    fixture = {
        "schema": "replen.live-eval.fixture.v1",
        "cell_id": cell["id"],
        "provider": cell["provider"],
        "model": cell["model"],
        "effort": cell.get("effort", "low"),
        "quirks": cell.get("quirks", []),
        "result": {
            "tokens": cell.get("tokens", 0),
            "cost_usd": cell.get("cost_usd", 0.0),
            "tool_actions": cell.get("tool_actions", []),
            "trace_id": cell.get("trace_id", ""),
        },
        "approval": {
            "approver": args.approver,
            "approved_at_unix": int(time.time()),
            "report_sha256": hashlib.sha256(report_path.read_bytes()).hexdigest(),
        },
    }
    text = json.dumps(fixture, indent=2, sort_keys=True) + "\n"
    if scan(text, []):
        print("live-eval promote: fixture failed redaction scan", file=sys.stderr)
        return 1
    write_private(Path(args.out_fixture), text)
    write_private(
        Path(args.approval_record),
        json.dumps(fixture["approval"], indent=2, sort_keys=True) + "\n",
    )
    print(f"live-eval promote: wrote approved fixture {args.out_fixture}")
    return 0


def validate_fixture(path: Path) -> dict:
    data = json.loads(path.read_text(encoding="utf-8"))
    if data.get("schema") != "replen.live-eval.fixture.v1":
        raise ValueError("unsupported fixture schema")
    if not data.get("approval", {}).get("approver"):
        raise ValueError("fixture has no approval record")
    if not data.get("provider") or not data.get("model"):
        raise ValueError("fixture lacks provider/model")
    if scan(path.read_text(encoding="utf-8"), []):
        raise ValueError("fixture contains secret-shaped text")
    result = data.get("result", {})
    if "tokens" not in result or "cost_usd" not in result:
        raise ValueError("fixture lacks measured result fields")
    return {
        "valid": True,
        "cell": data["cell_id"],
        "quirks": data.get("quirks", []),
        "approver": data["approval"]["approver"],
    }


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument(
        "--matrix", default=str(Path(__file__).with_name("live_matrix.toml"))
    )
    parser.add_argument("--runner", default=shutil.which("replen") or "replen")
    parser.add_argument("--out", default="/tmp/opencode/live-evals")
    parser.add_argument("--workspace")
    parser.add_argument(
        "--baseline", default=str(Path(__file__).with_name("mock_baseline.json"))
    )
    parser.add_argument("--promote-report")
    parser.add_argument("--cell")
    parser.add_argument("--approver")
    parser.add_argument("--out-fixture")
    parser.add_argument("--approval-record")
    parser.add_argument("--validate-fixture")
    args = parser.parse_args()
    if args.validate_fixture:
        result = validate_fixture(Path(args.validate_fixture))
        print(json.dumps(result, sort_keys=True))
        return 0
    if args.promote_report:
        if not all([args.cell, args.approver, args.out_fixture, args.approval_record]):
            parser.error(
                "promotion needs --cell --approver --out-fixture --approval-record"
            )
        return promote(args)
    return run_live(args)


if __name__ == "__main__":
    raise SystemExit(main())
