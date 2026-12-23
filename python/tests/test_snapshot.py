"""Snapshot and restore: a namespace that survives the process that made it.

The test that matters is `test_a_snapshot_survives_the_process_that_made_it`:
it binds values, snapshots, **kills the interpreter**, starts a new one, restores,
and then asks the new interpreter to compute with the old bindings. A frame that
round-trips proves the encoder; a value that is still correct in a second process
proves the runtime.
"""

from __future__ import annotations

import json
import pickle
from pathlib import Path

from driver import RuntimeProcess, fixture_dir, remove_fixture

#: A cell that binds one of everything a snapshot is supposed to carry: a plain
#: value, a container, a lambda (which plain `pickle` cannot do), a function
#: defined in the cell, a closure over a cell-local name, and a class instance.
BIND_EVERYTHING = """
import math

answer = 42
grid = {'a': [1, 2, 3], 'b': {'nested': True}}
scale = lambda value: value * 3


def area(radius):
    return math.pi * radius ** 2


def make_adder(step):
    def add(value):
        return value + step

    return add


add_five = make_adder(5)


class Point:
    def __init__(self, x, y):
        self.x = x
        self.y = y

    def norm(self):
        return (self.x ** 2 + self.y ** 2) ** 0.5


origin_offset = Point(3, 4)
"""


def test_a_snapshot_survives_the_process_that_made_it(runtime_root: Path) -> None:
    """The item's first reviewer test: kill, restore, the values are still right.

    Nothing about this is a frame round-trip. The first interpreter is killed with
    `SIGKILL` - no shutdown, no drain, no chance to flush - and the second one
    starts from an empty namespace and computes with what came back.
    """
    snapshot_path = runtime_root / "namespace.snap"
    first = RuntimeProcess(runtime_root).start()
    try:
        assert first.execute(BIND_EVERYTHING)["status"] == "ok"
        report = first.snapshot(snapshot_path)
        assert report["status"] == "ok", report
        assert report["omitted"] == [], report
        assert set(report["bindings"]) >= {
            "answer",
            "grid",
            "scale",
            "area",
            "add_five",
            "origin_offset",
            "Point",
        }
        assert snapshot_path.is_file()
        assert report["bytes"] == snapshot_path.stat().st_size
    finally:
        first.kill()

    second = RuntimeProcess(runtime_root).start()
    try:
        # The identity the first process's frame reported: the name between
        # the two requests is the cell's, and this is what the runtime checks.
        restored = second.restore(snapshot_path, identity=report["identity"])
        assert restored["status"] == "ok", restored
        assert restored["omitted"] == [], restored
        assert set(restored["bindings"]) == set(report["bindings"])

        # The values, not the frames: each of these computes with a binding the
        # dead process made.
        assert second.execute("answer + 1")["result"] == "43"
        assert second.execute("grid['b']['nested']")["result"] == "True"
        assert second.execute("scale(4)")["result"] == "12"
        assert second.execute("round(area(2), 6)")["result"] == "12.566371"
        assert second.execute("add_five(10)")["result"] == "15"
        assert second.execute("origin_offset.norm()")["result"] == "5.0"
        assert second.execute("Point(6, 8).norm()")["result"] == "10.0"
    finally:
        second.close()


def test_a_snapshot_reports_the_backend_that_wrote_it(runtime: RuntimeProcess) -> None:
    snapshot_path = Path(str(runtime.root)) / "ns.snap"
    runtime.execute("value = 1")
    report = runtime.snapshot(snapshot_path)
    # `dill` is the pinned dependency and the reason a lambda survives; the
    # report names it rather than leaving a reader to guess.
    assert report["backend"] == "dill", report
    assert report["bindings"] == ["value"]


def test_a_lambda_and_a_closure_survive_only_because_of_the_pin(
    runtime_root: Path,
) -> None:
    """What the pin buys, stated as a test rather than as a claim.

    Plain `pickle` cannot serialize a lambda or a function defined in a cell; the
    runtime can, and the difference is the one dependency the runtime has.
    """
    snapshot_path = runtime_root / "closures.snap"
    first = RuntimeProcess(runtime_root).start()
    try:
        first.execute("double = lambda x: x * 2\ntriple = lambda x: double(x) + x")
        report = first.snapshot(snapshot_path)
    finally:
        first.kill()
    second = RuntimeProcess(runtime_root).start()
    try:
        second.restore(snapshot_path, identity=report["identity"])
        assert second.execute("triple(7)")["result"] == "21"
    finally:
        second.close()


def test_a_binding_that_cannot_be_pickled_is_named_and_the_rest_travel(
    runtime: RuntimeProcess, runtime_root: Path
) -> None:
    """The snapshot half: a value no serializer can carry is named, not dropped.

    A generator is the case. The report lists it under ``omitted`` with the
    closed-set reason ``unpicklable`` and the other bindings travel, which is the
    difference between a namespace that lost a name and one that pretends it did
    not.
    """
    snapshot_path = runtime_root / "partial.snap"
    done = runtime.execute(
        "keep = 'this one travels'\nfragile = (index for index in range(3))"
    )
    assert done["status"] == "ok", done
    report = runtime.snapshot(snapshot_path)
    assert report["status"] == "ok", report
    omitted = {entry["name"]: entry["reason"] for entry in report["omitted"]}
    assert omitted.get("fragile") == "unpicklable", report
    assert report["bindings"] == ["keep"], report


def test_a_binding_whose_module_is_gone_is_named_rather_than_raised(
    runtime: RuntimeProcess, runtime_root: Path
) -> None:
    """The restore half: a value whose module the interpreter lacks is named.

    A removed dependency looks, to a restore, like a pickle that references a
    module that is not there - so that is the file this builds. The payload is
    written by the test rather than by a first runtime, because a cell can no
    longer import a module of its own (the cell language is an allowlist), and
    the fact under test is the *report*, not how the blob was made. The class is
    pickled by reference out of a module that exists only inside this process, so
    the runtime that reads it back cannot resolve it.

    What the restore must do is name it: ``module_missing`` in ``omitted``, the
    other binding installed, and no unreadable exception on the wire.
    """
    import pickle
    import sys
    import types

    from automata_runtime import snapshot

    doomed = types.ModuleType("doomed_module")
    exec(
        "class Payload:\n    def __init__(self, value):\n        self.value = value\n",
        doomed.__dict__,
    )
    sys.modules["doomed_module"] = doomed
    try:
        payload = pickle.dumps(doomed.Payload(7))
    finally:
        del sys.modules["doomed_module"]

    snapshot_path = runtime_root / "doomed.snap"
    header = {
        "format": snapshot.FORMAT,
        "backend": "pickle",
        "bindings": {"keep": pickle.dumps("this one travels"), "payload": payload},
    }
    snapshot_path.write_bytes(snapshot.MAGIC + pickle.dumps(header, protocol=4))

    # The file was written here, not by the runtime, so this host names the
    # inode it made: the restore checks the pair before it reads.
    info = snapshot_path.stat()
    restored = runtime.restore(snapshot_path, identity=f"{info.st_dev}:{info.st_ino}")
    assert restored["status"] == "ok", restored
    reasons = {entry["name"]: entry["reason"] for entry in restored["omitted"]}
    assert reasons.get("payload") == "module_missing", restored
    assert restored["bindings"] == ["keep"], restored
    # And what could come back did.
    assert runtime.execute("keep")["result"] == "'this one travels'"
    assert runtime.execute("'payload' in dir()")["result"] == "False"


def test_a_binding_whose_reduce_raises_system_exit_is_omitted(
    runtime: RuntimeProcess, runtime_root: Path
) -> None:
    # A `__reduce__` a cell wrote can raise anything, including a
    # `BaseException` the per-binding `Exception` catch would miss. One value
    # must not end the runtime or lose the namespace: it is named unpicklable
    # and the other binding travels.
    snapshot_path = runtime_root / "hostile-reduce.snap"
    done = runtime.execute(
        "keep = 'travels'\n"
        "class Bad:\n"
        "    def __reduce__(self):\n"
        "        raise SystemExit(3)\n"
        "fragile = Bad()\n"
        "del Bad"
    )
    assert done["status"] == "ok", done
    report = runtime.snapshot(snapshot_path)
    assert report["status"] == "ok", report
    # Exact lists: `del Bad` keeps the report independent of whether the
    # backend can pickle a cell-defined class by value.
    assert report["bindings"] == ["keep"], report
    assert report["omitted"] == [{"name": "fragile", "reason": "unpicklable"}], report
    assert runtime.execute("keep")["result"] == "'travels'"


def test_a_namespace_key_whose_comparison_raises_is_a_typed_snapshot_error(
    unguarded_runtime: RuntimeProcess, runtime_root: Path
) -> None:
    # A key need not be a string: `globals()[Key()] = 1` puts any object in the
    # namespace, and `sorted` compares it during a snapshot. An exception whose
    # metaclass hides `__name__` used to exit the runtime; it is a typed error
    # and the namespace is still there.
    snapshot_path = runtime_root / "hostile-key.snap"
    done = unguarded_runtime.execute(
        "keep = 'still here'\n"
        "class Meta(type):\n"
        "    def __getattribute__(cls, name):\n"
        "        if name == '__name__':\n"
        "            raise SystemExit(3)\n"
        "        return type.__getattribute__(cls, name)\n"
        "class Hidden(Exception, metaclass=Meta):\n"
        "    pass\n"
        "class Key:\n"
        "    def __lt__(self, other):\n"
        "        raise Hidden('no order')\n"
        "    def __gt__(self, other):\n"
        "        raise Hidden('no order')\n"
        "globals()[Key()] = 1"
    )
    assert done["status"] == "ok", done
    report = unguarded_runtime.snapshot(snapshot_path)
    assert report["status"] == "error", report
    assert report["error"]["kind"] == "internal", report
    assert "<unknown type>" in report["error"]["message"], report
    assert "no order" in report["error"]["message"], report
    # The refusal did not touch the namespace: the binding is still readable.
    assert unguarded_runtime.execute("keep")["result"] == "'still here'"


def test_a_picklable_non_string_key_is_a_typed_snapshot_error(
    unguarded_runtime: RuntimeProcess, runtime_root: Path
) -> None:
    # `startswith`, comparisons returning false and a picklable `__reduce__`
    # let a non-string key survive `sorted` and the header pickle and reach the
    # report's `bindings`; `json.dumps` then raised `TypeError` outside every
    # catch. Only a real `str` is a name a snapshot can report: the snapshot is
    # a typed error and the namespace is intact.
    snapshot_path = runtime_root / "picklable-key.snap"
    done = unguarded_runtime.execute(
        "keep = 'still here'\n"
        "class K:\n"
        "    def startswith(self, prefix):\n"
        "        return False\n"
        "    def __hash__(self):\n"
        "        return 1\n"
        "    def __lt__(self, other):\n"
        "        return False\n"
        "    def __gt__(self, other):\n"
        "        return False\n"
        "    def __reduce__(self):\n"
        "        return (int, (1,))\n"
        "globals()[K()] = 1"
    )
    assert done["status"] == "ok", done
    report = unguarded_runtime.snapshot(snapshot_path)
    assert report["status"] == "error", report
    assert report["error"]["kind"] == "internal", report
    assert "not a string" in report["error"]["message"], report
    assert unguarded_runtime.execute("keep")["result"] == "'still here'"


def test_a_snapshot_carries_bound_skill_names_and_names_one_that_disappeared(
    runtime_root: Path,
) -> None:
    """The skill names travel with the namespace, and a restore names a loss.

    The skill root is a sibling of the runtime's fixture, outside its working
    directory. The first process is started with it; the second is not, so the
    snapshot's skill set is the fact that says what the restore lost.
    """
    skill_root = fixture_dir("snapshot-skill")
    try:
        (skill_root / "skillmod.py").write_text("VALUE = 1\n")
        skills = json.dumps([{"name": "demo", "paths": [str(skill_root)]}])
        snapshot_path = runtime_root / "skills.snap"
        first = RuntimeProcess(runtime_root).start(env={"AUTOMATA_SKILLS": skills})
        try:
            done = first.execute(
                "import skillmod\nkeep = 'this one travels'\nskillmod.VALUE"
            )
            assert done["status"] == "ok", done
            report = first.snapshot(snapshot_path)
            assert report["status"] == "ok", report
            assert report["skills"] == ["demo"], report
            assert report["missing_skills"] == [], report
        finally:
            first.kill()

        second = RuntimeProcess(runtime_root).start()
        try:
            restored = second.restore(snapshot_path, identity=report["identity"])
            assert restored["status"] == "ok", restored
            assert restored["skills"] == ["demo"], restored
            assert restored["missing_skills"] == ["demo"], restored
            assert second.execute("keep")["result"] == "'this one travels'"
        finally:
            second.close()
    finally:
        remove_fixture(skill_root)


def test_a_restore_replaces_the_namespace_rather_than_merging(
    runtime_root: Path,
) -> None:
    snapshot_path = runtime_root / "replace.snap"
    runtime = RuntimeProcess(runtime_root).start()
    try:
        runtime.execute("from_before = 1\nstays = 'snapshot has this'")
        runtime.snapshot(snapshot_path)
        runtime.execute("from_after = 2")
        restored = runtime.restore(snapshot_path)
        assert "from_after" not in restored["bindings"]
        assert "from_after" not in runtime.execute("'from_after' in dir()")["result"]
        assert runtime.execute("stays")["result"] == "'snapshot has this'"
    finally:
        runtime.close()


def test_a_restore_of_a_file_that_is_not_a_snapshot_is_a_typed_error(
    runtime: RuntimeProcess, runtime_root: Path
) -> None:
    bogus = runtime_root / "not-a-snapshot.bin"
    bogus.write_bytes(b"this is not a snapshot\n")
    info = bogus.stat()
    report = runtime.restore(bogus, identity=f"{info.st_dev}:{info.st_ino}")
    assert report["status"] == "error", report
    assert report["error"]["kind"] == "format", report


def test_a_snapshot_into_an_unwritable_path_is_a_typed_error(
    runtime: RuntimeProcess, runtime_root: Path
) -> None:
    missing = runtime_root / "no-such-directory" / "ns.snap"
    report = runtime.snapshot(missing)
    assert report["status"] == "error", report
    assert report["error"]["kind"] == "unwritable", report


def test_a_restore_of_a_missing_file_is_a_typed_error(
    runtime: RuntimeProcess, runtime_root: Path
) -> None:
    report = runtime.restore(runtime_root / "absent.snap", identity="0:0")
    assert report["status"] == "error", report
    assert report["error"]["kind"] == "unreadable", report


def test_a_failed_snapshot_leaves_the_namespace_alone(
    runtime: RuntimeProcess, runtime_root: Path
) -> None:
    runtime.execute("survivor = 'still here'")
    report = runtime.snapshot(runtime_root / "nope" / "ns.snap")
    assert report["status"] == "error"
    assert runtime.execute("survivor")["result"] == "'still here'"


#: Cell source that asks the shell for the working directory.
#:
#: A cell used to read it with `os.getcwd()`, and the cell language has no `os`
#: any more. `bash('pwd')` asks the same question of a process whose working
#: directory the runtime set, which is the thing this test is about.
CWD_CELL = "probe = bash('pwd')\nprobe.wait()\nwhere = probe.tail()"


def test_a_snapshot_preserves_bindings_and_not_the_process(
    runtime_root: Path,
) -> None:
    """What a snapshot does not preserve, asserted so the report can say it.

    Two facts, both worth a test because both are easy to get wrong in the other
    direction. A module travels by reference, so `math` comes back. The working
    directory does not travel at all: it is the new process's, not the old one's.

    The second process runs from a different directory on purpose, so "the cwd
    did not travel" is a difference the test can see rather than two equal
    strings. The directory is observed through `bash('pwd')` because a cell has
    no `os`: the removal is exactly why the observation goes through the one
    surface a cell still has for asking a process a question.
    """
    snapshot_path = runtime_root / "process-state.snap"
    elsewhere = runtime_root / "elsewhere"
    elsewhere.mkdir()
    first = RuntimeProcess(runtime_root).start()
    try:
        assert first.execute(f"import math\n{CWD_CELL}")["status"] == "ok"
        report = first.snapshot(snapshot_path)
    finally:
        first.kill()
    second = RuntimeProcess(elsewhere).start()
    try:
        restored = second.restore(snapshot_path, identity=report["identity"])
        assert "math" in restored["bindings"], restored
        assert second.execute("round(math.pi, 3)")["result"] == "3.142"
        # The string the first process observed is a value and came back; the
        # second process's own cwd is its own, and is not the first one's.
        assert second.execute("where")["result"] == repr(str(runtime_root) + "\n")
        assert second.execute(CWD_CELL).get("result") is None
        assert second.execute("where")["result"] == repr(str(elsewhere) + "\n")
    finally:
        second.close()


def test_the_snapshot_file_is_readable_without_the_runtime(
    runtime: RuntimeProcess, runtime_root: Path
) -> None:
    """The container is documented by its own bytes: magic, then a pickle header.

    A file nobody can inspect is a file nobody can debug, so this reads a real
    snapshot with the standard library alone: one magic line, then a header that
    names the format, the backend and the bindings. No runtime involved.
    """
    from automata_runtime import snapshot

    snapshot_path = runtime_root / "inspectable.snap"
    runtime.execute("value = 'inspect me'")
    report = runtime.snapshot(snapshot_path)

    data = snapshot_path.read_bytes()
    assert data.startswith(snapshot.MAGIC)
    header = pickle.loads(data[len(snapshot.MAGIC) :])
    assert header["format"] == snapshot.FORMAT
    assert header["backend"] == report["backend"]
    assert sorted(header["bindings"]) == report["bindings"]
    assert header["skills"] == report["skills"]
    # And the value really is in there, by name.
    assert b"inspect me" in header["bindings"]["value"]
