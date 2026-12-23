"""The attribute names a cell may not write, and what to do instead.

One table, two readers: :mod:`automata_runtime.policy.ast_check` refuses these names
where they are spelled as ``x.name``, and :mod:`automata_runtime.policy.builtins`
refuses them where they are spelled as a string - ``getattr(x, "name")`` - which
is the same request written in a way no AST can see. The table lives here so the
two readers cannot drift into two lists.

# What the names have in common

Each of them is a step *out* of the cell's own values and into the interpreter:
a type object that leads to every class, a function's globals that lead to the
module it was defined in, a builtin's ``__self__`` that *is* the module it was
defined in, a frame that leads to the caller, a serializer hook that runs
whatever it says on load. None of them is a step a cell needs: a cell computes
with values it bound and asks the host for everything else.

``__self__`` is the one that was missing, and the reason it was missing is worth
writing down: every other name here is a dunder on a *type*, so a list written by
recalling dunders found it, and this one is a data attribute a builtin function
carries. ``len.__self__`` is the ``builtins`` module - not a copy of it, the
module - so ``len.__self__.__import__('os')`` is an import that never reaches
the allowlist, opens no file (``builtins`` is already in ``sys.modules``) and
therefore raises no audit event either. One attribute defeated the allowlist, the
module wrapper and the builtins table at once.

# Why a table and not a rule

A rule would be "an attribute whose name starts and ends with two underscores",
and that rule is wrong in both directions. It refuses ``__init__``, which a cell
defines, and it allows ``f_globals``, which is a frame's. The set is small,
closed and named, which is what makes it reviewable.
"""

from __future__ import annotations

from automata_runtime.policy.errors import PolicyError

#: The attribute names a cell may not use, each with the reason and the
#: alternative.
BLOCKED_ATTRIBUTES: dict[str, tuple[str, str]] = {
    # a type object leads to every class
    "__class__": (
        (
            "the type object is `__subclasses__` away from every class the interpreter "
            "has, which is every module the runtime loaded"
        ),
        "`type(x)` for the type, `isinstance(x, T)` for the question",
    ),
    "__bases__": ("a type's bases are the whole hierarchy", "`isinstance(x, T)`"),
    "__base__": ("the same, one step", "`isinstance(x, T)`"),
    "__mro__": (
        "the method resolution order is the hierarchy by another name",
        "`isinstance(x, T)`",
    ),
    "__subclasses__": (
        (
            "every subclass the interpreter has loaded, including the ones that hold a "
            "file, a socket or the frame stack"
        ),
        "return the value as the cell's last expression",
    ),
    "__objclass__": (
        (
            "a method descriptor's `__objclass__` is its type, which is `__class__` "
            "written on a different object"
        ),
        "`type(x)` for the type, `isinstance(x, T)` for the question",
    ),
    # a function leads to its module
    "__globals__": (
        (
            "a function's globals are the module it was defined in, and a runtime "
            "function's globals are this package"
        ),
        "a function is called, not inspected",
    ),
    "__self__": (
        (
            "a builtin function's `__self__` is the module it was defined in - for "
            "`len` that is `builtins`, whose `__import__` is an import the allowlist "
            "never sees and which opens no file for the audit hook to see either"
        ),
        "call the function; the names a cell has are the ones it is given",
    ),
    "__code__": ("a code object is the interpreter's own program", "call the function"),
    "gi_code": (
        "a generator's code object is `__code__` under another name",
        "iterate the generator",
    ),
    "cr_code": (
        "a coroutine's code object is `__code__` under another name",
        "run the coroutine",
    ),
    "ag_code": (
        "an async generator's code object is `__code__` under another name",
        "iterate the generator",
    ),
    "__closure__": (
        "a closure's cells are the names the function closed over",
        "pass the value in",
    ),
    "__defaults__": (
        "a function's defaults are values it already has",
        "call the function",
    ),
    "__kwdefaults__": ("the same, for keyword arguments", "call the function"),
    "__func__": (
        "a bound method's function is one step from its globals",
        "call the method",
    ),
    # a namespace
    "__dict__": (
        (
            "`x.__dict__` is a namespace, and for a module it is every name the module "
            "holds - including the ones this package installed"
        ),
        "the attribute you want, by name",
    ),
    "__builtins__": (
        "the namespace's builtins dict is the interpreter's own surface",
        "the names a cell has are the ones it is given",
    ),
    # the import system
    "__loader__": (
        "`__loader__.load_module` is an import that never reaches the allowlist",
        "write the module's name in the cell",
    ),
    "__spec__": (
        "a spec is a loader with a path on it",
        "write the module's name in the cell",
    ),
    # the blocked spelling, written as a string
    "__getattribute__": (
        "`x.__getattribute__('__class__')` is the blocked spelling written as a string",
        "`getattr(x, name)` for a name you computed",
    ),
    # a serializer's hooks
    "__reduce__": (
        "a serializer's hook, and a hook that runs on load is code execution",
        "`json` for data",
    ),
    "__reduce_ex__": ("the same, with a protocol number", "`json` for data"),
    "__getstate__": ("the half of a pickle that reads", "`json` for data"),
    "__setstate__": (
        "the half of a pickle that writes, and it runs",
        "`json` for data",
    ),
    # the stack
    "f_globals": (
        "a frame's globals are the namespace of the module it runs in",
        "there is no stack to walk from a cell",
    ),
    "f_locals": (
        "a frame's locals are its namespace",
        "there is no stack to walk from a cell",
    ),
    "f_back": (
        "the caller's frame, and the caller's caller's",
        "there is no stack to walk from a cell",
    ),
    "__traceback__": (
        (
            "an exception's traceback is the stack, and `tb_frame` is one attribute "
            "away from it"
        ),
        "leave the error uncaught; the traceback reaches the model",
    ),
    "tb_frame": (
        "a traceback's frame is a frame",
        "leave the error uncaught; the traceback reaches the model",
    ),
    "gi_frame": ("a generator's frame is a frame", "iterate the generator"),
    "cr_frame": ("a coroutine's frame is a frame", "run the coroutine"),
    "ag_frame": ("an async generator's frame is a frame", "iterate the generator"),
}


def refuse(name: str, spelling: str, **details: object) -> PolicyError:
    """Return the refusal for one blocked attribute, as the exception to raise.

    ``spelling`` names how the cell wrote it - ``attribute`` for ``x.name``,
    ``getattr`` for the string form - so a model reading the refusal learns that
    both spellings exist and that both are refused.
    """
    why, alternative = BLOCKED_ATTRIBUTES[name]
    return PolicyError(
        "attribute", name, why, alternative, spelling=spelling, **details
    )
