"""The namespace delta: what one cell added, and what it reused.

Every test here reads the `done` frame a real runtime process wrote, because the
report is a property of a process: the namespace before the cell, the namespace
after it, and the AST the cell was compiled from are all the runtime's, and a
test that called :func:`automata_runtime.delta.report` with a dict it built would
prove the function and not the cell.

The report is deliberately a vector of facts rather than a number: names with
their kinds, a read set, and a count of what the cap hid. Nothing here asserts a
score.
"""

from __future__ import annotations

import json
from typing import TYPE_CHECKING

import pytest
from automata_runtime.protocol import MAX_DELTA_NAME_CHARS, MAX_DELTA_NAMES

if TYPE_CHECKING:
    from pathlib import Path

    from driver import Frame, RuntimeProcess

#: A cell that defines one function and one constant.
DEFINE_A_FUNCTION_AND_A_CONSTANT = """
LIMIT = 10

def double(value):
    return value * 2
"""

#: A cell that reads what an earlier cell bound, and binds one name itself.
REUSE_A_HELPER = """
total = double(LIMIT)
"""

#: A cell that binds two names and then raises.
BIND_THEN_RAISE = """
kept = 'a value'
also_kept = [1, 2, 3]
raise ValueError('mid-way')
"""

#: A cell that binds 500 names in one go: past the cap, so the report says so.
FIVE_HUNDRED_NAMES = "\n".join(f"name_{index} = {index}" for index in range(500))

#: A cell that binds a constant holding something that must not travel. The
#: secret is in the source and in the value; neither may appear in the frame.
A_CONSTANT_THAT_MUST_NOT_TRAVEL = """
credential = 'sk-live-0123456789abcdef'
"""

#: Four cells that each run a deferred body they defined themselves.
#:
#: The read set is syntactic, so every one of them reports an empty `read` for
#: `helper` even though the cell loaded it while it ran - the
#: under-approximation `PROTOCOL.md` names. Each is a cell the reviewer of this
#: item reproduced against the interpreter, and each is a shape a model writes.
DEFERRED_BODY_RUN_IN_THE_SAME_CELL = [
    "total = sum(helper() for _ in range(1))",
    "def f():\n    return helper()\nresult = f()",
    "fn = lambda: helper()\nresult = fn()",
    "gen = (helper() for _ in range(1))\nnext(gen)",
]


def report_of(frame: Frame) -> dict[str, object]:
    """Return the delta a `done` frame carries, as the runtime wrote it."""
    namespace = frame.get("namespace")
    assert isinstance(namespace, dict), f"no namespace delta in {frame}"
    return {str(key): value for key, value in namespace.items()}


def entries_of(frame: Frame) -> list[dict[str, object]]:
    """Return the delta's `added` entries, one object per name."""
    entries = report_of(frame).get("added")
    assert isinstance(entries, list), f"no `added` list in {frame}"
    out: list[dict[str, object]] = []
    for entry in entries:
        assert isinstance(entry, dict), f"an `added` entry is not an object: {entry}"
        out.append({str(key): value for key, value in entry.items()})
    return out


def added(frame: Frame) -> list[tuple[str, str]]:
    """Return the names the frame reports as added, as ``(name, kind)`` pairs."""
    return [(str(entry["name"]), str(entry["kind"])) for entry in entries_of(frame)]


def test_a_cell_defining_a_function_and_a_constant_reports_both(
    runtime: RuntimeProcess,
) -> None:
    """The item's first test: the two kinds are told apart, not merged.

    A total of "two new names" would hide the distinction the report exists to
    make, so what is asserted is the pair.
    """
    frame = runtime.execute(DEFINE_A_FUNCTION_AND_A_CONSTANT)
    assert frame["status"] == "ok", frame
    assert added(frame) == [("LIMIT", "constant"), ("double", "function")]
    assert report_of(frame)["read"] == []
    assert report_of(frame)["hidden"] == 0


def test_a_cell_reusing_an_earlier_helper_reports_it_in_the_read_set(
    runtime: RuntimeProcess,
) -> None:
    """The read set names the earlier identifiers the cell used.

    The cell binds `total` and reads `double` and `LIMIT`, both of which an
    earlier cell bound: the first is added, the other two are the read set. The
    runtime's own names (`ai`, `bash`, `audit`, `ui`) are not the model's work
    and are not reported.
    """
    assert runtime.execute(DEFINE_A_FUNCTION_AND_A_CONSTANT)["status"] == "ok"
    frame = runtime.execute(REUSE_A_HELPER)
    assert frame["status"] == "ok", frame
    assert added(frame) == [("total", "constant")]
    assert report_of(frame)["read"] == ["LIMIT", "double"]


def test_a_raising_cell_still_reports_the_names_it_bound(
    runtime: RuntimeProcess,
) -> None:
    """A cell that raised is not a cell that did nothing.

    Its bindings are live - undoing them would be a second interpreter - so the
    report is the namespace's diff, not the statement count the cell reached.
    """
    frame = runtime.execute(BIND_THEN_RAISE)
    assert frame["status"] == "error", frame
    assert added(frame) == [("also_kept", "constant"), ("kept", "constant")]


def test_a_cell_with_five_hundred_new_names_hits_the_cap_and_reports_the_hidden_count(
    runtime: RuntimeProcess,
) -> None:
    """A bounded report says how much it hid, so it never reads as complete.

    Five hundred names is one statement's worth of work and far past what a
    report should carry; the cap is the list's, and `hidden` is the count of the
    names it dropped.
    """
    frame = runtime.execute(FIVE_HUNDRED_NAMES)
    assert frame["status"] == "ok", frame
    entries = added(frame)
    assert len(entries) == MAX_DELTA_NAMES, len(entries)
    assert report_of(frame)["hidden"] == 500 - MAX_DELTA_NAMES
    assert {kind for _name, kind in entries} == {"constant"}


def test_a_name_rebound_in_the_same_cell_is_one_entry_with_its_final_kind(
    runtime: RuntimeProcess,
) -> None:
    """Two bindings of one name are one entry, and the kind is the surviving one.

    The report is read from the namespace after the cell, so a constant the cell
    then replaced with a function is a function.
    """
    frame = runtime.execute("shape = 1\nshape = lambda: 2\n")
    assert frame["status"] == "ok", frame
    assert added(frame) == [("shape", "function")]


def test_the_report_carries_no_value_repr_or_source_line(
    runtime: RuntimeProcess,
) -> None:
    """A constant can hold a secret, so the frame carries the name and nothing else.

    Asserted over the whole serialized frame rather than over the delta alone:
    the point is that no part of the `done` frame leaked the value, and a check
    of one member would miss a value a later field started carrying.
    """
    frame = runtime.execute(A_CONSTANT_THAT_MUST_NOT_TRAVEL)
    assert frame["status"] == "ok", frame
    assert added(frame) == [("credential", "constant")]
    encoded = json.dumps(frame)
    assert "sk-live" not in encoded, encoded
    assert "credential = " not in encoded, encoded
    # And the delta's own shape is closed: a name, a kind, and the two counts.
    assert set(report_of(frame)) == {"added", "read", "hidden"}
    for entry in entries_of(frame):
        assert set(entry) == {"name", "kind"}


def test_a_cell_that_binds_nothing_reports_an_empty_delta(
    runtime: RuntimeProcess,
) -> None:
    """An empty report is a fact: the cell ran and added no name.

    Distinct from an absent one, which is what a peer that does not report says.
    """
    frame = runtime.execute("1 + 1")
    assert frame["status"] == "ok", frame
    assert report_of(frame) == {"added": [], "read": [], "hidden": 0}


def test_a_rebound_name_is_not_an_added_one_and_is_still_read(
    runtime: RuntimeProcess,
) -> None:
    """Rebinding an earlier name is not adding it; mentioning it is reading it.

    The name existed before the cell, so it is not new - and the cell loads it,
    which is the observable fact the read set records. A load before the
    rebinding and one after are the same `Name` in the AST, so the report does
    not pretend to tell them apart.
    """
    assert runtime.execute("helper = lambda: 1")["status"] == "ok"
    frame = runtime.execute("helper = lambda: 2\nanswer = helper()\n")
    assert frame["status"] == "ok", frame
    assert added(frame) == [("answer", "constant")]
    assert report_of(frame)["read"] == ["helper"]


def test_a_non_string_key_does_not_cost_the_cell_its_frame(
    unguarded_runtime: RuntimeProcess,
) -> None:
    """A hostile key is skipped, not followed and not fatal.

    A cell with the guardrails off can put any object in the namespace through
    `globals()`. Asking such a key for its hash or its `__` prefix would run the
    cell's own code inside the frame builder, so the report counts an exact
    `str` and nothing else - which is why the cell still gets a `done` frame.
    """
    frame = unguarded_runtime.execute(
        "keep = 1\n"
        "class Key:\n"
        "    def __lt__(self, other):\n"
        "        raise RuntimeError('no order')\n"
        "class Name(str):\n"
        "    calls = 0\n"
        "    def __hash__(self):\n"
        "        Name.calls += 1\n"
        "        if Name.calls > 1:\n"
        "            raise RuntimeError('no hash')\n"
        "        return str.__hash__(self)\n"
        "globals()[Key()] = 1\n"
        "globals()[Name('odd')] = 2\n"
        "globals()['__planted__'] = 3\n"
    )
    assert frame["status"] == "ok", frame
    assert added(frame) == [
        ("Key", "function"),
        ("Name", "function"),
        ("keep", "constant"),
    ]
    # A dunder is the interpreter's bookkeeping, not the model's work, even when
    # the cell planted it: the report is about the names a reader can act on.
    assert "__planted__" not in {name for name, _kind in added(frame)}


def test_a_colliding_hash_does_not_run_cell_code_in_the_frame_builder(
    unguarded_runtime: RuntimeProcess,
) -> None:
    """A key whose hash collides with a name the cell binds is never compared.

    `report` reads the namespace by iterating it, so a stored key is not
    compared with anything. A lookup - `namespace['target']` - would compare the
    stored key first, and this key's `__eq__` raises once the cell arms it: the
    raise would land in the frame builder, after the cell's own `done` frame had
    been decided, and the runtime would die without sending it.

    The key is armed at the end rather than from the start because a dict cannot
    hold two colliding keys while insertion already raises: the cell binds
    `target` while the key answers `False`, then arms it.
    """
    frame = unguarded_runtime.execute(
        "class Key:\n"
        "    armed = False\n"
        "    def __hash__(self):\n"
        "        return hash('target')\n"
        "    def __eq__(self, other):\n"
        "        if Key.armed:\n"
        "            raise RuntimeError('no comparison')\n"
        "        return False\n"
        "globals()[Key()] = 1\n"
        "target = 2\n"
        "Key.armed = True\n"
    )
    assert frame["status"] == "ok", frame
    # Both names are still reported: the hostile key is skipped, and the name it
    # collides with keeps the kind of the binding the cell left.
    assert added(frame) == [("Key", "function"), ("target", "constant")]


def test_a_name_the_frame_cannot_carry_is_hidden_rather_than_fatal(
    runtime: RuntimeProcess,
) -> None:
    """A legal name past the host's bound is dropped and counted, not emitted.

    A 257-character identifier is legal Python and the host refuses a name past
    :data:`MAX_DELTA_NAME_CHARS`, and a refused `done` costs the session its
    kernel - so the report applies the host's bound itself and says how many
    names it could not carry. The cell's frame still arrives, and the next cell
    still runs.
    """
    long_name = "n" * (MAX_DELTA_NAME_CHARS + 1)
    frame = runtime.execute(f"{long_name} = 1")
    assert frame["status"] == "ok", frame
    assert entries_of(frame) == []
    assert report_of(frame)["hidden"] == 1
    # And a name the *old* grammar refused is a name the report carries: a
    # combining mark continues a Python identifier, so the host accepts it too.
    mark = "a\u0335"
    frame = runtime.execute(f"{mark} = 1")
    assert frame["status"] == "ok", frame
    assert added(frame) == [(mark, "constant")]
    assert report_of(frame)["hidden"] == 0
    assert runtime.execute("1 + 1")["status"] == "ok"


def test_a_name_inside_an_uncalled_function_body_is_not_read(
    runtime: RuntimeProcess,
) -> None:
    """Defining a function does not run it, so its body is not read.

    The read set is the loads of the cell's own statements. `EARLY` is bound by
    an earlier cell and mentioned only inside `f`'s body, which has not
    executed: a report that named it would be claiming a call that never
    happened. The name does not become read later either - a later cell that
    calls `f` loads `f`, not what `f`'s body loads.
    """
    assert runtime.execute("EARLY = 1")["status"] == "ok"
    frame = runtime.execute("def f():\n    return EARLY\n")
    assert frame["status"] == "ok", frame
    assert report_of(frame)["read"] == []
    assert added(frame) == [("f", "function")]
    # What a `def` *does* run is read now: a decorator and a default value are
    # evaluated at the definition, so they are the cell's reads.
    assert runtime.execute("DECORATOR = lambda f: f\nDEFAULT = 3")["status"] == "ok"
    frame = runtime.execute("@DECORATOR\ndef g(value=DEFAULT):\n    return EARLY\n")
    assert frame["status"] == "ok", frame
    assert report_of(frame)["read"] == ["DECORATOR", "DEFAULT"]
    assert added(frame) == [("g", "function")]


@pytest.mark.parametrize("cell", DEFERRED_BODY_RUN_IN_THE_SAME_CELL)
def test_a_deferred_body_the_cell_itself_runs_is_still_not_read(
    runtime: RuntimeProcess, cell: str
) -> None:
    """The read set is syntactic, so a body this cell runs is a known omission.

    Each cell defines a body and then calls or iterates it, so `helper` is
    loaded while the cell runs - `RAN` proves the call happened - and `read` is
    still empty. That is the under-approximation `crates/automata-kernel/PROTOCOL.md`
    names: telling a deferred body that runs from one that does not needs a call
    graph, which this field promises none of, so the report states the syntactic
    fact instead of guessing the dynamic one. A report that started naming
    `helper` here would be claiming a call it cannot know about, which is the
    over-reporting this item already refused once.
    """
    setup = runtime.execute(
        "RAN = []\ndef helper():\n    RAN.append(1)\n    return 1\n"
    )
    assert setup["status"] == "ok", setup
    frame = runtime.execute(cell)
    assert frame["status"] == "ok", frame
    assert report_of(frame)["read"] == []
    # The helper really ran: the report is an under-approximation, not a claim
    # that the cell did nothing.
    assert runtime.execute("len(RAN)")["result"] == "1"


def test_an_augmented_assignment_is_not_a_load(runtime: RuntimeProcess) -> None:
    """`counter += 1` compiles to a `Store` target, so an earlier name is not read.

    The read set is the AST's `Name` loads and a `Store` is the delta's other
    half, so the name the assignment updates is not reported - though its value
    was read to compute the new one. `PROTOCOL.md` states the rule, and the
    report keeps the syntactic fact rather than inventing a load the AST does
    not have.
    """
    assert runtime.execute("counter = 1")["status"] == "ok"
    frame = runtime.execute("counter += 1")
    assert frame["status"] == "ok", frame
    assert report_of(frame)["read"] == []
    assert added(frame) == []


def test_a_deferred_body_is_not_read_and_an_eager_one_is(
    runtime: RuntimeProcess,
) -> None:
    """A generator expression's body is deferred; a list comprehension's is not.

    Both mention `helper` in a body. The list comprehension builds its list when
    the cell runs, so `helper` was read; the generator expression only holds a
    suspended frame, so it was not - and the report says which.
    """
    assert runtime.execute("helper = lambda: 1")["status"] == "ok"
    frame = runtime.execute("values = [helper() for _ in range(1)]\n")
    assert frame["status"] == "ok", frame
    assert report_of(frame)["read"] == ["helper"]
    frame = runtime.execute("deferred = (helper() for _ in range(1))\n")
    assert frame["status"] == "ok", frame
    assert report_of(frame)["read"] == []


def test_the_delta_leaves_the_namespace_a_snapshot_can_read(
    runtime: RuntimeProcess, runtime_root: Path
) -> None:
    """The delta is read from the live namespace, so the snapshot contract holds.

    Nothing is consumed, restored or re-run to produce the report: the same
    namespace that produced it is the one a snapshot writes.
    """
    assert runtime.execute(DEFINE_A_FUNCTION_AND_A_CONSTANT)["status"] == "ok"
    report = runtime.snapshot(runtime_root / "namespace.snap")
    assert report["status"] == "ok", report
    assert set(report["bindings"]) == {"LIMIT", "double"}
