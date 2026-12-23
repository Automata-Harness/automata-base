#!/usr/bin/env python3
"""Conformance against a live `automatad`, using only `contract.json`.

This is the runnable half of `integration/ai-manager/`: an external consumer's
CI (or a runner's startup check) can execute it against a daemon it already
started, without importing anything from the `ai-manager` repository and
without a Rust toolchain.

It checks, in order:

1. the socket answers and the handshake completes on the contract's protocol;
2. the daemon advertises every feature flag the contract promises;
3. every method the contract names for a verb exists, with the contract's exact
   `params` - the answer is never `protocol.unknown_method`,
   `protocol.unknown_field` or `protocol.invalid_params`;
4. the refusal envelope carries the contract's code, its JSON-RPC integer and
   the `retryable` flag its class implies.

It does not check state ownership, the event kinds or the document: those are
`crates/automata-client/tests/ai_manager_contract.rs`'s, where the protocol's own
tables are in scope.

Usage:
    python3 integration/ai-manager/conformance.py \
        --socket "$HOME/.local/state/automata/run/automata.sock"

The socket's directory is the daemon's run directory: it is `0700`, and the
daemon refuses a world-writable one, so `/tmp` is a refusal naming `/tmp`
rather than a socket.

Exit codes: 0 clean, 1 a check failed, 2 the check could not run.
"""

from __future__ import annotations

import argparse
import json
import socket
import sys
from pathlib import Path
from typing import Any

FIXTURE = Path(__file__).resolve().parent / "contract.json"

# The one refusal probe: `session.resume` for a session that cannot exist is
# refused by construction, on every build and for ever - a method that is in
# the table and a session the daemon does not have. A probe of a method this
# build happens not to serve yet (`plan.get`, `run.get`) would stop exercising
# the envelope the day that reader landed, and silently.
REFUSAL_PROBE = "session.resume"
REFUSAL_PROBE_CODE = "protocol.unknown_session"

# A session id no daemon has: well-formed, so the request parses, and absent,
# so the answer is the refusal this probe wants.
ABSENT_SESSION = "sess_00000000000000000000000000"

# The filler each param name is given. A session id that does not exist is
# enough: a method that refuses an unknown session has already parsed its
# params, which is the question check 3 asks.
FILLER: dict[str, Any] = {
    "session": "sess_0000000000000000000000000a",
    "text": "a conformance probe",
    "question": "q_1",
    "answer": {"index": 0},
}

# The three refusals that would mean the fixture names a surface the daemon
# does not have, rather than a call that legitimately failed.
SHAPE_REFUSALS = frozenset(
    {"protocol.unknown_method", "protocol.unknown_field", "protocol.invalid_params"}
)


class UnavailableError(Exception):
    """The check could not run: exit 2."""


class CheckFailedError(Exception):
    """A check failed: exit 1."""


def say(line: str, *, error: bool = False) -> None:
    """Write one result line to stdout, or to stderr for a failure."""
    stream = sys.stderr if error else sys.stdout
    stream.write(f"{line}\n")


def load_fixture() -> dict[str, Any]:
    """Read the contract, refusing a file that is not this contract."""
    try:
        contract: dict[str, Any] = json.loads(FIXTURE.read_text(encoding="utf-8"))
    except OSError as error:
        message = f"cannot read the fixture at {FIXTURE}: {error}"
        raise UnavailableError(message) from error
    except json.JSONDecodeError as error:
        message = f"the fixture at {FIXTURE} is not JSON: {error}"
        raise UnavailableError(message) from error
    if contract.get("contract") != "automata.manager":
        message = f"{FIXTURE} is not the automata.manager contract"
        raise UnavailableError(message)
    return contract


class Connection:
    """One line-framed JSON-RPC 2.0 connection."""

    def __init__(self, path: str, max_bytes: int, timeout: float = 10.0) -> None:
        """Connect to the daemon's socket, or say it cannot be reached."""
        # The bound is the fixture's, not a number retyped here: a client that
        # reads past the daemon's own limit is testing a different protocol.
        self.max_bytes = max_bytes
        self.buffer = b""
        try:
            self.stream = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
            self.stream.settimeout(timeout)
            self.stream.connect(path)
        except OSError as error:
            message = f"cannot connect to {path}: {error}"
            raise UnavailableError(message) from error
        self.next_id = 1

    def call(self, method: str, params: dict[str, Any]) -> dict[str, Any]:
        """Send one request and return its response message."""
        identifier = self.next_id
        self.next_id += 1
        frame = json.dumps(
            {"jsonrpc": "2.0", "id": identifier, "method": method, "params": params},
            separators=(",", ":"),
        )
        self.stream.sendall(frame.encode("utf-8") + b"\n")
        return self._read(identifier)

    def _read(self, identifier: int) -> dict[str, Any]:
        """Read frames until the response to `identifier` arrives."""
        while True:
            while b"\n" not in self.buffer:
                chunk = self.stream.recv(65536)
                if not chunk:
                    message = "the daemon closed the connection"
                    raise CheckFailedError(message)
                self.buffer += chunk
                if len(self.buffer) > self.max_bytes:
                    message = "the daemon sent a frame over the bound"
                    raise CheckFailedError(message)
            line, _, self.buffer = self.buffer.partition(b"\n")
            message = json.loads(line.decode("utf-8"))
            if message.get("id") == identifier:
                return message
            # A notification (`event`) may arrive before a response; it is not
            # this call's answer, so it is skipped.

    def close(self) -> None:
        """Close the socket."""
        self.stream.close()


def check_handshake(connection: Connection, contract: dict[str, Any]) -> None:
    """Complete `hello` and compare the welcome with the contract."""
    answer = connection.call(
        "hello",
        {
            "protocol": contract["protocol"],
            "client": {"name": "ai-manager-conformance", "version": "1"},
            "features": contract["features"],
        },
    )
    result = answer.get("result")
    if result is None:
        message = f"the handshake was refused: {answer.get('error')}"
        raise CheckFailedError(message)
    if result.get("protocol") != contract["protocol"]:
        message = (
            f"the daemon speaks {result.get('protocol')!r}, "
            f"the contract pins {contract['protocol']!r}"
        )
        raise CheckFailedError(message)
    served = set(result.get("features") or [])
    missing = [flag for flag in contract["features"] if flag not in served]
    if missing:
        message = f"the daemon does not advertise {missing}"
        raise CheckFailedError(message)
    say(f"ok   handshake: protocol {result['protocol']}, {len(served)} feature flags")


def check_methods(connection: Connection, contract: dict[str, Any]) -> None:
    """Call every method the contract names, with the contract's own params."""
    for verb in contract["verbs"]:
        for method in verb["methods"]:
            name = method["method"]
            params = {}
            for field in method["params"]:
                if field not in FILLER:
                    message = f"no filler for `{name}`'s param `{field}`"
                    raise UnavailableError(message)
                params[field] = FILLER[field]
            answer = connection.call(name, params)
            error = answer.get("error")
            if error is not None:
                code = (error.get("data") or {}).get("code")
                if code in SHAPE_REFUSALS:
                    message = f"`{name}` ({verb['verb']}) is not the daemon's: {code}"
                    raise CheckFailedError(message)
            say(f"ok   {verb['verb']}: {name}")
        if not verb["methods"]:
            say(f"ok   {verb['verb']}: events only, no method")


def check_refusals(connection: Connection, contract: dict[str, Any]) -> None:
    """Probe one refusal and compare its envelope with the contract."""
    stated = {row["code"]: row for row in contract["refusals"]}
    if REFUSAL_PROBE_CODE not in stated:
        message = (
            f"the probe's code `{REFUSAL_PROBE_CODE}` is not in the contract's "
            "refusal vocabulary, so this check could not run"
        )
        raise UnavailableError(message)
    answer = connection.call(REFUSAL_PROBE, {"session": ABSENT_SESSION})
    error = answer.get("error")
    if error is None:
        message = f"`{REFUSAL_PROBE}` answered instead of refusing"
        raise CheckFailedError(message)
    data = error.get("data") or {}
    code = data.get("code")
    if code not in stated:
        message = f"the daemon refused with `{code}`, which the contract does not name"
        raise CheckFailedError(message)
    row = stated[code]
    if error.get("code") != row["rpc"]:
        message = f"`{code}` carries JSON-RPC {error.get('code')}, the contract says {row['rpc']}"
        raise CheckFailedError(message)
    # The envelope carries `retryable`, derived from the class; the class word
    # itself is the contract's (and `automata_proto`'s `Class`), not a wire member.
    expected_retryable = row["class"] == "retryable"
    if data.get("retryable") is not expected_retryable:
        message = (
            f"`{code}` is retryable={data.get('retryable')!r}, "
            f"the contract's class {row['class']!r} says {expected_retryable}"
        )
        raise CheckFailedError(message)
    if not isinstance(data.get("message"), str) or not data["message"]:
        message = f"`{code}` carries no sentence"
        raise CheckFailedError(message)
    say(f"ok   refusals: {code} (class {row['class']}, rpc {row['rpc']})")


def main(argv: list[str]) -> int:
    """Run every check against the socket the caller names."""
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--socket", required=True, help="the daemon's Unix socket")
    options = parser.parse_args(argv)
    try:
        contract = load_fixture()
        connection = Connection(options.socket, contract["frame"]["max_bytes"])
        try:
            check_handshake(connection, contract)
            check_methods(connection, contract)
            check_refusals(connection, contract)
        finally:
            connection.close()
    except UnavailableError as error:
        say(f"cannot run: {error}", error=True)
        return 2
    except CheckFailedError as error:
        say(f"failed: {error}", error=True)
        return 1
    say("ok   the daemon conforms to integration/ai-manager/contract.json")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
