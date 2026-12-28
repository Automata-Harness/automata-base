"""Guardrails around the cell language: imports, builtins, attributes, the audit.

A cell is a computation surface, not an ambient Python environment. This package
is what makes that true in the interpreter: an allowlist of pure modules, a
builtins dict built from a list, an AST check before a cell compiles, and an
audit hook that records and refuses what the first three could not see.

# The sentence this package exists to keep honest

**These are guardrails against accident. They are not a containment boundary, and
nothing in this package may claim they are.**

The boundary is the landlock ruleset applied to the kernel process
(``automata-sandbox``, and the launcher ``automata-sandbox-exec`` applies before the
interpreter runs) plus the permission broker in front of every tool call
(``automata-permissions``). A landlock ruleset confines a filesystem allowlist and
nothing else; if the blast radius of a run is unknown, run it in a container.

`SPEC.md` section 13 lists the risk in one row - "import restrictions are
guardrails, not a boundary; landlock and the permission broker are the boundary;
never claim otherwise" - and `docs/permissions.md` says it at length. This
paragraph is the third copy, and it is here rather than only in a document
because the code is where somebody would be tempted to write the opposite in a
comment.

The reason the distinction is not pedantry: a guardrail is a parser and a table,
and both are things a determined cell can walk around. :mod:`automata_runtime.policy.ast_check`
names the two spellings it cannot see. A boundary is a rule the kernel enforces on
a process that has already started, and the only claim worth making about it is
that a process which cannot be confined does not start.

# Two switches, and what they may not change

``AUTOMATA_GUARDRAILS=off`` builds the namespace from the interpreter's own builtins
and skips the AST check; ``AUTOMATA_AUDIT=record`` makes the audit hook record without
refusing. They exist for one test -
``python/tests/test_containment_not_policy.py`` - which has to attempt an escape
the guardrails would refuse in order to show what stops it instead.

Turning either off **must not change what the process can reach**. That is the
claim this item exists to make true, and the test is what keeps it true. Neither
is reachable from a cell: nothing in a namespace can set an environment variable
that the namespace was built from, and the kernel does not pass either one -
`EnvPolicy::interpreter` in ``crates/automata-kernel/src/process.rs`` is an allowlist
of five names and neither switch is among them.

# What is where

* :mod:`automata_runtime.policy.imports` - the module allowlist, the blocked table
  with a category and an alternative per entry, and the cell's ``__import__``.
* :mod:`automata_runtime.policy.builtins` - the names a cell keeps, does not have, and
  keeps in a checked form; the three sets partition ``vars(builtins)``.
* :mod:`automata_runtime.policy.attributes` - the attribute names that reach the
  interpreter, read by the AST check and by the ``getattr`` wrapper.
* :mod:`automata_runtime.policy.ast_check` - the pre-compile walk. It is imported on
  the first cell rather than at startup, so a session that never runs one never
  pays for a parser.
* :mod:`automata_runtime.policy.audit` - the hook, the bounded ring, and the ``audit``
  binding a cell reads its own record from.
* :mod:`automata_runtime.policy.errors` - the refusal, in the envelope a capability
  refusal arrives in, so a cell has one thing to catch.
"""

from __future__ import annotations

from typing import TYPE_CHECKING

from automata_runtime.policy import attributes, audit, builtins, imports
from automata_runtime.policy.audit import Handle, handle
from automata_runtime.policy.builtins import cell_builtins, raw_builtins
from automata_runtime.policy.errors import CODE, SCOPE, PolicyError

if TYPE_CHECKING:
    from collections.abc import Mapping

__all__ = [
    "AUDIT_ENV",
    "CODE",
    "GUARDRAILS_ENV",
    "SCOPE",
    "Handle",
    "PolicyError",
    "attributes",
    "audit",
    "audit_blocking",
    "builtins",
    "cell_builtins",
    "guarded",
    "handle",
    "imports",
    "raw_builtins",
]

#: The switch that turns the import policy and the AST check off. See the module
#: docstring: it exists for one test, and the kernel never sets it.
GUARDRAILS_ENV = "AUTOMATA_GUARDRAILS"

#: The switch that makes the audit hook record without refusing.
AUDIT_ENV = "AUTOMATA_AUDIT"


def guarded(env: Mapping[str, str]) -> bool:
    """Whether a runtime built with ``env`` keeps its guardrails on.

    Everything except the exact string ``off`` keeps them, because a switch whose
    default is "off" is not a guardrail.
    """
    return env.get(GUARDRAILS_ENV, "on") != "off"


def audit_blocking(env: Mapping[str, str]) -> bool:
    """Whether the audit hook refuses, or only records."""
    return env.get(AUDIT_ENV, "block") != "record"
