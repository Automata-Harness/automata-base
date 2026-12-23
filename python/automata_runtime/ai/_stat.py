"""`ai.stat`: the judgments a session records about its own work.

Three calls, and each is one of the epic's three corrections kept honest:

* **`ai.stat.verdict(label, ok, evidence)`** records an outcome and only the
  outcome. ``ok`` is the model's *claim*, and ``evidence`` is the checkable thing
  the harness will check: the exit status of a command (``exit:0``), whether a
  named artifact exists (``artifact:target/evidence/H9.2e/gate.log``), or whether
  a named test passed (``test:python/tests/test_stat.py``). The harness records
  both the claim and its own check, so a verdict that disagrees with its check is
  recorded as a disagreement - the most valuable datum here, because it says the
  model believed it had succeeded and had not.
* **`ai.stat.score(value, why)`** records the subjective part, kept but demoted:
  1-10, with a required one-line reason. It is a *judgment* that must earn its
  place: a low score on one cell has to precede a repair within the next three
  events, or the projection reports it as noise and the field is removed. A score
  with no reason is refused.
* **`ai.stat.preference(left, right, chosen)`** records the session-end pairwise
  preference: two approaches the session actually took, and which needed fewer
  calls. Pairwise comparison is far more stable than an absolute number, and the
  session has the real alternatives to compare.

# Why the binding is a surface, not a module

Every call validates its arguments and raises :class:`ai.CapabilityError` before
the bridge is reached, so a malformed judgment is a typed refusal in the cell and
never a frame the host has to guess at. A public module's functions must each be
exactly one bridge call (``test_ai_bridge.py`` refuses anything else), which is
why the validation lives in a private module bound as a surface, the same shape
``ai.aio`` takes. The refusal codes are ``docs/errors.md``'s:
``tool.invalid_argument`` for a malformed argument.

The surface is bound by name, not handed over as a module: a module is a
namespace of everything its author ever named, and this one holds ``_call`` and
the argument bounds. A cell gets the three calls and a typed refusal for the
fourth name.
"""

from __future__ import annotations

from typing import TYPE_CHECKING, override

from automata_runtime.ai._bridge import call as _call
from automata_runtime.ai._errors import CapabilityError

if TYPE_CHECKING:
    from collections.abc import Callable

#: The three calls `ai.stat` exposes, and the whole of it.
CALLS = ("verdict", "score", "preference")

#: The prefixes a verdict's evidence may carry.
#:
#: A verdict is checkable only when its evidence names what to check, and these
#: three are the checks the item names: a command's exit status, the existence of
#: a named artifact, and whether a named test passed. An evidence string outside
#: them is not checkable, so the verdict is refused rather than recorded.
EVIDENCE_KINDS = ("exit", "artifact", "test")

#: The scale a score lives on.
SCORE_MIN = 1
SCORE_MAX = 10


class Surface:
    """`ai.stat` as a cell sees it: three calls, and no module behind them.

    A capability surface is the names it promises, not the module it is written
    in. The three are bound, ``__dir__`` lists them, and every other name is a
    typed refusal rather than an `AttributeError`.

    ``__slots__`` rather than a dict, so there is no ``__dict__`` to read and no
    attribute a later edit can add without adding it here.
    """

    __slots__ = CALLS

    #: The three bound calls, named by `surface` below. The annotations are the
    #: slot types; the functions themselves are the module's own.
    verdict: Callable[[str, bool, str], dict[str, object]]
    score: Callable[[int, str], dict[str, object]]
    preference: Callable[[str, str, str], dict[str, object]]

    @property
    def __prompt__(self) -> str:
        """The host-provided module prompt for `ai.stat`."""
        from automata_runtime.ai import module_prompt  # noqa: PLC0415 - breaks the cycle

        return module_prompt("stat")

    def __getattr__(self, name: str) -> object:
        """Refuse every name that is not one of :data:`CALLS`."""
        code = "tool.invalid_argument"
        raise CapabilityError(
            code,
            f"`ai.stat.{name}` is not a call: `ai.stat` is three judgments, "
            f"not a module ({', '.join(CALLS)})",
            {"capability": f"stat.{name}", "declared": list(CALLS)},
        )

    @override
    def __dir__(self) -> list[str]:
        return list(CALLS)

    @override
    def __reduce__(self) -> tuple[Callable[[], object], tuple[()]]:
        # A surface binding travels in a snapshot by name, the way a module does:
        # the object a cell bound is this process's surface, and the next
        # interpreter installs its own.
        return (_resurface, ())

    @override
    def __repr__(self) -> str:
        return f"<ai.stat: {', '.join(CALLS)}>"


def _resurface() -> object:
    """Return this interpreter's `ai.stat` binding, the one a restored cell gets."""
    from automata_runtime.ai import install  # noqa: PLC0415 - it imports this package

    return install().stat


def surface() -> Surface:
    """Build the `ai.stat` binding: the three calls, bound by name and nothing else."""
    view = Surface()
    view.verdict = verdict
    view.score = score
    view.preference = preference
    return view


def verdict(label: str, ok: bool, evidence: str) -> dict[str, object]:  # noqa: FBT001 - the item's signature is positional: verdict(label, ok, evidence)
    """Record one outcome: the claim, and the evidence the harness will check.

    ``label`` names the outcome in the model's words, such as ``"the gate is
    green"``. ``ok`` is the model's claim about it. ``evidence`` names what the
    harness should check, as ``kind:detail`` with ``kind`` one of ``exit``,
    ``artifact`` or ``test``; the host records both the claim and its own check,
    so a disagreement is visible.

    A verdict with no checkable evidence - an empty string, or a kind outside the
    three - is ``tool.invalid_argument``: an outcome nobody can check is not a
    verdict.
    """
    label = _text("label", label)
    claim = _flag("ok", ok)
    evidence = _evidence(evidence)
    return _call("stat.verdict", {"label": label, "ok": claim, "evidence": evidence})


def score(value: int, why: str) -> dict[str, object]:
    """Record one subjective judgment: a 1-10 score and the one-line reason.

    ``value`` is 1 to 10. ``why`` is the one-line reason the score was given; a
    score with no reason is ``tool.invalid_argument``, because a number nobody
    explained cannot be weighed against anything. The projection's predictive
    test is what decides whether the score earns its place.
    """
    number = _scaled("value", value)
    reason = _one_line("why", why)
    return _call("stat.score", {"value": number, "why": reason})


def preference(left: str, right: str, chosen: str) -> dict[str, object]:
    """Record the session-end pairwise preference between two approaches.

    ``left`` and ``right`` are two approaches the session actually took, named as
    the model described them. ``chosen`` is the one that needed fewer calls, and
    it must be one of the two: a preference between named alternatives, never a
    free-floating ranking. A ``chosen`` that names neither, or two approaches
    that are the same, is ``tool.invalid_argument``.
    """
    first = _text("left", left)
    second = _text("right", right)
    if _plain(first) == _plain(second):
        raise _argument(
            name="right",
            problem="it names the same approach as `left`; a preference compares two",
        )
    winner = _text("chosen", chosen)
    if _plain(winner) != _plain(first) and _plain(winner) != _plain(second):
        raise _argument(
            name="chosen",
            problem="it must name `left` or `right`; a preference chooses one of the two",
        )
    return _call(
        "stat.preference",
        {"left": first, "right": second, "chosen": winner},
    )


# --------------------------------------------------------------- validation


def _plain(text: str) -> str:
    """``text`` as an exact ``str``, with a cell's overrides left behind."""
    return str.__str__(text)


def _text(name: str, value: object) -> str:
    """One non-empty string argument, or a typed refusal."""
    if type(value) is not str:
        raise _argument(name, f"it must be a string, not {type(value).__name__}")
    text = _plain(value)
    if not text:
        raise _argument(name, "it must not be empty")
    return text


def _flag(name: str, value: object) -> bool:
    """One boolean argument, or a typed refusal."""
    if type(value) is not bool:
        raise _argument(name, f"it must be true or false, not {type(value).__name__}")
    return value


def _scaled(name: str, value: object) -> int:
    """One integer in 1..=10, or a typed refusal.

    ``bool`` is excluded explicitly: it is an ``int`` in Python, and ``True`` as
    a score is a judgment nobody made.
    """
    if type(value) is not int:
        raise _argument(name, f"it must be an integer, not {type(value).__name__}")
    number = value
    if not SCORE_MIN <= number <= SCORE_MAX:
        raise _argument(name, f"it is {number}; a score is {SCORE_MIN} to {SCORE_MAX}")
    return number


def _one_line(name: str, value: object) -> str:
    """One non-empty single-line string, or a typed refusal."""
    text = _text(name, value)
    if "\n" in text or "\r" in text:
        raise _argument(name, "it must be one line")
    return text


def _evidence(value: object) -> str:
    """One `kind:detail` evidence string, or a typed refusal."""
    text = _text("evidence", value)
    kind, _, detail = text.partition(":")
    if not detail:
        raise _argument(
            name="evidence",
            problem="it must be `kind:detail`, such as `exit:0` or `test:a::b`",
        )
    if _plain(kind) not in EVIDENCE_KINDS:
        raise _argument(
            name="evidence",
            problem=(
                f"`{kind}` is not checkable; the harness checks "
                f"{', '.join(EVIDENCE_KINDS)}"
            ),
        )
    return text


def _argument(name: str, problem: str) -> CapabilityError:
    """One refusal, in the envelope `docs/errors.md` defines."""
    return CapabilityError(
        "tool.invalid_argument",
        f"`{name}` is refused: {problem}",
        {"argument": name},
    )
