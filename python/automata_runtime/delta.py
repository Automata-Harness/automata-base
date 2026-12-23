"""What one cell added to the namespace, and what it reused.

Only the interpreter knows this, so the interpreter has to say it. A `done`
frame therefore carries one bounded report per cell: the names the cell bound
that were not there before, each with its kind, and the earlier names the cell
loads.

Three rules shape the report, and each is a decision rather than a detail.

* **A name and a kind, never a value.** The names are the model's own
  identifiers, and a constant can hold a credential, so a value, a `repr`, a
  length or a source line in this report would be a durable copy of one. What
  travels is `{"name": "LIMIT", "kind": "constant"}` and nothing else.
* **A syntactic fact, not a call graph.** `read` is the `Name` loads of the
  cell's own statements, taken from the AST it was compiled from, and that set
  is deliberately what the source says rather than what the interpreter did: a
  name on a branch that never ran is still listed, an augmented assignment is
  not a load, and a deferred body this cell itself calls or iterates is not
  listed either. The last one is an under-approximation
  `crates/automata-kernel/PROTOCOL.md` names, because deciding it needs a call
  graph. "The cell called `helper` twice" is not observable from any of this, so
  it is not claimed.
* **A diff of the live namespace, not a re-run.** A cell that raised bound
  everything it bound before it raised, and those names are in the namespace
  afterwards, so they are reported. Nothing here executes a cell twice.
* **Only what the frame can carry.** The host refuses a name that is not a
  Python identifier or is longer than
  :data:`automata_runtime.protocol.MAX_DELTA_NAME_CHARS`, and a refused frame costs
  the session its kernel - so the report applies the same two rules and counts
  what it dropped in ``hidden``. Both are legal Python: a 257-character name and
  a name with a combining mark in it are things a cell may bind.

Nothing in this module runs a cell's code. The namespace is read **only** by
iterating it: `dict.items()` visits every key once and asks nothing of it, so
neither a key's `__hash__` nor its `__eq__` runs here. Indexing it by name would
not have that property - a dict lookup compares the stored key when two hashes
collide, so `namespace[name]` runs a hostile key's `__eq__` inside the frame
builder - and `callable()` reads a value's type rather than calling anything.
That is why the report is total, and why `Runtime` builds one without a guard.
"""

from __future__ import annotations

from automata_runtime import protocol
from automata_runtime.namespace import is_carried

#: A name bound to something the cell cannot call.
CONSTANT = "constant"

#: A name bound to something callable - a function, a lambda, a class.
#:
#: A class is a callable and is reported here rather than in a third kind: the
#: question this report answers is "did the cell leave a name I can use, and how",
#: and "callable or not" is the distinction a reader acts on.
FUNCTION = "function"


def bound_names(namespace: dict[str, object]) -> frozenset[str]:
    """Return the model's names in ``namespace``, as a set.

    The runtime's own handles (:data:`automata_runtime.namespace.RUNTIME_NAMES`) and
    the interpreter's dunders are not the model's work, so they are not part of
    what a cell added or reused.

    Only an **exact** ``str`` key counts. A namespace key need not be a string -
    a cell with the guardrails off can put any object in it through ``globals()``
    - and asking a subclass for its hash or its prefix is the cell's code running
    inside the frame builder, which is how a report becomes a way to kill the
    runtime. `type` cannot be overridden, so this is a fact rather than a hope.
    """
    return frozenset(
        name for name in namespace if type(name) is str and is_carried(name)
    )


def is_reportable(name: str) -> bool:
    """Whether a frame may carry ``name`` as a delta entry.

    The host applies the same two rules to every name a delta carries
    (``check_binding_name`` in ``crates/automata-kernel/src/protocol.rs``), and a frame
    it refuses costs the session its kernel. So the report drops a name that
    would fail instead of emitting it, and counts it in ``hidden``: a fact that
    was too big to state is a fact that was hidden, not one that was never there.

    Both rules are ones a legal cell can break, which is why this exists. A
    257-character identifier is legal Python, and so is a name with a combining
    mark in it - the mark is carried, because the host's grammar is CPython's,
    and the length is what a cell most easily exceeds.

    ``str.isidentifier`` is CPython's own rule: ``XID_Start`` for the first
    character, ``XID_Continue`` for the rest, on the NFKC-stable form. The host's
    copy of that grammar is checked against this interpreter
    (``crates/automata-kernel/tests/xid.rs``), so the two halves agree by construction
    rather than by both being spelled the same way.
    """
    return len(name) <= protocol.MAX_DELTA_NAME_CHARS and name.isidentifier()


def report(
    before: frozenset[str],
    namespace: dict[str, object],
    reads: list[str],
) -> dict[str, object]:
    """Return the delta one cell left, as the frame carries it.

    ``before`` is :func:`bound_names` taken before the cell ran, ``namespace`` is
    the same dict afterwards, and ``reads`` is the list
    :func:`automata_runtime.namespace.execute` filled from the cell's compiled AST -
    syntactic loads, whose omissions :func:`automata_runtime.namespace._loads_at_run`
    names.

    A name that was already bound and is rebound by the cell is **not** in
    ``added``: it is not new, and this report says what a cell added, not what it
    overwrote. A name the cell binds twice is one entry, with the kind of the
    binding that survived - the report is read from the namespace after the cell,
    so the final binding is the only one it can see.

    Both lists are capped at :data:`automata_runtime.protocol.MAX_DELTA_NAMES`, and
    ``hidden`` is how many names the report dropped - the caps, and the names it
    could not carry at all (:func:`is_reportable`) - so a bounded report never
    reads as a complete one. Both are sorted, because each is a set of names and
    a stable order is what makes two reports comparable.

    The kind comes from the ``items()`` entry the name was found in, never from a
    second lookup. ``namespace[name]`` compares the stored key when two hashes
    collide, and a key a cell planted under the guardrails-off switch can make
    that comparison raise - inside the frame builder, after the cell's own
    ``done`` frame has been decided. One pass over the dict asks a key for
    nothing, so no name reaches a comparison a cell controls.
    """
    found: list[tuple[str, str]] = []
    hidden = 0
    for name, value in namespace.items():
        if type(name) is not str or not is_carried(name) or name in before:
            continue
        if is_reportable(name):
            found.append((name, FUNCTION if callable(value) else CONSTANT))
        else:
            hidden += 1
    found.sort()
    added = [{"name": name, "kind": kind} for name, kind in found]
    read = sorted({name for name in reads if name in before and is_carried(name)})
    carried = [name for name in read if is_reportable(name)]
    hidden += len(read) - len(carried)
    cap = protocol.MAX_DELTA_NAMES
    hidden += max(0, len(added) - cap) + max(0, len(carried) - cap)
    return {"added": added[:cap], "read": carried[:cap], "hidden": hidden}
