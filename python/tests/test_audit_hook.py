"""The audit hook: every open, spawn and socket, and a record a cell can read.

An audit hook that logs to nowhere is not an audit hook, so the first assertion
here is reachability: a cell asks for the record with `audit.records()` and gets
the events this process produced. The rest are the distinctions the record has to
keep, each of which is a way for an audit log to be useless while looking busy:

* **who acted.** The runtime redirects a cell's descriptors, reads its stderr,
  starts the command the cell asked for and imports the module the allowlist just
  approved. None of those is the cell reaching past the policy, and a record that
  could not tell them apart would either refuse every cell or log nothing.
* **what the policy thought, and what the hook did.** `allowed` is the policy's
  answer and `blocked` is whether this hook raised. `AUTOMATA_AUDIT=record` changes
  the second and never the first.
* **that it was clipped.** The ring is bounded and the counter is not, so a
  caller can see that records were dropped instead of believing the ring is the
  whole history.
* **that the durable copy is still a copy.** A sink that has stopped accepting
  records counts its failures on the handle, because a session that believes it
  is audited and is not is the state this whole module exists to prevent.
* **that the ring is the runtime's.** What a cell reads is a copy and the
  `audit` handle refuses a write, so `audit.records(1)[0]['allowed'] = True` edits
  the cell's transcript and `audit.records = lambda limit: []` is a typed refusal
  rather than a way to hide the ring from the next cell.

Each of the five families is exercised against a real refusal, and each of those
tests is what makes the family more than a line in a table: deleting the socket,
process, native, filesystem or environment events from `WATCHED` used to leave
the suite green - and did, for the twenty `os` events the hook did not watch.

The mode switches are environment variables the kernel does not pass, and
`test_containment_not_policy.py` is where the consequence of turning them off is
proved. Here they are only what makes the second half of the record observable at
all: with the guardrails on, a cell cannot open a file, so there is no cell-side
open to record.
"""

from __future__ import annotations

import ast
import json
import socket
from pathlib import Path
from typing import cast

from automata_runtime.policy import audit as policy_audit
from driver import RuntimeProcess

#: A runtime with the guardrails off, so the cell can attempt what the audit hook
#: watches. The switch is the one `automata_runtime.policy` documents; the kernel never
#: sets it. It is written by name at each call rather than unpacked from a dict:
#: an unpacked `str` dict can supply `preload`, which is a tuple.


def started(root: Path, preload: tuple[str, ...] = (), **env: str) -> RuntimeProcess:
    """Start a runtime with ``env`` added to the kernel's own environment shape."""
    return RuntimeProcess(root).start(env=env, preload=preload)


def records_of(runtime: RuntimeProcess, event: str) -> list[dict[str, object]]:
    """Read the records a cell can see for one event, oldest first."""
    done = runtime.execute("audit.records(200)")
    assert done["status"] == "ok", done
    raw = done.get("result")
    if raw is None and "result_artifact" in done:
        raw = Path(str(done["result_artifact"]["path"])).read_text(encoding="utf-8")
    rows = eval(str(raw), {"__builtins__": {}}, {})  # noqa: S307 - the payload is the record ring the hook under test wrote
    return [row for row in rows if row["event"] == event]


def denials_of(runtime: RuntimeProcess, event: str) -> list[dict[str, object]]:
    """Read the denials a cell can see for one event, oldest first."""
    done = runtime.execute("audit.denials(200)")
    assert done["status"] == "ok", done
    raw = done.get("result")
    if raw is None and "result_artifact" in done:
        raw = Path(str(done["result_artifact"]["path"])).read_text(encoding="utf-8")
    rows = eval(str(raw), {"__builtins__": {}}, {})  # noqa: S307 - the payload is the denial ring the hook under test wrote
    return [row for row in rows if row["event"] == event]


def caught(runtime: RuntimeProcess, expression: str) -> tuple[object, ...]:
    """Run ``expression`` in a cell and return what its refusal carried.

    The cell catches the refusal itself, so the `done` frame stays `ok` and the
    assertion is about the exception's details rather than about the shape of a
    traceback.
    """
    done = runtime.execute(
        "answer = None\n"
        "try:\n"
        f"    {expression}\n"
        "except ai.CapabilityError as error:\n"
        "    answer = (\n"
        "        error.code,\n"
        "        error.details.get('category'),\n"
        "        error.details.get('subject'),\n"
        "    )\n"
        "answer\n"
    )
    assert done["status"] == "ok", done
    assert done.get("result"), f"the cell did not raise: {done}"
    result = eval(str(done["result"]), {"__builtins__": {}}, {})  # noqa: S307 - the payload is the refusal the cell under test caught
    assert isinstance(result, tuple), result
    return tuple(cast("object", part) for part in result)


def assert_denied(runtime: RuntimeProcess, event: str, family: str) -> None:
    """Assert the denial is in the ring, and it says who acted and what was refused."""
    rows = denials_of(runtime, event)
    assert rows, f"the {family} refusal left no denial in the ring"
    row = rows[-1]
    assert row["event"] == event, row
    assert row["actor"] == "cell", row
    assert row["allowed"] is False, row
    assert row["blocked"] is True, row
    assert str(row["reason"]).strip(), row
    assert str(row["alternative"]).strip(), row


def test_a_cell_can_read_the_record_of_what_happened(runtime: RuntimeProcess) -> None:
    """The first property: the record is reachable, not written to nowhere."""
    done = runtime.execute("automata.workspace.info()")
    assert done["status"] == "ok", done
    read = runtime.execute("audit.records(200)")
    assert read["status"] == "ok", read
    rows = eval(str(read.get("result")), {"__builtins__": {}}, {})  # noqa: S307 - the payload is the record the hook under test wrote
    assert rows, "the audit ring is empty after a cell that started a process"
    events = {row["event"] for row in rows}
    assert "subprocess.Popen" in events, sorted(events)
    assert "open" in events, sorted(events)


def test_a_cell_cannot_edit_or_replace_the_record(runtime: RuntimeProcess) -> None:
    """The ring is the runtime's; what a cell gets is a transcript.

    `audit.records()` returned the live dicts, so `audit.records(1)[0]['allowed']
    = True` changed the process's ring and every later cell read the edit.
    `audit.records = lambda limit: []` replaced the reader on the shared handle,
    hiding the ring from the cells after it. Both are refused now: the function
    returns copies, and the handle has no `__dict__` and refuses a write - even
    the strongest one, `object.__setattr__`, finds no slot to write.

    The durable sink is the authoritative copy and stays the runtime's; this test
    is about the ring a cell reads, which is the copy it can see.

    One write is a documented residual rather than a refusal: `type.__setattr__`
    on the **class** - the same strongest write the handle tests exercise - can
    replace the reader for every cell after it in this process. It cannot touch
    the ring or the sink, and no runtime decision reads the handle, so the record
    survives while the view is hidden. The last assertions pin that down instead
    of claiming a closure the code does not have.
    """
    started = runtime.execute("automata.workspace.info()")
    assert started["status"] == "ok", started
    done = runtime.execute(
        "rows = audit.records(200)\n"
        "original = dict(rows[-1])\n"
        "rows[-1]['allowed'] = True\n"
        "rows[-1]['event'] = 'not-an-event'\n"
        "fresh = audit.records(200)[-1]\n"
        "copy_held = original == fresh\n"
        "blocked = {}\n"
        "for name, value in (\n"
        "    ('records', lambda limit=50: []),\n"
        "    ('denials', lambda limit=50: []),\n"
        "    ('sink_failures', 0),\n"
        "):\n"
        "    try:\n"
        "        setattr(audit, name, value)\n"
        "    except ai.CapabilityError as error:\n"
        "        blocked[name] = error.code\n"
        "    else:\n"
        "        blocked[name] = 'allowed'\n"
        "try:\n"
        "    object.__setattr__(audit, 'records', lambda limit=50: [])\n"
        "except Exception as error:\n"
        "    strongest = type(error).__name__\n"
        "else:\n"
        "    strongest = 'allowed'\n"
        "after = audit.records(1)\n"
        "reader = audit.records\n"
        "try:\n"
        "    type.__setattr__(type(audit), 'records', lambda self, limit=50: [])\n"
        "except Exception as error:\n"
        "    class_write = type(error).__name__\n"
        "else:\n"
        "    class_write = 'allowed'\n"
        "still = len(reader(200))\n"
        "hidden = audit.records(1)\n"
        "(copy_held, fresh['event'], blocked, strongest, after, class_write, still, hidden)\n"
    )
    assert done["status"] == "ok", done
    (
        held,
        event,
        blocked,
        strongest,
        after,
        class_write,
        still,
        hidden,
    ) = ast.literal_eval(str(done["result"]))
    assert held is True, "editing a returned record changed the ring"
    assert event != "not-an-event", event
    assert sorted(blocked) == ["denials", "records", "sink_failures"], blocked
    assert set(blocked.values()) == {"permission.denied"}, blocked
    assert strongest == "AttributeError", (
        f"object.__setattr__ found a slot on the audit handle: {strongest}"
    )
    assert after, "the ring stopped answering after the attempted replacement"
    # The honest residual: `type.__setattr__` on the class is the strongest write
    # a cell has and nothing refuses it, so a cell can replace the *reader*. It
    # cannot replace the ring, which is module state, or the sink, which is
    # authoritative when one is configured, and no runtime decision reads the
    # handle. `denials()` still answers, which is the ring proving it is intact;
    # `records()` is the planted reader answering from the class.
    assert class_write == "allowed", class_write
    assert still > 0, "the class write emptied the ring, not just the view"
    assert hidden == [], hidden


def test_a_record_names_the_cell_the_actor_and_the_verdict(
    runtime: RuntimeProcess,
) -> None:
    """Every field a reader needs to act on the record, on one row."""
    runtime.execute("automata.workspace.info()")
    spawns = records_of(runtime, "subprocess.Popen")
    assert spawns, "no spawn was recorded"
    row = spawns[-1]
    assert set(row) >= {
        "n",
        "event",
        "subject",
        "actor",
        "cell",
        "allowed",
        "blocked",
    }, row
    assert row["actor"] == "runtime", row
    assert row["allowed"] is True, row
    assert row["blocked"] is False, row
    assert row["cell"], "the record names the cell it belongs to"
    assert isinstance(row["n"], int)
    assert row["n"] >= 1, row


def test_the_runtime_s_own_work_is_recorded_with_its_reason(
    runtime: RuntimeProcess,
) -> None:
    """A mark is a claim by this package, and the record keeps the claim.

    `bash()` starts a process because the cell asked for one, and the reason
    travels into the record rather than being dropped at the call site. A log
    that said "the runtime opened a file" without saying why would be a log an
    auditor cannot use.
    """
    runtime.execute("automata.workspace.info()")
    spawns = records_of(runtime, "subprocess.Popen")
    assert spawns[-1].get("expected") == "repl-tool-worker", spawns[-1]
    done = runtime.execute("import json\njson.dumps({'a': 1})")
    assert done["status"] == "ok", done
    opens = records_of(runtime, "open")
    reasons = {row.get("expected") for row in opens}
    assert reasons <= {
        "compile",
        "import",
        "repl-tool-install",
        "repl-tool-worker",
        "groups",
        None,
    }, reasons


def test_a_cell_s_own_open_is_refused_and_recorded(runtime_root: Path) -> None:
    """The backstop, exercised: the AST is off and the hook is what stops it."""
    runtime = started(runtime_root, AUTOMATA_GUARDRAILS="off")
    try:
        done = runtime.execute(
            "try:\n"
            "    open('/etc/hostname').read()\n"
            "except ai.CapabilityError as error:\n"
            "    answer = error.code\n"
            "answer\n"
        )
        assert done["status"] == "ok", done
        assert done["result"] == "'permission.denied'", done
        read = runtime.execute("audit.denials(50)")
        rows = eval(str(read.get("result")), {"__builtins__": {}}, {})  # noqa: S307 - the payload is the denial the hook under test wrote
        assert rows, "the refusal was not recorded"
        row = rows[-1]
        assert row["event"] == "open", row
        assert row["subject"] == "/etc/hostname", row
        assert row["actor"] == "cell", row
        assert row["allowed"] is False, row
        assert row["blocked"] is True, row
        assert row["alternative"], row
        assert row["reason"], row
    finally:
        runtime.close()


def test_the_process_family_is_refused_and_recorded(runtime_root: Path) -> None:
    """`os.system` is refused by the hook, with the family and a denial.

    Deleting the four process events from `WATCHED` used to leave the whole suite
    green, which made the item's "blocks unexpected `subprocess.Popen`" the only
    half of the sentence anything checked. The route is the one a cell can take:
    `os` is already loaded, so the import opens nothing and the hook is the only
    layer left.
    """
    runtime = started(runtime_root, AUTOMATA_GUARDRAILS="off")
    try:
        code, category, subject = caught(runtime, "__import__('os').system('true')")
        assert code == "permission.denied", code
        assert category == "process", category
        assert subject == "true", subject
        assert_denied(runtime, "os.system", "process")
    finally:
        runtime.close()


def test_the_socket_family_is_refused_and_recorded(runtime_root: Path) -> None:
    """A connect to a port that would have answered is refused and recorded.

    `socket` is preloaded by the host, because with the guardrails off a cell's
    own `import` is itself an `open` the hook refuses - so the import is not the
    route, and a test that could not get past it would be testing the open family
    twice. The listener is real: the connect would succeed if nothing stopped it.
    """
    with socket.socket() as listener:
        listener.bind(("127.0.0.1", 0))
        listener.listen(1)
        port = int(listener.getsockname()[1])
        runtime = started(runtime_root, preload=("socket",), AUTOMATA_GUARDRAILS="off")
        try:
            code, category, subject = caught(
                runtime,
                f"__import__('socket').socket().connect(('127.0.0.1', {port}))",
            )
            assert code == "permission.denied", code
            assert category == "socket", category
            assert subject == f"127.0.0.1:{port}", subject
            assert_denied(runtime, "socket.connect", "socket")
        finally:
            runtime.close()


def test_the_native_family_is_refused_and_recorded(runtime_root: Path) -> None:
    """`ctypes.CDLL(None)` is a `ctypes.dlopen`, and it is refused before the load.

    `CDLL(None)` is the handle on the running process, so it is the sharpest form
    of the event: one call away from every symbol the interpreter has, none of
    them named. It is refused before `dlopen` runs, which is why the assertion is
    about the refusal rather than about what the library did.
    """
    runtime = started(runtime_root, preload=("ctypes",), AUTOMATA_GUARDRAILS="off")
    try:
        code, category, _subject = caught(runtime, "__import__('ctypes').CDLL(None)")
        assert code == "permission.denied", code
        assert category == "native", category
        assert_denied(runtime, "ctypes.dlopen", "native")
    finally:
        runtime.close()


def test_the_filesystem_family_is_refused_and_recorded(runtime_root: Path) -> None:
    """`os.listdir` was an event the hook ignored, so the ring grew by zero.

    With the guardrails off, `__import__('os').listdir('/')` returned the root of
    the filesystem and nothing was recorded: `WATCHED` named `os.system`,
    `os.exec`, `os.posix_spawn` and `os.spawn`, and no other `os` event. `os` is
    already loaded, so the import opens nothing and the hook is the only layer
    left - which is why the fix is a family and not a longer sentence.
    """
    runtime = started(runtime_root, AUTOMATA_GUARDRAILS="off")
    try:
        code, category, subject = caught(runtime, "__import__('os').listdir('/')")
        assert code == "permission.denied", code
        assert category == "filesystem", category
        assert subject == "/", subject
        assert_denied(runtime, "os.listdir", "filesystem")
    finally:
        runtime.close()


def test_a_cell_that_signals_a_process_is_refused_and_recorded(
    runtime_root: Path,
) -> None:
    """`os.kill` is the sharpest `os` event: blocking `signal` exists to stop it.

    `imports.BLOCKED` refuses `signal` because "the interrupt is a signal into
    this thread, so a cell that raised one could stop a cell it does not own" -
    and `os.kill` is the same call without the module. It raised an event this
    hook did not watch, which is how a cell reached it through any module object
    it could find. Signal 0 is the permission question with no delivery, so what
    is refused here is the request rather than the effect.

    The runtime's own `os.killpg` is not caught by this: `BashHandle.kill` marks
    it `expected("bash")`, and `test_bash.py::test_kill_ends_a_live_command` is
    what keeps that true.
    """
    runtime = started(runtime_root, AUTOMATA_GUARDRAILS="off")
    try:
        code, category, subject = caught(
            runtime, "__import__('os').kill(__import__('os').getpid(), 0)"
        )
        assert code == "permission.denied", code
        assert category == "process", category
        assert str(subject).endswith(":0"), subject
        assert_denied(runtime, "os.kill", "process")
    finally:
        runtime.close()


def test_a_cell_s_own_event_inside_ai_aio_run_is_refused(
    runtime_root: Path,
) -> None:
    """The `aio` mark covers the loop, not the coroutine the cell wrote.

    `run` used to wrap all of `run_until_complete` in `expected("aio")`, so every
    audited event the cell's own coroutine raised was the runtime's. With the
    guardrails off - the mode in which the hook is the only layer left - a bare
    `__import__('os').listdir('/')` was refused, and the same call inside
    `ai.aio.run` was recorded as `('os.listdir', 'aio', 'runtime', True)` and
    returned the root.

    The window was over-broad and untested: narrowing the mark to the `asyncio`
    import and the loop left the whole suite green, which is the other half of
    the finding - nothing in the tree depended on the wide mark, and nothing
    caught it. This test is what catches it now, and the second half of it is
    there so the narrowing cannot be "fixed" by breaking the surface.
    """
    runtime = started(runtime_root, AUTOMATA_GUARDRAILS="off")
    try:
        defined = runtime.execute(
            "async def probe():\n    return __import__('os').listdir('/')\nprobe\n"
        )
        assert defined["status"] == "ok", defined
        code, category, subject = caught(runtime, "ai.aio.run(probe())")
        assert code == "permission.denied", code
        assert category == "filesystem", category
        assert subject == "/", subject
        assert_denied(runtime, "os.listdir", "filesystem")
        # The mark is still there where it belongs: the surface runs a coroutine
        # that stays inside it, and the loop the runtime built is its own work.
        done = runtime.execute(
            "async def twice(n):\n"
            "    await ai.aio.sleep(0)\n"
            "    return n * 2\n"
            "ai.aio.run(ai.aio.gather(twice(1), twice(2)))\n"
        )
        assert done["status"] == "ok", done
        assert done["result"] == "[2, 4]", done["result"]
    finally:
        runtime.close()


def test_the_environment_family_is_refused_and_recorded(runtime_root: Path) -> None:
    """`os.putenv` sets a name every `bash()` command would inherit.

    The spawn is the runtime's, so the environment it inherits is the process's -
    and a cell that could add a name to it would be choosing part of the command
    it is not allowed to start.
    """
    runtime = started(runtime_root, AUTOMATA_GUARDRAILS="off")
    try:
        code, category, subject = caught(
            runtime, "__import__('os').putenv('AUTOMATA_CELL_PROBE', '1')"
        )
        assert code == "permission.denied", code
        assert category == "environment", category
        assert subject == "AUTOMATA_CELL_PROBE", subject
        assert_denied(runtime, "os.putenv", "environment")
    finally:
        runtime.close()


def test_every_watched_event_has_a_family_that_explains_itself() -> None:
    """`WATCHED` and `_FAMILY` are two tables, and they have to agree.

    A hook that met an event with no family would raise `KeyError` inside
    `sys.addaudithook`, which is the one place an exception is least welcome; a
    family with no reason or no alternative is a refusal a model cannot act on.

    **This is not what carries the item.** It is a consistency check between two
    tables: delete a whole family from `WATCHED` - the socket events, the native
    events, the filesystem events - and this test stays green, because the two
    tables still agree about what is left. The behavioural tests above are what
    make a family more than a line: each one refuses a real attempt against a
    real runtime and reads the denial back out of the ring.
    """
    assert set(policy_audit._FAMILY) == set(policy_audit.WATCHED)
    assert set(policy_audit._FAMILY.values()) == set(policy_audit._FAMILIES)
    for family, (why, alternative) in policy_audit._FAMILIES.items():
        assert why.strip(), family
        assert alternative.strip(), family


def test_recording_without_refusing_changes_blocked_and_not_allowed(
    runtime_root: Path,
) -> None:
    """`AUTOMATA_AUDIT=record` is a diagnostic, and the record says so honestly.

    The attempt succeeds, `blocked` is False, and `allowed` is still False -
    because the policy's answer is a fact about who acted, not about a switch.
    """
    runtime = started(runtime_root, AUTOMATA_AUDIT="record", AUTOMATA_GUARDRAILS="off")
    try:
        done = runtime.execute("open('/etc/hostname').read()")
        assert done["status"] == "ok", done
        assert done["result"].startswith("'"), done
        read = runtime.execute("audit.denials(50)")
        rows = eval(str(read.get("result")), {"__builtins__": {}}, {})  # noqa: S307 - the payload is the denial a hostile open recorded
        row = [entry for entry in rows if entry["subject"] == "/etc/hostname"][-1]
        assert row["allowed"] is False, row
        assert row["blocked"] is False, row
        assert row["actor"] == "cell", row
    finally:
        runtime.close()


def test_a_record_reaches_a_file_when_one_is_named(
    runtime_root: Path, tmp_path: Path
) -> None:
    """The ring is the record a cell reads; the file is the durable copy.

    The sink lives outside the fixture the runtime starts in: the workspace is a
    directory the cell's own `bash()` writes, so a sink there is a durable copy
    the cell can append to by name, and the runtime refuses it by name.
    """
    log = tmp_path / "audit.jsonl"
    runtime = started(runtime_root, AUTOMATA_AUDIT_LOG=str(log))
    try:
        done = runtime.execute("automata.workspace.info()")
        assert done["status"] == "ok", done
    finally:
        runtime.close()
    lines = [json.loads(line) for line in log.read_text(encoding="ascii").splitlines()]
    assert lines, "the sink file is empty"
    spawns = [row for row in lines if row["event"] == "subprocess.Popen"]
    assert spawns, [row["event"] for row in lines]
    assert spawns[-1]["expected"] == "repl-tool-worker", spawns[-1]
    # Every line is one JSON object, which is what "one record per line" means.
    assert all(isinstance(row, dict) for row in lines)


def test_the_ring_is_bounded_and_the_counter_is_not(runtime_root: Path) -> None:
    """A dropped record is visible as a gap between `n` and the ring's length.

    A cell can open a file in a loop, so an unbounded log is a memory leak with a
    good reputation. The bound is on the ring; the number a record carries is not
    bounded, so the caller can see that records were dropped rather than believing
    the ring is the whole history.
    """
    runtime = started(runtime_root, AUTOMATA_GUARDRAILS="off")
    try:
        over = policy_audit.MAX_RECORDS + 200
        done = runtime.execute(
            f"for index in range({over}):\n"
            "    try:\n"
            "        open('/etc/hostname')\n"
            "    except ai.CapabilityError:\n"
            "        pass\n"
            "len(audit.records(1000000))\n"
        )
        assert done["status"] == "ok", done
        held = int(str(done["result"]))
        assert held == policy_audit.MAX_RECORDS, held
        newest = runtime.execute("audit.records(1)")
        rows = eval(str(newest.get("result")), {"__builtins__": {}}, {})  # noqa: S307 - the payload is the ring the runtime under test returned
        assert rows[0]["n"] > held, (
            f"the counter stopped at {rows[0]['n']} although {over} attempts were made"
        )
    finally:
        runtime.close()


def test_a_sink_that_cannot_write_is_counted_on_the_handle(tmp_path: Path) -> None:
    """A durable copy that stopped accepting records is a fact, not a shrug.

    The ring still holds every record, so the audit is intact; what is lost is
    the copy that survives the process, and a session that believes it is
    writing one has to be able to see that it is not. The sink is a closed file
    here because that is the one failure a test can produce without a full disk:
    every write raises `ValueError`, which is the same branch an `OSError` takes.
    """
    log = tmp_path / "audit.jsonl"
    sink = log.open("a", encoding="ascii")
    sink.close()
    before = policy_audit.handle().sink_failures
    policy_audit._state.sink = sink
    try:
        policy_audit._write_sink({"n": 1, "event": "open"})
    finally:
        policy_audit._state.sink = None
    assert policy_audit.handle().sink_failures == before + 1


def test_an_event_outside_the_watched_set_is_not_recorded(
    runtime: RuntimeProcess,
) -> None:
    """The hook watches three families, not the interpreter's whole channel.

    `exec` of the cell itself is one of the hundreds of events CPython raises; a
    hook that recorded all of them would be a log nobody can read and a cost
    every cell pays.
    """
    before = runtime.execute("audit.records(1)")
    runtime.execute("value = 1 + 1")
    after = runtime.execute("audit.records(1)")
    assert before["status"] == "ok"
    assert after["status"] == "ok"
    events = {
        row["event"]
        for row in eval(str(after.get("result")), {"__builtins__": {}}, {})  # noqa: S307 - the payload is the record the runtime under test produced
    }
    assert events <= policy_audit.WATCHED, events
