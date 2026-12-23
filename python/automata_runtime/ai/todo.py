"""The Plan agent's plan tools: the Python names the REPL will expose.

NOT WIRED YET. R2.2 (the kernel and its namespaces) has not landed, so nothing
imports this module and nothing calls these functions. It is the declaration of
the surface and its contract, written now so that the item that builds the REPL
has a name to bind to and a shape to bind it to, rather than inventing one.

The Rust implementation is ``automata_plan::tools`` (item A6.3). Every function here
is one method there, with the same name and the same meaning; the kernel will
call into it rather than reimplement it. When the binding lands, each ``raise``
below is replaced by a call into the native namespace, and this docstring loses
its first paragraph.

The contract, which the Rust surface enforces and this one must not weaken:

* The Plan agent owns an item's **content**. It never changes an item's
  **state**: no function here takes a state, a trigger or a transition, and
  ``cancel`` and ``supersede`` return an *intent* that the Orchestrator may
  drive. There is no function to add, because the surface that has no such
  function cannot grow one by accident.
* Every call names the actor. It is always ``"plan"``: the surface belongs to
  one role.
* A refusal is a typed code with a sentence, not a bare exception. The codes are
  the ones in ``automata_plan::error::Refusal``, such as ``unknown-item``,
  ``unknown-plan``, ``duplicate-item``, ``invalid``, ``illegal-transition`` and
  ``creator-revised``.
* An item's ``creator`` (``"plan"``, ``"user"`` or ``"imported"``) is required
  when it is created and never revised. The orchestrator's human gates are
  defined in terms of it, so there is no default.
"""

from __future__ import annotations

__all__ = [
    "ACTOR",
    "cancel",
    "create",
    "estimate",
    "list",
    "show",
    "supersede",
    "update",
]

#: The role every call on this surface is recorded under.
ACTOR = "plan"

#: What each unwired call raises until R2.2 binds the native namespace. One
#: constant rather than seven literals, so the sentence cannot drift from
#: function to function while the surface is still a declaration.
_NOT_WIRED = "R2.2 has not wired the plan tools yet"


def create(plan: str, creator: str, title: str, **content: object) -> dict[str, object]:
    """Add an item to a plan and return it with the identifier it was given.

    ``creator`` is required and has no default: ``"plan"``, ``"user"`` or
    ``"imported"``. ``content`` carries the rest of what the item says -
    ``description``, ``acceptance``, ``deps``, ``scope``, ``exclusive``,
    ``roles``, ``model_criteria``, ``skills``, ``budget_reserve`` and
    ``max_attempts`` - and the whole plan is validated before anything is
    written, so a refused create writes nothing and reports every violation at
    once.

    Size and effort are not content: they come from ``estimate``.

    Returns the created item, its ``id`` included, as a mapping.
    """
    raise NotImplementedError(_NOT_WIRED)


def update(item: str, **content: object) -> dict[str, object]:
    """Replace an item's content, leaving where it is alone.

    The accepted keywords are the ones ``create`` takes apart from ``plan`` and
    ``creator``. The state, the lane, the verdict, the outcome, the findings,
    the attempt count, the creator, the size and the effort are not among them:
    the first six are the Orchestrator's, and the last two are ``estimate``'s.

    Returns the item as it now reads.
    """
    raise NotImplementedError(_NOT_WIRED)


def estimate(
    item: str,
    steps: int | None = None,
    reason: str | None = None,
) -> dict[str, object]:
    """Record size and effort from a deterministic baseline, plus an adjustment.

    The baseline is computed from the item's declared shape - how many scope
    globs it names, how many items it waits on, and what the closed items over
    the same files cost - and it is reproducible: no clock, no model, no
    randomness.

    ``steps`` is the model's correction, in rungs of the size and effort
    ladders, bounded to ``-1..=1``, and ``reason`` is required when ``steps`` is
    given. Both are ``None`` when the model has nothing to add.

    Returns a mapping with ``baseline`` and ``adjustment`` as **separate**
    entries - never one number with a comment - and ``size`` and ``effort`` as
    the values the item now carries.
    """
    raise NotImplementedError(_NOT_WIRED)


def supersede(item: str, plan: str, title: str, **content: object) -> dict[str, object]:
    """Create the replacement for an item, and ask for the old one to be closed.

    The replacement is created and validated here. The old item is **not**
    closed: the return value carries the ``intent`` - the item and
    ``{"close": "superseded", "by": <new id>}`` - that the Orchestrator may
    drive. Until it does, the old item is still whatever it was.

    Returns a mapping with ``created`` and ``intent``.
    """
    raise NotImplementedError(_NOT_WIRED)


def cancel(item: str) -> dict[str, object]:
    """Ask for an item to be withdrawn, and change nothing.

    Returns the ``intent``: the item, the plan, and ``{"close": "cancelled"}``.
    The Orchestrator reads the item's ``creator`` and decides whether the owner
    has to answer first - withdrawing an item the owner wrote is not the plan's
    decision to make.

    An item that could not be closed from where it is, such as one already
    closed, is refused with ``illegal-transition``.
    """
    raise NotImplementedError(_NOT_WIRED)


def list(  # noqa: A001 - the capability is `ai.todo.list` (A6.3.md:48)
    state: str | None = None,
    plan: str | None = None,
    standing: str | None = None,
    block: str | None = None,
) -> dict[str, object]:
    """List the items a filter selects, with readiness computed when the call is made.

    The name shadows the builtin on purpose: the tool is ``ai.todo.list``, and a
    namespace whose members are renamed is a namespace a model has to translate.

    ``state`` is one of ``open``, ``in-progress``, ``in-review`` or ``closed``.
    ``plan`` names a plan. ``standing`` is ``ready`` or ``not-ready``. ``block``
    is ``open-dependency``, ``withdrawn-dependency``, ``declared`` or
    ``unrecorded-outcome``.

    Readiness is never read from anywhere: a listing cannot report a ready item
    whose dependency closed a moment ago.

    Returns a mapping with ``actor`` and ``rows``, each row an item plus its
    ``readiness``.
    """
    raise NotImplementedError(_NOT_WIRED)


def show(item: str) -> dict[str, object]:
    """One item, plus why it is or is not ready.

    Returns a mapping with ``actor``, ``item``, ``readiness`` and ``why`` - the
    last being the one-line answer a plan agent reads: ready, not open, or
    blocked and on what.
    """
    raise NotImplementedError(_NOT_WIRED)
