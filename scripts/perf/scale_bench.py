#!/usr/bin/env python3
# SPDX-License-Identifier: MIT OR Apache-2.0
"""Repeatable scale/soak benchmarks and threshold gate for Replen."""

from __future__ import annotations
import argparse, hashlib, json, os, re, shutil, socket, statistics, subprocess, sys, tempfile, time, urllib.request
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]


def percentile(values: list[float], pct: float) -> float:
    ordered = sorted(values)
    index = max(0, min(len(ordered) - 1, int(len(ordered) * pct) - 1))
    return ordered[index]


def tree_bytes(path: Path) -> int:
    total = 0
    for base, _dirs, files in os.walk(path):
        for name in files:
            try:
                total += (Path(base) / name).stat().st_size
            except OSError:
                pass
    return total


def fd_count(pid: int) -> int:
    try:
        return len(os.listdir(f"/proc/{pid}/fd"))
    except OSError:
        return 0


def rss_kib(pid: int) -> int:
    try:
        for line in Path(f"/proc/{pid}/status").read_text().splitlines():
            if line.startswith("VmRSS:"):
                return int(line.split()[1])
    except OSError:
        pass
    return 0


def free_port() -> int:
    with socket.socket() as sock:
        sock.bind(("127.0.0.1", 0))
        return sock.getsockname()[1]


def http_json(url: str) -> tuple[int, bytes]:
    with urllib.request.urlopen(url, timeout=10) as response:
        return response.status, response.read()


def post_action(base: str, payload: dict) -> tuple[int, bytes]:
    request = urllib.request.Request(
        base + "/api/action",
        data=json.dumps(payload).encode(),
        headers={"Content-Type": "application/json", "X-Replen-UI": "1"},
        method="POST",
    )
    with urllib.request.urlopen(request, timeout=10) as response:
        return response.status, response.read()


def measure_tui_feed(base: str) -> dict:
    """A TUI signal must be a compact revision tick, not a full snapshot."""
    request = urllib.request.Request(
        base + "/api/tui/events",
        headers={"Accept": "text/event-stream", "X-Replen-Surface": "tui"},
    )
    with urllib.request.urlopen(request, timeout=10) as response:

        def next_data() -> bytes:
            for raw in response:
                line = raw.decode("utf-8", "replace").rstrip("\r\n")
                if line.startswith("data:"):
                    return line[5:].strip().encode()
            raise RuntimeError("tui event stream ended")

        initial = next_data()
        started = time.perf_counter()
        status, _ = post_action(base, {"type": "refresh"})
        if status != 200:
            raise RuntimeError(f"tui signal refresh failed: {status}")
        update = next_data()
        update_ms = (time.perf_counter() - started) * 1000.0
    signature = json.loads(update)
    if "revision" not in signature or "transcript" in signature:
        raise RuntimeError(f"non-compact TUI signal: {update[:160]!r}")
    return {
        "initial_bytes": len(initial),
        "update_bytes": len(update),
        "update_ms": round(update_ms, 2),
    }


def measure_web(web_bin: Path, reps: int, soak: bool, thresholds: dict) -> dict:
    web_bin = web_bin.resolve()
    if not web_bin.is_file():
        raise RuntimeError(f"web binary missing: {web_bin}")
    work = Path(tempfile.mkdtemp(prefix="replen-perf-web-", dir="/tmp/opencode"))
    log_path = work / "web.log"
    log = open(log_path, "wb")
    proc = subprocess.Popen(
        [str(web_bin), "--port", "0", "--step-ms", "1"],
        cwd=work,
        stdout=log,
        stderr=subprocess.STDOUT,
    )
    base = ""
    try:
        for _ in range(600):
            if proc.poll() is not None:
                log.flush()
                raise RuntimeError(
                    "replen-web exited: " + log_path.read_text(errors="replace")[-2000:]
                )
            text = log_path.read_text(errors="replace")
            match = re.search(r"listening on (http://127\.0\.0\.1:\d+)", text)
            if match:
                base = match.group(1)
                try:
                    status, _ = http_json(base + "/api/health")
                    if status == 200:
                        break
                except Exception:
                    pass
            time.sleep(0.05)
        else:
            log.flush()
            raise RuntimeError(
                "replen-web did not become healthy: "
                + log_path.read_text(errors="replace")[-2000:]
            )
        status, _ = post_action(base, {"type": "reset", "scenario": "long"})
        if status != 200:
            raise RuntimeError(f"reset failed: {status}")
        http_json(base + "/api/state")
        results = {}
        for path, key in (
            ("/api/state", "web_state"),
            ("/api/tui/state", "web_tui_state"),
        ):
            times, sizes = [], []
            for _ in range(reps):
                started = time.perf_counter()
                status, body = http_json(base + path)
                times.append((time.perf_counter() - started) * 1000.0)
                sizes.append(len(body))
                if status != 200:
                    raise RuntimeError(f"{path} status {status}")
            results[key] = {
                "median_ms": round(statistics.median(times), 2),
                "p95_ms": round(percentile(times, 0.95), 2),
                "bytes": max(sizes),
            }
        results["tui_feed"] = measure_tui_feed(base)
        before_rss = rss_kib(proc.pid)
        before_fd = fd_count(proc.pid)
        soak_iterations = int(thresholds.get("soak_iterations", 24)) if soak else 0
        for index in range(soak_iterations):
            scenario = "long" if index % 2 == 0 else "showcase"
            post_action(base, {"type": "reset", "scenario": scenario})
            http_json(base + "/api/state")
            http_json(base + "/api/tui/state")
            if index % 2 == 1:
                post_action(base, {"type": "reset", "scenario": "long"})
        results["server"] = {
            "rss_kib": rss_kib(proc.pid),
            "rss_growth_kib": max(0, rss_kib(proc.pid) - before_rss),
            "fd_count": fd_count(proc.pid),
            "fd_growth": max(0, fd_count(proc.pid) - before_fd),
            "disk_bytes": tree_bytes(work / ".replen"),
            "soak_iterations": soak_iterations,
        }
        return results
    finally:
        proc.terminate()
        try:
            proc.wait(timeout=5)
        except subprocess.TimeoutExpired:
            proc.kill()
            proc.wait(timeout=5)
        log.close()
        shutil.rmtree(work, ignore_errors=True)


def measure_event_replay(reps: int) -> dict:
    times, sizes, checksums = [], [], []
    for _ in range(reps):
        started = time.perf_counter()
        events = [
            {
                "seq": i,
                "kind": "model.delta",
                "session": "sess_large",
                "ts_ms": 1700000000000 + i,
                "text": "x" * 64,
            }
            for i in range(10_000)
        ]
        payload = "\n".join(
            json.dumps(event, sort_keys=True, separators=(",", ":")) for event in events
        )
        encoded = payload.encode()
        decoded = [json.loads(line) for line in encoded.decode().splitlines()]
        projected = {}
        for event in decoded:
            projected[event["seq"]] = event["kind"]
        digest = hashlib.sha256(
            "\n".join(f"{k}:{v}" for k, v in sorted(projected.items())).encode()
        ).hexdigest()
        times.append((time.perf_counter() - started) * 1000.0)
        sizes.append(len(encoded))
        checksums.append(digest)
        if len(projected) != 10_000:
            raise RuntimeError("projection count mismatch")
    return {
        "median_ms": round(statistics.median(times), 2),
        "p95_ms": round(percentile(times, 0.95), 2),
        "bytes": max(sizes),
        "events": 10_000,
        "checksum": checksums[-1],
        "stable": len(set(checksums)) == 1,
    }


def evaluate(metrics: dict, thresholds: dict, soak: bool) -> list[str]:
    checks = [
        ("web_state_p95_ms", metrics["web_state"]["p95_ms"], True),
        ("web_state_bytes", metrics["web_state"]["bytes"], True),
        ("web_tui_state_p95_ms", metrics["web_tui_state"]["p95_ms"], True),
        ("web_tui_state_bytes", metrics["web_tui_state"]["bytes"], True),
        ("tui_signal_bytes", metrics["tui_feed"]["update_bytes"], True),
        ("tui_signal_update_ms", metrics["tui_feed"]["update_ms"], True),
        ("server_rss_kib", metrics["server"]["rss_kib"], True),
        ("soak_fd_growth", metrics["server"]["fd_growth"], soak),
        ("soak_rss_growth_kib", metrics["server"]["rss_growth_kib"], soak),
        ("event_replay_p95_ms", metrics["event_replay"]["p95_ms"], True),
        ("event_replay_bytes", metrics["event_replay"]["bytes"], True),
    ]
    violations = []
    for name, value, active in checks:
        if not active or name not in thresholds:
            continue
        limit = float(thresholds[name])
        if float(value) > limit:
            violations.append(f"{name}={value} exceeds threshold {limit}")
    if not metrics["event_replay"]["stable"]:
        violations.append("event replay checksum not stable across reps")
    return violations


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--mode", choices=["quick", "soak"], default="quick")
    parser.add_argument("--reps", type=int, default=5)
    parser.add_argument("--soak", action="store_true")
    parser.add_argument(
        "--web-bin",
        default=os.environ.get(
            "REPLEN_WEB_BIN",
            str(ROOT.parent / "replen-daemon/target/debug/replen-web"),
        ),
    )
    parser.add_argument(
        "--thresholds", default=str(Path(__file__).with_name("thresholds.json"))
    )
    parser.add_argument("--gate", action="store_true")
    parser.add_argument("--out")
    args = parser.parse_args()
    if args.reps < 5:
        print("perf: --reps must be at least 5", file=sys.stderr)
        return 2
    thresholds = json.loads(Path(args.thresholds).read_text(encoding="utf-8"))
    soak = args.soak or args.mode == "soak"
    try:
        web = measure_web(Path(args.web_bin), args.reps, soak, thresholds)
    except Exception as error:
        print(f"perf: cannot run web workload: {error}", file=sys.stderr)
        return 2
    replay = measure_event_replay(args.reps)
    metrics = {
        "schema": "replen.perf.report.v1",
        "generated_at_unix": int(time.time()),
        "mode": args.mode,
        "reps": args.reps,
        **web,
        "event_replay": replay,
    }
    violations = evaluate(metrics, thresholds, soak)
    metrics["gate"] = {
        "enabled": args.gate,
        "passed": not violations,
        "violations": violations,
    }
    text = json.dumps(metrics, indent=2, sort_keys=True) + "\n"
    if args.out:
        Path(args.out).parent.mkdir(parents=True, exist_ok=True)
        Path(args.out).write_text(text, encoding="utf-8")
    print(text, end="")
    if violations and args.gate:
        print("perf: gate failed: " + "; ".join(violations), file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
