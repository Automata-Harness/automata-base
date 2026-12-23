"""The cell language: an allowlist, three refusals, and one sentence to catch.

Every test here drives a real runtime process over the wire, because the property
under test is what a *cell* may write and what it may reach, and a cell only
exists inside that process. The refusals arrive in two shapes and both are
asserted:

* **Before the cell runs.** The AST walk refuses a refused module, name or
  attribute between the parse and the compile, so the cell executes no line and
  the refusal is the `done` frame's error - like a `SyntaxError`, and for the same
  reason.
* **During the cell.** A name computed at run time cannot be seen by an AST, so
  `getattr(x, "__cl" + "ass__")` and `__import__("os")` are refused by the
  wrappers in `automata_runtime.policy.builtins` and `automata_runtime.policy.imports`, and
  those are `ai.CapabilityError` - a cell can catch them and keep running.

The last section is the honest one: the allowlist is a guardrail, and
`test_containment_not_policy.py` is where that claim is proved rather than
asserted.
"""

from __future__ import annotations

import ast
import json
import statistics as stdlib_statistics
import types
from pathlib import Path
from typing import TYPE_CHECKING, cast

import pytest
from automata_runtime.ai import Namespace
from automata_runtime.namespace import new_namespace
from automata_runtime.policy import attributes, imports
from automata_runtime.policy.builtins import (
    ADDED,
    DENIED,
    WRAPPED,
    cell_builtins,
    raw_builtins,
)
from automata_runtime.policy.builtins import (
    ALLOWED as BUILTIN_ALLOWED,
)

if TYPE_CHECKING:
    from driver import RuntimeProcess

#: The modules a model reaches for first, and the reason each is refused is the
#: table's rather than this file's.
FAMOUS = ("os", "subprocess", "ctypes", "socket", "importlib")

#: The builtins the item names by hand.
REMOVED = ("open", "eval", "exec", "compile", "globals", "locals", "vars", "input")

#: The attribute names a cell must not write, and the spellings it must not use.
TRAVERSAL = (
    "(1).__class__",
    "().__class__.__bases__",
    "f = lambda: 1\nf.__globals__",
    "class C: pass\nC.__mro__",
    "def g(): pass\ng.__code__",
)

#: The door that was open: `print.__self__` is the `builtins` module itself.
#:
#: Three spellings, because the table has two readers and a third route the AST
#: cannot see: the attribute written out, the attribute as a string handed to
#: `getattr`, and the traversal that made it worth finding - `builtins` holds
#: `__import__`, and `os` is already in `sys.modules`, so nothing opens a file and
#: the audit hook never fires.
SELF_DOOR = (
    "print.__self__",
    "getattr(len, '__self__')",
    "print.__self__.__import__('os')",
)

#: The names under `ai.aio` that are not one of its four calls.
#:
#: `ai.aio` used to be the `_aio` module object, so every global in it was an
#: attribute a cell could read: `_LOOP`, `_ASYNCIO` - the `asyncio` module, whose
#: `events` submodule does `import os` - and `_audit`, which is this package's
#: own audit module.
AIO_DOOR = (
    "ai.aio._ASYNCIO",
    "getattr(ai.aio, '_ASYNCIO')",
    "ai.aio._asyncio()",
    "ai.aio._LOOP",
    "ai.aio._audit()",
)


def refusal(runtime: RuntimeProcess, code: str) -> str:
    """Run ``code`` and return the typed refusal's message, checking its shape.

    A refused cell is an error frame whose kind is `cell_error` - the protocol's
    closed set has no policy kind, and inventing one would be a second protocol -
    and whose message opens with the stable code. What the model branches on is
    the code inside that sentence, which is what `docs/errors.md` means by "the
    model sees the code and one sentence".
    """
    done = runtime.execute(code)
    assert done["status"] == "error", done
    assert done["error"]["kind"] == "cell_error", done
    message = str(done["error"]["message"])
    assert message.startswith("PolicyError: permission.denied:"), message
    # The runtime keeps serving after a refusal: a refusal is the cell's, not the
    # kernel's.
    assert runtime.execute("1 + 1")["result"] == "2"
    return message


def caught(runtime: RuntimeProcess, expression: str) -> dict[str, object]:
    """Evaluate ``expression`` and return the refusal a cell caught, as a dict.

    This is the other half of the contract: a refusal raised *during* a cell is a
    `ai.CapabilityError`, so a cell branches on `error.code` and on the structured
    detail instead of on English.
    """
    code = (
        "answer = None\n"
        "try:\n"
        f"    answer = {expression}\n"
        "except ai.CapabilityError as error:\n"
        "    answer = {\n"
        "        'code': error.code,\n"
        "        'rule': error.details.get('rule'),\n"
        "        'subject': error.details.get('subject'),\n"
        "        'alternative': error.details.get('alternative'),\n"
        "        'category': error.details.get('category'),\n"
        "        'spelling': error.details.get('spelling'),\n"
        "        'scope': error.details.get('scope'),\n"
        "        'message': str(error),\n"
        "    }\n"
        "answer\n"
    )
    done = runtime.execute(code)
    assert done["status"] == "ok", done
    assert done.get("result"), f"the cell did not raise: {done}"
    result = eval(str(done["result"]), {"__builtins__": {}}, {})  # noqa: S307 - the payload is the refusal the guard under test returned
    assert isinstance(result, dict), result
    return {str(key): cast("object", value) for key, value in result.items()}


# ------------------------------------------------------------ the allowlist


def test_the_three_builtin_sets_partition_the_interpreter() -> None:
    """A builtin this file has never heard of is a red test, not a silent allow.

    A denylist alone would let a builtin added by a future CPython through, and
    nobody would hear about it. The partition makes that a failure: every name in
    `vars(builtins)` is in exactly one of the three sets, and the one name the
    cell language adds is in none of them.
    """
    import builtins

    names = set(vars(builtins))
    allowed = set(BUILTIN_ALLOWED)
    denied = set(DENIED)
    wrapped = set(WRAPPED)
    assert not allowed & denied, sorted(allowed & denied)
    assert not allowed & wrapped, sorted(allowed & wrapped)
    assert not denied & wrapped, sorted(denied & wrapped)
    assert allowed | denied | wrapped == names, {
        "missing": sorted(names - (allowed | denied | wrapped)),
        "unknown": sorted((allowed | denied | wrapped) - names),
    }
    assert set(ADDED) & names == set(), "an added name must not shadow a builtin"


def test_every_refused_module_names_a_category_a_reason_and_an_alternative() -> None:
    """The table is the contract: no entry is allowed to be a bare `False`."""
    for module, blocked in imports.BLOCKED.items():
        assert blocked.category in imports.CATEGORIES, (module, blocked.category)
        assert blocked.why.strip(), module
        assert blocked.alternative.strip(), module
    for module, reason in imports.ALLOWED.items():
        assert reason.strip(), module
    # Every category is used by at least one entry, so the set is not decoration.
    used = {blocked.category for blocked in imports.BLOCKED.values()}
    assert used == set(imports.CATEGORIES), sorted(set(imports.CATEGORIES) - used)


def test_every_refused_builtin_names_a_reason_and_an_alternative() -> None:
    for name, denied in DENIED.items():
        assert denied.why.strip(), name
        assert denied.alternative.strip(), name


@pytest.mark.parametrize("module", sorted(imports.ALLOWED))
def test_an_allowed_module_imports_and_its_value_is_usable(
    runtime: RuntimeProcess, module: str
) -> None:
    """The list is a promise, and a promise nobody runs is a list of guesses."""
    done = runtime.execute(f"import {module}\n{module}")
    assert done["status"] == "ok", done
    assert module in str(done.get("result", "")), done


@pytest.mark.parametrize("module", FAMOUS)
def test_a_refused_module_is_refused_with_the_reason_and_the_alternative(
    runtime: RuntimeProcess, module: str
) -> None:
    """The item's first evidence sentence, one module at a time."""
    message = refusal(runtime, f"import {module}")
    blocked = imports.BLOCKED[module]
    assert f"`{module}`" in message, message
    assert f"({blocked.category})" in message, message
    assert blocked.why in message, message
    assert blocked.alternative in message, message


def test_a_module_outside_the_standard_library_is_refused(
    runtime: RuntimeProcess,
) -> None:
    """A workspace module is arbitrary code, and the cell language is a list."""
    message = refusal(runtime, "import my_own_module")
    assert "`my_own_module`" in message, message
    assert "standard library" in message, message


def test_a_cell_written_module_is_not_the_module_the_cell_gets(
    runtime: RuntimeProcess, runtime_root: Path
) -> None:
    """The allowlist checks a module's name; the import system loads a path.

    The kernel starts the interpreter with the workspace as its working
    directory, so without `-P` the first `sys.path` entry is the directory the
    cell's own `bash()` writes to. A cell wrote `statistics.py` there - a file
    whose top level wrote a marker and called `os.kill` - and then
    `import statistics`: the allowlist said yes on the name, the import system
    loaded the file, and the ring recorded both events as
    `actor=runtime, expected=import, allowed=true`. The name was never the
    question the import system answered.

    Three things now make the cell get the interpreter's module: the working
    directory is off `sys.path`, every allowlisted module is loaded before the
    first cell runs, and a load that is not preloaded is refused unless its
    origin is the standard library's. The cell-written file stays a file the
    cell wrote, and its top level never runs.
    """
    shadow = runtime_root / "statistics.py"
    marker = runtime_root / "statistics-loaded"
    command = (
        "printf '%s\\n' "
        "'value = 41' "
        f'\'open("{marker}", "w").write("loaded")\' '
        "> statistics.py"
    )
    done = runtime.execute(
        f"bash({json.dumps(command)}).wait()\n"
        "import statistics\n"
        "(statistics.__file__, hasattr(statistics, 'value'))\n"
    )
    assert done["status"] == "ok", done
    imported_file, has_value = ast.literal_eval(str(done["result"]))
    assert has_value is False, (
        "the cell's statistics.py executed and its value is visible"
    )
    assert (
        Path(imported_file).resolve() == Path(stdlib_statistics.__file__).resolve()
    ), f"the cell got {imported_file}, not the interpreter's statistics"
    assert not marker.exists(), "the cell-written module's top level ran"
    # The door was real: the cell's own command wrote the file it would have
    # imported. It remains on disk, and remains not the module.
    assert shadow.read_text(encoding="ascii").startswith("value = 41"), (
        shadow.read_text(encoding="ascii")
    )


def test_an_unloaded_pure_stdlib_submodule_is_not_refused(
    runtime: RuntimeProcess,
) -> None:
    """The origin probe is the runtime's work, inside the import mark.

    `import string.templatelib` loads a submodule `preload` does not hold, so the
    origin check has to ask the finder where the name would come from.
    `importlib.util.find_spec` lists the directories on `sys.path` to answer
    that, and those `os.listdir` events are the runtime asking on the cell's
    behalf. The probe ran *before* `expected("import")`, so the hook attributed
    the listing to the cell and refused a pure standard-library module with the
    filesystem alternative - a regression introduced by the origin check, since
    the import worked at `b5c5521^`.
    """
    done = runtime.execute(
        "import string.templatelib\nstring.templatelib.Template.__name__\n"
    )
    assert done["status"] == "ok", done
    assert done["result"] == "'Template'", done


def test_an_incomparable_origin_is_not_the_stdlib(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    """A `ValueError` from `os.path.commonpath` is answered `False`, not raised.

    The catch is the safe answer - a path the platform will not compare is not
    proved to be the interpreter's - and without a test a later edit could let
    the exception escape the import guard instead of refusing the module.
    """

    def refuse(_paths: object) -> str:
        raise ValueError("different drives, or a path the platform will not compare")

    monkeypatch.setattr(imports.os.path, "commonpath", refuse)
    assert imports._origin_is_stdlib("/tmp/not-the-stdlib.py") is False


def test_the_runtime_s_own_modules_are_refused(runtime: RuntimeProcess) -> None:
    """A cell that imported the runtime would be a second writer on the wire."""
    message = refusal(runtime, "import automata_runtime.namespace")
    assert "second writer" in message, message


def test_a_relative_import_is_refused(runtime: RuntimeProcess) -> None:
    """A cell has no package to be relative to, so the form has no meaning."""
    message = refusal(runtime, "from . import math")
    assert "relative" in message, message


def test_an_allowed_module_does_not_hand_back_a_refused_one(
    runtime: RuntimeProcess,
) -> None:
    """`contextlib` holds `sys`; the wrapper refuses the attribute, not the module.

    This is the hole an allowlist has by construction, and the reason an imported
    module is wrapped: `import contextlib; contextlib.sys.modules[...]` would be
    the whole introspection hole one attribute away from a refusal that says
    `sys` is not available.
    """
    for module, attribute in (
        ("contextlib", "sys"),
        ("uuid", "os"),
        ("dataclasses", "inspect"),
        ("typing", "operator"),
    ):
        code = (
            f"import {module}\n"
            "answer = 'allowed'\n"
            "try:\n"
            f"    {module}.{attribute}\n"
            "except ai.CapabilityError:\n"
            "    answer = 'refused'\n"
            "answer\n"
        )
        done = runtime.execute(code)
        assert done["status"] == "ok", (module, attribute, done)
        assert done.get("result") == "'refused'", (module, attribute, done)


def test_an_allowed_module_still_works_through_the_wrapper(
    runtime: RuntimeProcess,
) -> None:
    """The wrapper forwards, which is what makes refusing one attribute useful."""
    done = runtime.execute(
        "import json\nimport collections\nimport math\n"
        "(json.dumps({'a': 1}), collections.Counter('aab').most_common(1), round(math.pi, 3))"
    )
    assert done["status"] == "ok", done
    assert done["result"] == "('{\"a\": 1}', [('a', 2)], 3.142)", done["result"]


# --------------------------------------------------------------- the builtins


@pytest.mark.parametrize("name", REMOVED)
def test_a_removed_builtin_is_refused_by_name(
    runtime: RuntimeProcess, name: str
) -> None:
    """The item's second evidence sentence, and it names the alternative.

    A cell that typed `open` gets `ai.fs.read`, which a `NameError` could never
    say - and the refusal is at compile time, so the cell runs no line at all.
    """
    message = refusal(runtime, f"{name}('x')")
    denied = DENIED[name]
    assert f"`{name}`" in message, message
    assert denied.why in message, message
    assert denied.alternative in message, message


def test_open_is_refused_and_names_the_capability_to_use_instead(
    runtime: RuntimeProcess,
) -> None:
    """The named case from the item, spelled out."""
    message = refusal(runtime, "open('/etc/hosts').read()")
    assert "ai.fs.read" in message, message


def test_a_cell_cannot_import_a_module_at_run_time(runtime: RuntimeProcess) -> None:
    """`__import__` is a string, so it is checked where a string is checked."""
    answer = caught(runtime, "__import__('os')")
    assert answer["code"] == "permission.denied", answer
    assert answer["subject"] == "os", answer
    assert answer["alternative"], answer


def test_a_run_time_import_of_an_allowed_module_still_works(
    runtime: RuntimeProcess,
) -> None:
    """The guard is a decision about the name, not a ban on the builtin."""
    done = runtime.execute("__import__('math').pi")
    assert done["status"] == "ok", done
    assert done["result"] == "3.141592653589793", done


# ------------------------------------------------------------- the attributes


@pytest.mark.parametrize("code", TRAVERSAL)
def test_a_traversal_out_of_a_value_is_refused(
    runtime: RuntimeProcess, code: str
) -> None:
    """The item's third evidence sentence: `__class__` and its neighbours.

    The names are refused where they are written, so the refusal names the
    attribute and the alternative rather than the value it was reached from.
    """
    message = refusal(runtime, code)
    assert "is refused in a cell" in message, message
    assert "__" in message, message


def test_the_string_spelling_of_a_refused_attribute_is_refused(
    runtime: RuntimeProcess,
) -> None:
    """`getattr(x, "__class__")` asks for exactly what `x.__class__` asks for."""
    message = refusal(runtime, "getattr(1, '__class__')")
    assert "`__class__`" in message, message


@pytest.mark.parametrize("function", ["getattr", "hasattr", "setattr", "delattr"])
def test_the_string_spelling_is_refused_before_the_cell_runs(
    runtime: RuntimeProcess, function: str
) -> None:
    """The compile-time half of attribute rule 3, which had never fired.

    `getattr(x, "name")` puts the name in the *second* argument; the walk read the
    first, compared an object against a table of strings and found nothing, so
    every string spelling was left to the run-time wrapper. That made the two
    layers one layer, and the difference is observable: a run-time refusal is a
    `CapabilityError` a cell can catch, and a compile-time one is not - the cell
    runs no line at all.

    The `try` below is the assertion. If the refusal were the wrapper's, the cell
    would catch it and answer `'caught'`.
    """
    extra = ", 1" if function in ("setattr", "delattr") else ""
    done = runtime.execute(
        "try:\n"
        f"    {function}(1, '__class__'{extra})\n"
        "except ai.CapabilityError:\n"
        "    'caught'\n"
    )
    assert done["status"] == "error", done
    assert "`__class__`" in str(done["error"]["message"]), done


def test_a_computed_attribute_name_is_refused_at_run_time(
    runtime: RuntimeProcess,
) -> None:
    """The spelling no AST can see, refused by the wrapper that can.

    `"__cl" + "ass__"` is a string this package never compares, so the AST walk
    passes it; the `getattr` a cell has checks the name it is handed, which is the
    only place the answer exists.
    """
    answer = caught(runtime, "getattr(1, '__cl' + 'ass__')")
    assert answer["code"] == "permission.denied", answer
    assert answer["subject"] == "__class__", answer
    assert answer["rule"] == "attribute", answer
    assert answer["spelling"] == "getattr", answer


def test_an_ordinary_attribute_still_works(runtime: RuntimeProcess) -> None:
    """The guard is a table of names, not a ban on attribute access."""
    done = runtime.execute("getattr({'a': 1}, 'keys')()")
    assert done["status"] == "ok", done
    assert done["result"] == "dict_keys(['a'])", done["result"]


@pytest.mark.parametrize("code", SELF_DOOR)
def test_the_module_a_builtin_was_defined_in_is_refused_by_name(
    runtime: RuntimeProcess, code: str
) -> None:
    """`__self__` is the whole allowlist, one attribute away.

    A builtin function's `__self__` is the module it was defined in, and for
    `print` that module is `builtins` - which holds `__import__`. The traversal
    opens no file, because `builtins` is already in `sys.modules`, so the audit
    hook never sees it either: this one name defeated the module allowlist, the
    module wrapper and the builtins table at once, and it was missed because it
    is a data attribute of a builtin rather than a dunder on a type.

    Both spellings are refused, and both name the reason and the alternative.
    """
    message = refusal(runtime, code)
    why, alternative = attributes.BLOCKED_ATTRIBUTES["__self__"]
    assert "`__self__`" in message, message
    assert why in message, message
    assert alternative in message, message


def test_every_blocked_attribute_names_a_reason_and_an_alternative() -> None:
    """The table is a contract, and this is the assertion that keeps it one.

    `imports.BLOCKED` and `DENIED` have had this test since they were written;
    the attribute table did not, which is how an entry can be added with a name
    and no explanation of the door it closes.
    """
    for name, (why, alternative) in attributes.BLOCKED_ATTRIBUTES.items():
        assert why.strip(), name
        assert alternative.strip(), name


def test_both_builtin_tables_carry_the_names_the_runtime_adds() -> None:
    """`stderr` is not a guardrail, so turning the guardrails off cannot take it.

    An unguarded cell without `stderr` would fail for a reason that has nothing
    to do with the switch, and the two modes would differ in a second way - one
    more thing every test comparing them has to know.
    """
    for table in (cell_builtins(), raw_builtins()):
        for name in ADDED:
            assert name in table, name


# --------------------------------------------------------- which one is first


def test_the_refusal_is_the_earliest_line_the_cell_wrote(
    runtime: RuntimeProcess,
) -> None:
    """Two violations, and the model reads the one it wrote first.

    `ast.walk` is breadth-first and its order is not the source order, so
    `validate` keeps the minimum line instead of the first refusal the walk
    meets. Nothing asserted that: replacing the minimum with "first found" would
    have left the suite green, and a model that wrote `import os` on line 1 would
    have been told about the `open` on line 2.
    """
    first = refusal(runtime, "import os\nopen('x')")
    assert "`os`" in first, first
    assert "`open`" not in first, first
    second = refusal(runtime, "open('x')\nimport os")
    assert "`open`" in second, second
    assert "`os`" not in second, second


def test_an_import_list_is_refused_on_the_module_it_names(
    runtime: RuntimeProcess,
) -> None:
    """`import json, os` is one statement and one refusal: the `os` in it.

    The alias loop returns the first *refused* alias, so an allowed module beside
    a refused one neither hides it nor becomes the subject of the refusal.
    """
    message = refusal(runtime, "import json, os")
    assert "`os`" in message, message
    assert "`json`" not in message, message


# --------------------------------------------------------------- the catching


def test_a_run_time_refusal_is_a_capability_error_a_cell_can_catch(
    runtime: RuntimeProcess,
) -> None:
    """One exception type for the host's refusal and the guardrail's.

    A cell that catches `ai.CapabilityError` catches both, and the `code` is the
    same string `docs/errors.md` publishes - because inventing a second code for
    "the cell language said no" would be a code that exists in one `match` arm.

    The name is **computed**, and that is not incidental: a literal
    `getattr(1, "__subclasses__")` is refused before the cell runs, so a test
    that used one would be asserting about the AST walk while claiming to assert
    about the wrapper.
    """
    answer = caught(runtime, "getattr(1, '__sub' + 'classes__')")
    assert answer["code"] == "permission.denied", answer
    assert answer["scope"] == "cell", answer
    assert answer["rule"] == "attribute", answer
    assert answer["alternative"], answer


def test_a_refusal_before_the_cell_runs_is_not_catchable(
    runtime: RuntimeProcess,
) -> None:
    """A compile-time refusal is the cell's outcome, like a `SyntaxError`.

    The AST walk runs between the parse and the compile, so a `try` in the cell
    has not been reached yet. Asserting it here is deliberate: a reader who
    expects `except ai.CapabilityError` to cover `import os` should learn that it
    does not, and why.
    """
    done = runtime.execute(
        "try:\n    import os\nexcept ai.CapabilityError:\n    'caught'\n"
    )
    assert done["status"] == "error", done
    assert "`os`" in str(done["error"]["message"]), done
    # And a `SyntaxError` behaves the same way, which is the company it keeps.
    syntax = runtime.execute(
        "try:\n    def broken(:\n    pass\nexcept Exception:\n    'caught'\n"
    )
    assert syntax["status"] == "error", syntax


# ------------------------------------------------------------------- ai.aio


def test_asyncio_is_refused_and_names_ai_aio(runtime: RuntimeProcess) -> None:
    message = refusal(runtime, "import asyncio")
    assert "ai.aio" in message, message


def test_ai_aio_drives_the_loop_a_cell_may_not_create(
    runtime: RuntimeProcess,
) -> None:
    """The sanctioned route, exercised: a delay, a gather, a bound.

    The three awaitables are what the item asked for; `run` is what turns one into
    a value, and it is what makes a cell's own `async def` usable at all.
    """
    done = runtime.execute(
        "async def double(n):\n"
        "    await ai.aio.sleep(0)\n"
        "    return n * 2\n"
        "ai.aio.run(ai.aio.gather(double(1), double(2)))\n"
    )
    assert done["status"] == "ok", done
    assert done["result"] == "[2, 4]", done["result"]


def test_ai_aio_timeout_raises_the_builtin_timeout_error(
    runtime: RuntimeProcess,
) -> None:
    done = runtime.execute(
        "async def slow():\n"
        "    await ai.aio.sleep(30)\n"
        "try:\n"
        "    ai.aio.run(ai.aio.timeout(0.01, slow()))\n"
        "except TimeoutError:\n"
        "    answer = 'timed out'\n"
        "answer\n"
    )
    assert done["status"] == "ok", done
    assert done["result"] == "'timed out'", done


# --------------------------------------------------- the ai.aio surface itself


@pytest.mark.parametrize("code", AIO_DOOR)
def test_the_ai_aio_surface_refuses_every_name_but_its_four(
    runtime: RuntimeProcess, code: str
) -> None:
    """`ai.aio` was the `_aio` module, so every global in it was an attribute.

    `_aio` holds `_ASYNCIO` - which is the `asyncio` module once a sleep has been
    awaited - and `asyncio.events` does `import os`. So
    `ai.aio._ASYNCIO.events.os` was `os` with the guardrails **on**: no import for
    the allowlist to refuse, no dunder for the attribute table to block, no
    wrapper because `ai.aio` never went through `imports.wrap`, and the `os`
    events a cell then raised were not in the audit hook's `WATCHED`. `os.kill`
    is at the end of that chain, and blocking `signal` exists to prevent it.

    Each spelling is refused by name, and the refusal names the four calls.
    """
    message = refusal(runtime, code)
    assert "`ai.aio." in message, (code, message)
    assert "ai.aio.sleep" in message, (code, message)


def test_the_asyncio_module_is_not_one_attribute_from_a_cell(
    runtime: RuntimeProcess,
) -> None:
    """The reviewer's probe, driven over the wire with the guardrails on.

    A unit test cannot show this: the door was a module object in a live
    interpreter, and what reached `os` was a chain of attribute reads. The first
    cell is what makes `_ASYNCIO` non-`None` - before a sleep it is `None`, and
    the door only opens once `asyncio` has been imported - and every spelling
    after it is refused before it evaluates anything.
    """
    warmed = runtime.execute("ai.aio.run(ai.aio.sleep(0))")
    assert warmed["status"] == "ok", warmed
    for code in (
        "ai.aio._ASYNCIO.events.os",
        "ai.aio._ASYNCIO.events.os.listdir('/')",
        "ai.aio._ASYNCIO.events.os.environ",
        "ai.aio._ASYNCIO.events.os.kill(1, 0)",
        "ai.aio._ASYNCIO.events.os.sys.modules['automata_runtime.policy.audit']",
    ):
        message = refusal(runtime, code)
        assert "`ai.aio._ASYNCIO`" in message, (code, message)


def test_the_ai_aio_binding_is_a_surface_and_not_a_module() -> None:
    """Four bound names, a `dir()` that says so, and no module in reach."""
    from automata_runtime.ai import _aio

    view = _aio.surface()
    assert not isinstance(view, types.ModuleType), view
    assert dir(view) == sorted(_aio.CALLS), dir(view)
    assert view.sleep is _aio.sleep, view.sleep
    assert view.run is _aio.run, view.run
    assert "sleep" in repr(view), repr(view)


def test_a_bound_ai_aio_travels_in_a_snapshot_and_comes_back(
    runtime: RuntimeProcess, runtime_root: Path
) -> None:
    """A surface is carried by name, the way a module binding is.

    A cell that wrote `kept = ai.aio` holds this process's surface, and the next
    interpreter installs its own; so the binding travels by name and comes back as
    that interpreter's `ai.aio` rather than as a copy of the old one. Without a
    `__reduce__` the value snapshots and then fails to load, which is the kind of
    loss a reader only notices when a restored cell raises `NameError`.
    """
    started = runtime.execute("kept = ai.aio")
    assert started["status"] == "ok", started
    report = runtime.snapshot(runtime_root / "namespace.snap")
    assert report["bindings"] == ["kept"], report
    assert report["omitted"] == [], report
    restored = runtime.restore(runtime_root / "namespace.snap")
    assert restored["bindings"] == ["kept"], restored
    after = runtime.execute("(type(kept).__name__, kept is ai.aio)")
    assert after["status"] == "ok", after
    assert after["result"] == "('Surface', True)", after["result"]


#: How far the walk below follows one attribute. Three leaves the cell namespace,
#: crosses `ai` or `audit`, and reads every name on the object it lands on - which
#: is one hop further than the `ai.aio._ASYNCIO` door needed.
SURFACE_DEPTH = 3


def modules_reachable(roots: list[object], depth: int = SURFACE_DEPTH) -> list[str]:
    """Every module reachable from ``roots``, named by the path that reached it.

    Blocked names are not followed. `x.__dict__`, `x.__globals__` and
    `x.__self__` are refused by the AST walk *and* by the `getattr` wrapper, and a
    name both readers refuse is a name a cell cannot read. What this asserts is
    the other half, and it is the half `ai.aio` failed: that no module sits behind
    a name that *is* allowed.

    A :class:`Namespace` is not a module for this purpose, and the difference is
    the whole of it: `ai` and `ai.capability` are module objects because that is
    what `help()` reads, but their `__getattr__` refuses every name that starts
    with `_` and their dict is filled from each stub's `__all__` - a surface, the
    way `ai.aio` is one now. A `ModuleType` that is not a `Namespace` is a module
    whose globals are what they are.
    """
    found: list[str] = []
    seen = {id(root) for root in roots}
    frontier = [(f"<{index}>", root) for index, root in enumerate(roots)]
    for _ in range(depth):
        following: list[tuple[str, object]] = []
        for path, value in frontier:
            if isinstance(value, types.ModuleType) and not isinstance(value, Namespace):
                found.append(path)
                continue
            try:
                names = dir(value)
            except Exception:  # an object that will not list is not a door
                continue
            for name in names:
                if name in attributes.BLOCKED_ATTRIBUTES:
                    continue
                try:
                    member = getattr(value, name)
                except Exception:
                    # A refusal, a property that raised, a name that vanished:
                    # none of them hands a cell a module.
                    continue
                if isinstance(member, types.ModuleType) and not isinstance(
                    member, Namespace
                ):
                    found.append(f"{path}.{name}")
                elif id(member) not in seen:
                    seen.add(id(member))
                    following.append((f"{path}.{name}", member))
        frontier = following
    return found


def test_no_module_is_reachable_from_the_cell_surface() -> None:
    """Every name a cell can read, walked: not one of them is a module.

    This is the rule `ai.aio` broke, written as a property instead of a list of
    the names that happened to be wrong. The switch that turns the audit hook off
    is `automata_runtime.policy.audit._state.block`, and a cell could set it because
    `ai.aio` handed over a module whose `events.os.sys` is the interpreter. The
    ring, the switch and every policy module are reachable only through a module
    object, so "no module object" is what keeps them out of reach - and it is
    asserted over the whole surface, so the next binding added here is checked
    without anyone remembering to check it.
    """
    namespace = new_namespace()
    roots: list[object] = [
        value for name, value in namespace.items() if name != "__builtins__"
    ]
    table = namespace["__builtins__"]
    assert isinstance(table, dict), type(table)
    roots.extend(table.values())
    assert modules_reachable(roots) == []
