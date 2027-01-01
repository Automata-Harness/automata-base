"""The names a cell's interpreter has: an allowlist, a denylist, and five wrappers.

``__builtins__`` in a cell namespace is a **dict** this module builds, not the
``builtins`` module. That is the whole mechanism: a name that is not in the dict
does not exist in the cell, and ``exec`` with that namespace is what makes it so.

# Three sets, and they partition the interpreter

:data:`ALLOWED`, :data:`DENIED` and :data:`WRAPPED` together name every entry of
``vars(builtins)``, and ``test_import_policy.py`` asserts that partition rather
than trusting it. The point of the partition is what it does to a future CPython:
a builtin added in 3.15 lands in none of the three sets, the test goes red, and
somebody decides what it is. A denylist alone would let it through silently,
which is the failure mode of every denylist ever written.

* **Allowed** is everything that computes a value from values the cell already
  holds: the types, the arithmetic, the iteration, the exceptions, ``dir`` (over
  the cell's own namespace). Output is a typed display fact through ``ui``, never
  ``print``.
* **Denied** is the names that reach the interpreter or the world. Each carries
  the reason and the alternative, because a ``NameError`` names neither.
* **Wrapped** is the five names that are *usable* and still need a check:
  ``__import__`` goes through the allowlist, and the four attribute functions
  take an attribute name as a string, which is how a blocked name is spelled
  without an AST ever seeing it.

# Why the denied names are refused at compile time

The AST check refuses a denied *name*, so ``open(path)`` fails before the cell
runs a line, and the refusal names ``ai.fs.read``. That is better than removing
the name and letting ``NameError`` say nothing: a model that typed ``open`` needs
to be told what to type instead, and the traceback is where it will look.
"""

from __future__ import annotations

import builtins as _builtins
import sys
from typing import cast

from replen_runtime.policy import attributes, imports


class Denied:
    """One removed builtin: the reason, and what to use instead."""

    __slots__ = ("alternative", "why")

    def __init__(self, why: str, alternative: str) -> None:
        """Keep one removed builtin's reason and the alternative it names."""
        self.why = why
        self.alternative = alternative


#: The builtins a cell keeps, as one literal list.
#:
#: Every entry is a type, a pure function, an exception or a constant. The list
#: is written out rather than derived from ``vars(builtins)`` minus a denylist,
#: because "everything except these" is the wrong default for a surface whose job
#: is to be small.
ALLOWED: tuple[str, ...] = (
    "ArithmeticError",
    "AssertionError",
    "AttributeError",
    "BaseException",
    "BaseExceptionGroup",
    "BlockingIOError",
    "BrokenPipeError",
    "BufferError",
    "BytesWarning",
    "ChildProcessError",
    "ConnectionAbortedError",
    "ConnectionError",
    "ConnectionRefusedError",
    "ConnectionResetError",
    "DeprecationWarning",
    "EOFError",
    "Ellipsis",
    "EncodingWarning",
    "EnvironmentError",
    "Exception",
    "ExceptionGroup",
    "False",
    "FileExistsError",
    "FileNotFoundError",
    "FloatingPointError",
    "FutureWarning",
    "GeneratorExit",
    "IOError",
    "ImportError",
    "ImportWarning",
    "IndentationError",
    "IndexError",
    "InterruptedError",
    "IsADirectoryError",
    "KeyError",
    "KeyboardInterrupt",
    "LookupError",
    "MemoryError",
    "ModuleNotFoundError",
    "NameError",
    "None",
    "NotADirectoryError",
    "NotImplemented",
    "NotImplementedError",
    "OSError",
    "OverflowError",
    "PendingDeprecationWarning",
    "PermissionError",
    "ProcessLookupError",
    "PythonFinalizationError",
    "RecursionError",
    "ReferenceError",
    "ResourceWarning",
    "RuntimeError",
    "RuntimeWarning",
    "StopAsyncIteration",
    "StopIteration",
    "SyntaxError",
    "SyntaxWarning",
    "SystemError",
    "SystemExit",
    "TabError",
    "TimeoutError",
    "True",
    "TypeError",
    "UnboundLocalError",
    "UnicodeDecodeError",
    "UnicodeEncodeError",
    "UnicodeError",
    "UnicodeTranslateError",
    "UnicodeWarning",
    "UserWarning",
    "ValueError",
    "Warning",
    "ZeroDivisionError",
    "__build_class__",
    "__debug__",
    "__doc__",
    "__name__",
    "__package__",
    "abs",
    "aiter",
    "all",
    "anext",
    "any",
    "ascii",
    "bin",
    "bool",
    "bytearray",
    "bytes",
    "callable",
    "chr",
    "classmethod",
    "complex",
    "dict",
    "dir",
    "divmod",
    "enumerate",
    "filter",
    "float",
    "format",
    "frozenset",
    "hash",
    "hex",
    "id",
    "int",
    "isinstance",
    "issubclass",
    "iter",
    "len",
    "list",
    "map",
    "max",
    "memoryview",
    "min",
    "next",
    "object",
    "oct",
    "ord",
    "pow",
    "property",
    "range",
    "repr",
    "reversed",
    "round",
    "set",
    "slice",
    "sorted",
    "staticmethod",
    "str",
    "sum",
    "super",
    "tuple",
    "type",
    "zip",
)

#: The builtins a cell does not have, each with the reason and the alternative.
DENIED: dict[str, Denied] = {
    "open": Denied(
        "a cell's files go through the host, so the path landlock resolves and the "
        "path the broker decided are the same path",
        "`ai.fs.read` / `ai.fs.write`",
    ),
    "input": Denied(
        "there is no terminal attached to a cell",
        "ask the host through `ai`",
    ),
    "eval": Denied(
        "a string that becomes code is a cell nobody can review",
        "write the code as a cell",
    ),
    "exec": Denied(
        "the same, for a block",
        "write the code as a cell",
    ),
    "compile": Denied(
        "the same, one step earlier",
        "write the code as a cell",
    ),
    "globals": Denied(
        "the cell's globals are the namespace dict itself, and reaching it by name "
        "is reaching the interpreter's bookkeeping",
        "a name you bound is a name you have",
    ),
    "locals": Denied(
        "the same, for the local scope",
        "a name you bound is a name you have",
    ),
    "vars": Denied(
        "`vars(x)` is `x.__dict__` under another spelling",
        "the attribute you want, by name",
    ),
    "print": Denied(
        "a cell's output is a typed display fact the client renders, not bytes on "
        "stdout",
        "`show(text)`, `show(Diff(path, hunks))` or `show(result, kind='tests')`; raw `ui.` methods remain",
    ),
    "breakpoint": Denied(
        "there is no debugger to enter",
        "leave the value as the cell's last expression",
    ),
    "help": Denied(
        "`help` pages `pydoc`, which reads files and starts a pager",
        "`ai.capability.list.__doc__` as the cell's last expression",
    ),
    "exit": Denied(
        "a cell cannot end the process",
        "the host ends the session",
    ),
    "quit": Denied(
        "the same name for the same thing",
        "the host ends the session",
    ),
    "copyright": Denied(
        "a site builtin that pages a file",
        "there is no pager",
    ),
    "credits": Denied(
        "the same",
        "there is no pager",
    ),
    "license": Denied(
        "the same",
        "there is no pager",
    ),
    "__loader__": Denied(
        "`__loader__.load_module` is an import that never reaches the allowlist",
        "write the module's name in the cell",
    ),
    "__spec__": Denied(
        "a spec is a loader with a path on it",
        "write the module's name in the cell",
    ),
    "_IncompleteInputError": Denied(
        "a private name from the parser's own internals",
        "nothing: write a complete cell",
    ),
}

#: The builtins a cell keeps in a checked form, each with the reason for the check.
WRAPPED: dict[str, str] = {
    "__import__": "the module allowlist, and a relative import refused by name",
    "getattr": "the attribute name is a string, so the AST check cannot see it",
    "setattr": "the same",
    "delattr": "the same",
    "hasattr": "the same, and a question about a blocked name is still a request for it",
}


def _guard(name: object, spelling: str) -> None:
    """Refuse ``name`` when it is one of the blocked attribute names."""
    if isinstance(name, str) and name in attributes.BLOCKED_ATTRIBUTES:
        raise attributes.refuse(name, spelling)


def guarded_getattr(obj: object, name: object, *default: object) -> object:
    """``getattr``, with the attribute name checked against the same table.

    ``getattr(x, "__class__")`` asks for exactly what ``x.__class__`` asks for,
    and the AST sees only a string. This is the spelling that closes.
    """
    _guard(name, "getattr")
    # `getattr` is 2-or-3 arguments and the wrapper forwards the caller's form;
    # the typeshed overloads cannot describe a `*default` of unknown length.
    return _builtins.getattr(obj, cast("str", name), *default)


def guarded_setattr(obj: object, name: object, value: object) -> None:
    """``setattr``, checked."""
    _guard(name, "setattr")
    _builtins.setattr(obj, cast("str", name), value)


def guarded_delattr(obj: object, name: object) -> None:
    """``delattr``, checked."""
    _guard(name, "delattr")
    _builtins.delattr(obj, cast("str", name))


def guarded_hasattr(obj: object, name: object) -> bool:
    """``hasattr``, checked: a question about a blocked name is still a request."""
    _guard(name, "hasattr")
    return _builtins.hasattr(obj, cast("str", name))


#: The names a cell keeps that the interpreter does not have as builtins.
#:
#: One, and it exists because blocking ``sys`` would otherwise take a cell's
#: stderr with it: a cell that writes diagnostics to stderr produces a notice, as
#: the `stderr` event in ``crates/replen-kernel/PROTOCOL.md`` says. A cell has no
#: ``sys`` to reach ``sys.stderr`` through, so the object is bound here and nothing
#: else of ``sys`` is.
#:
#: It is in the builtins table rather than in the namespace so a snapshot is
#: unaffected: a builtin is not a binding, so it is neither written nor reported
#: as omitted, and the next interpreter's ``stderr`` is its own fd 2.
ADDED: dict[str, str] = {
    "stderr": "the cell's stderr: fd 2, which the host redirects to the cell's own file",
}


def _added() -> dict[str, object]:
    """Return the objects :data:`ADDED` names, resolved once."""
    return {"stderr": sys.stderr}


def cell_builtins() -> dict[str, object]:
    """Return the ``__builtins__`` dict a cell's namespace carries.

    Built fresh each time so two namespaces never share one dict: a cell that
    wrote ``__builtins__["x"] = 1`` would otherwise be writing it for every
    namespace in the process, and the guard would be one assignment away from
    being edited by the thing it guards.
    """
    built: dict[str, object] = {name: getattr(_builtins, name) for name in ALLOWED}
    built.update(_added())
    built["__import__"] = imports.guard_import
    built["getattr"] = guarded_getattr
    built["setattr"] = guarded_setattr
    built["delattr"] = guarded_delattr
    built["hasattr"] = guarded_hasattr
    return built


def raw_builtins() -> dict[str, object]:
    """Return the interpreter's own builtins, for the mode that turns the guardrails off.

    ``REPLEN_GUARDRAILS=off`` is a diagnostic, not a feature: it exists so a test can
    attempt an escape the policy would refuse and show what stops it instead. The
    kernel never sets it - `EnvPolicy::interpreter` in
    ``crates/replen-kernel/src/process.rs`` passes five variables and this is not one
    of them - and :mod:`replen_runtime.policy` says what turning it off must not
    change.

    :data:`ADDED` is applied here too. ``stderr`` is not a guardrail: it is the
    fd 2 the host redirected onto the cell's own file, and a switch that silently
    took it away would make an unguarded cell fail for a reason that has nothing
    to do with what the switch is for - and would make the two modes differ in a
    second way, which is one more thing a test comparing them has to know.
    """
    built: dict[str, object] = dict(vars(_builtins))
    built.update(_added())
    return built
