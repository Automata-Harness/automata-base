#!/usr/bin/env python3
# SPDX-License-Identifier: MIT OR Apache-2.0
"""Deterministic fault injection, frame fuzzing and kill/restart chaos."""

from __future__ import annotations
import argparse, json, os, random, re, shutil, socket, subprocess, sys, tempfile, time, urllib.error, urllib.request
from pathlib import Path


def wait_for(predicate, timeout=30.0):
    deadline = time.time() + timeout
    while time.time() < deadline:
        try:
            value = predicate()
            if value:
                return value
        except Exception:
            pass
        time.sleep(0.03)
    raise RuntimeError("condition timed out")


def send_line(sock_path: Path, payload: bytes, timeout: float = 2.0) -> bytes:
    with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as conn:
        conn.settimeout(timeout)
        conn.connect(str(sock_path))
        conn.sendall(payload)
        try:
            return conn.recv(65536)
        except (TimeoutError, socket.timeout, ConnectionResetError, BrokenPipeError):
            return b""


def hello_frame(ident=1):
    return {
        "jsonrpc": "2.0",
        "id": ident,
        "method": "hello",
        "params": {
            "protocol": "1.1",
            "client": {"name": "chaos-fuzz", "version": "0.1.0"},
            "features": ["event.cursor", "event.filter", "session.multiplex"],
        },
    }


def call_socket(sock_path: Path, ident: int, method: str, params: dict) -> dict:
    hello = json.dumps(hello_frame(1)) + "\n"
    frame = (
        json.dumps({"jsonrpc": "2.0", "id": ident, "method": method, "params": params})
        + "\n"
    )
    with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as conn:
        conn.settimeout(5.0)
        conn.connect(str(sock_path))
        conn.sendall((hello + frame).encode())
        stream = conn.makefile("r")
        first = stream.readline()
        if not first or '"result"' not in first:
            raise RuntimeError(f"handshake failed: {first!r}")
        line = stream.readline()
    if not line:
        raise RuntimeError(f"{method} returned no response")
    return json.loads(line)


def mutated_frames(seed: int = 4242, count: int = 24) -> list[bytes]:
    base = (json.dumps(hello_frame()) + "\n").encode()
    rng = random.Random(seed)
    frames = []
    for _ in range(count):
        data = bytearray(base)
        op = rng.randrange(5)
        if op == 0 and data:
            data[rng.randrange(len(data))] = rng.randrange(256)
        elif op == 1:
            del data[rng.randrange(len(data))]
        elif op == 2:
            data.insert(rng.randrange(len(data)), ord("{"))
        elif op == 3:
            data = data[: rng.randrange(len(data))]
        else:
            data.extend(b"\x00\xff")
        frames.append(bytes(data))
    return frames


def base_env(root: Path, daemon: Path) -> dict:
    home = root / "home"
    home.mkdir(parents=True, exist_ok=True)
    env = dict(os.environ)
    env.update(
        {
            "HOME": str(home),
            "REPLEN_HOME": str(home / ".replen"),
            "XDG_CONFIG_HOME": str(home / ".config"),
            "XDG_STATE_HOME": str(home / ".state"),
        }
    )
    sandbox = daemon.parent / "replen-sandbox-exec"
    if sandbox.is_file():
        env["REPLEN_SANDBOX_EXEC"] = str(sandbox)
    base_python = daemon.resolve().parents[3] / "replen-base" / "python"
    if base_python.is_dir():
        env["REPLEN_PYTHON_PATH"] = str(base_python)
    return env


def daemon_faults(replen: Path, daemon: Path, out: Path) -> dict:
    temp = Path(tempfile.mkdtemp(prefix="chaos-daemon-", dir="/tmp/opencode"))
    ws = temp / "ws"
    ws.mkdir()
    (ws / ".git").mkdir()
    env = base_env(temp, daemon)
    subprocess.run(
        [str(replen), "init", "--root", str(ws)],
        env=env,
        check=True,
        capture_output=True,
    )
    sock = temp / "run" / "replen.sock"
    sock.parent.mkdir(mode=0o700)
    daemon_log = out / "daemon-stderr.log"

    def start_daemon():
        handle = open(daemon_log, "ab")
        proc = subprocess.Popen(
            [
                str(daemon),
                "serve",
                "--root",
                str(ws),
                "--socket",
                str(sock),
                "--web-port",
                "0",
            ],
            env=env,
            stdin=subprocess.DEVNULL,
            stdout=subprocess.DEVNULL,
            stderr=handle,
        )
        return proc, handle

    def healthy(proc):
        return proc.poll() is None and sock.exists()

    proc, handle = start_daemon()
    try:
        wait_for(lambda: healthy(proc))
        valid_hello = send_line(sock, (json.dumps(hello_frame()) + "\n").encode())
        if b'"result"' not in valid_hello or b'"protocol":"1.1"' not in valid_hello:
            raise RuntimeError(f"valid hello failed: {valid_hello!r}")
        created = call_socket(sock, 2, "session.create", {"title": "chaos"})
        if "result" not in created:
            raise RuntimeError(f"session.create failed: {created}")
        session_id = created["result"]["session"]
        malformed = [
            b"not json\n",
            b'{"jsonrpc":"9","id":1,"method":"hello","params":{}}\n',
            b'{"jsonrpc":"2.0","id":1}\n',
            b'{"jsonrpc":"2.0","id":1,"method":"unknown.method","params":{}}\n',
            b'{"jsonrpc":"2.0","positions":[1]}\n',
            b"\xff\xfe\x00\n",
            b"\n",
            b'{"jsonrpc":"2.0","id":1,"method":"hello","params":{}}\n\n',
        ] + mutated_frames()
        statuses = []
        for index, frame in enumerate(malformed):
            response = send_line(sock, frame)
            statuses.append(
                {"index": index, "bytes": len(frame), "response_bytes": len(response)}
            )
            if proc.poll() is not None:
                raise RuntimeError(f"daemon exited on frame {index}")
            if index % 8 == 0:
                probe = send_line(sock, (json.dumps(hello_frame()) + "\n").encode())
                if b'"result"' not in probe:
                    raise RuntimeError(f"daemon unhealthy after frame {index}")
        oversized = b"x" * (1024 * 1024 + 32) + b"\n"
        send_line(sock, oversized, timeout=3.0)
        wait_for(lambda: proc.poll() is None)
        post_big = send_line(sock, (json.dumps(hello_frame()) + "\n").encode())
        if b'"result"' not in post_big:
            raise RuntimeError("daemon unhealthy after oversized frame")
        # Real kill -9, stale socket refusal, supervised cleanup and restart.
        proc.kill()
        proc.wait(timeout=5)
        handle.close()
        second, second_handle = start_daemon()
        stale_mode = "timeout"
        stale_rc = None
        for _ in range(120):
            if second.poll() is not None:
                stale_rc = second.returncode
                stale_mode = "refused" if stale_rc != 0 else "bad_exit_zero"
                break
            try:
                probe = send_line(sock, (json.dumps(hello_frame(6)) + "\n").encode())
                if b'"result"' in probe:
                    stale_mode = "recovered_stale_socket"
                    break
            except Exception:
                pass
            time.sleep(0.03)
        if stale_mode in ("timeout", "bad_exit_zero"):
            second.kill()
            second.wait(timeout=5)
            second_handle.close()
            raise RuntimeError(
                f"stale socket handling failed: {stale_mode} rc={stale_rc}"
            )
        if stale_mode == "refused":
            second_handle.close()
            if sock.exists():
                sock.unlink()
            proc, handle = start_daemon()
            wait_for(lambda: healthy(proc))
        else:
            proc, handle = second, second_handle
        after = send_line(sock, (json.dumps(hello_frame(7)) + "\n").encode())
        if b'"result"' not in after:
            raise RuntimeError(f"restart hello failed: {after!r}")
        listed = call_socket(sock, 8, "session.list", {})
        sessions = listed.get("result", {}).get("sessions", [])
        if not any(item.get("session") == session_id for item in sessions):
            raise RuntimeError(f"session lost after restart: {sessions!r}")
        return {
            "malformed_cases": len(malformed),
            "oversized_bytes": len(oversized),
            "statuses": statuses,
            "stale_socket_mode": stale_mode,
            "stale_socket_exit": stale_rc,
            "restart_welcome": True,
            "session_survived": True,
        }
    finally:
        for p in (proc,):
            if p.poll() is None:
                p.kill()
                p.wait(timeout=5)
        try:
            handle.close()
        except Exception:
            pass
        shutil.rmtree(temp, ignore_errors=True)


def free_port() -> int:
    with socket.socket() as sock:
        sock.bind(("127.0.0.1", 0))
        return sock.getsockname()[1]


def post_raw(base: str, body: bytes, markers: bool = True) -> int:
    headers = {"Content-Type": "application/json"}
    if markers:
        headers["X-Replen-UI"] = "1"
    request = urllib.request.Request(
        base + "/api/action", data=body, headers=headers, method="POST"
    )
    try:
        with urllib.request.urlopen(request, timeout=5) as response:
            return response.status
    except urllib.error.HTTPError as error:
        return error.code


def web_faults(web_bin: Path, out: Path) -> dict:
    temp = Path(tempfile.mkdtemp(prefix="chaos-web-", dir="/tmp/opencode"))
    log_path = temp / "web.log"
    log = open(log_path, "wb")
    proc = subprocess.Popen(
        [str(web_bin), "--port", "0", "--step-ms", "0"],
        cwd=temp,
        stdout=log,
        stderr=subprocess.STDOUT,
    )
    base = ""
    try:

        def healthy():
            if not base:
                return False
            with urllib.request.urlopen(base + "/api/health", timeout=2) as response:
                return response.status == 200

        for _ in range(600):
            if proc.poll() is not None:
                log.flush()
                raise RuntimeError(
                    "web exited: " + log_path.read_text(errors="replace")[-2000:]
                )
            text = log_path.read_text(errors="replace")
            match = re.search(r"listening on (http://127\.0\.0\.1:\d+)", text)
            if match:
                base = match.group(1)
            if healthy():
                break
            time.sleep(0.05)
        else:
            log.flush()
            raise RuntimeError(
                "web did not become healthy: "
                + log_path.read_text(errors="replace")[-2000:]
            )
        malformed = [
            b"",
            b"{",
            b"null",
            b"[]",
            b'"text"',
            b'{"type":"unknown"}',
            b'{"type":"reset","scenario":"does-not-exist"}',
            b'{"type":"reset","scenario":"showcase","extra":' + b"1" * 200_000 + b"}",
            b'{"type":"\\u0000"}',
            b'{"type":"submit","text":"\\u0000"}',
            b'{"type":"notification_settings","settings":{"schema_version":999}}',
        ] + mutated_frames(seed=99, count=12)
        statuses = []
        for index, body in enumerate(malformed):
            status = post_raw(base, body)
            statuses.append({"index": index, "bytes": len(body), "status": status})
            if status >= 500:
                raise RuntimeError(f"web 5xx on malformed case {index}: {status}")
            if proc.poll() is not None:
                raise RuntimeError(f"web exited on malformed case {index}")
            if index % 4 == 0 and not healthy():
                raise RuntimeError(f"web unhealthy after case {index}")
        oversized = b"x" * (1024 * 1024 + 64)
        status = post_raw(base, oversized)
        if status >= 500 or status not in (400, 413):
            raise RuntimeError(f"oversized action status {status}")
        statuses.append(
            {"index": len(malformed), "bytes": len(oversized), "status": status}
        )
        if not healthy():
            raise RuntimeError("web unhealthy after oversized body")
        return {
            "malformed_cases": len(malformed),
            "statuses": statuses,
            "healthy_after": True,
        }
    finally:
        if proc.poll() is None:
            proc.kill()
            proc.wait(timeout=5)
        log.close()
        shutil.rmtree(temp, ignore_errors=True)


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--replen", default="../replen-daemon/target/debug/replen")
    parser.add_argument("--daemon", default="../replen-daemon/target/debug/replend")
    parser.add_argument("--web", default="../replen-daemon/target/debug/replen-web")
    parser.add_argument("--out", default="/tmp/opencode/faults")
    parser.add_argument("--rounds", type=int, default=1)
    args = parser.parse_args()
    paths = {
        name: Path(value).resolve()
        for name, value in (
            ("replen", args.replen),
            ("daemon", args.daemon),
            ("web", args.web),
        )
    }
    for name, path in paths.items():
        if not path.is_file():
            print(f"chaos-fuzz: missing {name} binary: {path}", file=sys.stderr)
            return 2
    out = Path(args.out)
    out.mkdir(parents=True, exist_ok=True)
    report = {
        "schema": "replen.chaos.report.v1",
        "rounds": args.rounds,
        "results": [],
    }
    try:
        for _ in range(args.rounds):
            report["results"].append(
                {
                    "daemon": daemon_faults(paths["replen"], paths["daemon"], out),
                    "web": web_faults(paths["web"], out),
                }
            )
    except Exception as error:
        report["error"] = str(error)
        (out / "report.json").write_text(json.dumps(report, indent=2) + "\n")
        print(f"chaos-fuzz: failed: {error}", file=sys.stderr)
        return 1
    (out / "report.json").write_text(json.dumps(report, indent=2) + "\n")
    print(json.dumps(report, indent=2))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
