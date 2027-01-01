#!/usr/bin/env python3
# SPDX-License-Identifier: MIT OR Apache-2.0
"""Pinned public benchmark manifest adapter (Terminal-Bench/SWE-bench/own)."""

import argparse, hashlib, json, re, sys, tomllib
from pathlib import Path

SUITES = {"terminal-bench", "swe-bench", "own"}
DIGEST = re.compile(r"^sha256:[0-9a-f]{64}$")


def validate(data):
    errors = []
    if data.get("suite") not in SUITES:
        errors.append("suite must be terminal-bench, swe-bench or own")
    if not isinstance(data.get("version"), str) or not data["version"]:
        errors.append("version required")
    if not isinstance(data.get("commit"), str) or not re.fullmatch(
        r"[0-9a-f]{40}", data["commit"]
    ):
        errors.append("commit must be a 40-char git sha")
    if not isinstance(data.get("image_digest"), str) or not DIGEST.fullmatch(
        data["image_digest"]
    ):
        errors.append("image_digest must be sha256:<64 hex>")
    env = data.get("environment") or {}
    for key in ("os", "runner", "toolchain"):
        if not isinstance(env.get(key), str) or not env[key]:
            errors.append(f"environment.{key} required")
    model = data.get("model") or {}
    for key in ("provider", "id", "effort"):
        if not isinstance(model.get(key), str) or not model[key]:
            errors.append(f"model.{key} required")
    if model.get("temperature") is None:
        errors.append("model.temperature required")
    limits = data.get("limits") or {}
    for key in ("max_tokens", "timeout_s", "max_cost_usd"):
        if not isinstance(limits.get(key), (int, float)) or limits[key] <= 0:
            errors.append(f"limits.{key} must be positive")
    tasks = data.get("tasks") or []
    if (
        not isinstance(tasks, list)
        or not tasks
        or not all(isinstance(t, str) and t for t in tasks)
    ):
        errors.append("tasks list required")
    subset = data.get("subset")
    if (
        not isinstance(subset, int)
        or subset <= 0
        or subset > (len(tasks) if isinstance(tasks, list) else 0)
    ):
        errors.append("subset must be within task count")
    return errors


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("manifest")
    parser.add_argument("--out")
    parser.add_argument("--dry-run", action="store_true")
    args = parser.parse_args()
    path = Path(args.manifest)
    data = tomllib.loads(path.read_text(encoding="utf-8"))
    errors = validate(data)
    if errors:
        print("\n".join("public-bench: " + e for e in errors), file=sys.stderr)
        return 1
    plan = {
        "schema": "replen.benchmark.manifest.v1",
        "manifest_sha256": hashlib.sha256(path.read_bytes()).hexdigest(),
        "suite": data["suite"],
        "version": data["version"],
        "commit": data["commit"],
        "image_digest": data["image_digest"],
        "environment": data["environment"],
        "model": data["model"],
        "limits": data["limits"],
        "subset": data["subset"],
        "selected_tasks": (data.get("tasks") or [])[: data["subset"]],
        "mode": "dry-run" if args.dry_run else "plan-only",
        "note": "Pinned manifest validated; isolated external runner execution is owner-gated.",
    }
    text = json.dumps(plan, indent=2, sort_keys=True) + "\n"
    if args.out:
        Path(args.out).write_text(text)
    print(text, end="")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
