"""The `ui` namespace as a process: the facts a cell emits, and the refusals.

Every test here drives a real `python -m automata_runtime` child over the wire, for
the same reason the runtime tests do: what is under test is a frame on a stream,
not a function's return value.

Two properties shape the file, and both come from `ADR-0009`.

* **A fact is typed data.** The frame carries `{kind, data}` and the data holds
  the members the kind documents - a path and hunks, not a patch. A client that
  received a pre-rendered string could not restyle it, fit it to a narrow
  terminal, or collapse it.
* **A malformed fact raises instead of travelling.** A bad frame is worse than a
  failed call, because the bad frame reaches the renderer. So every refusal here
  asserts the same thing: no `display` frame was written, and the cell got a
  typed code it can branch on.
"""

from __future__ import annotations

from typing import TYPE_CHECKING

import pytest
from automata_runtime import protocol

if TYPE_CHECKING:
    from collections.abc import Iterator

    from driver import RuntimeProcess


def test_a_note_crosses_as_a_display_frame(runtime: RuntimeProcess) -> None:
    done = runtime.execute("ui.note('halfway there')")
    assert done["status"] == "ok", done
    assert len(runtime.displays) == 1, runtime.displays
    frame = runtime.displays[0]
    assert frame["kind"] == "note"
    assert frame["data"] == {"text": "halfway there"}
    # The fact is attributed to the cell that emitted it, so a stream of them is
    # attributable without a second frame to say so.
    assert frame["id"] == done["id"]


def test_a_diff_carries_hunks_and_never_a_patch(runtime: RuntimeProcess) -> None:
    done = runtime.execute(
        "ui.diff('src/lib.rs', [{'line': 12, 'removed': ['let a = 1;'], "
        "'added': ['let a = 2;']}])"
    )
    assert done["status"] == "ok", done
    data = runtime.displays[0]["data"]
    assert data["path"] == "src/lib.rs"
    assert data["hunks"] == [
        {"line": 12, "removed": ["let a = 1;"], "added": ["let a = 2;"]}
    ]
    # No `+`/`-` prefix and no `@@` header: the client marks the lines, which is
    # the whole reason the lines travel rather than a patch.
    assert not any(line.startswith(("+", "-")) for line in data["hunks"][0]["added"])


def _strings(value: object) -> Iterator[str]:
    """Every string a fact carries, at any depth."""
    if isinstance(value, str):
        yield value
    elif isinstance(value, dict):
        for key, item in value.items():
            if isinstance(key, str):
                yield key
            yield from _strings(item)
    elif isinstance(value, list):
        for item in value:
            yield from _strings(item)


def _carriable(text: str) -> bool:
    """Whether the wire reader can carry this string."""
    try:
        text.encode("utf-8")
    except UnicodeEncodeError:
        return False
    return True


def test_a_tree_crosses_as_nodes_and_never_a_drawing(runtime: RuntimeProcess) -> None:
    done = runtime.execute(
        "ui.tree('crates/automata-tui/src', ["
        "{'path': 'transcript.rs', 'status': 'M', 'added': 12, 'removed': 3},"
        "{'path': 'old_pane.rs', 'status': 'D', 'removed': 88},"
        "{'path': 'nested', 'dir': True},"
        "])"
    )
    assert done["status"] == "ok", done
    assert len(runtime.displays) == 1, runtime.displays
    frame = runtime.displays[0]
    assert frame["kind"] == "tree"
    assert frame["data"] == {
        "root": "crates/automata-tui/src",
        "nodes": [
            {"path": "transcript.rs", "status": "M", "added": 12, "removed": 3},
            {"path": "old_pane.rs", "status": "D", "removed": 88},
            {"path": "nested", "dir": True},
        ],
    }
    # A node is a typed object a client can sort and indent, not a drawn line.
    assert isinstance(frame["data"]["nodes"][0], dict)
    # The box glyphs are the client's: none of them crossed the wire.
    glyphs = ("\u251c", "\u2500", "\u2570")
    assert not any(
        glyph in text for text in _strings(frame["data"]) for glyph in glyphs
    ), frame["data"]


def test_a_table_crosses_as_cells_and_never_a_rendered_row(
    runtime: RuntimeProcess,
) -> None:
    done = runtime.execute(
        "ui.table([['P1.25', 'in-progress', 2], ['P1.12', 'closed', 4]], "
        "headers=['item', 'state', 'credits'])"
    )
    assert done["status"] == "ok", done
    assert len(runtime.displays) == 1, runtime.displays
    frame = runtime.displays[0]
    assert frame["kind"] == "table"
    assert frame["data"] == {
        "headers": ["item", "state", "credits"],
        "rows": [["P1.25", "in-progress", 2], ["P1.12", "closed", 4]],
    }
    # Each row is its cells, not a line the producer laid out with a separator.
    assert isinstance(frame["data"]["rows"][0], list)
    assert not any("  " in text for text in _strings(frame["data"])), frame["data"]


def test_a_json_fact_carries_the_value_and_never_its_text(
    runtime: RuntimeProcess,
) -> None:
    done = runtime.execute("ui.json({'ok': True, 'rows': [1, 2], 'nested': {'n': 3}})")
    assert done["status"] == "ok", done
    assert len(runtime.displays) == 1, runtime.displays
    frame = runtime.displays[0]
    assert frame["kind"] == "json"
    assert frame["data"] == {"ok": True, "rows": [1, 2], "nested": {"n": 3}}
    # The nested object arrived an object; a producer that serialised it first
    # would have sent a string and the client would have had to parse it again.
    assert isinstance(frame["data"]["nested"], dict)


def test_a_log_crosses_as_lines_and_never_a_joined_text(
    runtime: RuntimeProcess,
) -> None:
    done = runtime.execute(
        "ui.log(['error: boom', 'ok: 14 steps'], artifact='out/1/stderr.txt')"
    )
    assert done["status"] == "ok", done
    assert len(runtime.displays) == 1, runtime.displays
    frame = runtime.displays[0]
    assert frame["kind"] == "log"
    assert frame["data"] == {
        "lines": ["error: boom", "ok: 14 steps"],
        "artifact": "out/1/stderr.txt",
    }
    # Every line is its own entry, and the level prefix is the producer's text,
    # not a field this runtime classified.
    assert isinstance(frame["data"]["lines"], list)
    assert all("\n" not in line for line in frame["data"]["lines"])


def test_progress_states_how_far_out_of_what(runtime: RuntimeProcess) -> None:
    runtime.execute("ui.progress(3, 8, 'indexing')")
    assert runtime.displays[0]["data"] == {
        "done": 3,
        "total": 8,
        "label": "indexing",
    }


def test_a_cell_fact_states_its_status(runtime: RuntimeProcess) -> None:
    runtime.execute("ui.cell('ok', value='42')")
    assert runtime.displays[0]["data"] == {"status": "ok", "value": "42"}


def test_the_fact_is_emitted_before_the_done_frame(runtime: RuntimeProcess) -> None:
    # The order is the contract: a fact that arrived after `done` would be drawn
    # after the turn that produced it had already been declared over.
    done = runtime.execute("ui.note('first')\nui.note('second')")
    assert done["status"] == "ok"
    assert [frame["data"]["text"] for frame in runtime.displays] == ["first", "second"]


def test_a_malformed_diff_raises_and_emits_nothing(runtime: RuntimeProcess) -> None:
    # Every one of these is a frame the renderer would have had to defend
    # against, so each is refused before it is written.
    cases = [
        "ui.diff('')",
        "ui.diff(7)",
        "ui.diff('a.txt', 'not a list')",
        "ui.diff('a.txt', [{'line': 0, 'removed': [], 'added': []}])",
        "ui.diff('a.txt', [{'line': 1, 'removed': 'x', 'added': []}])",
        "ui.diff('a.txt', [{'line': 1, 'removed': [], 'added': [], 'extra': 1}])",
        "ui.diff('a.txt', [{'line': 1, 'removed': [7], 'added': []}])",
        "ui.diff('a.txt', [], created=True, deleted=True)",
        "ui.progress(9, 8, 'x')",
        "ui.progress(0, 0, 'x')",
        "ui.progress(True, 2, 'x')",
        "ui.note('')",
        "ui.cell('finished')",
        "ui.cell('ok', value='a', error='b')",
    ]
    for code in cases:
        done = runtime.execute(code)
        assert done["status"] == "error", f"{code} was accepted: {done}"
        assert done["error"]["kind"] == "cell_error"
        assert "tool.invalid_argument" in done["error"]["message"], done["error"]
        assert [
            frame for frame in runtime.displays if frame.get("kind") != "symbols"
        ] == [], f"{code} emitted a frame: {runtime.displays}"
    # And the kernel is still serving: a refused fact is a failed call, not a
    # broken runtime.
    assert runtime.execute("1 + 1")["result"] == "2"


def test_a_malformed_structured_fact_raises_and_emits_nothing(
    runtime: RuntimeProcess,
) -> None:
    # The four structured kinds get the same discipline as `diff`: a shape the
    # renderer would have to defend against is refused before it is written.
    cases = [
        "ui.tree('', [])",
        "ui.tree('src', 'not a list')",
        "ui.tree('src', [{'path': ''}])",
        "ui.tree('src', [{'path': 'a.rs', 'colour': 'red'}])",
        "ui.tree('src', [{'path': 'a.rs', 'parent': -1}])",
        "ui.tree('src', [{'path': 'a.rs', 'dir': 'yes'}])",
        "ui.table('not a list')",
        "ui.table([['a', {'nested': 1}]])",
        "ui.table([['a']], headers='item')",
        "ui.table([['a']], code=-1)",
        "ui.table([['a']], language='')",
        "ui.json([1, 2])",
        "ui.json('a string')",
        "ui.json({'n': float('nan')})",
        "ui.json({'n': 2**80})",
        "ui.json({1: 'a non-string key'})",
        "deep = {}\nfor _ in range(200): deep = {'a': deep}\nui.json(deep)",
        "ui.log('one joined line')",
        "ui.log([7])",
        "ui.log([], artifact='')",
        # A lone surrogate is a Python `str` that no UTF-8 encoder can carry.
        # `json.dumps` escapes it happily and `serde_json` then refuses the
        # frame, so it must never reach the wire - from `diff`, whose lines go
        # through their own helper, or from any later emitter.
        "ui.diff('a', [{'line': 1, 'removed': [chr(0xD800)], 'added': []}])",
        "ui.log([chr(0xD800)])",
        # And not from a *name* the refusal embeds. The argument name becomes
        # error text, so a surrogate key must be named by its codepoint rather
        # than reproduced; a non-string key is named by position and type, so a
        # `__repr__` that returns a surrogate is never called. The real-Kernel
        # half of this is in `crates/automata-kernel/tests/display.rs`.
        "ui.json({chr(0xD800): 1})",
        "ui.tree('src', [{'path': 'a.rs', chr(0xD800): 1}])",
        "ui.diff('a', [{'line': 1, 'removed': [], 'added': [], chr(0xD800): 1}])",
        "class Key:\n    def __repr__(self):\n        return chr(0xD800)\nui.json({Key(): 1})",
        # An encoder a subclass replaces is not the encoder that decides:
        # `_string` calls the builtin `str.encode` unbound. A liar returning
        # `b""` and one that raises are both refused, or a surrogate is
        # silently mangled into a display fact instead.
        "class H(str):\n    def encode(self, *a, **k):\n        return b''\nui.note(H(chr(0xD800)))",
        "class H(str):\n    def encode(self, *a, **k):\n        raise RuntimeError('no')\nui.note(H(chr(0xD800)))",
        # An iterator the cell replaced is part of the guard: `list(value)`
        # calls it, and a `BaseException` there is the same typed refusal.
        "class L(list):\n    def __iter__(self):\n        raise SystemExit(3)\nui.log(L())",
    ]
    for code in cases:
        done = runtime.execute(code)
        assert done["status"] == "error", f"{code} was accepted: {done}"
        assert done["error"]["kind"] == "cell_error"
        assert "tool.invalid_argument" in done["error"]["message"], done["error"]
        # The refusal is itself a string the reader must carry: a surrogate in
        # the name would make the refusal the frame `serde_json` refuses.
        assert _carriable(done["error"]["message"]), done["error"]
        assert [
            frame for frame in runtime.displays if frame.get("kind") != "symbols"
        ] == [], f"{code} emitted a frame: {runtime.displays}"
    # A count past the integers JSON carries exactly is refused with that
    # sentence, not merely with `tool.invalid_argument`: the generic loop above
    # would stay green if the bound failed for some other reason.
    counts = [
        "ui.tree('src', [{'path': 'a.rs', 'parent': 2**80}])",
        "ui.tree('src', [{'path': 'a.rs', 'added': 10**400}])",
        "ui.table([['a']], code=2**80)",
        "ui.table([['a']], code=10**400)",
    ]
    for code in counts:
        done = runtime.execute(code)
        assert done["status"] == "error", f"{code} was accepted: {done}"
        assert done["error"]["kind"] == "cell_error"
        assert "tool.invalid_argument" in done["error"]["message"], done["error"]
        assert (
            "outside the integers JSON carries exactly" in done["error"]["message"]
        ), done["error"]
        assert [
            frame for frame in runtime.displays if frame.get("kind") != "symbols"
        ] == [], f"{code} emitted a frame: {runtime.displays}"
    # A self-cycle is also a hundred containers deep, so the loop's generic
    # refusal would stay green if the cycle check were removed: assert the
    # cycle's own sentence.
    done = runtime.execute("cycle = {}\ncycle['self'] = cycle\nui.json(cycle)")
    assert done["status"] == "error", done
    assert "tool.invalid_argument" in done["error"]["message"], done["error"]
    assert "contains a cycle" in done["error"]["message"], done["error"]
    assert [frame for frame in runtime.displays if frame.get("kind") != "symbols"] == []
    assert runtime.execute("1 + 1")["result"] == "2"


@pytest.mark.parametrize(
    "call",
    [
        "ui.tree('src', [{{'path': 'x' * {over}}}])",
        "ui.table([['x' * {over}]])",
        "ui.json({{'x': 'y' * {over}}})",
        "ui.log(['x' * {over}])",
    ],
)
def test_a_structured_fact_past_the_cap_is_refused_and_names_it(
    runtime: RuntimeProcess, call: str
) -> None:
    over = protocol.MAX_DISPLAY_CHARS + 1
    done = runtime.execute(call.format(over=over))
    assert done["status"] == "error", done
    message = done["error"]["message"]
    assert "tool.invalid_argument" in message
    assert str(protocol.MAX_DISPLAY_CHARS) in message, message
    assert "artifact" in message, message
    assert [frame for frame in runtime.displays if frame.get("kind") != "symbols"] == []


def test_a_fact_past_the_cap_is_refused_and_names_the_cap(
    runtime: RuntimeProcess,
) -> None:
    over = protocol.MAX_DISPLAY_CHARS + 1
    done = runtime.execute(
        f"ui.diff('a.txt', [{{'line': 1, 'removed': [], 'added': ['x' * {over}]}}])"
    )
    assert done["status"] == "error", done
    message = done["error"]["message"]
    assert "tool.invalid_argument" in message
    # The refusal names the cap and says what to do instead: a bound that does
    # not say how to get under it is a wall.
    assert str(protocol.MAX_DISPLAY_CHARS) in message, message
    assert "artifact" in message, message
    assert [frame for frame in runtime.displays if frame.get("kind") != "symbols"] == []


def test_a_fact_at_the_cap_is_accepted(runtime: RuntimeProcess) -> None:
    # The bound is the cap, not one character less: a frame the protocol permits
    # must be delivered whole, which is the other half of refusing the one past
    # it.
    room = protocol.MAX_DISPLAY_CHARS - len('{"text":""}')
    runtime.execute(f"ui.note('x' * {room})")
    assert len(runtime.displays) == 1
    assert len(runtime.displays[0]["data"]["text"]) == room


def test_ui_is_a_runtime_name_and_not_a_snapshot_binding(
    runtime: RuntimeProcess,
) -> None:
    # `ui` is the runtime's, like `ai` and `bash`: a snapshot neither carries it
    # nor reports it as omitted, because "the model bound this and it could not
    # travel" is a different fact from "the runtime provides this".
    from automata_runtime.namespace import RUNTIME_NAMES, is_carried

    assert "ui" in RUNTIME_NAMES
    assert not is_carried("ui")
    # And it is bound in the cell's own namespace, so a cell reaches it without
    # an import - which R2.9 removes from the cell language entirely.
    done = runtime.execute("(ai, automata, ui)")
    assert done["status"] == "ok", done


def test_the_display_measure_refuses_a_non_finite_float() -> None:
    # Every emitter refuses a non-finite float before it reaches the measure,
    # so no end-to-end case can hold `_encoded` to the writer's rule. This is
    # the direct one: the cap must not measure a `NaN` the frame cannot carry.
    from automata_runtime import ui

    for value in (float("nan"), float("inf"), float("-inf")):
        with pytest.raises(ValueError, match="Out of range float values"):
            ui._encoded({"n": value})


def test_a_class_spoof_is_a_typed_refusal(runtime: RuntimeProcess) -> None:
    # `isinstance` falls back to a value's `__class__`, so a cell can claim to
    # be a `str` and reach `str.encode` with the wrong type. `type()` reads the
    # real class. The frame contract is `cell_error` with the tool code in the
    # message: `CellErrorKind` has no `invalid_argument` variant.
    done = runtime.execute("class Fake:\n    __class__ = str\nui.note(Fake())")
    assert done["status"] == "error", done
    assert done["error"]["kind"] == "cell_error"
    assert "tool.invalid_argument" in done["error"]["message"], done["error"]
    assert "must be a string" in done["error"]["message"], done["error"]
    assert [frame for frame in runtime.displays if frame.get("kind") != "symbols"] == []
    assert runtime.execute("1 + 1")["result"] == "2"


def test_a_fact_outside_a_cell_is_refused() -> None:
    # `ui` attributes a fact to the cell in flight, so outside one it says so
    # rather than sending a frame the host would have to refuse by name. The
    # check runs in this process rather than in the child: the runtime never
    # calls `ui` between cells, so "outside a cell" is what importing the module
    # directly is.
    from automata_runtime import ui
    from automata_runtime.ai import CapabilityError

    with pytest.raises(CapabilityError) as caught:
        ui.install().note("outside")
    assert caught.value.code == "internal.unexpected", caught.value
