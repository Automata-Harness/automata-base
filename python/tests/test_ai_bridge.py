"""The `ai` bridge from the Python side: one route, typed refusals, no drift.

Three properties are asserted here, and each of them is the reason the file
exists rather than a bonus.

* **One route.** A cell reaches Rust through :func:`automata_runtime.ai._bridge.call`
  and nothing else. Every public function on a public module of the package is
  parsed and refused unless its body is exactly one bridge call or a refusal, and
  no module but `_bridge.py` names the frame writer - decided by resolving every
  import to the path it binds, so an alias is a spelling and not an escape. A
  stub that computed something locally would be a capability that skipped the
  registry's determinism proof, which is what `ADR-0002` is about.
* **A refusal keeps its code.** The host answers with `docs/errors.md`'s
  envelope; the cell catches `ai.CapabilityError` and reads `error.code`, not a
  sentence. The test asserts the code, the flag and the structured detail that
  arrive in the cell.
* **No drift.** The stubs are generated from the Rust schema, and the manifest
  beside them (`_stubs.SCHEMA`) is generated from the same declaration. This
  file compares the two: a stub whose signature, name or capability disagrees
  with the manifest is a stub somebody edited by hand.

Every test speaks the wire to a real child process, and the test is the host:
it answers `call` frames the way `automata_bridge::Bridge` would. That is what makes
the frame shape an assertion rather than a model of one.
"""

from __future__ import annotations

import ast
import inspect
import json
from pathlib import Path
from typing import TYPE_CHECKING, cast

import pytest
from automata_runtime.ai import _stubs

if TYPE_CHECKING:
    from collections.abc import Callable

    from driver import Frame, RuntimeProcess

#: The `python/` directory, and the `ai` package inside it.
PACKAGE_ROOT = Path(__file__).resolve().parent.parent
AI_PACKAGE = PACKAGE_ROOT / "automata_runtime" / "ai"

#: The modules the generator writes.
GENERATED = {"_stubs.py"} | {f"{name}.py" for name in _stubs.NAMESPACES}

#: The one module allowed to write a frame, because it is the one that holds the
#: route. Everything else in the package reaches Rust through it or not at all.
BRIDGE = "_bridge.py"

#: The function a stub has to reach, as a canonical path rather than a name: a
#: module that defined its own `_call` would otherwise pass a check that compared
#: identifiers.
BRIDGE_CALL = "automata_runtime.ai._bridge.call"

#: The names a frame is written or read through, by canonical path, with what
#: naming one means. A module other than the bridge may not name any of them in
#: any spelling: `from automata_runtime.wire import write_frame as _write` reaches the
#: same function as `wire.write_frame(...)`, and a guard that compared strings
#: missed the first.
WIRE = {
    "automata_runtime.wire.write_frame": "writes a frame",
    "os.write": "writes to a descriptor",
    "sys.stdin": "reads the request stream",
}

#: The package's ancestors, for resolving a relative import: level 1 is the `ai`
#: package itself, level 2 is `automata_runtime`, level 3 is the top level.
_ANCESTRY = ("automata_runtime.ai", "automata_runtime", "")


def modules() -> dict[Path, ast.Module]:
    """Every module of the package, parsed."""
    return {
        path: ast.parse(path.read_text(encoding="utf-8"), filename=str(path))
        for path in sorted(AI_PACKAGE.glob("*.py"))
    }


def imported_from(node: ast.ImportFrom) -> str:
    """Return the module an `ImportFrom` names, with its relative level resolved."""
    if not node.level:
        return node.module or ""
    base = _ANCESTRY[node.level - 1] if node.level <= len(_ANCESTRY) else ""
    if not bool(node.module):
        return base
    return f"{base}.{node.module}" if base else node.module


def imported(tree: ast.Module) -> dict[str, str]:
    """Return the canonical path every name a module binds points at.

    `import a.b as x` binds `x` to `a.b`; `import a.b` binds `a` to `a`, and the
    rest of the path is reached by attribute; `from a import b` binds `b` to
    `a.b`; `from a import b as c` binds `c` to `a.b`. A name the table does not
    mention is its own path.
    """
    bound: dict[str, str] = {}
    for node in ast.walk(tree):
        if isinstance(node, ast.Import):
            for alias in node.names:
                if bool(alias.asname):
                    bound[alias.asname] = alias.name
                else:
                    root = alias.name.split(".", 1)[0]
                    bound[root] = root
        elif isinstance(node, ast.ImportFrom):
            base = imported_from(node)
            for alias in node.names:
                if alias.name == "*":
                    continue
                target = f"{base}.{alias.name}" if base else alias.name
                bound[alias.asname or alias.name] = target
    return bound


def canonical(node: ast.AST, bound: dict[str, str]) -> str | None:
    """Return the canonical path a `Name` or `Attribute` expression spells."""
    if isinstance(node, ast.Name):
        return bound.get(node.id, node.id)
    if isinstance(node, ast.Attribute):
        head = canonical(node.value, bound)
        return None if head is None else f"{head}.{node.attr}"
    return None


def wire_names(tree: ast.Module) -> set[str]:
    """Every wire name a module imports or uses, by canonical path."""
    bound = imported(tree)
    named = {
        path for node in ast.walk(tree) if (path := canonical(node, bound)) is not None
    } & set(WIRE)
    for node in ast.walk(tree):
        if isinstance(node, ast.Import):
            named |= {alias.name for alias in node.names if alias.name in WIRE}
        elif isinstance(node, ast.ImportFrom):
            base = imported_from(node)
            for alias in node.names:
                target = f"{base}.{alias.name}" if base else alias.name
                if target in WIRE:
                    named.add(target)
    return named


class Host:
    """The test acting as the host: it answers every capability call."""

    def __init__(self, process: RuntimeProcess) -> None:
        """Remember the runtime and start an empty call log."""
        self.process = process
        self.calls: list[dict[str, object]] = []
        self.waits: list[dict[str, object]] = []

    def run(
        self,
        code: str,
        answer: Callable[[dict[str, object]], dict[str, object]],
        *,
        wait: Callable[[dict[str, object]], dict[str, object]] | None = None,
    ) -> Frame:
        """Run one cell, answering each `call` with ``answer``.

        A deferred call is answered with ``{"job": id}``, and the cell's later
        ``wait`` frame is answered with ``wait``. A test that never defers a
        call passes neither and is answered the same way as before.
        """
        stdout, stderr, cell_id = self.process.cell_paths()
        self.process.send(
            {
                "type": "execute",
                "id": cell_id,
                "code": code,
                "stdout": str(stdout),
                "stderr": str(stderr),
            }
        )
        while True:
            frame = self.process.read_frame()
            event = frame.get("event")
            if event == "call":
                self.calls.append(frame)
                self.process.send(answer(frame))
                continue
            if event == "wait":
                self.waits.append(frame)
                assert wait is not None, f"the cell waited without an answer: {frame}"
                self.process.send(wait(frame))
                continue
            if event == "stderr":
                continue
            if event == "display" and frame.get("kind") == "symbols":
                continue
            if event == "done" and frame.get("id") == cell_id:
                return frame
            raise AssertionError(f"unexpected frame {frame}")


def returned(frame: dict[str, object], result: object) -> dict[str, object]:
    """Build the `return` frame for one call."""
    return {
        "type": "return",
        "call": frame["call"],
        "status": "ok",
        "result": result,
        "duration_ms": 1,
    }


def refused(
    frame: dict[str, object], code: str, **details: object
) -> dict[str, object]:
    """Build the `return` frame for a refused call, in `docs/errors.md`'s envelope."""
    return {
        "type": "return",
        "call": frame["call"],
        "status": "error",
        "error": {
            "code": code,
            "message": f"`{frame['capability']}` was refused",
            "details": details,
            "retryable": code == "kernel.timeout",
            "correlation_id": frame["call"],
        },
        "duration_ms": 1,
    }


def test_a_deferred_call_returns_a_job_and_its_wait_collects_the_value(
    runtime: RuntimeProcess,
) -> None:
    """`background=True` returns a handle; `_Job.wait()` writes one wait frame.

    The host answers the call with the id it would have used and the wait with
    the value, so what is asserted is the Python surface: the call option is on
    the wire, the handle survives the call, and its `wait` is the frame the
    kernel answers - not a poll loop.
    """
    host = Host(runtime)
    outcome = host.run(
        "job = ai.proc.run(argv=['/bin/true'], background=True)\njob.wait()",
        lambda frame: returned(frame, {"job": frame["call"]}),
        wait=lambda frame: returned(frame, {"exit_code": 0, "ran": 1}),
    )
    assert outcome["status"] == "ok", outcome
    assert outcome["result"] == "{'exit_code': 0, 'ran': 1}"
    assert len(host.calls) == 1, host.calls
    assert host.calls[0]["capability"] == "proc.run"
    assert host.calls[0]["background"] is True, host.calls[0]
    assert host.waits == [{"event": "wait", "call": "call-1"}], host.waits


def test_a_job_tail_requires_wait_then_reads_the_collected_stream(
    runtime: RuntimeProcess,
) -> None:
    host = Host(runtime)
    outcome = host.run(
        "job = ai.proc.run(argv=['/bin/echo', 'hello'], background=True)\n"
        "before = None\n"
        "try:\n"
        "    job.tail(4)\n"
        "except ai.CapabilityError as error:\n"
        "    before = error.code\n"
        "job.wait()\n"
        "(before, job.tail(4), job.tail(3, 'stderr'))\n",
        lambda frame: returned(frame, {"job": frame["call"]}),
        wait=lambda frame: returned(
            frame,
            {
                "exit_code": 0,
                "results": [{"stdout": "hello\n", "stderr": "oops"}],
            },
        ),
    )
    assert outcome["status"] == "ok", outcome
    assert ast.literal_eval(str(outcome["result"])) == (
        "tool.invalid_argument",
        "llo\n",
        "ops",
    )


def test_a_wait_names_the_job_the_host_gave_back(runtime: RuntimeProcess) -> None:
    """The handle carries the host's id, not the runtime's call id guess."""
    host = Host(runtime)
    outcome = host.run(
        "job = ai.lsp.definition(file='a.rs', line=1, character=1, language='rust', "
        "background=True)\njob.wait()",
        lambda frame: returned(frame, {"job": "call-7"}),
        wait=lambda frame: returned(frame, {"locations": []}),
    )
    assert outcome["status"] == "ok", outcome
    assert host.calls[0]["call"] == "call-1", host.calls[0]
    assert host.waits == [{"event": "wait", "call": "call-7"}], host.waits


# --------------------------------------------------------------- the route


def test_a_generated_stub_calls_the_host_and_returns_its_value(
    runtime: RuntimeProcess,
) -> None:
    host = Host(runtime)
    outcome = host.run(
        "ai.capability.list()",
        lambda frame: returned(
            frame, {"count": 1, "capabilities": [{"name": "capability.list"}]}
        ),
    )
    assert outcome["status"] == "ok", outcome
    assert "capability.list" in outcome["result"]
    assert len(host.calls) == 1, host.calls
    call = host.calls[0]
    assert call["event"] == "call"
    assert call["capability"] == "capability.list"
    assert call["arguments"] == {}
    assert call["id"] == outcome["id"], "the call names the cell that made it"
    assert call["call"] == "call-1"


def test_the_labels_stub_sends_no_k_when_it_was_not_given_one(
    runtime: RuntimeProcess,
) -> None:
    """The documented no-argument form sends ``{"text": ...}``, not ``{"k": None}``.

    A generated stub used to send every declared parameter, so an optional one
    arrived as ``null`` and the host's schema refused it. The frame is what is
    asserted here: the generated ``labels.py`` is what a cell actually calls, and
    the Rust side cannot see the shape Python sends. Both forms are exercised,
    because a one-line fix that dropped the required ``text`` would pass the
    first assertion alone.
    """
    host = Host(runtime)
    prompt = "find the notes and symbols that answer a question"
    host.run(
        f"ai.labels.suggest(text={prompt!r})",
        lambda frame: returned(frame, {"count": 0, "candidates": []}),
    )
    assert host.calls[0]["capability"] == "labels.suggest"
    assert host.calls[0]["arguments"] == {"text": prompt}, host.calls[0]

    host.run(
        f"ai.labels.suggest(text={prompt!r}, k=1)",
        lambda frame: returned(frame, {"count": 1, "candidates": []}),
    )
    assert host.calls[1]["arguments"] == {"text": prompt, "k": 1}, host.calls[1]


def test_a_capability_with_no_stub_is_still_reachable(runtime: RuntimeProcess) -> None:
    """A new tool appears without a codegen step at runtime.

    `fs.read` is declared by the host and has no generated stub in this tree
    (`R2.5` owns the native filesystem), so the namespace resolves it
    dynamically. The route is the same one: the frame names `fs.read`.
    """
    host = Host(runtime)
    outcome = host.run(
        "ai.fs.read(path='a.txt')",
        lambda frame: returned(frame, {"text": "hello"}),
    )
    assert outcome["status"] == "ok", outcome
    assert host.calls[0]["capability"] == "fs.read"
    assert host.calls[0]["arguments"] == {"path": "a.txt"}


def test_a_positional_call_is_refused_by_name_not_by_python(
    runtime: RuntimeProcess,
) -> None:
    """A positional call says which capability and which form to use.

    Every capability takes keyword arguments only, and the bare ``TypeError``
    this used to raise said ``_Dynamic.__call__() takes 1 positional argument
    but 2 were given`` - a message about an internal class, naming neither the
    capability nor the form that works. The live release run stopped on exactly
    that cell: the model guessed ``ai.fs.list('.')`` and had nothing to recover
    from.

    The refusal is a typed ``CapabilityError`` carrying ``tool.invalid_argument``,
    which is the code a cell branches on, and its message names the capability
    and the keyword form.
    """
    host = Host(runtime)
    outcome = host.run(
        "ai.fs.list('.')",
        lambda frame: returned(frame, {"entries": []}),
    )
    assert outcome["status"] == "error", outcome
    message = outcome["error"]["message"]
    # The frame reports the cell's exception, so the code the cell would branch
    # on is in the message it prints; the point is that the message names the
    # capability and the form rather than this class.
    assert "tool.invalid_argument" in message, message
    assert "fs.list" in message, message
    assert "keyword" in message, message
    assert "path" in message, message
    assert "_Dynamic" not in message, "the refusal names an internal class"
    assert host.calls == [], "a positional call reached the host"


def test_a_generated_stub_wrong_keyword_is_a_typed_refusal(
    runtime: RuntimeProcess,
) -> None:
    """A generated stub refuses with the bridge's contract, not a bare TypeError."""
    host = Host(runtime)
    outcome = host.run(
        "answer = None\n"
        "try:\n"
        "    ai.knowledge.refs(symbol='open')\n"
        "except ai.CapabilityError as error:\n"
        "    answer = (error.code, error.details.get('capability'),\n"
        "              'ai.knowledge.refs' in str(error),\n"
        "              'project' in error.details.get('signature', ''))\n"
        "answer\n",
        lambda frame: (_ for _ in ()).throw(
            AssertionError(f"a binding error reached the host: {frame}")
        ),
    )
    assert outcome["status"] == "ok", outcome
    assert ast.literal_eval(str(outcome["result"])) == (
        "tool.invalid_argument",
        "knowledge.refs",
        True,
        True,
    )
    assert host.calls == [], host.calls


def test_a_dynamic_capability_loads_its_docs_on_demand_and_caches(
    runtime: RuntimeProcess,
) -> None:
    """A dynamic capability's __doc__ comes from capability.describe once."""
    host = Host(runtime)
    described = {
        "name": "fs.read",
        "determinism": "nondeterministic",
        "deferral": "never",
        "cancellable": False,
        "summary": "Read a byte slice of a file.",
        "docstring": "Reads a slice and reports whether it was truncated.",
        "parameters": [
            {
                "name": "path",
                "annotation": "str",
                "required": True,
                "description": "The file path.",
            },
            {
                "name": "limit",
                "annotation": "int | None",
                "required": False,
                "description": "Maximum bytes to return.",
            },
        ],
        "returns": "dict",
        "returns_doc": "The slice and its truncation flag.",
    }
    outcome = host.run(
        "ai.fs.read.__doc__",
        lambda frame: returned(frame, described),
    )
    assert outcome["status"] == "ok", outcome
    assert len(host.calls) == 1, host.calls
    assert host.calls[0]["capability"] == "capability.describe"
    assert host.calls[0]["arguments"] == {"name": "fs.read"}
    doc = str(outcome["result"])
    assert "fs.read(path: str, limit: int | None = ...)" in doc, doc
    assert "Read a byte slice of a file." in doc, doc
    assert "The file path." in doc, doc

    host.calls.clear()
    again = host.run("ai.fs.read.__doc__", lambda frame: returned(frame, described))
    assert again["status"] == "ok", again
    assert host.calls == [], "the cached docstring made a second host call"


def test_the_authoring_verb_drives_its_frame_from_a_cell(
    runtime: RuntimeProcess,
) -> None:
    """`ai.skills.scaffold` reaches the host as a `skills.scaffold` frame.

    `skills` is not one of the generated namespaces (`_stubs.NAMESPACES` holds
    only the namespaces a manifest describes), so the four authoring verbs
    resolve through the dynamic namespace, the same route `fs.read` takes. The
    generic dynamic-namespace test cannot cover this: it proves the route, not
    the name. What is asserted here is the frame a cell actually writes for the
    documented `scaffold(name=..., description=...)` form - the capability and
    exactly the two arguments - which is the half the Rust bridge test cannot
    see, because there the call is constructed in Rust rather than by a stub.
    """
    host = Host(runtime)
    description = "Use when a draft must become a skill, so the catalog grows."
    outcome = host.run(
        f"ai.skills.scaffold(name='changelog-guard', description={description!r})",
        lambda frame: returned(
            frame,
            {
                "name": "changelog-guard",
                "draft": ".automata/skill-drafts/changelog-guard",
                "manifest": ".automata/skill-drafts/changelog-guard/SKILL.toml",
                "state": "draft",
                "listed": False,
            },
        ),
    )
    assert outcome["status"] == "ok", outcome
    assert len(host.calls) == 1, host.calls
    assert host.calls[0]["capability"] == "skills.scaffold", host.calls[0]
    assert host.calls[0]["arguments"] == {
        "name": "changelog-guard",
        "description": description,
    }, host.calls[0]
    assert "changelog-guard" in outcome["result"]


def test_a_cell_calls_skills_test_and_sees_the_frame(runtime: RuntimeProcess) -> None:
    """`ai.skills.test` is the authoring surface's fifth verb, reached dynamically.

    The clean room runs in Rust; the cell only asks. The frame is what this test
    asserts - the capability name and the one argument the schema declares - and
    the answer the cell reads back is the per-result list the host recorded. The
    Rust half, which appends one `skill.test` fact per result to the session's
    log, is `crates/automata-cli/src/capability.rs`'s `skill_test_` tests.
    """
    host = Host(runtime)
    outcome = host.run(
        "ai.skills.test(name='probe-skill')",
        lambda frame: returned(
            frame,
            {
                "skill": "probe-skill",
                "clean": True,
                "results": [
                    {
                        "suite": "tests",
                        "name": "test_skill.py::test_one",
                        "status": "pass",
                        "duration_ms": 1,
                        "refusal": None,
                    }
                ],
            },
        ),
    )
    assert outcome["status"] == "ok", outcome
    assert "test_skill.py::test_one" in outcome["result"], outcome
    assert host.calls[0]["capability"] == "skills.test"
    assert host.calls[0]["arguments"] == {"name": "probe-skill"}, host.calls[0]


def test_the_catalogue_stub_sends_no_key_when_it_was_not_given_one(
    runtime: RuntimeProcess,
) -> None:
    """The documented no-argument form sends `{}`, not `{"code": None}`.

    The generated stub always sent the key, and the host's schema refuses `null`
    for a string, so `ai.error.catalog()` - the form `docs/errors.md` documents
    and the docstring promises - was refused `tool.invalid_argument`. The frame is
    what is asserted here: a key with a `null` value is the shape that failed, and
    the Rust side runs this same stub through `Bridge::call`.
    """
    host = Host(runtime)
    host.run(
        "ai.error.catalog()",
        lambda frame: returned(frame, {"count": 0, "categories": [], "codes": []}),
    )
    assert host.calls[0]["capability"] == "error.catalog"
    assert host.calls[0]["arguments"] == {}, host.calls[0]

    host.run(
        "ai.error.catalog(code='tool.unknown')",
        lambda frame: returned(frame, {"code": "tool.unknown"}),
    )
    assert host.calls[1]["arguments"] == {"code": "tool.unknown"}, host.calls[1]


def test_the_knowledge_stub_sends_no_budget_when_it_was_not_given_one(
    runtime: RuntimeProcess,
) -> None:
    """`ai.knowledge` sends the optional budget only when a cell gave it one.

    Every list capability in the namespace takes `budget_tokens`, so the shape
    `R2.10` fixed is the shape all of them are written in: the key is absent
    when the argument is `None`, because `ValueKind::Integer` refuses `null`.
    The frame is what is asserted: the Rust side runs this same stub through
    `Bridge::call` in `crates/automata-bridge/tests/knowledge_stub.rs`, and this test
    is the Python half of the same proof - an absent key on one call and a
    present one on the next.
    """
    host = Host(runtime)
    host.run(
        "ai.knowledge.symbol_search(query='open')",
        lambda frame: returned(frame, {"items": [], "envelope": {"budget": 1600}}),
    )
    assert host.calls[0]["capability"] == "knowledge.symbol_search"
    assert host.calls[0]["arguments"] == {"query": "open"}, host.calls[0]

    host.run(
        "ai.knowledge.symbol_search(query='open', budget_tokens=200)",
        lambda frame: returned(frame, {"items": [], "envelope": {"budget": 200}}),
    )
    assert host.calls[1]["arguments"] == {"query": "open", "budget_tokens": 200}, (
        host.calls[1]
    )


def test_the_vault_module_reaches_the_bridge_with_its_capability(
    runtime: RuntimeProcess,
) -> None:
    """The hand-written ``vault`` surface writes the frame the daemon answers.

    ``python/automata_runtime/ai/vault.py`` is not generated, so the manifest test
    cannot see it and the AST rule only says its body is one bridge call. This
    test reaches it through the binding a cell actually has: the module itself
    is refused by the import policy, which keeps every ``automata_runtime`` module
    out of a cell, and `ai.vault` is the same functions installed as a
    namespace. The call is the one the daemon declares as ``vault.note_read``,
    and the arguments are the note path the signature promises.
    """
    host = Host(runtime)
    outcome = host.run(
        "ai.vault.note_read(path='public/a.md')",
        lambda frame: returned(
            frame, {"path": "public/a.md", "source": "", "hash": "0"}
        ),
    )
    assert outcome["status"] == "ok", outcome
    assert len(host.calls) == 1, host.calls
    assert host.calls[0]["capability"] == "vault.note_read"
    assert host.calls[0]["arguments"] == {"path": "public/a.md"}


def test_the_installed_vault_namespace_is_the_typed_module(
    runtime: RuntimeProcess,
) -> None:
    """A cell sees ``ai.vault`` as a module with signatures, not a fallback.

    ``install`` binds the hand-written vault module, so ``ai.vault.note_read``
    is the function from ``python/automata_runtime/ai/vault.py`` and its docstring
    survives into the cell. Without the binding, ``ai.vault`` would be the
    dynamic namespace and ``note_read`` would be a ``_Dynamic`` with no
    docstring: the second call below would route but the first would fail.
    """
    host = Host(runtime)
    doc = host.run(
        "ai.vault.note_read.__doc__.splitlines()[0]",
        lambda frame: returned(frame, {}),
    )
    assert doc["status"] == "ok", doc
    assert "Read one note" in doc["result"]
    assert host.calls == [], "reading a docstring made a capability call"

    outcome = host.run(
        "ai.vault.note_read(path='public/a.md')",
        lambda frame: returned(
            frame, {"path": "public/a.md", "source": "", "hash": "0"}
        ),
    )
    assert outcome["status"] == "ok", outcome
    assert host.calls[0]["capability"] == "vault.note_read"
    assert host.calls[0]["arguments"] == {"path": "public/a.md"}


def test_the_generated_stubs_carry_docstrings_and_type_hints() -> None:
    """What the generation buys: completions, and `help(ai.fs)`.

    Asserted on the module rather than on `help()`, because `help()` prints and a
    printed document is not a checked one: the docstring and the annotations are
    the two things a model reads.
    """
    for namespace in _stubs.NAMESPACES:
        module = getattr(_stubs, namespace)
        assert module.__doc__, f"`{namespace}` has no module docstring"
        for member, declared in _stubs.SCHEMA.items():
            if not member.startswith(f"{namespace}."):
                continue
            function = getattr(module, member.split(".", 1)[1])
            assert function.__doc__, f"`{member}` has no docstring"
            summary = cast("str", declared["summary"])
            assert function.__doc__.startswith(summary[:40]), member
            for name, parameter in inspect.signature(function).parameters.items():
                assert parameter.annotation != inspect.Parameter.empty, (
                    f"`{member}.{name}` has no type hint"
                )


def test_every_surface_function_is_one_bridge_call_or_a_refusal() -> None:
    """The one-route property, asserted structurally.

    A module whose name starts with `_` is machinery - the bridge, the typed
    error, the generated index, the package root - and the writer guard below is
    what bounds it. A module with a public name is the surface a cell reads, and
    every public function on it is exactly one of two things:

    * `return _call("<namespace>.<member>", {...})`, where `_call` resolves
      through the module's imports to the bridge's `call`. Resolved rather than
      matched by identifier, so a module cannot define a local `_call` and pass;
    * `raise NotImplementedError(...)`, for a surface that is declared and not
      wired yet: it reaches nothing at all, which is the one body that computes
      nothing.

    Anything else - a local computation, a second statement, a call to something
    that is not the bridge - would be a capability that never reached the
    registry.
    """
    parsed = modules()
    assert {path.name for path in parsed} >= GENERATED, (
        "the generator's modules are in the package"
    )
    for path, tree in parsed.items():
        if path.name.startswith("_"):
            continue
        bound = imported(tree)
        for node in tree.body:
            if not isinstance(node, ast.FunctionDef) or node.name.startswith("_"):
                continue
            # A docstring is a statement to the parser and prose to a reader.
            body = [
                statement
                for statement in node.body
                if not (
                    isinstance(statement, ast.Expr)
                    and isinstance(statement.value, ast.Constant)
                    and isinstance(statement.value.value, str)
                )
            ]
            assert len(body) == 1, f"{path.name}:{node.name} has a body of its own"
            statement = body[0]
            if isinstance(statement, ast.Raise):
                assert path.name not in GENERATED, (
                    f"{path.name}:{node.name} is generated and refuses instead of calling"
                )
                continue
            assert isinstance(statement, ast.Return), f"{path.name}:{node.name}"
            call = statement.value
            assert isinstance(call, ast.Call), f"{path.name}:{node.name}"
            assert canonical(call.func, bound) == BRIDGE_CALL, (
                f"{path.name}:{node.name} calls {canonical(call.func, bound)!r}, "
                f"not the bridge"
            )
            assert isinstance(call.args[0], ast.Constant), f"{path.name}:{node.name}"
            expected = f"{path.stem}.{node.name}"
            assert call.args[0].value == expected, (
                f"{path.name}:{node.name} calls {call.args[0].value!r}, not {expected!r}"
            )


def test_only_the_bridge_module_names_the_wire() -> None:
    """One writer, decided by the AST rather than by a substring.

    A route is a name, and a name has spellings. `from automata_runtime.wire import
    write_frame as _write` reaches the same function as `wire.write_frame(...)`;
    a guard that looked for the second string missed the first, and a mutation
    that added the import plus a public function which called it left every test
    green. So every import is resolved to the canonical path it binds and every
    use is resolved through that table: what is compared is the path.

    This bounds the machinery modules, which the body rule above does not
    inspect: a public function added to the package root may not write a frame.

    A dynamic spelling - `getattr(wire, "write_frame")` - is out of reach of a
    static guard, and is not what this one is for. `ADR-0002`'s boundary is the
    permission broker and the sandbox; this is the guardrail against a capability
    that took a second route by accident.
    """
    parsed = modules()
    assert BRIDGE in {path.name for path in parsed}, "the bridge is in the package"
    for path, tree in parsed.items():
        named = wire_names(tree)
        if path.name == BRIDGE:
            assert named == {"automata_runtime.wire.write_frame"}, (
                f"{BRIDGE} writes frames through the wire writer and nothing else; "
                f"it names {sorted(named)}"
            )
            continue
        assert not named, (
            f"{path.name} names {sorted(named)}: only {BRIDGE} writes a frame"
        )


# ------------------------------------------------------------- no drift


def test_every_stub_matches_the_manifest_it_was_generated_from() -> None:
    """The comparison, not the generator's word for it.

    `_stubs.SCHEMA` is generated from the Rust schema in the same run that writes
    the modules. A stub whose parameter list, annotation, default or return type
    disagrees with it was edited by hand; `crates/automata-bridge/tests/stub_drift.rs`
    is what catches the other direction, a schema that changed without a
    regeneration.
    """
    reachable = set()
    for namespace in _stubs.NAMESPACES:
        module = getattr(_stubs, namespace)
        for member in module.__all__:
            reachable.add(f"{namespace}.{member}")
    assert reachable == set(_stubs.SCHEMA), (
        "the stubs and the manifest name different capabilities"
    )
    for name, declared in _stubs.SCHEMA.items():
        namespace, member = name.split(".", 1)
        function = getattr(getattr(_stubs, namespace), member)
        signature = inspect.signature(function)
        parameters = cast("dict[str, dict[str, object]]", declared["parameters"])
        expected = dict(parameters)
        if declared["deferral"] != "never":
            # The call option, not a capability argument: a deferrable stub takes
            # `background` after its schema's parameters and passes it to `_call`.
            expected["background"] = {
                "annotation": "bool",
                "required": False,
            }
        assert list(signature.parameters) == list(expected), name
        for parameter_name, expected_parameter in expected.items():
            parameter = signature.parameters[parameter_name]
            assert parameter.annotation == expected_parameter["annotation"], (
                f"`{name}({parameter_name})` is annotated {parameter.annotation!r}, "
                f"not {expected_parameter['annotation']!r}"
            )
            has_default = parameter.default is not inspect.Parameter.empty
            assert has_default != expected_parameter["required"], (
                f"`{name}({parameter_name})` requiredness disagrees with the manifest"
            )
        assert signature.return_annotation == declared["returns"], name


def test_the_manifest_is_the_documented_determinism_and_summary() -> None:
    """The manifest carries the fields `capability.list` publishes."""
    for name, declared in _stubs.SCHEMA.items():
        assert declared["determinism"] in ("deterministic", "nondeterministic"), name
        assert declared["deferral"] in ("never", "optional", "always"), name
        assert isinstance(declared["cancellable"], bool), name
        assert declared["summary"], name
        assert declared["returns"], name


# ------------------------------------------------------------ refusals


def test_a_refused_call_raises_the_typed_error_with_its_code(
    runtime: RuntimeProcess,
) -> None:
    """The refusal crosses as the envelope, not as a sentence."""
    host = Host(runtime)
    code = (
        "answer = None\n"
        "try:\n"
        "    ai.fs.read(path='/etc/hosts')\n"
        "except ai.CapabilityError as error:\n"
        "    answer = (error.code, error.retryable, error.details['action'], str(error))\n"
        "answer\n"
    )
    outcome = host.run(
        code,
        lambda frame: refused(frame, "permission.denied", action="fs.write"),
    )
    assert outcome["status"] == "ok", outcome
    assert ast.literal_eval(str(outcome["result"])) == (
        "permission.denied",
        False,
        "fs.write",
        "permission.denied: `fs.read` was refused",
    )


def test_a_usage_refusal_points_to_describe_instead_of_embedding_docs(
    runtime: RuntimeProcess,
) -> None:
    """A bad argument keeps its sentence short and points at the full contract."""
    host = Host(runtime)
    documentation = (
        "ai.fs.read(path: str, max_bytes: int | None = None) -> dict[str, object]\n"
        "Read a bounded slice of a file.\n\n"
        "Args:\n"
        "    path: The file to read."
    )
    outcome = host.run(
        "answer = None\n"
        "try:\n"
        "    ai.fs.read(path='a.txt', max_bytes=10)\n"
        "except ai.CapabilityError as error:\n"
        "    answer = (error.details.get('documentation'), str(error))\n"
        "answer\n",
        lambda frame: refused(
            frame,
            "tool.invalid_argument",
            capability="fs.read",
            parameter="max_bytes",
            accepted="path",
            documentation=documentation,
        ),
    )
    assert outcome["status"] == "ok", outcome
    detail, message = ast.literal_eval(str(outcome["result"]))
    assert detail == documentation
    assert "tool.invalid_argument" in message, message
    assert "Read a bounded slice of a file." not in message, message
    assert "ai.capability.describe(name='fs.read')" in message, message


def test_an_unknown_capability_raises_with_the_listing_that_was_consulted(
    runtime: RuntimeProcess,
) -> None:
    host = Host(runtime)
    code = (
        "answer = None\n"
        "try:\n"
        "    ai.nope.missing()\n"
        "except ai.CapabilityError as error:\n"
        "    answer = (error.code, error.details['declared'])\n"
        "answer\n"
    )
    outcome = host.run(
        code,
        lambda frame: refused(frame, "tool.unknown", declared=["capability.list"]),
    )
    assert outcome["status"] == "ok", outcome
    code_value, declared = ast.literal_eval(str(outcome["result"]))
    assert code_value == "tool.unknown"
    assert "capability.list" in declared


def test_an_uncaught_refusal_shows_its_code_in_the_traceback(
    runtime: RuntimeProcess,
) -> None:
    """A cell that does not catch still shows the code, not just the sentence."""
    host = Host(runtime)
    outcome = host.run(
        "ai.fs.read(path='/etc/hosts')",
        lambda frame: refused(frame, "permission.denied"),
    )
    assert outcome["status"] == "error", outcome
    assert "permission.denied" in outcome["error"]["message"]
    assert outcome["error"]["kind"] == "cell_error"


# --------------------------------------------------------- cancellation


def test_a_cell_interrupted_mid_call_abandons_it(runtime: RuntimeProcess) -> None:
    """The runtime tells the host it stopped waiting, before its `done`."""
    stdout, stderr, cell_id = runtime.cell_paths()
    runtime.send(
        {
            "type": "execute",
            "id": cell_id,
            "code": "ai.slow.wait()",
            "stdout": str(stdout),
            "stderr": str(stderr),
        }
    )
    call = runtime.read_frame()
    assert call.get("event") == "call", call
    # The host never answers: it cancels instead, the way a deadline would.
    runtime.send({"type": "interrupt", "id": cell_id})
    frame = runtime.read_frame()
    if frame.get("event") == "done":
        # The signal landed inside the completed `os.write` and the count was
        # lost with it. The writer cannot prove the call was complete, so it
        # deliberately does not abandon - the safe direction. The cell still
        # settles interrupted; the twenty-run test below is the abandon
        # witness.
        done = frame
    else:
        assert frame == {"event": "abandon", "call": call["call"]}, frame
        done = runtime.expect_done(cell_id)
    assert done["status"] == "interrupted", done
    assert done["error"]["kind"] == "interrupted", done


def test_a_non_finite_capability_argument_is_a_cell_error_and_the_runtime_serves(
    runtime: RuntimeProcess,
) -> None:
    """A NaN in a capability argument is a frame the reader refuses.

    `json.dumps` would write `NaN`; `serde_json` refuses it. The call never
    reaches the host, no `abandon` is sent for a call nobody answered, and the
    cell gets the writer's refusal while the runtime keeps serving.
    """
    for value in ("nan", "inf", "-inf"):
        done = runtime.execute(f"ai.labels.suggest(text=float('{value}'))")
        assert done["status"] == "error", done
        assert "FramingError" in done["error"]["message"], done
    assert runtime.execute("1 + 1")["result"] == "2"


def test_every_interrupt_after_the_call_write_abandons(runtime: RuntimeProcess) -> None:
    """Twenty abandons for a call the host has already read.

    The test reads the call frame, so the write reached the pipe. A signal can
    still land inside the returning syscall and lose the count with it; the
    writer then cannot prove the frame was complete and deliberately misses the
    abandon (the safe direction). Those iterations settle interrupted and are
    retried, so twenty abandons are still observed.
    """
    abandons = 0
    attempts = 0
    while abandons < 20 and attempts < 60:
        attempts += 1
        stdout, stderr, cell_id = runtime.cell_paths()
        runtime.send(
            {
                "type": "execute",
                "id": cell_id,
                "code": "ai.slow.wait()",
                "stdout": str(stdout),
                "stderr": str(stderr),
            }
        )
        call = runtime.read_frame()
        assert call.get("event") == "call", call
        runtime.send({"type": "interrupt", "id": cell_id})
        frame = runtime.read_frame()
        if frame.get("event") == "done":
            assert frame["status"] == "interrupted", frame
            continue
        assert frame == {"event": "abandon", "call": call["call"]}, frame
        done = runtime.expect_done(cell_id)
        assert done["status"] == "interrupted", done
        abandons += 1
    assert abandons == 20, f"{abandons} abandons in {attempts} attempts"


def test_a_cell_that_catches_a_refusal_keeps_running(runtime: RuntimeProcess) -> None:
    """The refusal is an exception, not a dead kernel."""
    host = Host(runtime)
    code = (
        "try:\n"
        "    ai.fs.read(path='missing')\n"
        "except ai.CapabilityError:\n"
        "    answer = 'recovered'\n"
        "answer\n"
    )
    outcome = host.run(code, lambda frame: refused(frame, "path.not_found"))
    assert outcome["status"] == "ok", outcome
    assert outcome["result"] == "'recovered'"


def test_a_frame_that_is_not_a_return_envelope_still_raises_a_coded_error(
    runtime: RuntimeProcess,
) -> None:
    """A host that answers with no envelope is not trusted to be one."""
    host = Host(runtime)
    code = (
        "answer = None\n"
        "try:\n"
        "    ai.capability.list()\n"
        "except ai.CapabilityError as error:\n"
        "    answer = error.code\n"
        "answer\n"
    )
    outcome = host.run(
        code,
        lambda frame: {
            "type": "return",
            "call": frame["call"],
            "status": "error",
            "error": {"code": "tool.failed", "message": "no details", "details": {}},
            "duration_ms": 1,
        },
    )
    assert outcome["status"] == "ok", outcome
    assert ast.literal_eval(str(outcome["result"])) == "tool.failed"


def test_the_frame_a_stub_writes_is_the_documented_shape(
    runtime: RuntimeProcess,
) -> None:
    """`PROTOCOL.md`'s `call` row, field for field."""
    host = Host(runtime)
    host.run(
        "ai.capability.describe(name='capability.list')",
        lambda frame: returned(frame, {}),
    )
    assert set(host.calls[0]) == {"event", "id", "call", "capability", "arguments"}
    assert json.dumps(host.calls[0])  # and it is JSON, one object, no surprises


@pytest.mark.parametrize("module", sorted(_stubs.NAMESPACES))
def test_a_generated_namespace_is_a_module_a_model_can_read(module: str) -> None:
    namespace = getattr(_stubs, module)
    assert isinstance(namespace.__doc__, str)
    assert namespace.__doc__
    assert all(not name.startswith("_") for name in namespace.__all__)
