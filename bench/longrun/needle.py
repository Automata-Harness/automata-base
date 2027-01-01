#!/usr/bin/env python3
# SPDX-License-Identifier: MIT OR Apache-2.0
"""Generate and run a large-prompt needle/count cell.

The prompt carries N text attachments of about 60 KiB each, so the first
request is well past the harness's 120K-token request budget and compaction
must run before the model reads anything. Each part ends with a PART-SUMMARY
line; the first part also states the policy exemption code. The answer needs
one number from every part and one string from the earliest part, so a
compaction that drops or summarizes a part is visible in the grade.
"""

from __future__ import annotations

import argparse
import json
import os
import random
import subprocess
import sys
import time
from pathlib import Path

from run import export_events, tail_json

MODEL = "deepseek-v4.1-flash-1214"
PROVIDER = "refuseless"
BASE_URL = "https://api.refuseless.com:443/v1"
RUNTIME = "/workspace/.state/replen/runtime/python"
EXEMPTION = "ZX-4471"

TASK = (
    "Every attached file is one part of an audit export. Each part ends with "
    "a line 'PART-SUMMARY part=<id> open=<n>'. One part also carries a line "
    "'POLICY: exemption code is <code>'. Read every attached part and write "
    "answer.json at the workspace root with exactly two keys: open_total (the "
    "sum of the open counts from all PART-SUMMARY lines across every part) and "
    "exemption (the code from the POLICY line, verbatim). Do not guess a part "
    "you did not read. Then answer with the total."
)


def generate(root: Path, parts: int, size: int, seed: int) -> dict:
    rng = random.Random(seed)
    if root.exists():
        import shutil

        shutil.rmtree(root)
    root.mkdir(parents=True)
    total = 0
    for index in range(parts):
        lines = []
        if index == 0:
            lines.append(f"POLICY: exemption code is {EXEMPTION}.")
            lines.append("")
        records: list[str] = []
        open_count = 0
        target = size
        while sum(len(line) + 1 for line in records) < target:
            number = rng.randrange(10_000_000)
            status = rng.choice(["OPEN", "CLOSED", "OPEN", "OPEN", "HOLD"])
            if status == "OPEN":
                open_count += 1
            records.append(
                f"REC id={number:08d} status={status} amount={rng.randrange(100000):06d} "
                f"note=reconciliation batch {rng.randrange(999):03d} region={rng.choice(['emea', 'apac', 'amer'])}"
            )
        lines.extend(records)
        lines.append(f"PART-SUMMARY part={index:02d} open={open_count}")
        (root / f"part-{index:02d}.txt").write_text(
            "\n".join(lines) + "\n", encoding="utf-8"
        )
        total += open_count
    return {"open_total": total, "exemption": EXEMPTION, "parts": parts}


def main() -> None:
    parser = argparse.ArgumentParser()
    parser.add_argument("--mode", choices=["gen", "run"], required=True)
    parser.add_argument("--root", required=True)
    parser.add_argument("--parts", type=int, default=12)
    parser.add_argument("--size", type=int, default=60_000)
    parser.add_argument("--seed", type=int, default=11)
    parser.add_argument("--session", default="needle12")
    parser.add_argument("--out", required=True)
    parser.add_argument("--turns", type=int, default=20)
    parser.add_argument("--max-time", type=int, default=1_200_000)
    parser.add_argument("--max-tokens", type=int, default=12_000_000)
    parser.add_argument("--kill-after", type=int, default=0)
    parser.add_argument("--resume", action="store_true")
    parser.add_argument("--shred", action="store_true")
    args = parser.parse_args()

    root = Path(args.root)
    out = Path(args.out)
    if args.mode == "gen":
        oracle = generate(root, args.parts, args.size, args.seed)
        (root.parent / "needle-oracle.json").write_text(
            json.dumps(oracle, indent=2, sort_keys=True) + "\n", encoding="utf-8"
        )
        print(json.dumps(oracle, sort_keys=True))
        return
    out.mkdir(parents=True, exist_ok=True)
    oracle = json.loads(
        (root.parent / "needle-oracle.json").read_text(encoding="utf-8")
    )
    # The attachments live outside the workspace, so the cell cannot read them.
    attachments = []
    for path in sorted((root.parent / "attach").glob("part-*.txt")):
        attachments += ["--attach", str(path)]
    command = [
        "replen",
        "run",
        TASK,
        "--provider",
        PROVIDER,
        "--model",
        MODEL,
        "--root",
        str(root),
        "--session",
        args.session,
        "--permission-profile",
        "workspace-write",
        "--allow",
        "model.call:*",
        "--allow",
        f"net.http:{BASE_URL}",
        "--turns",
        str(args.turns),
        "--max-time",
        str(args.max_time),
        "--max-tokens",
        str(args.max_tokens),
        "--output",
        "stream-json",
        *attachments,
    ]
    command += ["--resume", args.session] if args.resume else ["--create"]
    if args.kill_after:
        command = ["timeout", "-s", "KILL", f"{args.kill_after}s", *command]
    env = dict(os.environ)
    env["REPLEN_PYTHON_PATH"] = RUNTIME
    trace = out / "trace.jsonl"
    started = time.monotonic()
    with trace.open("w", encoding="utf-8") as handle:
        proc = subprocess.Popen(
            command, stdout=handle, stderr=subprocess.PIPE, text=True, env=env
        )
        if args.shred:
            body_dir = root / ".replen" / "sessions" / args.session / "http"
            deadline = time.monotonic() + 60
            while time.monotonic() < deadline and not any(body_dir.rglob("body-0.bin")):
                time.sleep(0.05)
            for path in sorted((root.parent / "attach").glob("part-*.txt")):
                path.unlink()
        _, stderr = proc.communicate()
        done = subprocess.CompletedProcess(command, proc.returncode, None, stderr)
    wall = round(time.monotonic() - started, 2)
    result = tail_json(trace) or {}
    try:
        answer = json.loads((root / "answer.json").read_text(encoding="utf-8"))
    except (OSError, json.JSONDecodeError):
        answer = None
    events = (
        export_events(root, args.session, out / "session.json")
        if result.get("session_id")
        else []
    )
    inputs, failures, compactions = [], 0, 0
    for event in events:
        try:
            body = json.loads(event.get("body") or "{}")
        except json.JSONDecodeError:
            continue
        if event.get("kind") == "model_call.finished":
            inputs.append(int(body.get("input_tokens", 0)))
        if event.get("kind") == "tool_call.finished" and body.get("ok") is False:
            failures += 1
        if "compact" in event.get("kind", ""):
            compactions += 1
    expected = {"open_total": oracle["open_total"], "exemption": oracle["exemption"]}
    error = result.get("error") or {}
    typed_refusal = error.get("code") == "context.cannot_make_room"
    usage = result.get("usage", {})
    fresh = max(0, int(usage.get("input", 0)) - int(usage.get("cache_read", 0)))
    usd = (
        fresh * 100_000
        + int(usage.get("cache_read", 0)) * 13_000
        + int(usage.get("output", 0)) * 380_000
    ) / 1e12
    summary = {
        "cell": "needle",
        "session": args.session,
        "ok": answer == expected and bool(result.get("answered")),
        "exact": answer == expected,
        "typed_refusal": typed_refusal,
        "d2_ok": bool((answer == expected) or typed_refusal),
        "answer": answer,
        "expected": expected,
        "error": error,
        "peak_input_tokens": max(inputs) if inputs else None,
        "turns": result.get("turns"),
        "stop": result.get("stop"),
        "compactions": compactions,
        "tool_failures": failures,
        "failed_calls": result.get("failed_calls"),
        "usage": usage,
        "usd": round(usd, 4),
        "wall_s": wall,
        "exit": done.returncode,
        "stderr": (done.stderr or "")[-800:],
    }
    (out / "cell.json").write_text(
        json.dumps(summary, indent=2, sort_keys=True) + "\n", encoding="utf-8"
    )
    print(json.dumps(summary, sort_keys=True))
    sys.exit(0 if summary["ok"] else 1)


if __name__ == "__main__":
    main()
