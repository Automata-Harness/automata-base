#!/usr/bin/env python3
"""Measure TUI state payloads and fetch/parse time against a running backend.

    python3 scripts/bench_tui_state.py --backend http://127.0.0.1:8787

Reports /api/health, the legacy full /api/state and the lean /api/tui/state,
and (when there are captured rounds) the lazy /api/tui/context endpoint.
"""

from __future__ import annotations

import argparse
import json
import statistics
import time
import urllib.error
import urllib.request
from typing import cast


def fetch(url: str, samples: int) -> tuple[int, float, dict[str, object]]:
    """Fetch one URL repeatedly; return last size, median ms and parsed JSON."""
    sizes: list[int] = []
    times: list[float] = []
    parsed: object = {}
    for _ in range(samples):
        started = time.perf_counter()
        with urllib.request.urlopen(url, timeout=10) as response:  # noqa: S310
            body = response.read()
        times.append((time.perf_counter() - started) * 1000)
        sizes.append(len(body))
        parsed = json.loads(body)
    if not isinstance(parsed, dict):
        message = "backend returned a non-object JSON document"
        raise TypeError(message)
    return sizes[-1], statistics.median(times), cast("dict[str, object]", parsed)


def main() -> int:
    """Measure the TUI HTTP endpoints and print a markdown table."""
    parser = argparse.ArgumentParser()
    parser.add_argument("--backend", default="http://127.0.0.1:8787")
    parser.add_argument("--samples", type=int, default=5)
    args = parser.parse_args()
    print("| endpoint | bytes | median_ms | notes |")
    print("|---|---:|---:|---|")
    for path in ("/api/health", "/api/state", "/api/tui/state"):
        try:
            size, median, value = fetch(args.backend.rstrip("/") + path, args.samples)
            note = ""
            if path == "/api/health":
                note = f"epoch={value.get('epoch')} revision={value.get('revision')}"
            if path in ("/api/state", "/api/tui/state"):
                context = value.get("context")
                rounds = context.get("rounds") if isinstance(context, dict) else None
                if isinstance(rounds, list):
                    with_messages = sum(
                        1
                        for entry in rounds
                        if isinstance(entry, dict) and "messages" in entry
                    )
                    note = f"rounds={len(rounds)} with_messages={with_messages}"
                repl = value.get("repl")
                if isinstance(repl, dict) and "cells" in repl:
                    note += " repl_cells=True"
                else:
                    note += " repl_cells=False"
                instructions = value.get("instructions")
                if isinstance(instructions, list):
                    note += f" instruction_text={sum(1 for item in instructions if isinstance(item, dict) and 'text' in item)}"
            print(f"| {path} | {size} | {median:.2f} | {note} |")
        except urllib.error.HTTPError as error:
            print(f"| {path} | - | - | HTTP {error.code} |")
        except Exception as error:  # noqa: BLE001
            print(f"| {path} | - | - | {type(error).__name__}: {error} |")
    try:
        size, median, value = fetch(
            args.backend.rstrip("/") + "/api/tui/context", args.samples
        )
        rounds = value.get("rounds")
        count = len(rounds) if isinstance(rounds, list) else 0
        print(f"| /api/tui/context | {size} | {median:.2f} | rounds={count} |")
    except Exception as error:  # noqa: BLE001
        print(f"| /api/tui/context | - | - | {type(error).__name__}: {error} |")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
