"""The cell's source, checked before it is compiled: imports, names, attributes.

A cell is compiled in two steps and this is the first one. ``ast.parse`` produces
a tree, :func:`validate` walks it and raises the first refusal it finds, and only
a tree that passes is compiled and run. So a cell that says ``import os`` runs no
line at all: the refusal arrives with the line number, the reason and the
alternative, and the model reads it where it would have read the traceback.

# Three rules, and one of them is a table

1. **Imports.** ``import`` and ``from ... import`` are decided by the module
   allowlist in :mod:`automata_runtime.policy.imports`, on the module's root. A
   relative import is refused on its own, because a cell has no package to be
   relative to.
2. **Names.** A name in :data:`automata_runtime.policy.builtins.DENIED` is refused
   here rather than left to ``NameError``: a cell that typed ``open`` is told to
   use ``ai.fs.read``, which a ``NameError`` cannot say.
3. **Attributes.** A name in :data:`automata_runtime.policy.attributes.BLOCKED_ATTRIBUTES`
   is refused where it is spelled ``x.name``, and the same name is refused where
   it is spelled ``getattr(x, "name")`` - the *second* argument is the name, and
   that is the one this walk reads. A *computed* string - ``getattr(x, a + b)`` -
   is out of reach of any AST and is caught by the wrapper in
   :mod:`automata_runtime.policy.builtins` at run time, which is why the wrapper checks
   rather than trusting this file.

# What this check cannot see

Two spellings of the same request that no AST will ever see, and they are named
here because a guard that hides its holes is worse than one that lists them:

* ``"{0.__class__}".format(x)`` - a format string reads attributes in C, and
  refusing ``.format`` would refuse the commonest string operation there is.
  The hole is wider than "an attribute read": a format spec walks *and* indexes,
  so ``"{0.records.__globals__[sys].modules}".format(type(audit))`` prints the
  runtime's whole ``sys.modules`` listing as text, and
  ``"{0.records.__globals__[_state].block}".format(type(audit))`` prints
  ``'True'`` - the audit switch, disclosed. It reads and cannot write, so it is
  not a bypass, but it discloses the runtime's module inventory and its
  configuration, and this line is here so the bullet is not read as
  "unreachable";
* a name built at run time and passed to a function that takes a string - which
  is why every such function this package allows is wrapped.

Neither is a containment failure, because neither is a containment mechanism.
`docs/permissions.md` says where the boundary is: the landlock ruleset around the
kernel process, and the permission broker in front of every tool call. This file
is the guardrail that keeps a model from *accidentally* leaving the cell, and
:mod:`automata_runtime.policy` is where that sentence is stated in full.
"""

from __future__ import annotations

import ast

from automata_runtime.policy import attributes, imports
from automata_runtime.policy.builtins import DENIED
from automata_runtime.policy.errors import PolicyError

#: The functions whose **second** argument is an attribute name, and the spelling
#: each one is reported under.
#:
#: ``getattr(obj, name)``, ``setattr(obj, name, value)``, ``delattr(obj, name)``
#: and ``hasattr(obj, name)`` all put the name in the same place, which is why one
#: index serves all four. It is the *second* argument: the first is the object,
#: and a rule that read the first would compare an object against a table of
#: strings and find nothing - which is what it did until this was fixed, leaving
#: the compile-time half of the rule to the run-time wrapper alone.
ATTRIBUTE_FUNCTIONS = ("getattr", "setattr", "delattr", "hasattr")

#: Where the attribute name sits in those calls.
ATTRIBUTE_ARGUMENT = 1


def validate(tree: ast.Module) -> None:
    """Raise the first refusal in ``tree``, or return.

    The *first* by line rather than the first the walk happens to reach, so the
    refusal a model reads is the earliest thing it wrote that this cell language
    does not have. ``ast.walk`` is breadth-first and its order is not the source
    order; taking the minimum line is one comparison and removes the question.
    """
    earliest: tuple[int, PolicyError] | None = None
    for node in ast.walk(tree):
        refusal = _refusal(node)
        if refusal is None:
            continue
        line = int(getattr(node, "lineno", 0))
        if earliest is None or line < earliest[0]:
            earliest = (line, refusal)
    if earliest is not None:
        raise earliest[1]


def _refusal(node: ast.AST) -> PolicyError | None:
    """Return the refusal one node earns, or ``None``.

    One branch per node kind this walk cares about, each rule in its own
    function: the dispatch stays a short list of node kinds, and the code that
    reads a node sits beside the node it reads instead of piling up here.
    """
    if isinstance(node, ast.Import):
        return _import_refusal(node)
    if isinstance(node, ast.ImportFrom):
        return _import_from_refusal(node)
    if isinstance(node, ast.Attribute):
        return _attribute_refusal(node)
    if isinstance(node, ast.Name):
        return _name_refusal(node)
    if isinstance(node, ast.Call):
        return _call_refusal(node)
    return None


def _import_refusal(node: ast.Import) -> PolicyError | None:
    """Return the refusal an ``import`` statement earns for its first bad alias."""
    for alias in node.names:
        verdict = imports.decide(alias.name)
        if not verdict.allowed:
            return imports.refuse(alias.name, line=node.lineno)
    return None


def _import_from_refusal(node: ast.ImportFrom) -> PolicyError | None:
    """Return the refusal a ``from ... import`` statement earns, or ``None``."""
    if node.level:
        return imports.refuse_relative(node.module or ".", line=node.lineno)
    module = node.module or ""
    if not module:
        return imports.refuse_relative(".", line=node.lineno)
    verdict = imports.decide(module)
    if not verdict.allowed:
        return imports.refuse(module, line=node.lineno)
    return None


def _attribute_refusal(node: ast.Attribute) -> PolicyError | None:
    """Return the refusal for a blocked name spelled ``x.name``."""
    if node.attr in attributes.BLOCKED_ATTRIBUTES:
        return attributes.refuse(node.attr, "attribute", line=node.lineno)
    return None


def _name_refusal(node: ast.Name) -> PolicyError | None:
    """Return the refusal for a denied builtin the cell wrote by name."""
    denied = DENIED.get(node.id)
    if denied is None:
        return None
    return PolicyError(
        "builtin",
        node.id,
        denied.why,
        denied.alternative,
        line=node.lineno,
    )


def _call_refusal(node: ast.Call) -> PolicyError | None:
    """Return the refusal a call earns when its second argument is a blocked name."""
    if not isinstance(node.func, ast.Name) or node.func.id not in ATTRIBUTE_FUNCTIONS:
        return None
    if len(node.args) <= ATTRIBUTE_ARGUMENT:
        return None
    name = node.args[ATTRIBUTE_ARGUMENT]
    if not (isinstance(name, ast.Constant) and isinstance(name.value, str)):
        return None
    if name.value not in attributes.BLOCKED_ATTRIBUTES:
        return None
    return attributes.refuse(name.value, node.func.id, line=node.lineno)
