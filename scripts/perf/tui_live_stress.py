#!/usr/bin/env python3
# SPDX-License-Identifier: MIT OR Apache-2.0
"""Live-daemon plus real TUI stress workload with phase and resource metrics."""

from __future__ import annotations
import argparse, fcntl, json, os, pty, select, shutil, signal, socket, statistics, struct, subprocess, sys, tempfile, termios, threading, time, urllib.request
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
SIBLINGS = ROOT.parent
CLK_TCK = os.sysconf(os.sysconf_names["SC_CLK_TCK"])


def pause(seconds: float) -> None:
    select.select([], [], [], seconds)


def percentile(values: list[float], pct: float) -> float:
    ordered = sorted(values)
    index = max(0, min(len(ordered) - 1, int(len(ordered) * pct) - 1))
    return ordered[index]


def free_port() -> int:
    with socket.socket() as sock:
        sock.bind(("127.0.0.1", 0))
        return sock.getsockname()[1]


def http_json(url: str, timeout: float = 10.0) -> tuple[int, bytes]:
    with urllib.request.urlopen(url, timeout=timeout) as response:
        return response.status, response.read()


def post_action(base: str, payload: dict) -> tuple[int, bytes]:
    request = urllib.request.Request(
        base + "/api/action",
        data=json.dumps(payload).encode(),
        headers={"Content-Type": "application/json", "X-Replen-UI": "1"},
        method="POST",
    )
    try:
        with urllib.request.urlopen(request, timeout=10) as response:
            return response.status, response.read()
    except urllib.error.HTTPError as error:
        return error.code, error.read()


def proc_sample(pid: int) -> dict | None:
    try:
        text = Path(f"/proc/{pid}/stat").read_text()
        tail = text.rsplit(")", 1)[1].split()
        ticks = int(tail[11]) + int(tail[12])
        status = Path(f"/proc/{pid}/status").read_text()
        rss = next(
            (
                int(line.split()[1])
                for line in status.splitlines()
                if line.startswith("VmRSS:")
            ),
            0,
        )
        threads = next(
            (
                int(line.split()[1])
                for line in status.splitlines()
                if line.startswith("Threads:")
            ),
            0,
        )
        fds = len(os.listdir(f"/proc/{pid}/fd"))
        return {"ticks": ticks, "rss_kib": rss, "threads": threads, "fds": fds}
    except (OSError, IndexError, ValueError):
        return None


def summarize_machine(before: dict, after: dict, elapsed: float) -> dict:
    result = {}
    for name in ("web", "daemon", "tui"):
        b, a = before.get(name), after.get(name)
        if not b or not a:
            result[name] = {"present": False}
            continue
        result[name] = {
            "present": True,
            "cpu_percent": round(
                (a["ticks"] - b["ticks"]) / CLK_TCK / max(elapsed, 0.001) * 100.0, 2
            ),
            "rss_kib": a["rss_kib"],
            "rss_growth_kib": a["rss_kib"] - b["rss_kib"],
            "threads": a["threads"],
            "thread_growth": a["threads"] - b["threads"],
            "fds": a["fds"],
        }
    return result


def parse_profile(path: Path) -> dict:
    totals, fetches, parses, feeds, renders, inputs = [], [], [], [], [], []
    tabs: dict[str, int] = {}
    stalls = 0
    if path.exists():
        for line in path.read_text().splitlines():
            fields = dict(
                part.split("=", 1) for part in line.split()[1:] if "=" in part
            )
            if "total_ms" not in fields:
                continue
            total = float(fields["total_ms"])
            totals.append(total)
            fetches.append(float(fields.get("fetch_ms", 0)))
            parses.append(float(fields.get("parse_ms", 0)))
            feeds.append(float(fields.get("feed_parse_ms", 0)))
            renders.append(float(fields.get("render_ms", 0)))
            if "input_ms" in fields:
                inputs.append(float(fields["input_ms"]))
            tabs[fields.get("tab", "?")] = tabs.get(fields.get("tab", "?"), 0) + 1
            if total >= 20.0:
                stalls += 1

    def stats(values: list[float]) -> dict:
        if not values:
            return {"count": 0, "p50_ms": 0.0, "p95_ms": 0.0, "max_ms": 0.0}
        return {
            "count": len(values),
            "p50_ms": round(statistics.median(values), 2),
            "p95_ms": round(percentile(values, 0.95), 2),
            "max_ms": round(max(values), 2),
        }

    return {
        "total": stats(totals),
        "fetch": stats(fetches),
        "parse": stats(parses),
        "feed_parse": stats(feeds),
        "render": stats(renders),
        "input_to_paint": stats(inputs),
        "stalls_20ms": stalls,
        "tabs": tabs,
    }


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--cells", type=int, default=24)
    parser.add_argument("--output", type=int, default=8192)
    parser.add_argument(
        "--web-bin", default=str(SIBLINGS / "replen-daemon/target/debug/replen-web")
    )
    parser.add_argument(
        "--tui-bin", default=str(SIBLINGS / "replen-tui/target/debug/replen-tui")
    )
    parser.add_argument(
        "--daemon-bin", default=str(SIBLINGS / "replen-daemon/target/debug/replend")
    )
    parser.add_argument("--out")
    args = parser.parse_args()
    for binary in (args.web_bin, args.tui_bin, args.daemon_bin):
        if not Path(binary).is_file():
            print(f"tui-stress: missing binary {binary}", file=sys.stderr)
            return 2
    ws = Path(tempfile.mkdtemp(prefix="tui-live-stress-", dir="/tmp/opencode"))
    (ws / ".replen").mkdir(parents=True)
    (ws / ".replen/workspace.toml").write_text(
        'version = "1.0"\n[workspace]\nname = "tui-live-stress"\n', encoding="utf-8"
    )
    port = free_port()
    base = f"http://127.0.0.1:{port}"
    web = subprocess.Popen(
        [
            args.web_bin,
            "--port",
            str(port),
            "--daemon-workspace",
            str(ws),
            "--daemon-binary",
            args.daemon_bin,
        ],
        cwd=ws,
        stdout=subprocess.DEVNULL,
        stderr=subprocess.PIPE,
        text=True,
    )
    tui = None
    master = None
    drain_stop = threading.Event()
    profile_path = ws / "tui-profile.log"
    daemon_pid = 0
    try:
        deadline = time.monotonic() + 20.0
        health = None
        while time.monotonic() < deadline:
            try:
                _, body = http_json(base + "/api/health", timeout=1.0)
                health = json.loads(body)
                break
            except Exception:
                if web.poll() is not None:
                    raise RuntimeError("replen-web exited before becoming healthy")
                pause(0.05)
        if not health:
            raise RuntimeError("replen-web did not become healthy")
        daemon_pid = int(health["daemon"]["pid"])
        master, slave = pty.openpty()
        fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack("HHHH", 40, 120, 0, 0))
        env = os.environ.copy()
        env.update(
            {
                "TERM": "xterm-256color",
                "REPLEN_TUI_PROFILE_LOG": str(profile_path),
                "REPLEN_TUI_PROFILE_ALL": "1",
                "REPLEN_TUI_STALL_MS": "20",
            }
        )
        tui = subprocess.Popen(
            [args.tui_bin, "--backend", base],
            cwd=ws,
            stdin=slave,
            stdout=slave,
            stderr=slave,
            env=env,
            close_fds=True,
        )
        os.close(slave)
        tui_bytes = [0]

        def drain() -> None:
            while not drain_stop.is_set():
                ready, _, _ = select.select([master], [], [], 0.05)
                if ready:
                    try:
                        chunk = os.read(master, 65536)
                    except OSError:
                        break
                    if not chunk:
                        break
                    tui_bytes[0] += len(chunk)

        threading.Thread(target=drain, daemon=True).start()
        deadline = time.monotonic() + 10.0
        while time.monotonic() < deadline:
            if tui.poll() is not None:
                raise RuntimeError("replen-tui exited before the stress burst")
            if profile_path.exists() and profile_path.stat().st_size > 0:
                break
            pause(0.05)
        if not profile_path.exists() or profile_path.stat().st_size == 0:
            raise RuntimeError("TUI did not write its phase profile")
        before = {
            "web": proc_sample(web.pid),
            "daemon": proc_sample(daemon_pid),
            "tui": proc_sample(tui.pid),
        }
        started_mono = time.monotonic()
        retries = 0
        for index in range(args.cells):
            code = f"buf = 'x' * {args.output}\nprint({index}, len(buf))\nbuf"
            while True:
                status, _ = post_action(base, {"type": "repl", "code": code})
                if status == 200:
                    break
                retries += 1
                deadline = time.monotonic() + 20.0
                while time.monotonic() < deadline:
                    state = json.loads(http_json(base + "/api/tui/state")[1])
                    if state.get("status") == "complete":
                        break
                    pause(0.05)
        deadline = time.monotonic() + 60.0
        done = None
        samples = []
        while time.monotonic() < deadline:
            state = json.loads(http_json(base + "/api/tui/state")[1])
            samples.append(
                {
                    "web": proc_sample(web.pid),
                    "daemon": proc_sample(daemon_pid),
                    "tui": proc_sample(tui.pid) if tui.poll() is None else None,
                }
            )
            cell_count = sum(
                1
                for block in state.get("transcript", [])
                if block.get("type") == "cell"
            )
            if state.get("status") == "complete" and cell_count >= args.cells:
                done = state
                break
            pause(0.05)
        if done is None:
            raise RuntimeError("live REPL burst did not complete")
        pause(0.5)
        if master is not None:
            try:
                os.write(master, b"\x1b2")
                pause(0.3)
                os.write(master, b"\x1b1")
                pause(0.3)
                os.write(master, b"j")
                pause(0.25)
                os.write(master, b"k")
                pause(0.25)
            except OSError:
                pass
        elapsed = time.monotonic() - started_mono
        after = {
            "web": proc_sample(web.pid),
            "daemon": proc_sample(daemon_pid),
            "tui": proc_sample(tui.pid) if tui.poll() is None else None,
        }
        lean_bytes = len(http_json(base + "/api/tui/state")[1])
        full_bytes = len(http_json(base + "/api/state")[1])
        profile = parse_profile(profile_path)
        machine = summarize_machine(before, after, elapsed)
        violations = []
        if lean_bytes >= full_bytes:
            violations.append(
                f"lean state {lean_bytes} not smaller than full state {full_bytes}"
            )
        if profile["render"]["p95_ms"] > 100.0:
            violations.append(
                f"render p95 {profile['render']['p95_ms']}ms exceeds 100ms"
            )
        if profile["fetch"]["p95_ms"] > 200.0:
            violations.append(f"fetch p95 {profile['fetch']['p95_ms']}ms exceeds 200ms")
        if profile["total"]["p95_ms"] > 250.0:
            violations.append(
                f"loop work p95 {profile['total']['p95_ms']}ms exceeds 250ms"
            )
        if (
            profile["input_to_paint"]["count"] > 0
            and profile["input_to_paint"]["p95_ms"] > 150.0
        ):
            violations.append(
                f"input-to-paint p95 {profile['input_to_paint']['p95_ms']}ms exceeds 150ms"
            )
        for name in ("web", "daemon", "tui"):
            entry = machine.get(name, {})
            if entry.get("thread_growth", 0) > 4:
                violations.append(
                    f"{name} thread growth {entry['thread_growth']} exceeds 4"
                )
            if entry.get("rss_growth_kib", 0) > 204800:
                violations.append(
                    f"{name} RSS growth {entry['rss_growth_kib']}KiB exceeds 200MiB"
                )
        max_threads = {
            name: max(
                (sample[name]["threads"] for sample in samples if sample.get(name)),
                default=0,
            )
            for name in ("web", "daemon", "tui")
        }
        report = {
            "schema": "replen.perf.tui_live_stress.v1",
            "cells": args.cells,
            "output_bytes": args.output,
            "elapsed_s": round(elapsed, 2),
            "retries": retries,
            "transcript_blocks": len(done.get("transcript", [])),
            "lean_tui_state_bytes": lean_bytes,
            "full_web_state_bytes": full_bytes,
            "tui_output_bytes": tui_bytes[0],
            "profile": profile,
            "machine": machine,
            "max_threads": max_threads,
            "gate": {"passed": not violations, "violations": violations},
        }
        text = json.dumps(report, indent=2, sort_keys=True) + "\n"
        if args.out:
            Path(args.out).write_text(text, encoding="utf-8")
        print(text, end="")
        if tui.poll() is not None:
            print("tui-stress: TUI exited before completion", file=sys.stderr)
            return 1
        if profile["total"]["count"] == 0:
            print("tui-stress: no frames recorded", file=sys.stderr)
            return 1
        if any(
            machine[name].get("present") is False for name in ("web", "daemon", "tui")
        ):
            print("tui-stress: missing process metrics", file=sys.stderr)
            return 1
        if violations:
            print("tui-stress: gate failed: " + "; ".join(violations), file=sys.stderr)
            return 1
        return 0
    finally:
        drain_stop.set()
        if tui is not None and tui.poll() is None:
            tui.terminate()
            try:
                tui.wait(timeout=5)
            except subprocess.TimeoutExpired:
                tui.kill()
        if master is not None:
            try:
                os.close(master)
            except OSError:
                pass
        if web.poll() is None:
            web.terminate()
            try:
                web.wait(timeout=5)
            except subprocess.TimeoutExpired:
                web.kill()
        if daemon_pid:
            try:
                os.kill(daemon_pid, signal.SIGTERM)
            except OSError:
                pass
        shutil.rmtree(ws, ignore_errors=True)


if __name__ == "__main__":
    raise SystemExit(main())
