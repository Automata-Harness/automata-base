"""`ai.stat`: the three judgments, their frames, and their typed refusals.

`python/automata_runtime/ai/_stat.py` is the runtime surface bound as `ai.stat`. Three
things are asserted, and each is the reason the file exists:

* **The shape.** The surface is three calls and no module behind them, bound by
  `install`, so a cell sees `ai.stat.verdict` and not `ai.stat._call`.
* **The route.** Each call reaches the bridge with the capability `stat.<name>`
  and exactly the arguments its signature promises. The frame is asserted against
  a real runtime, because the Rust side cannot see what Python sends.
* **The refusals are typed.** A score with no reason, a verdict with no checkable
  evidence, and a preference that names neither approach are
  `tool.invalid_argument` in the cell, before the bridge is reached.
"""

from __future__ import annotations

import importlib
import inspect
from typing import TYPE_CHECKING, cast

import pytest
from automata_runtime.ai import _stat
from automata_runtime.ai._errors import CapabilityError

if TYPE_CHECKING:
    from driver import Frame, RuntimeProcess

MODULE = "automata_runtime.ai._stat"

#: Every call and the parameters its docstring promises.
SIGNATURES = {
    "verdict": ["label", "ok", "evidence"],
    "score": ["value", "why"],
    "preference": ["left", "right", "chosen"],
}

#: One argument object per call, in the shape the surface promises.
SAMPLES = {
    "verdict": {
        "label": "the gate is green",
        "ok": True,
        "evidence": "exit:0",
    },
    "score": {"value": 7, "why": "the second path needed fewer calls"},
    "preference": {
        "left": "the grep-then-read path",
        "right": "the single ai.fs search",
        "chosen": "the single ai.fs search",
    },
}


def returned(frame: dict[str, object], result: object) -> dict[str, object]:
    """Build the `return` frame for one call."""
    return {
        "type": "return",
        "call": frame["call"],
        "status": "ok",
        "result": result,
        "duration_ms": 1,
    }


def run_one(runtime: RuntimeProcess, code: str) -> tuple[dict[str, object], Frame]:
    """Run one cell, answer its single `call`, and return the frame and the `done`."""
    stdout, stderr, cell_id = runtime.cell_paths()
    runtime.send(
        {
            "type": "execute",
            "id": cell_id,
            "code": code,
            "stdout": str(stdout),
            "stderr": str(stderr),
        }
    )
    frame = runtime.read_frame()
    assert frame.get("event") == "call", frame
    runtime.send(returned(frame, {"recorded": True}))
    done = runtime.expect_done(cell_id)
    return frame, done


# ------------------------------------------------------------------- shape


def test_the_surface_is_three_calls_and_no_module() -> None:
    """`ai.stat` is the names it promises, and a refusal for a fourth."""
    module = importlib.import_module(MODULE)
    assert module.CALLS == ("verdict", "score", "preference")
    surface = module.surface()
    assert sorted(dir(surface)) == sorted(module.CALLS)
    assert repr(surface).startswith("<ai.stat:")
    with pytest.raises(CapabilityError) as caught:
        _ = surface.__getattr__("_call")
    assert caught.value.code == "tool.invalid_argument"


def test_install_binds_the_surface_as_ai_stat() -> None:
    """A cell sees the surface from `_stat`, not a dynamic namespace."""
    module = importlib.import_module(MODULE)
    package = importlib.import_module("automata_runtime.ai")
    root = package.install()
    assert root.stat.verdict is module.verdict
    assert root.stat.score is module.score
    assert root.stat.preference is module.preference
    assert sorted(dir(root.stat)) == sorted(module.CALLS)


@pytest.mark.parametrize("name", sorted(SIGNATURES))
def test_each_call_has_the_documented_signature(name: str) -> None:
    module = importlib.import_module(MODULE)
    function = getattr(module, name)
    assert list(inspect.signature(function).parameters) == SIGNATURES[name]
    assert function.__doc__, f"`{name}` has no docstring"


# ------------------------------------------------------------------- route


@pytest.mark.parametrize("name", sorted(SIGNATURES))
def test_each_call_reaches_its_capability_with_its_arguments(
    monkeypatch: pytest.MonkeyPatch, name: str
) -> None:
    """``_call`` is replaced, so the assertion is the capability and the arguments."""
    module = importlib.import_module(MODULE)
    function = getattr(module, name)
    calls: list[tuple[str, dict[str, object]]] = []

    def fake(capability: str, arguments: dict[str, object]) -> dict[str, object]:
        calls.append((capability, arguments))
        return {"recorded": True}

    monkeypatch.setattr(module, "_call", fake)
    assert function(**SAMPLES[name]) == {"recorded": True}
    assert calls == [(f"stat.{name}", SAMPLES[name])]


def test_a_verdict_reaches_the_host_as_a_stat_verdict_frame(
    runtime: RuntimeProcess,
) -> None:
    """The frame a cell actually writes, against a real runtime.

    `ai.stat` is bound by `install`, so this is the surface a cell has, not the
    module: the capability name and the three arguments are what the host will
    answer, and the Rust half cannot see the shape Python sends.
    """
    code = "ai.stat.verdict(label='the gate is green', ok=True, evidence='exit:0')"
    frame, done = run_one(runtime, code)
    assert done["status"] == "ok", done
    assert frame["capability"] == "stat.verdict", frame
    assert frame["arguments"] == {
        "label": "the gate is green",
        "ok": True,
        "evidence": "exit:0",
    }, frame
    assert frame["id"] == done["id"], "the call names the cell that made it"


# --------------------------------------------------------------- refusals


#: One (call, arguments, argument named) per refusal the item promises.
REFUSALS = [
    ("verdict", {"label": "x", "ok": True, "evidence": ""}, "evidence"),
    ("verdict", {"label": "x", "ok": True, "evidence": "bogus"}, "evidence"),
    ("verdict", {"label": "x", "ok": True, "evidence": "nonsense:1"}, "evidence"),
    ("verdict", {"label": "x", "ok": "yes", "evidence": "exit:0"}, "ok"),
    ("verdict", {"label": "", "ok": True, "evidence": "exit:0"}, "label"),
    ("score", {"value": 7, "why": ""}, "why"),
    ("score", {"value": 7, "why": "two\nlines"}, "why"),
    ("score", {"value": 0, "why": "below the scale"}, "value"),
    ("score", {"value": 11, "why": "past the scale"}, "value"),
    ("score", {"value": True, "why": "a bool is not a score"}, "value"),
    ("preference", {"left": "a", "right": "a", "chosen": "a"}, "right"),
    ("preference", {"left": "a", "right": "b", "chosen": "c"}, "chosen"),
]


@pytest.mark.parametrize(("name", "arguments", "argument"), REFUSALS)
def test_a_malformed_judgment_is_refused_typed(
    monkeypatch: pytest.MonkeyPatch,
    name: str,
    arguments: dict[str, object],
    argument: str,
) -> None:
    """The refusal is ``tool.invalid_argument``, and it names the argument.

    ``_call`` is replaced with a function that fails the test if it is reached:
    the refusal must happen before the bridge, or a frame the host has to guess
    at would already be on the wire.
    """
    module = importlib.import_module(MODULE)
    function = getattr(module, name)

    def forbidden(capability: str, _arguments: dict[str, object]) -> dict[str, object]:
        raise AssertionError(f"the bridge was reached for a refusal: {capability}")

    monkeypatch.setattr(module, "_call", forbidden)
    with pytest.raises(CapabilityError) as caught:
        function(**arguments)
    assert caught.value.code == "tool.invalid_argument", caught.value
    details = cast("dict[str, object]", caught.value.details)
    assert details.get("argument") == argument, details


@pytest.mark.parametrize("kind", _stat.EVIDENCE_KINDS)
def test_a_verdict_with_a_checkable_evidence_kind_is_recorded(
    monkeypatch: pytest.MonkeyPatch, kind: str
) -> None:
    """The three checkable prefixes the item names are the three accepted."""
    module = importlib.import_module(MODULE)
    calls: list[tuple[str, dict[str, object]]] = []

    def fake(capability: str, arguments: dict[str, object]) -> dict[str, object]:
        calls.append((capability, arguments))
        return {"recorded": True}

    monkeypatch.setattr(module, "_call", fake)
    module.verdict(label="checked", ok=False, evidence=f"{kind}:detail")
    assert calls == [
        (
            "stat.verdict",
            {"label": "checked", "ok": False, "evidence": f"{kind}:detail"},
        )
    ]
