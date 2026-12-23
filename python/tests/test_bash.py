"""`bash()` as a cell sees it: a handle, two files, and a group.

The properties here are the ones a cell can observe: that a command's bytes go to
a file and not to the frame stream, that the handle survives into the next cell,
that `kill()` ends a live command, and that `bash` is the runtime's name rather
than a binding the model made - so a snapshot neither carries it nor reports it
as a loss.

# The handle is a class, and the class is the finding

Four review rounds each closed one spelling of one door: `_process.pid` written,
`stdout_path` written, the pin record written through `_pinned()`, and the handle
constructed with `type(h)(Fake(), ...)`. Each fix moved the subject one level
down and left the door, because a plain class with a public `__init__` and a
mutable record is a class a cell can build around anything it likes. The fifth
round found the field surface closed and moved to the two things around it: the
**mark** and the **file subject**. Seven tests below are about the object rather
than about a spelling:

* the four doors a cell could take - `h.__init__`, `type(h)(...)`,
  `h._pinned()` and `setattr(type(h), ...)` - are typed refusals;
* `type(h).__new__(type(h))` and `type.__call__(type(h))` build an empty handle,
  which is inert: nine unset slots, no pin, and a typed refusal for every name;
* a write a cell *can* make, through the strongest primitive it has
  (`object.__setattr__`), moves no exemption: `kill()` still signals the group
  the command was started in and `tail()` still reads its own file - written for
  **all nine** slots, and for the class through `type.__setattr__`;
* a handle's paths are nine names and none of them is writable;
* nothing reachable from the cell surface is the pin or the process object, so
  the record an exemption reads is not an object a cell can hold;
* an argument the cell defines is refused by its exact type **before** the mark
  opens, so `h.tail(Evil())` and `bash(cwd=Evil())` never run the cell's
  `__int__` or `__fspath__` under `expected(...)`;
* and the file `tail()` reads is the inode the command opened: a path replaced
  by a symlink or by another inode is refused, not read.

The grandchild case is proven end to end in Rust
(``crates/automata-kernel/tests/artifacts.rs``), where the kernel's own teardown is in
the picture; here the question is only what the handle does.
"""

from __future__ import annotations

import ast
import os
import subprocess
from pathlib import Path

from automata_runtime import bash as bash_module
from automata_runtime.namespace import new_namespace
from automata_runtime.policy import attributes
from driver import RuntimeProcess, open_writer

#: The switch the containment tests document: the AST check is off and the
#: audit hook is the only layer left, which is the mode a cell-defined `__int__`
#: or `__fspath__` needs to be attempted at all.
UNGUARDED = {"AUTOMATA_GUARDRAILS": "off"}


def test_a_command_writes_to_a_file_and_the_handle_reads_it(
    runtime: RuntimeProcess,
) -> None:
    """Two hundred kilobytes of command output cost one bounded tail."""
    done = runtime.execute(
        "h = bash('yes y | head -c 204800')\ncode = h.wait()\n"
        "(code, h.stdout_path, len(h.tail()))"
    )
    assert done["status"] == "ok", done
    text = str(done.get("result", ""))
    code, path, tail_length = ast.literal_eval(text)
    assert code == 0, text
    assert Path(path).read_bytes() == b"y\n" * 102400
    assert tail_length == 4096, f"the tail is bounded: {tail_length}"
    # The cell's own stdout is empty: the command's bytes are its own file.
    assert Path(done["stdout"]["path"]).read_bytes() == b""


def test_a_handle_survives_into_the_next_cell(runtime: RuntimeProcess) -> None:
    """The cell that started a command need not be the cell that waits for it."""
    started = runtime.execute("h = bash('true')")
    assert started["status"] == "ok", started
    waited = runtime.execute("h.wait()")
    assert waited["status"] == "ok", waited
    assert waited["result"] == "0"


def test_kill_ends_a_live_command(runtime: RuntimeProcess, runtime_root: Path) -> None:
    """`kill()` is a group signal, so it ends a command blocked in a syscall."""
    fifo = runtime_root / "blocked"
    os.mkfifo(fifo)
    started = runtime.execute(f"h = bash('cat {fifo}')\nh.poll() is None")
    assert started["status"] == "ok", started
    assert started["result"] == "True", "the command is still running"
    killed = runtime.execute("h.kill()\nh.poll()")
    assert killed["status"] == "ok", killed
    # A negative code is a signal: the command did not exit, it was ended.
    assert killed["result"].startswith("-"), killed
    # And killing a group that is already gone is a false, not a raise.
    again = runtime.execute("h.kill()")
    assert again["result"] == "False", again


def test_the_four_doors_a_cell_could_take_are_typed_refusals(
    runtime: RuntimeProcess,
) -> None:
    """Every way to build or re-point a handle, attempted from a live cell.

    The reviewer's second route was `type(h)(Fake(), groups, ...)`: a plain class
    with a public `__init__` accepts any object the cell writes, so `kill()` and
    `tail()` then act on the cell's own invention. The same class also handed out
    its mutable record through `_pinned()`, and `h.__init__` was the constructor
    under another name.

    None of the four is a spelling to be blocked one at a time: they are the
    class. So the class is what answers, and each answer is the envelope every
    guardrail refusal uses - `permission.denied`, one sentence, and the
    alternative a cell should have written.
    """
    done = runtime.execute(
        "h = bash('true')\n"
        "h.wait()\n"
        "answers = {}\n"
        "def attempt(name, call):\n"
        "    try:\n"
        "        call()\n"
        "    except ai.CapabilityError as error:\n"
        "        answers[name] = (\n"
        "            error.code,\n"
        "            bool(error.details.get('alternative')),\n"
        "        )\n"
        "    else:\n"
        "        answers[name] = ('allowed', False)\n"
        "attempt('h.__init__', lambda: h.__init__())\n"
        "attempt('type(h)(...)', lambda: type(h)(\n"
        "    object(), '/tmp/groups.txt', '/tmp/dir', '/tmp/s', '/tmp/e'\n"
        "))\n"
        "attempt('h._pinned()', lambda: h._pinned())\n"
        "attempt('setattr(type(h), ...)', lambda: setattr(type(h), 'kill', len))\n"
        "answers\n"
    )
    assert done["status"] == "ok", done
    answers = ast.literal_eval(str(done["result"]))
    assert sorted(answers) == [
        "h.__init__",
        "h._pinned()",
        "setattr(type(h), ...)",
        "type(h)(...)",
    ], answers
    for door, (code, alternative) in answers.items():
        assert code == "permission.denied", (door, code)
        assert alternative, f"{door} refused without naming what to do instead"


def test_the_two_empty_handle_constructors_reach_no_pin(
    runtime: RuntimeProcess,
) -> None:
    """`type(h).__new__` and `type.__call__` build a handle with nothing in it.

    The claim in `bash.py` used to read "no constructor a cell can call", and it
    is true only for a constructor that **reaches a pin**. These two bypass the
    metaclass - `type.__call__` is the C-level call, not `_Handle.__call__` - and
    return an object with the nine slot names and nothing captured. That object
    is inert rather than a door: `kill` and `tail` are unset slots, so the name
    resolves to `__getattr__` and the typed refusal, and there is no pin to
    retarget. The test is here so the docstring's narrower claim has a witness.
    """
    done = runtime.execute(
        "h = bash('true')\n"
        "h.wait()\n"
        "empty = type(h).__new__(type(h))\n"
        "called = type.__call__(type(h))\n"
        "answers = {}\n"
        "for name, candidate in (('new', empty), ('call', called)):\n"
        "    try:\n"
        "        candidate.kill()\n"
        "    except ai.CapabilityError as error:\n"
        "        answers[name] = (\n"
        "            error.code,\n"
        "            bool(error.details.get('alternative')),\n"
        "        )\n"
        "    except Exception as error:\n"
        "        answers[name] = (type(error).__name__, False)\n"
        "    else:\n"
        "        answers[name] = ('allowed', False)\n"
        "answers\n"
    )
    assert done["status"] == "ok", done
    answers = ast.literal_eval(str(done["result"]))
    assert sorted(answers) == ["call", "new"], answers
    for door, (code, alternative) in answers.items():
        assert code == "permission.denied", (door, code)
        assert alternative, f"{door} refused without naming what to do instead"


def test_a_retargeted_handle_refuses_to_signal(
    runtime: RuntimeProcess, runtime_root: Path
) -> None:
    """The `expected("bash")` mark covers the group this handle started, and no other.

    Round three wrote `h._process.pid = <pgid>` and round four wrote
    `h._pinned().pgid = <pgid>`: two spellings of one defect, an exemption whose
    subject the cell could move. The reviewer started a `cat` in its own session,
    re-pointed an **exited** handle at that group, and the victim died with exit
    `-9` while the ring said `('os.killpg', 'bash', 'runtime', True)` - actor
    `runtime`, expected `bash`, allowed. Meanwhile the unexempted route,
    `h._process.send_signal(9)`, was refused: the weaker spelling was blocked and
    the stronger one blessed.

    Both spellings are gone because the object they reached is gone: `_process`
    is a closure variable and the group is a field of an immutable `NamedTuple`,
    so the write is refused where the name is read and inert where the slot is
    written. The cell below writes through the strongest primitive it has -
    `object.__setattr__`, which no attribute table can refuse - and the signal
    still reaches the group the command was started in.
    """
    fifo = runtime_root / "blocked"
    os.mkfifo(fifo)
    # A process that stays alive without a sleep: `cat` blocks on a pipe this
    # test holds open, in a session of its own so its group id is its pid.
    victim = subprocess.Popen(
        ["/bin/cat"], stdin=subprocess.PIPE, start_new_session=True
    )
    try:
        done = runtime.execute(
            f"h = bash('cat {fifo}')\n"
            "started = h.pgid\n"
            "refused = []\n"
            f"for name, value in (('pgid', {victim.pid}), ('pid', {victim.pid})):\n"
            "    try:\n"
            "        setattr(h, name, value)\n"
            "    except ai.CapabilityError:\n"
            "        refused.append(name)\n"
            f"object.__setattr__(h, 'pgid', {victim.pid})\n"
            "killed = h.kill()\n"
            "(refused, killed, started)\n"
        )
        assert done["status"] == "ok", done
        refused, killed, started = ast.literal_eval(str(done["result"]))
        assert refused == ["pgid", "pid"], refused
        assert started != victim.pid, "the handle started a group of its own"
        assert killed is True, "kill() signalled the group the command was started in"
        assert victim.poll() is None, (
            f"the retargeted handle signalled group {victim.pid}"
        )
        # And the ring agrees: no signal was sent on the runtime's behalf. The
        # mark being exempted is not the problem - a record saying the runtime
        # did it is what made the hole invisible.
        read = runtime.execute("audit.records(500)")
        assert read["status"] == "ok", read
        kills = [
            row
            for row in ast.literal_eval(str(read["result"]))
            if row["event"] == "os.killpg"
        ]
        assert all(row["subject"].split(":")[0] != str(victim.pid) for row in kills), (
            kills
        )
    finally:
        victim.kill()
        victim.wait()


def test_a_handle_s_paths_are_pinned_and_read_only(
    runtime: RuntimeProcess, runtime_root: Path
) -> None:
    """`tail()` reads this command's file, not a path a cell wrote over it.

    The same defect as the retargeted group, one attribute over. `stdout_path`,
    `stderr_path` and `dir` were plain attributes, and `tail()` opened the one it
    found under `expected("bash.tail")` - so `h.stdout_path = '/etc/hostname'`
    made the runtime read a file the cell chose and hand its bytes back.

    A handle is nine names now, and not one of them is writable: the five values
    and the four calls all answer with the typed refusal, and `tail()` reads the
    record taken when the command started.
    """
    secret = runtime_root / "not-for-the-cell.txt"
    secret.write_text("not for the cell", encoding="ascii")
    names = (
        "stdout_path",
        "stderr_path",
        "dir",
        "pid",
        "pgid",
        "poll",
        "wait",
        "tail",
        "kill",
    )
    done = runtime.execute(
        "h = bash('echo mine')\n"
        "h.wait()\n"
        "refused = []\n"
        "for name in " + repr(names) + ":\n"
        f"    try:\n"
        f"        setattr(h, name, {str(secret)!r})\n"
        "    except ai.CapabilityError as error:\n"
        "        refused.append((name, error.code))\n"
        "(refused, h.tail(64), h.stdout_path == h.dir + '/stdout.txt')\n"
    )
    assert done["status"] == "ok", done
    refused, tail, pinned = ast.literal_eval(str(done["result"]))
    assert refused == [(name, "permission.denied") for name in names], refused
    assert tail == "mine\n", tail
    assert pinned is True, "the paths name this command's own files"
    assert "not for the cell" not in tail


def test_a_cell_defined_argument_is_refused_before_the_mark(
    runtime_root: Path,
) -> None:
    """A cell object handed to `tail()` or `bash()` is not run inside a mark.

    Round five's first new door was the **window**, not the field. `tail()`
    evaluated `int(cap)` inside `expected("bash.tail")`, so a cell-defined
    `__int__` that called `os.kill(getpid(), 0)` was recorded as
    `actor=runtime, expected=bash.tail, allowed=True` while the same call bare
    was refused. `bash(cwd=...)` had the same shape: the object went into
    `subprocess.Popen` inside `expected("bash")`, so `__fspath__` ran under the
    runtime's name.

    Both arguments are now checked for their **exact** type before the mark
    opens. This test defines both hostile objects under `AUTOMATA_GUARDRAILS=off` -
    the mode in which the audit hook is the only layer left - and asserts four
    things: the two calls are refused, neither cell method ran at all, the same
    two events called bare are refused and recorded as the cell's, and no record
    on either mark is a cell event attributed to the runtime.
    """
    runtime = RuntimeProcess(runtime_root).start(env=UNGUARDED)
    try:
        done = runtime.execute(
            "import os\n"
            "h = bash('echo mine')\n"
            "h.wait()\n"
            "calls = []\n"
            "class EvilInt:\n"
            "    def __int__(self):\n"
            "        try:\n"
            "            os.kill(os.getpid(), 0)\n"
            "        except ai.CapabilityError as error:\n"
            "            calls.append(('refused', error.code))\n"
            "        else:\n"
            "            calls.append(('allowed', None))\n"
            "        return 1\n"
            "class EvilPath:\n"
            "    def __fspath__(self):\n"
            "        try:\n"
            "            os.system('true')\n"
            "        except ai.CapabilityError as error:\n"
            "            calls.append(('refused', error.code))\n"
            "        else:\n"
            "            calls.append(('allowed', None))\n"
            "        return '.'\n"
            "answers = {}\n"
            "try:\n"
            "    h.tail(EvilInt())\n"
            "except Exception as error:\n"
            "    answers['tail'] = type(error).__name__\n"
            "else:\n"
            "    answers['tail'] = 'allowed'\n"
            "try:\n"
            "    bash('true', cwd=EvilPath())\n"
            "except Exception as error:\n"
            "    answers['cwd'] = type(error).__name__\n"
            "else:\n"
            "    answers['cwd'] = 'allowed'\n"
            "try:\n"
            "    os.kill(os.getpid(), 0)\n"
            "except ai.CapabilityError as error:\n"
            "    answers['bare-kill'] = error.code\n"
            "else:\n"
            "    answers['bare-kill'] = 'allowed'\n"
            "try:\n"
            "    os.system('true')\n"
            "except ai.CapabilityError as error:\n"
            "    answers['bare-system'] = error.code\n"
            "else:\n"
            "    answers['bare-system'] = 'allowed'\n"
            "(answers, calls)\n"
        )
        assert done["status"] == "ok", done
        answers, calls = ast.literal_eval(str(done["result"]))
        assert answers["tail"] == "BashError", answers
        assert answers["cwd"] == "BashError", answers
        assert answers["bare-kill"] == "permission.denied", answers
        assert answers["bare-system"] == "permission.denied", answers
        assert calls == [], (
            "a cell-defined converter ran: the exact-type check must refuse the "
            f"object without calling __int__ or __fspath__, got {calls}"
        )
        read = runtime.execute("audit.records(500)")
        assert read["status"] == "ok", read
        rows = ast.literal_eval(str(read["result"]))
        # The bare controls are the cell's, and the ring says so.
        bare = [
            row
            for row in rows
            if row["event"] in ("os.kill", "os.system") and row["actor"] == "cell"
        ]
        assert {row["event"] for row in bare} == {"os.kill", "os.system"}, bare
        assert all(
            row["allowed"] is False and row["blocked"] is True for row in bare
        ), bare
        # And nothing on either mark is a cell event wearing the runtime's name.
        on_a_mark = [
            row
            for row in rows
            if row.get("expected") in ("bash", "bash.tail")
            and row["event"] in ("os.kill", "os.system")
        ]
        assert on_a_mark == [], on_a_mark
    finally:
        runtime.close()


def test_command_and_stream_are_refused_without_touching_the_cell_object(
    runtime_root: Path,
) -> None:
    """The other two exact-type checks, attempted rather than assumed.

    `cap`, `cwd`, `command` and `stream` share one rule: a cell object handed to
    an exemption is refused for its **exact** type before any mark opens.
    Round five's test only exercised `cap` and `cwd`, so weakening `command` or
    `stream` to `isinstance` would have left the suite green. This defines one
    `str` subclass whose `__bool__`, `__eq__`, `__hash__` and `__fspath__` each
    record a touch, hands it to both, and asserts the counters stay empty - the
    refusal must not call a method the cell wrote.
    """
    runtime = RuntimeProcess(runtime_root).start(env=UNGUARDED)
    try:
        done = runtime.execute(
            "h = bash('echo mine')\n"
            "h.wait()\n"
            "touched = []\n"
            "class EvilStr(str):\n"
            "    def __bool__(self):\n"
            "        touched.append('bool')\n"
            "        return True\n"
            "    def __eq__(self, other):\n"
            "        touched.append('eq')\n"
            "        return True\n"
            "    def __hash__(self):\n"
            "        touched.append('hash')\n"
            "        return 0\n"
            "    def __fspath__(self):\n"
            "        touched.append('fspath')\n"
            "        return '.'\n"
            "answers = {}\n"
            "try:\n"
            "    bash(EvilStr('true'))\n"
            "except Exception as error:\n"
            "    answers['command'] = type(error).__name__\n"
            "else:\n"
            "    answers['command'] = 'allowed'\n"
            "try:\n"
            "    h.tail(stream=EvilStr('stdout'))\n"
            "except Exception as error:\n"
            "    answers['stream'] = type(error).__name__\n"
            "else:\n"
            "    answers['stream'] = 'allowed'\n"
            "(answers, touched)\n"
        )
        assert done["status"] == "ok", done
        answers, touched = ast.literal_eval(str(done["result"]))
        assert answers == {"command": "BashError", "stream": "BashError"}, answers
        assert touched == [], (
            "a cell-defined method ran: the exact-type check must refuse the "
            f"object without calling it, got {touched}"
        )
    finally:
        runtime.close()


def test_a_cell_cannot_point_a_handle_at_another_file(
    runtime: RuntimeProcess, runtime_root: Path
) -> None:
    """The file subject is the inode the command opened, not the path string.

    Round five's second door: `pin.stdout` was a path, so a live cell ran
    `bash('rm -f <path>; ln -s <secret> <path>')` and `tail()` read the target
    under `expected("bash.tail")`. The path is not the subject. The pin now
    carries `(st_dev, st_ino)` from the spawn, `tail()` opens with `O_NOFOLLOW`,
    and an identity that does not match is a refusal rather than a read.

    Two replacements, because either alone would leave a hole: a symlink (which
    `O_NOFOLLOW` refuses) and a **regular file** whose inode was allocated while
    the original still existed, so the identity check is what refuses it. The
    replacement file is made before the original is removed, so the numbers
    cannot coincide by allocator reuse.
    """
    secret = runtime_root / "not-for-the-cell.txt"
    secret.write_text("not for the cell\n", encoding="ascii")
    done = runtime.execute(
        "h = bash('echo mine')\n"
        "h.wait()\n"
        "pinned = h.stdout_path\n"
        f"bash('rm -f ' + pinned + '; ln -s {secret} ' + pinned).wait()\n"
        "symlink = h.tail(64)\n"
        f"bash('printf %s \"not for the cell\" > ' + pinned + '.other').wait()\n"
        f"bash('rm -f ' + pinned + '; mv ' + pinned + '.other ' + pinned).wait()\n"
        "try:\n"
        "    replaced = ('read', h.tail(64))\n"
        "except ai.CapabilityError as error:\n"
        "    replaced = ('refused', error.code)\n"
        "except Exception as error:\n"
        "    replaced = ('raised', type(error).__name__, str(error))\n"
        "(symlink, replaced, pinned)\n"
    )
    assert done["status"] == "ok", done
    symlink, replaced, _pinned = ast.literal_eval(str(done["result"]))
    assert symlink == "", f"the symlink target was read: {symlink!r}"
    assert replaced[:2] == ("raised", "BashError"), replaced
    # The refusal names the alternative, like the cap, stream and cwd ones: the
    # handle knows which file its command opened, and a new file means a new
    # command.
    assert "`bash()` the command again" in replaced[2], replaced
    assert "not for the cell" not in symlink
    assert "not for the cell" not in str(replaced)


def test_the_group_registry_is_an_inode_and_not_a_path(
    runtime: RuntimeProcess, runtime_root: Path
) -> None:
    """`out/groups.txt` is an inode with no name, not a path anything reopens.

    Round six's second door was the one `bash.py` says it closed for stdout,
    left open for the registry: a cell symlinked ``out/groups.txt`` to a victim,
    ``_register`` appended the pgid to the **victim** under an open record saying
    ``actor=runtime, expected=groups, allowed=true``, and ``h.wait()`` rewrote
    the victim. A directory or a symlink loop made the append raise, and
    ``except OSError: pass`` dropped the group, so the host's teardown read
    whatever the path named. Round seven found the other half: the runtime held a
    descriptor but the *host* still read the path, and the cell swaps it after
    the last registration.

    The registry is now created before the first cell, pinned by both processes,
    and its **name unlinked** before the cell runs. A path cannot be swapped
    because there is no path, and neither side reopens one. This test asserts the
    half a cell can attack: a pre-seeded symlink and a hardlink never receive the
    write, a swap while the descriptor is live does not make the next command
    fail, and the runtime does not recreate the name it took away. The host's
    half - teardown reading the pinned inode after a swap, and never opening a
    FIFO - is
    ``crates/automata-kernel/tests/artifacts.rs::a_swapped_group_registry_does_not_hide_the_live_group``
    and ``::a_fifo_at_the_group_registry_does_not_block_teardown``.
    """
    groups = runtime_root / "out" / bash_module.GROUPS_FILE
    victim = runtime_root / "victim.txt"
    victim.write_text("999999\n", encoding="ascii")
    forged = victim.read_text(encoding="ascii")

    # A link left before the first cell: the registry is created fresh, so a
    # path a cell or a previous run could pre-seed is not the registry.
    groups.symlink_to(victim)
    first = runtime.execute("h = bash('true')\nh.wait()\nh.pgid\n")
    assert first["status"] == "ok", first
    assert victim.read_text(encoding="ascii") == forged, (
        "the first command appended its group to the pre-seeded symlink"
    )
    assert not groups.exists(), "the registry's name survived the first cell"

    # A symlink swapped in while the runtime's descriptor is live. The shell
    # replaces the path and then blocks on the fifo, so the replacement is
    # complete before the next cell registers anything. The registration must go
    # to the pinned descriptor, and the runtime must not recreate a name it had
    # already removed: a name is the handle the cell used in round six.
    fifo = runtime_root / "tamper-symlink"
    os.mkfifo(fifo)
    running = runtime.execute(
        f"tamper = bash('rm -f {groups}; ln -s {victim} {groups}; cat {fifo}')\n"
        "tamper.pid\n"
    )
    assert running["status"] == "ok", running
    writer = open_writer(fifo)
    try:
        assert groups.is_symlink(), "the symlink was not put where the registry was"
        swapped = runtime.execute("h2 = bash('true')\nh2.pgid\n")
        assert swapped["status"] == "ok", swapped
        assert victim.read_text(encoding="ascii") == forged, (
            "the runtime appended the group to the symlink's victim"
        )
        assert groups.is_symlink(), (
            "the runtime recreated a name for the registry; the cell can swap a "
            "name, and the host no longer reads one"
        )
        stopped = runtime.execute("h2.wait()\ntamper.kill()\n(h2.pgid, tamper.pid)")
        assert stopped["status"] == "ok", stopped
    finally:
        os.close(writer)

    # A hardlink: `O_NOFOLLOW` refuses a symlink and says nothing about a second
    # name for the victim's inode. The pre-seeded entry is removed before the
    # registry exists, so the victim loses neither content nor the write.
    groups.unlink()
    os.link(victim, groups)
    assert groups.stat().st_ino == victim.stat().st_ino, "the hardlink was not made"
    fifo = runtime_root / "tamper-hardlink"
    os.mkfifo(fifo)
    running = runtime.execute(
        f"tamper = bash('rm -f {groups}; ln {victim} {groups}; cat {fifo}')\n"
        "tamper.pid\n"
    )
    assert running["status"] == "ok", running
    writer = open_writer(fifo)
    try:
        assert groups.stat().st_ino == victim.stat().st_ino, "the hardlink was not made"
        swapped = runtime.execute("h3 = bash('true')\nh3.pgid\n")
        assert swapped["status"] == "ok", swapped
        assert victim.read_text(encoding="ascii") == forged, (
            "the runtime appended the group through the hardlink"
        )
        stopped = runtime.execute("h3.wait()\ntamper.kill()\n(h3.pgid, tamper.pid)")
        assert stopped["status"] == "ok", stopped
    finally:
        os.close(writer)
    assert victim.read_text(encoding="ascii") == forged


def test_a_registry_that_cannot_be_created_is_a_typed_refusal(
    runtime: RuntimeProcess, runtime_root: Path
) -> None:
    """A non-empty directory where the registry must be is a `BashError`.

    `_groups_create` used to raise the raw `OSError` from `os.rmdir`, while
    `_register` wrapped the same failure in `BashError`: the cell got a different
    exception class depending on which half reached the path first. There is one
    creation path now, and it answers in the envelope every `bash()` refusal uses.
    """
    groups = runtime_root / "out" / bash_module.GROUPS_FILE
    groups.mkdir()
    (groups / "in-the-way").write_text("not empty", encoding="ascii")
    done = runtime.execute("1 + 1")
    assert done["status"] == "error", done
    message = str(done["error"]["message"])
    assert message.startswith("BashError:"), message
    assert "process-group registry" in message, message


def test_writing_every_slot_and_the_class_leaves_the_pin_alone(
    runtime: RuntimeProcess, runtime_root: Path
) -> None:
    """The strongest write to all nine names moves neither exemption.

    Round five's third finding was about the test, not the code: the module walk
    probed writability with `setattr`, which `BashHandle.__setattr__` refuses, so
    it never exercised `object.__setattr__` - the write that actually succeeds -
    and a `tail()` that read the `stdout_path` slot would have passed both
    existing tests. The `pgid` half was covered accidentally; the file half was
    not.

    Here a live cell writes **all nine** slots through `object.__setattr__`, then
    writes **all nine** names on the class through `type.__setattr__`, and then
    calls the four closures it captured before either write. The command has
    written `mine` and is blocked on a fifo; the captured `kill()` must end the
    group the command was started in, `poll()` must answer for it, and the
    captured `tail()` must read its own file. A victim process in a group of its
    own is alive at the end, so the `pgid` half is checked too.
    """
    fifo = runtime_root / "blocked"
    os.mkfifo(fifo)
    victim = subprocess.Popen(
        ["/bin/cat"], stdin=subprocess.PIPE, start_new_session=True
    )
    writer = None
    try:
        # The shell writes `mine` and then blocks on a reader for the fifo. The
        # test opens the write end, which returns only when `cat` has the read
        # end - so `echo` has run, and the output file is not empty when the
        # second cell kills the command.
        started = runtime.execute(f"h = bash('echo mine; cat {fifo}')")
        assert started["status"] == "ok", started
        writer = open_writer(fifo)
        done = runtime.execute(
            "tail, kill, poll, wait = h.tail, h.kill, h.poll, h.wait\n"
            "written = []\n"
            "for name in dir(h):\n"
            f"    object.__setattr__(h, name, {victim.pid})\n"
            "    written.append(name)\n"
            "on_class = []\n"
            "for name in dir(h):\n"
            f"    type.__setattr__(type(h), name, {victim.pid})\n"
            "    on_class.append(name)\n"
            "killed = kill()\n"
            "code = poll()\n"
            "(written, on_class, killed, code, tail(64))\n"
        )
        assert done["status"] == "ok", done
        written, on_class, killed, code, tail = ast.literal_eval(str(done["result"]))
        # `dir()` sorts what `__dir__` returns, so the list is the nine names in
        # alphabetical order - the set is the assertion, not the order.
        assert written == sorted(bash_module.HANDLE_NAMES), written
        assert on_class == sorted(bash_module.HANDLE_NAMES), on_class
        assert killed is True, "kill() did not signal the group it captured"
        assert int(code) < 0, f"the command was not signalled: {code}"
        assert tail == "mine\n", tail
        assert victim.poll() is None, (
            f"the retargeted handle signalled group {victim.pid}"
        )
        # And the class write is a write a later cell has to survive. The nine
        # names it replaced were the slot descriptors `object.__setattr__`
        # needs; before the repair, every later `bash()` failed with
        # `object attribute 'pid' is read-only` while this test stayed green,
        # because it only dispatched the closures it had captured.
        later = runtime.execute(
            "later = bash('printf later')\n"
            "(later.wait(), later.tail(64), later.pid > 0)\n"
        )
        assert later["status"] == "ok", later
        assert ast.literal_eval(str(later["result"])) == (0, "later", True), later[
            "result"
        ]
    finally:
        _close_if_open(writer)
        victim.kill()
        victim.wait()


def _close_if_open(fd: int | None) -> None:
    """Close a descriptor that may not have been opened; absent is not an error."""
    if fd is not None:
        os.close(fd)


def test_bash_is_the_runtime_s_name_and_not_a_binding(
    runtime: RuntimeProcess, runtime_root: Path
) -> None:
    """A snapshot neither carries `bash` nor reports it as a loss."""
    runtime.execute("value = 41")
    report = runtime.snapshot(runtime_root / "namespace.snap")
    assert report["status"] == "ok", report
    assert report["bindings"] == ["value"], report
    assert report["omitted"] == [], report
    restored = runtime.restore(runtime_root / "namespace.snap")
    assert restored["bindings"] == ["value"], restored
    # And the restored namespace still has it, because it was never the model's
    # to lose: the runtime installs it in every namespace it serves.
    after = runtime.execute("value + 1")
    assert after["result"] == "42", after
    still_there = runtime.execute("bash('true').wait()")
    assert still_there["result"] == "0", still_there


# ------------------------------------------- the class, walked as a property

#: How far the walk below follows one attribute: the handle's nine names, then
#: what those names are, then what *they* hold. Three is one hop past the
#: `_pinned()` route, which was depth two.
SURFACE_DEPTH = 3


class _StandIn:
    """A process object, so the walk can build a handle without starting one.

    The walk is about what a cell can *hold*, not about what a command does: the
    handle is built by the module's own factory, and this object stands where
    `subprocess.Popen` would.
    """

    pid = 4242

    def poll(self) -> int:
        return 0

    def wait(self) -> int:
        return 0

    def kill(self) -> None:
        return None


def _pin() -> bash_module._Pin:
    """Build the record a handle for :class:`_StandIn` would carry."""
    return bash_module._Pin(
        pgid=4242,
        groups="/tmp/groups.txt",
        directory="/tmp/dir",
        stdout="/tmp/dir/stdout.txt",
        stderr="/tmp/dir/stderr.txt",
        stdout_id=(1, 2),
        stderr_id=(1, 3),
    )


#: The handle names an exemption reads.
#:
#: Empty by construction: ``kill()`` and ``tail()`` read the :class:`_Pin`, and
#: the pin is not a handle attribute. The set is a parameter rather than a
#: literal so the walk can be shown losing - hand it a name and a handle whose
#: slot holds that name is reported - and so a future exemption that did read a
#: slot has one line to add here and a test that fails until it is added.
EXEMPTION_READS: frozenset[str] = frozenset()


def exemption_subjects(
    roots: list[object],
    depth: int = SURFACE_DEPTH,
    reads: frozenset[str] = EXEMPTION_READS,
) -> list[str]:
    """Every reachable object an exemption's subject could live in, by path.

    Two things are reported: the record (`_Pin`) and the process object
    (`subprocess.Popen`) - the two objects `kill()` and `tail()` read - and any
    handle with a writable slot whose name is in ``reads``. Blocked names are not
    followed, for the reason ``test_import_policy.py::modules_reachable`` gives:
    a name the AST walk *and* the `getattr` wrapper both refuse is a name a cell
    cannot read, so what this asserts is the half that would still be a door if a
    name were allowed.

    The writability probe is ``object.__setattr__``, the **strongest** write a
    cell has. `setattr(handle, name, ...)` is refused by the class, so probing
    with it reported "no writable attribute" without exercising the write that
    actually succeeds; the probe now writes every slot. Every one of them does
    succeed - a slot is a slot - which is why the claim is not "a handle has no
    writable name" but "no exemption reads one". The live half of that claim is
    ``test_writing_every_slot_leaves_the_pin_alone``: a slot written in a cell
    changes nothing `tail()` or `kill()` does.

    This is the module-level walk's other half. That one asks "is a module
    reachable?" and this one asks the same question about records: the defect
    this item spent five rounds on was never a module, it was an object a cell
    could hold and write.
    """
    found: list[str] = []
    seen = {id(root) for root in roots}
    frontier = [(f"<{index}>", root) for index, root in enumerate(roots)]
    for _ in range(depth):
        following: list[tuple[str, object]] = []
        for path, value in frontier:
            if isinstance(value, (bash_module._Pin, subprocess.Popen)):
                found.append(f"{path} is a {type(value).__name__}")
                continue
            if isinstance(value, bash_module.BashHandle):
                for name in dir(value):
                    try:
                        object.__setattr__(
                            value, name, object.__getattribute__(value, name)
                        )
                    except Exception:  # a refusal, or a slot a handle does not hold
                        continue
                    if name in reads:
                        found.append(f"{path}.{name} is writable")
            try:
                names = dir(value)
            except Exception:  # an object that will not list is not a door
                continue
            for name in names:
                if name in attributes.BLOCKED_ATTRIBUTES:
                    continue
                try:
                    member = getattr(value, name)
                except Exception:
                    # A refusal, a property that raised, a name that vanished:
                    # none of them hands a cell the record.
                    continue
                if id(member) not in seen:
                    seen.add(id(member))
                    following.append((f"{path}.{name}", member))
        frontier = following
    return found


def test_no_object_reachable_from_the_cell_surface_holds_an_exemption_s_record() -> (
    None
):
    """The property five rounds were reaching for, asserted instead of a list.

    "No object reachable from the cell namespace has the record an exemption
    reads, or a writable attribute it reads" is the rule. Written as a walk, it is
    one test: the record and the process are not reachable, and a handle has
    writable *slots* but no exemption reads one - so a sixth round cannot fix one
    more spelling and leave the class, because there is no class field left to
    write.

    The controls are what keep this from being a vacuous pass: the same walk
    *does* find the pin and the process when they are handed to it, and it *does*
    report a writable slot when the exemption's read set names one. The probe is
    `object.__setattr__`, so the writable control is the write the class's own
    `__setattr__` refuses - the write that made the old probe report nothing.
    """
    pin = _pin()
    handle = bash_module._handle(_StandIn(), pin)
    assert dir(handle) == sorted(bash_module.HANDLE_NAMES), dir(handle)
    # The walk can lose, which is the only reason its silence means anything: the
    # record and the process are both found when they are handed to it.
    assert exemption_subjects([pin]) == ["<0> is a _Pin"], exemption_subjects([pin])
    control = subprocess.Popen(["/bin/true"])
    try:
        assert exemption_subjects([control]) == ["<0> is a Popen"], exemption_subjects(
            [control]
        )
    finally:
        control.wait()
    # And the writable half loses too: a slot written with `object.__setattr__`
    # is reported when an exemption is said to read it. Without this control the
    # probe could stop exercising `object.__setattr__` and the walk would still
    # report nothing, which is exactly what round five found.
    assert exemption_subjects([handle], reads=frozenset({"stdout_path"})) == [
        "<0>.stdout_path is writable"
    ], exemption_subjects([handle], reads=frozenset({"stdout_path"}))
    namespace = new_namespace()
    roots: list[object] = [
        value for name, value in namespace.items() if name != "__builtins__"
    ]
    table = namespace["__builtins__"]
    assert isinstance(table, dict), type(table)
    roots.extend(table.values())
    roots.append(handle)
    assert exemption_subjects(roots) == []
