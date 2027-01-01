#!/usr/bin/env bash
# SPDX-License-Identifier: MIT OR Apache-2.0
# Remote TLS smoke: configure opt-in TLS, issue/rotate/revoke/pair tokens,
# start replend, and speak the authenticated protocol over TLS plus the
# default unauthenticated local Unix socket. No token value appears in logs.
set -euo pipefail

BIN="${REPLEN_BIN:-replen}"
DAEMON="${REPLEND_BIN:-replend}"
[ -x "$BIN" ] || command -v "$BIN" >/dev/null 2>&1 || {
    echo "remote-smoke: replen binary not found: $BIN" >&2
    exit 2
}
[ -x "$DAEMON" ] || command -v "$DAEMON" >/dev/null 2>&1 || {
    echo "remote-smoke: replend binary not found: $DAEMON" >&2
    exit 2
}
python3 - "$BIN" "$DAEMON" <<'PY'
import json
import os
import re
import shutil
import socket
import ssl
import subprocess
import sys
import tempfile

bin_path, daemon_path = sys.argv[1], sys.argv[2]
root = tempfile.mkdtemp(prefix="replen-remote-smoke-")
ws = os.path.join(root, "ws")
home = os.path.join(root, "home")
os.makedirs(ws)
os.makedirs(home)
env = dict(os.environ)
env["HOME"] = home
env["REPLEN_HOME"] = os.path.join(home, ".replen")
env["XDG_CONFIG_HOME"] = os.path.join(home, ".config")
env["XDG_STATE_HOME"] = os.path.join(home, ".state")


def run(args, **kwargs):
    result = subprocess.run(args, env=env, text=True, capture_output=True, **kwargs)
    if result.returncode != 0:
        raise SystemExit(
            f"command failed ({result.returncode}): {args}\nstdout={result.stdout}\nstderr={result.stderr}"
        )
    return result.stdout


subprocess.run(["git", "-C", ws, "init", "-q"], check=True)
run([bin_path, "init", "--root", ws])

cert = os.path.join(root, "cert.pem")
key = os.path.join(root, "key.pem")
subprocess.run(
    [
        "openssl", "req", "-x509", "-newkey", "rsa:2048", "-nodes",
        "-keyout", key, "-out", cert, "-days", "2", "-subj", "/CN=localhost",
        "-addext", "subjectAltName=IP:127.0.0.1,DNS:localhost",
        "-addext", "basicConstraints=critical,CA:FALSE",
        "-addext", "keyUsage=critical,digitalSignature,keyEncipherment",
        "-addext", "extendedKeyUsage=serverAuth",
    ],
    check=True,
    stdout=subprocess.DEVNULL,
    stderr=subprocess.DEVNULL,
)
run([
    bin_path, "remote", "configure", "--root", ws, "--bind", "127.0.0.1:0",
    "--cert", cert, "--key", key,
])
issued = run([
    bin_path, "remote", "issue", "--root", ws, "laptop",
    "--scope", "read", "--scope", "write",
])
token_lines = [line for line in issued.splitlines() if line.strip()]
token = token_lines[-1].strip()
assert token.startswith("atm_"), issued
token_id = re.search(r"id=(\S+)", issued).group(1)
listed = run([bin_path, "remote", "list", "--root", ws])
assert token_id in listed and token not in listed, listed
second_issue = run([
    bin_path, "remote", "issue", "--root", ws, "rotate-me", "--scope", "read",
])
old_token = [line for line in second_issue.splitlines() if line.strip()][-1].strip()
second_id = re.search(r"id=(\S+)", second_issue).group(1)
rotated = run([bin_path, "remote", "rotate", "--root", ws, second_id, "--scope", "read"])
rot_token = [line for line in rotated.splitlines() if line.strip()][-1].strip()
assert rot_token != old_token and rot_token.startswith("atm_"), rotated
run([bin_path, "remote", "revoke", "--root", ws, second_id])
pair_out = run([bin_path, "remote", "pair", "--root", ws, "browser", "--scope", "read"])
pair_code = [line for line in pair_out.splitlines() if line.strip()][-1].strip()
assert pair_code.startswith("pair_"), pair_out
status = run([bin_path, "remote", "status", "--root", ws])
assert "remote enabled" in status, status
assert token not in status and rot_token not in status and pair_code not in status

local_sock = os.path.join(root, "local", "run", "replen.sock")
os.makedirs(os.path.dirname(local_sock), mode=0o700)
env["REPLEN_SANDBOX_EXEC"] = os.environ.get(
    "REPLEN_SANDBOX_EXEC", os.path.join(os.path.dirname(daemon_path), "replen-sandbox-exec")
)
env["REPLEN_PYTHON_PATH"] = os.environ.get(
    "REPLEN_PYTHON_PATH", os.path.join(os.path.dirname(os.path.dirname(daemon_path)), "python")
)
proc = subprocess.Popen(
    [daemon_path, "serve", "--root", ws, "--socket", local_sock, "--web-port", "0"],
    env=env,
    stdin=subprocess.DEVNULL,
    stdout=subprocess.DEVNULL,
    stderr=subprocess.PIPE,
    text=True,
    bufsize=1,
)
address = None
log_lines = []
try:
    for line in proc.stderr:
        log_lines.append(line)
        match = re.search(r"serving authenticated TLS remote on (\S+)", line)
        if match:
            address = match.group(1)
            break
    assert address, "daemon did not report a remote TLS address: " + "".join(log_lines)
    host, port_text = address.rsplit(":", 1)
    port = int(port_text)

    def tls_connect():
        raw = socket.create_connection((host, port), timeout=5)
        context = ssl.create_default_context(cafile=cert)
        return context.wrap_socket(raw, server_hostname="localhost")

    def send(conn, ident, method, params):
        conn.sendall((json.dumps({"jsonrpc": "2.0", "id": ident, "method": method, "params": params}) + "\n").encode())
        return json.loads(conn.makefile("r").readline())

    hello = {
        "protocol": "1.1",
        "client": {"name": "remote-smoke", "version": "0.1.0"},
        "features": ["event.cursor", "event.filter", "session.multiplex"],
        "auth": token,
    }
    with tls_connect() as conn:
        reply = send(conn, 1, "hello", hello)
        assert reply["result"]["protocol"] == "1.1", reply
        created = send(conn, 2, "session.create", {"title": "remote"})
        assert "session" in created["result"], created
        listed_sessions = send(conn, 3, "session.list", {})
        assert listed_sessions["result"]["sessions"], listed_sessions

    with tls_connect() as conn:
        bad = dict(hello)
        bad["auth"] = "atm_invalid_token"
        denied = send(conn, 1, "hello", bad)
        assert denied["error"]["data"]["code"] == "permission.denied", denied

    with tls_connect() as conn:
        pair_hello = dict(hello)
        pair_hello["auth"] = pair_code
        paired = send(conn, 1, "hello", pair_hello)
        durable = paired["result"].get("auth_token")
        assert durable and durable.startswith("atm_"), paired
    with tls_connect() as conn:
        replay = send(conn, 1, "hello", pair_hello)
        assert replay["error"]["data"]["code"] == "permission.denied", replay
        assert "already used" in replay["error"]["data"]["message"], replay

    plain = socket.create_connection((host, port), timeout=5)
    plain.settimeout(2)
    plain.sendall((json.dumps({"jsonrpc": "2.0", "id": 1, "method": "hello", "params": {}}) + "\n").encode())
    try:
        data = plain.recv(512)
    except (TimeoutError, socket.timeout):
        data = b""
    finally:
        plain.close()
    assert b"jsonrpc" not in data, data

    unix = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
    unix.settimeout(5)
    unix.connect(local_sock)
    unix.sendall((json.dumps({
        "jsonrpc": "2.0", "id": 1, "method": "hello",
        "params": {
            "protocol": "1.1",
            "client": {"name": "local-smoke", "version": "0.1.0"},
            "features": [],
        },
    }) + "\n").encode())
    local_reply = json.loads(unix.makefile("r").readline())
    unix.close()
    assert local_reply["result"]["protocol"] == "1.1", local_reply
finally:
    proc.terminate()
    try:
        proc.wait(timeout=5)
    except subprocess.TimeoutExpired:
        proc.kill()
        proc.wait(timeout=5)

audit_files = []
token_files = []
for base, _dirs, files in os.walk(root):
    for name in files:
        path = os.path.join(base, name)
        if name == "audit.log":
            audit_files.append(path)
        if name == "tokens.toml":
            token_files.append(path)
assert audit_files and token_files, (audit_files, token_files)
audit = open(audit_files[0]).read()
tokens_text = open(token_files[0]).read()
for secret in (token, rot_token, pair_code):
    assert secret not in audit, "audit leaked a secret"
    assert secret not in tokens_text, "token store stored a raw secret"
assert "tls_failed" in audit and "replayed_pairing_code" in audit, audit
assert "invalid_token" in audit, audit
assert (os.stat(token_files[0]).st_mode & 0o777) == 0o600
assert (os.stat(audit_files[0]).st_mode & 0o777) == 0o600
print("remote-smoke: TLS auth, scoped token, pairing replay, local socket and redacted audit verified")
PY
