"""`ai.aio`: the concurrency a cell may have, because `asyncio` is not importable.

`asyncio` is on the blocked list for a reason worth repeating here: a cell's own
event loop is a second scheduler the kernel does not drive, and an interrupt is a
signal into the main thread, which a loop running on some other thread never
sees. So the loop lives in the runtime, on the thread that executes cells, and a
cell gets four calls on it.

# Why the name is `aio` and not `async`

The work item that asked for this surface spelled it ``ai.async``, and that
spelling is not writable: ``async`` is a Python keyword, so ``ai.async.sleep(1)``
is a syntax error before any policy sees it. ``aio`` is the shortest name that is
not a keyword, it is the name `asyncio`'s own C accelerator uses (``_asyncio``),
and ``ai.aio`` reads the same way out loud.

# Three awaitables and one driver

``sleep``, ``gather`` and ``timeout`` return awaitables; ``run`` drives one to
completion and returns its value. The split is not decoration. A cell writes
ordinary Python, and ``async def`` is part of it, so the interesting case is a
coroutine the *cell* wrote::

    async def fetch(n):
        await ai.aio.sleep(n)
        return n * 2

    ai.aio.run(ai.aio.gather(fetch(1), fetch(2)))   # [2, 4]

If ``sleep`` drove the loop itself, that cell could not be written: awaiting a
function that calls ``run_until_complete`` is a loop inside a loop. So the
awaitables await, and the one blocking call is the one named for blocking.

* ``ai.aio.sleep(seconds)`` - await a delay.
* ``ai.aio.gather(*awaitables)`` - await all of them, results in order.
* ``ai.aio.timeout(seconds, awaitable)`` - await one, raising the builtin
  ``TimeoutError`` when the bound passes.
* ``ai.aio.run(awaitable)`` - drive one to completion, from a cell that is not
  itself inside the loop.

A cell therefore stays synchronous from the host's point of view: there is no
task a cell can leave running behind a `done` frame, which is the same rule
`bash()` follows for processes - what outlives a cell is a file and a handle,
never an unsupervised scheduler.

# One loop per process, imported on first use

A second loop would be a second place a wait could be blocked, so there is one
and it is kept. `asyncio` itself is imported on first use rather than at module
scope, because this module is imported by the `ai` package on the startup path:
the import is the runtime's own work and is marked as such, since it opens
`asyncio`'s source files and the cell asked for a sleep rather than for a file.

# Why the binding is a surface and not this module

`ai.aio` was bound as this module, and a module is a namespace of everything its
author ever named. This one holds `_LOOP`, the `asyncio` module (in
`_asyncio()`'s cache once a sleep has been awaited) and `_audit`, which is
`automata_runtime.policy.audit`. So `ai.aio._ASYNCIO.events.os` was `os` with the
guardrails **on**: no import happened for the allowlist to refuse, `_ASYNCIO` is
not a name the attribute table blocks, `ai.aio` never went through the module
wrapper, and `os.listdir` and `os.kill` raised audit events the hook did not
watch. Four layers, one attribute, and `os.kill` at the end of it - which
blocking `signal` exists to prevent.

So the binding is :class:`Surface`: the four calls of :data:`CALLS`, bound by
name, a `__dir__` that lists them, and a typed refusal for anything else. The
module stays private, which is what `_audit` and `_asyncio` already assume.
"""

from __future__ import annotations

from functools import cache
from typing import TYPE_CHECKING, Protocol, cast, override

if TYPE_CHECKING:
    from collections.abc import Awaitable, Callable
    from contextlib import AbstractContextManager

#: The four calls `ai.aio` exposes, and the whole of it.
#:
#: A tuple rather than a restatement of the functions below, so `__dir__`, the
#: refusal and the binding all read the same list.
CALLS = ("sleep", "gather", "timeout", "run")


class Surface:
    """`ai.aio` as a cell sees it: four calls, and no module behind them.

    This exists because the module object was bound on the `ai` root, and a
    module is a namespace of *everything its author ever named*. The module held
    ``_LOOP`` and ``_ASYNCIO`` - the ``asyncio`` module once a sleep had been
    awaited - and ``asyncio.events`` does ``import os``, so
    ``ai.aio._ASYNCIO.events.os`` reached ``os`` with the guardrails on and every
    layer intact. The module docstring says what each of them was.

    A capability surface is the names it promises, not the module it is written
    in. So the four are bound, ``__dir__`` lists them, and every other name is a
    typed refusal rather than an `AttributeError`: a cell that guessed
    ``_asyncio`` should be told the four calls it does have.

    ``__slots__`` rather than a dict, so there is no ``__dict__`` to read and no
    attribute a later edit can add without adding it here.
    """

    __slots__ = CALLS

    #: The four bound calls, named by `surface` below. The annotations are the
    #: slot types; the functions themselves are the module's own.
    sleep: Callable[[float], Awaitable[None]]
    gather: Callable[..., Awaitable[list[object]]]
    timeout: Callable[[float, object], Awaitable[object]]
    run: Callable[[object], object]

    @property
    def __prompt__(self) -> str:
        """The host-provided module prompt for `ai.aio`."""
        from automata_runtime.ai import module_prompt  # noqa: PLC0415 - breaks the cycle

        return module_prompt("aio")

    def __getattr__(self, name: str) -> object:
        """Refuse every name that is not one of :data:`CALLS`.

        Imported here rather than at module scope: :mod:`automata_runtime.policy.errors`
        imports ``ai._errors``, which runs this package's ``__init__``, which
        imports this module - the cycle :func:`_audit` documents. By the time a
        cell reads an attribute, ``policy`` is loaded and this is a lookup.
        """
        from automata_runtime.policy.errors import PolicyError  # noqa: PLC0415 - the cycle

        raise PolicyError(
            rule="attribute",
            subject=f"ai.aio.{name}",
            why=(
                "`ai.aio` is four calls and not a module: the module behind it "
                "holds the loop and the `asyncio` module, whose `events` submodule "
                "imports `os`, so one attribute was the whole import allowlist away "
                "from a process signal"
            ),
            alternative=(
                "`ai.aio.sleep`, `ai.aio.gather`, `ai.aio.timeout` or `ai.aio.run`"
            ),
            spelling="attribute",
        )

    @override
    def __dir__(self) -> list[str]:
        return list(CALLS)

    @override
    def __reduce__(self) -> tuple[Callable[[], object], tuple[()]]:
        # A surface binding travels in a snapshot by name, the way a module does:
        # the object a cell bound is this process's surface, and the next
        # interpreter installs its own. `__reduce__` is refused in a cell, so this
        # is not a door - it is the same shape `imports.wrap` gives a module.
        return (_resurface, ())

    @override
    def __repr__(self) -> str:
        return f"<ai.aio: {', '.join(CALLS)}>"


def _resurface() -> object:
    """Return this interpreter's `ai.aio` binding, the one a restored cell gets."""
    from automata_runtime.ai import install  # noqa: PLC0415 - it imports this package

    return install().aio


def surface() -> Surface:
    """Build the `ai.aio` binding: the four calls, bound by name and nothing else.

    The functions are the ones in this module, so `ai.aio.sleep` *is* `sleep`:
    the surface is a set of names, not a second implementation of them.
    """
    view = Surface()
    view.sleep = sleep
    view.gather = gather
    view.timeout = timeout
    view.run = run
    return view


class _AuditModule(Protocol):
    """The one name this module uses from `automata_runtime.policy.audit`."""

    def expected(self, reason: str) -> AbstractContextManager[None]: ...


class _EventLoop(Protocol):
    """The loop calls `ai.aio` drives; `asyncio`'s own loop satisfies it."""

    def is_closed(self) -> bool: ...

    def close(self) -> None: ...

    def run_until_complete(self, future: object) -> object: ...


class _AsyncioModule(Protocol):
    """The four `asyncio` calls the surface needs, and no more."""

    def sleep(self, delay: float) -> Awaitable[None]: ...

    def gather(self, *awaitables: object) -> Awaitable[list[object]]: ...

    def wait_for(self, future: object, timeout: float) -> Awaitable[object]: ...

    def new_event_loop(self) -> _EventLoop: ...


class _LoopSlot:
    """One field holding this process's loop, so `_loop` writes no module global.

    A holder rather than `functools.cache`: a cache would keep returning the loop
    after it closed, and a cell that parks `ai.aio.run` on a closed loop waits
    forever. The field is written only by `_loop`.
    """

    __slots__ = ("loop",)

    def __init__(self) -> None:
        self.loop: _EventLoop | None = None


#: The loop this process drives. Both it and `_asyncio`'s module are built on
#: first use, for the reason the module docstring gives: the module sits in that
#: cache, the loop in this slot so a closed one can be replaced.
_LOOP = _LoopSlot()


def _audit() -> _AuditModule:
    """Return the audit module, imported here rather than at module scope.

    `automata_runtime.policy.errors` imports `automata_runtime.ai._errors`, which runs this
    package's `__init__` - so a module-scope import of `policy` from inside the
    package is a cycle, and the cycle is real rather than theoretical. By the time
    a cell calls anything here, `policy` is loaded, so this is a dictionary
    lookup and not a file.
    """
    from automata_runtime.policy import audit  # noqa: PLC0415 - breaks the cycle

    return cast("_AuditModule", audit)


@cache
def _asyncio() -> _AsyncioModule:
    """Return the `asyncio` module, imported on first use.

    The import is marked and nothing else is: it opens files, and a file this
    package opened is not the cell reaching past the policy. The mark covers the
    import statement and ends with it, which is the whole of the runtime's work
    here.

    `cache` rather than a module global: the module is one per process, the call
    takes no argument, and the body - the marked import - must run exactly once.
    The cache is that once; a later call is a dictionary lookup that opens no
    file and enters no mark, which is what the `_ASYNCIO` global did before.
    """
    with _audit().expected("aio"):
        import asyncio  # noqa: PLC0415 - the mark must cover the import

    return cast("_AsyncioModule", asyncio)


def _loop() -> _EventLoop:
    """Return the process's loop, rebuilding it when the one held has closed.

    Built inside the mark for the same reason the import is: the loop is the
    runtime's, made because a cell asked for a sleep, and its own self-pipe is
    not a socket the cell opened. A loop that closed - a snapshot restored into a
    fresh interpreter, or a cell that closed it - cannot drive anything, so the
    next call builds a new one instead of returning the dead one. `_LOOP` is a
    one-field holder rather than a cache for exactly this replacement.
    """
    with _audit().expected("aio"):
        loop = _LOOP.loop
        if loop is None or loop.is_closed():
            loop = _asyncio().new_event_loop()
            _LOOP.loop = loop
    return loop


async def sleep(seconds: float) -> None:
    """Await a delay on the runtime's loop."""
    asyncio = _asyncio()
    await asyncio.sleep(float(seconds))


async def gather(*awaitables: object) -> list[object]:
    """Await every awaitable concurrently and return their results, in order."""
    asyncio = _asyncio()
    return list(await asyncio.gather(*awaitables))


async def timeout(seconds: float, awaitable: object) -> object:
    """Await ``awaitable``, raising ``TimeoutError`` after ``seconds``."""
    asyncio = _asyncio()
    return await asyncio.wait_for(awaitable, float(seconds))


def run(awaitable: object) -> object:
    """Drive one awaitable to completion and return its value.

    The cell is blocked in the loop's own wait, so an interrupt reaches it the
    way it reaches `time.sleep`: the handler raises in the main thread and the
    cell stops waiting. A `run` inside a `run` is the loop's own error rather
    than a second scheduler, which is the one thing this surface exists to avoid.

    The mark is around the loop, not around this call. It used to wrap
    ``run_until_complete`` whole, which made every audited event the *cell's* own
    coroutine raised the runtime's: with the guardrails off - the mode in which
    the hook is the only layer left - a bare
    ``__import__('os').listdir('/')`` was refused and the same call inside
    ``ai.aio.run`` was recorded as ``('os.listdir', 'aio', 'runtime', True)`` and
    returned the root. Nothing in the tree depended on the wide mark, which is
    why scoping it to :func:`_loop` left every test green and left the hole
    unproven: `test_audit_hook.py` now drives the cell-inside-`run` case, so the
    scope cannot widen again without a red test.
    """
    loop = _loop()
    return loop.run_until_complete(awaitable)
