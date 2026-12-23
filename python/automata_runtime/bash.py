"""`bash()`: a command in the background, whose output is a file.

A cell that shells out to a compiler, a test runner or a git command produces
megabytes, and none of those bytes may reach the wire. So the command's fd 1 and
fd 2 are two files under the cell's own directory, and what a cell gets back is a
handle: three questions it can ask (``poll``, ``tail``, ``kill``) and two paths it
can name. ``SPEC.md`` section 6 mechanism 4 is the reason - bytes go to disk and a
model reads the slice it needs - and the handle is what makes the disk reachable
without a frame carrying any of it.

# The process group, and why each command leads its own

``handle.kill()`` must stop the command *and whatever it started*. A shell
command's children are not reachable from its pid, so the command is started with
``process_group=0``: it becomes its own group leader, and the kill is
``killpg(pgid, SIGKILL)``. A ``sh -c '... &'`` that has already exited still has
its children in that group, and the group signal reaches them.

A group of its own is also a group the *kernel's* teardown does not reach: the
host ends a kernel by signalling the kernel's group, and this command is no
longer in it. So the runtime writes the pgid of every command it has started and
not yet seen end to :data:`GROUPS_FILE`, beside the cell directories, and the
host signals those groups too when it tears the kernel down. It is the same idea
as the orphan journal in ``crates/automata-kernel/src/journal.rs``: a list on disk that
outlives the process which wrote it. The host reads it immediately after
signalling the kernel's group, so a reused group id is not the hazard a journal
entry read by the *next* daemon would be, and the runtime prunes an entry as soon
as it sees the command end.

That file is a path in a directory the cell can write, so the path is not the
subject, and neither is a file the runtime creates: the **kernel** creates it
before this process starts, holds a descriptor on it, and names its
``(st_dev, st_ino)`` in :data:`GROUPS_ID_ENV`. The runtime opens exactly that
inode at the first cell, verifies the pair, pins its own descriptor, and unlinks
the name. Teardown reads the kernel's descriptor; registration writes the
runtime's; the cell has no name for the inode and never did. The earlier
versions opened the path per write (a cell could symlink a victim into it),
then held a descriptor but rebuilt the path when a cell swapped it (the host
still read whatever the path named). Both were the same defect one level down: a
cell-controlled path standing in for an object the kernel already had.

# Every exemption's subject is captured before the handle exists

A handle carries two exemptions, and both are claims by the runtime about a
*subject*: ``kill()`` signals the group this handle started, and ``tail()`` reads
the two files this handle's command writes. A subject a cell can move is not a
subject. Four review rounds each closed one spelling of that door and left the
door open, and the four are worth listing because the last two are the first two
one level up:

* ``_process`` was a plain attribute and ``pgid`` read ``_process.pid``, so
  ``h._process.pid = <pgid>`` pointed the ``expected("bash")`` mark at any group
  on the host;
* ``stdout_path`` was a plain attribute, so ``h.stdout_path = '/etc/hostname'``
  made ``tail()`` open a file the cell chose;
* the values were then moved into a ``__slots__`` record with a public
  ``_pinned()``, and a ``__slots__`` field is writable, so
  ``h._pinned().pgid = <pgid>`` moved the group without touching ``_process``;
* the handle kept a public ``__init__``, so ``type(h)(Fake(), groups, ...)``
  built a handle around a process object the cell wrote, and ``kill()`` then
  compared two fields the cell owned.

Closing spellings was never going to close it, because the defect was the class:
a constructor a cell may call, and a record a cell may write. So the class is
closed the way :class:`automata_runtime.ai._aio.Surface` is:

* ``bash()`` returns an object whose ``__slots__`` are exactly the nine names a
  cell may read - ``poll``, ``wait``, ``tail``, ``kill``, ``pid``, ``pgid``,
  ``dir``, ``stdout_path``, ``stderr_path`` - whose ``__getattr__`` refuses every
  other name in the typed envelope the rest of this package uses, and whose
  ``__setattr__`` refuses a write to any of the nine;
* the four calls are **closures over a :class:`_Pin`**, a ``NamedTuple`` built
  when the command was spawned: immutable, not a dataclass, not a ``__slots__``
  class, and reachable only through ``__closure__``, which the attribute table
  refuses;
* the class has no constructor a cell can call **that reaches a pin**: the
  metaclass refuses the call, the class refuses an attribute write, and the
  instance refuses one too, so ``type(h)(...)`` and ``setattr(type(h), ...)`` are
  typed refusals. ``type(h).__new__(type(h))`` and ``type.__call__(type(h))``
  bypass the metaclass and build an *empty* handle - the nine slot names, no pin,
  no closure - and that object is inert: every name it is asked for is a typed
  refusal, because nothing was captured for it to answer with;
* ``BashHandle`` and :class:`_Pin` never appear in a cell - no public
  ``__init__``, no ``_pinned()``, no ``_process``.

# The exemption window, and the file subject

Round five moved off the field and onto the **mark**, twice, and both are the
same defect: a cell-controlled value was evaluated while the runtime's claim was
active. ``h.tail(Evil())`` ran ``int(cap)`` inside ``expected("bash.tail")``, so
``Evil.__int__`` started whatever it liked and the ring recorded it as the
runtime's own; ``bash(cwd=Evil())`` handed the object to ``subprocess.Popen``
inside ``expected("bash")``, so ``Evil.__fspath__`` did the same. The fix is not
a guard inside the mark: **every cell-controlled argument is checked and
converted before the mark opens**, by exact type, because a subclass is cell code
- ``type(cap) is int`` refuses a ``bool`` and an ``__int__`` alike, and ``int()``
is never called on what the cell handed over.

The sixth door was the file subject: ``pin.stdout`` is a *path*, and a command
the cell started can delete that file and put a symlink there, so ``tail()``
read the target under ``expected("bash.tail")``. The path is not the subject; the
inode is. The pin carries ``(st_dev, st_ino)`` taken from the spawn, ``tail()``
opens the pinned path with ``O_NOFOLLOW`` and compares what it opened with the
pin, and a path that now names another file is a ``BashError`` rather than a
read. At the spawn both files are unlinked and created fresh (``O_EXCL``) under a
directory ``lstat`` says is a directory, so the identity recorded cannot be one
the cell pre-seeded - a previous run's symlink or hardlink loses its entry before
the new inode exists.

# The audit is one question

"Does this object have a writable field, or a callable ``__init__``, that an
exemption reads?" The answer is no by construction, and that is the property
``test_bash.py`` asserts instead of a list of spellings.

The slots are copies and nothing reads them: ``object.__setattr__(h, 'pgid',
<victim>)`` still succeeds - a slot is a slot, and ``object`` is a builtin a cell
keeps - and ``h.kill()`` still signals the group captured at the spawn, because
the closure never looks at the slot. The same write to ``stdout_path`` changes
nothing ``tail()`` reads; the tests write **all nine** slots, not the two that
were fashionable, and prove the read half as well as the signal half. The subject
is the ``_Pin``, and a ``NamedTuple`` has no field a write can reach.

A handle can also no longer borrow another's: there is no record on the object to
point at another's, so ``b._process = a._process`` has nothing to do.

# What a handle is not

Not a stream. There is no ``read()`` that waits for more output and no pipe: a
pipe with nobody draining it is how a command blocks forever on a full buffer,
and the file is the same bytes without that failure mode. Not a snapshot
binding either: a handle names a live process, so a snapshot leaves it out and
says so (``unpicklable``), which is the honest answer rather than a handle that
looks restored and points at nothing.
"""

from __future__ import annotations

import os
import signal
import stat
from pathlib import Path
from typing import TYPE_CHECKING, NamedTuple, Protocol, override

if TYPE_CHECKING:
    from collections.abc import Callable

from automata_runtime.policy import audit
from automata_runtime.policy.errors import PolicyError

#: The most bytes one `BashHandle.tail` returns.
#:
#: Mirrors ``TAIL_CAP_BYTES`` in ``crates/automata-kernel/src/artifact.rs``, for the
#: same reason: a digest is bounded so a command that prints a gigabyte costs a
#: thousand tokens. The two copies are held together by a Rust test
#: (``crates/automata-kernel/tests/artifacts.rs``), because two copies of one number
#: are a defect waiting for a second editor.
TAIL_CAP_BYTES = 4096

#: The directory, under a cell's own, that its background commands write into:
#: ``out/<n>/bash/<m>/stdout.txt`` and ``stderr.txt``.
BASH_DIR = "bash"

#: The file, beside the cell directories, that names the process groups this
#: runtime has started and not yet seen end. One pgid per line.
GROUPS_FILE = "groups.txt"

#: The environment variable the kernel sets to the identity of the registry it
#: created, as ``dev:ino``.
#:
#: The kernel creates the file and holds its own descriptor before this process
#: starts, so the inode the host will read is decided by the host. This variable
#: is how the runtime learns which inode that is: it opens the path with
#: ``O_NOFOLLOW``, compares ``(st_dev, st_ino)`` with this pair, and from then on
#: writes through the descriptor only. The cell cannot see the value in a way
#: that helps it - the name is unlinked as soon as the descriptor is pinned, so
#: there is no path left to swap - and the kernel never reads a path either.
GROUPS_ID_ENV = "AUTOMATA_GROUPS_ID"

#: The command a `bash()` call runs. Absolute, so a cell's `PATH` cannot decide
#: what "bash" means.
BASH_PROGRAM = "/bin/bash"

#: A UTF-8 continuation byte carries `10` in its two most significant bits.
#:
#: A tail can begin mid-character, so the continuation bytes are dropped before
#: the decode: `0x80` alone is a magic number a reader would have to decode, and
#: the mask and the value are the two halves of the same rule.
_UTF8_CONTINUATION_MASK = 0xC0
_UTF8_CONTINUATION_BITS = 0x80

#: The nine names a handle has, and the whole of it.
#:
#: One tuple, read by ``__slots__``, by ``__dir__`` and by the refusal, so the
#: list a cell is told about and the list it can read cannot drift apart.
HANDLE_NAMES = (
    "poll",
    "wait",
    "tail",
    "kill",
    "pid",
    "pgid",
    "dir",
    "stdout_path",
    "stderr_path",
)

#: The names a handle refuses *before* its slots are consulted.
#:
#: ``__getattr__`` only runs when a lookup fails, and ``__init__`` and
#: ``__new__`` do not fail: every object has them, inherited from ``object``. A
#: cell that read ``h.__init__`` would be holding a callable constructor even
#: though the metaclass refuses the class call, so the names a cell could use to
#: rebuild or re-point the object are refused by ``__getattribute__`` instead, in
#: the same envelope.
_REFUSED_NAMES = frozenset(
    {"__init__", "__new__", "__init_subclass__", "_pinned", "_process", "_pin"}
)


class _Pin(NamedTuple):
    """What one handle may name, fixed when the command started.

    A ``NamedTuple`` and not a ``__slots__`` class or a dataclass, because the
    difference is the whole finding: ``pin.pgid = <victim>`` on a slots object
    succeeds, and on this one it is an ``AttributeError``. There is no setter to
    leave out, no ``__dict__`` to write, and no constructor a cell can reach -
    the class itself is never bound where a cell can read it.

    Nothing here is derived from the handle, which is the point: a value read
    back from the handle is a value a cell can have changed first. Every field is
    computed by :func:`bash` from the spawn, before the handle exists.
    """

    pgid: int
    groups: str
    directory: str
    stdout: str
    stderr: str
    stdout_id: tuple[int, int]
    stderr_id: tuple[int, int]


def _refuse(subject: str, why: str, alternative: str) -> PolicyError:
    """Return the refusal a handle gives, in the envelope every guardrail uses.

    One code (``permission.denied``), one sentence, the alternative as a cell
    would spell it, and ``rule`` ``attribute`` - the same shape
    :class:`automata_runtime.ai._aio.Surface` refuses a fifth name with, so a model
    that met one already knows how to read the other.
    """
    return PolicyError("attribute", subject, why, alternative, spelling="attribute")


class _Handle(type):
    """The metaclass that makes a handle unbuildable from a cell.

    ``type(h)(Fake(), groups, ...)`` was a working constructor: a cell wrote an
    object with a ``pid`` and a ``wait``, built a handle around it, and ``kill()``
    signalled whatever group that object named while the audit record said the
    runtime did it. The fix is not a guard inside the constructor - a constructor
    that refuses is still a constructor a cell can call - it is that the call
    never reaches one: ``__call__`` here raises, and :func:`_handle` builds the
    object with ``object.__new__``, which does not go through this method.

    ``__setattr__`` and ``__delattr__`` are here for the same reason one step
    out: a cell that replaced a name on the class would be writing the runtime's
    behaviour for every handle in the session, and the audit question - "is there
    a writable field an exemption reads?" - is about the class as much as about
    the instance.
    """

    @override
    def __call__(cls, *_args: object, **_kwargs: object) -> object:
        subject = "BashHandle(...)"
        raise _refuse(
            subject,
            "a handle is built by `bash()` around the command it started, and the "
            "class is not a constructor a cell may call: an object a cell builds "
            "is a process the runtime never started, so `kill()` and `tail()` "
            "would be the runtime acting on the cell's own invention",
            "`bash()` the command you mean, and keep the handle it returns",
        )

    @override
    def __setattr__(cls, name: str, _value: object) -> None:
        subject = f"BashHandle.{name}"
        raise _refuse(
            subject,
            "the class a handle is built from is not writable: a cell that "
            "replaced one of its names would be writing this runtime's behaviour "
            "for every handle in the session",
            "a handle is the nine names `bash()` gave it",
        )

    @override
    def __delattr__(cls, name: str) -> None:
        subject = f"BashHandle.{name}"
        raise _refuse(
            subject,
            "the same, for a removal: what a handle is, is not the cell's to take away",
            "a handle is the nine names `bash()` gave it",
        )


class BashHandle(metaclass=_Handle):
    """A running command, and the nine names a cell may read about it.

    Nine and no more: four calls and five values. Every one of them is a copy of
    a field of the :class:`_Pin` captured at the spawn, or a closure over it, so
    there is nothing here whose value an exemption trusts.
    """

    __slots__ = HANDLE_NAMES

    @override
    def __getattribute__(self, name: str) -> object:
        """Refuse the names a handle has no business answering.

        ``__init__`` and ``__new__`` are on every object and would otherwise be
        found before ``__getattr__`` ran, which is how a cell held a callable
        constructor after the class call was refused.
        """
        if name in _REFUSED_NAMES:
            subject = f"BashHandle.{name}"
            raise _refuse(
                subject,
                "a handle is not an object with a constructor or a process "
                "inside it: what it may name was captured before it existed, so "
                "there is no `_process` to re-point and no `_pinned` record to "
                "hand out",
                "the nine names a handle has: `poll()`, `wait()`, `tail()`, "
                "`kill()`, `pid`, `pgid`, `dir`, `stdout_path`, `stderr_path`",
            )
        return object.__getattribute__(self, name)

    def __getattr__(self, name: str) -> object:
        """Refuse every name that is not one of :data:`HANDLE_NAMES`.

        A typed refusal rather than an ``AttributeError``, for the reason
        :class:`automata_runtime.ai._aio.Surface` gives: a cell that guessed should be
        told the names it does have.
        """
        subject = f"BashHandle.{name}"
        raise _refuse(
            subject,
            "a handle is nine names - four calls and five values - and not the "
            "object behind them: the module that builds it, the record it reads "
            "and the process it started are the runtime's",
            "`poll()`, `wait()`, `tail()`, `kill()`, `pid`, `pgid`, `dir`, "
            "`stdout_path` or `stderr_path`",
        )

    @override
    def __setattr__(self, name: str, _value: object) -> None:
        subject = f"BashHandle.{name}"
        raise _refuse(
            subject,
            "a handle is read-only: what `kill()` signals and what `tail()` reads "
            "were decided when the command started, so there is no field here for "
            "a cell to write",
            "`bash()` the command you mean: a handle describes the command it started",
        )

    @override
    def __delattr__(self, name: str) -> None:
        subject = f"BashHandle.{name}"
        raise _refuse(
            subject,
            "the same, for a removal: the names a handle has are the ones "
            "`bash()` gave it",
            "`bash()` the command you mean",
        )

    @override
    def __dir__(self) -> list[str]:
        return list(HANDLE_NAMES)

    @override
    def __repr__(self) -> str:
        # Read through `object.__getattribute__`, which is the runtime reading its
        # own object and not a cell reading one. A repr that raised would be a
        # worse failure than the one it is describing.
        try:
            pgid = object.__getattribute__(self, "pgid")
            where = object.__getattribute__(self, "dir")
        except Exception:  # noqa: BLE001 - a repr must not be the failure
            return "<bash handle>"
        return f"<bash pid={pgid} pgid={pgid} out={where}>"


#: The nine slot descriptors `__slots__` installs on :class:`BashHandle`.
#:
#: ``object.__setattr__`` needs them: it finds the member descriptor a slot name
#: installs, and without one it raises ``object attribute 'pid' is read-only``.
#: ``type.__setattr__(type(h), 'pid', <value>)`` replaces that descriptor with a
#: plain class attribute - the strongest write a cell has - and every later
#: ``bash()`` then failed while building its handle. The live test that writes
#: all nine class names only dispatched the closures it had captured, so it
#: could not see the class was broken for the next cell. The descriptors are
#: captured here, before a cell can exist, and restored before a handle is
#: built: the write succeeds, the exemptions stay on the pin, and the next
#: command still works.
_MEMBER_DESCRIPTORS = {name: BashHandle.__dict__[name] for name in HANDLE_NAMES}


def _restore_slots() -> None:
    """Put the nine slot descriptors back after a carry-on class write.

    ``type.__setattr__`` on the class bypasses the metaclass by construction -
    that is what makes it the strongest write - so the repair cannot be a guard
    on the write. It is the same answer the rest of the handle gives: the write
    changes a copy, and the runtime rebuilds the part it depends on. Only a name
    that is not the captured descriptor is touched, so an untouched class is
    left exactly as it was.
    """
    current = BashHandle.__dict__
    for name, descriptor in _MEMBER_DESCRIPTORS.items():
        if current.get(name) is not descriptor:
            type.__setattr__(BashHandle, name, descriptor)


class BashError(RuntimeError):
    """`bash()` was asked for something it cannot do."""


class _Cell:
    """The cell a background command belongs to."""

    def __init__(self, stdout_path: str) -> None:
        stdout = Path(stdout_path)
        self.dir = stdout.parent
        self.root = self.dir.parent
        self.children = 0

    def next_directory(self) -> Path:
        """Return the directory for the next command in this cell."""
        self.children += 1
        return self.dir / BASH_DIR / str(self.children)


class _CurrentCell:
    """One field holding the cell on the stack, so the window writes no global.

    A holder rather than a module-level optional, for the reason
    :class:`automata_runtime.ai._aio._LoopSlot` gives: the value is replaced at every
    cell boundary, and a name two functions rebind is the mutable module state
    PLW0603 names. A cache cannot hold it - the field is set and cleared, never
    kept - and `bash()` cannot take the cell as an argument, because the
    namespace binds it as a bare callable. One field, written by the window and
    read by `bash()`, is the ambient answer.
    """

    __slots__ = ("cell",)

    def __init__(self) -> None:
        """Start between cells: no cell is running."""
        self.cell: _Cell | None = None


#: The holder of the cell currently running; its field is ``None`` between cells.
_CURRENT = _CurrentCell()


class _Groups:
    """The live-group registry, pinned to one inode for this runtime's life.

    The path is not the subject. The kernel creates ``out/groups.txt`` and holds
    a descriptor on it before this process starts; when the first cell opens the
    registry, :func:`_groups_create` opens that same inode, checks the identity
    the kernel named in :data:`GROUPS_ID_ENV`, and **unlinks the path**. From
    that point the inode has two descriptors - one in the host, one here - and
    no name at all, so a cell can neither redirect a write to a victim nor forge
    the registry the host will read. Both embeds this item's rule: a path is not
    a subject, and a cell-controlled value must not be what an exemption acts on.
    """

    __slots__ = ("fd", "identity", "path")

    def __init__(self, path: str, fd: int, identity: tuple[int, int]) -> None:
        self.path = path
        self.fd = fd
        self.identity = identity


class _RegistrySlot:
    """One field holding the pinned registry, so `_groups_ensure` writes no global.

    A holder for the same reason :class:`_CurrentCell` is one: the field is
    replaced when the cell root changes and cleared by :func:`close_registry`,
    so a cache would pin the first inode forever.
    """

    __slots__ = ("groups",)

    def __init__(self) -> None:
        """Start unpinned: the first cell opens the inode the kernel created."""
        self.groups: _Groups | None = None


#: The holder of this interpreter's registry, opened before the first cell runs.
_REGISTRY = _RegistrySlot()


def _kernel_identity() -> tuple[int, int] | None:
    """Return the identity the kernel created, or ``None`` when no kernel named one."""
    raw = os.environ.get(GROUPS_ID_ENV)
    if not bool(raw):
        return None
    try:
        device, inode = raw.split(":", 1)
        return (int(device), int(inode))
    except AttributeError, TypeError, ValueError:
        message = (
            f"{GROUPS_ID_ENV} is not a device:inode pair: {raw!r}; the runtime "
            "cannot prove which registry the kernel created, so no command is "
            "started"
        )
        raise BashError(message) from None


def _entry(path: str) -> os.stat_result | None:
    """``lstat`` the path, or ``None`` when there is nothing there."""
    try:
        return os.lstat(path)
    except FileNotFoundError:
        return None


def _groups_create(path: str) -> _Groups:
    """Open the registry and take its name away.

    Two modes, because the file has two origins:

    * the kernel created it and named its identity in :data:`GROUPS_ID_ENV`; the
      runtime opens that exact inode and refuses anything else. A cell cannot
      have touched the path yet - the first cell has not run - so a mismatch is
      a broken launch, not a cell's work;
    * no kernel did (a test, or a wrapper), so the path is created fresh exactly
      as it used to be: a pre-seeded symlink or hardlink loses its entry rather
      than receiving the write.

    In both modes the name is unlinked before this function returns. The
    registry is then a descriptor pair, which is the whole point: a name is the
    one thing a cell can replace and the one thing neither side needs.
    """
    expected = _kernel_identity()
    fd = -1
    try:
        if expected is None:
            _clear_entry(path)
            fd = os.open(
                path, os.O_RDWR | os.O_CREAT | os.O_EXCL | os.O_NOFOLLOW, 0o600
            )
        else:
            _kernel_registry(path, expected)
            fd = os.open(path, os.O_RDWR | os.O_NOFOLLOW)
        opened = os.fstat(fd)
        identity = (opened.st_dev, opened.st_ino)
        _opened_registry(path, identity, expected)
        try:
            Path(path).unlink()
        except OSError as failure:
            message = (
                f"cannot remove the process-group registry's name {path!r}: "
                f"{failure}; a name is a handle a cell could write through, so "
                "no command is started"
            )
            raise BashError(message) from failure
        groups = _Groups(path, fd, identity)
        fd = -1
    except BashError:
        raise
    except OSError as failure:
        message = (
            f"cannot create the process-group registry {path!r}: {failure}; a "
            "command whose group the host cannot be told about would outlive the "
            "kernel, so it is not started"
        )
        raise BashError(message) from failure
    else:
        return groups
    finally:
        if fd != -1:
            os.close(fd)


def _clear_entry(path: str) -> None:
    """Remove whatever a previous run left at the registry's path.

    A pre-seeded symlink or hardlink loses its entry rather than receiving the
    write, and an unlink removes the entry and never its target. The path is
    created fresh after this, so the identity recorded cannot be one the cell
    chose.
    """
    info = _entry(path)
    if info is None:
        return
    if stat.S_ISDIR(info.st_mode):
        Path(path).rmdir()
    else:
        Path(path).unlink()


def _kernel_registry(path: str, expected: tuple[int, int]) -> None:
    """Refuse a path that is not the inode the kernel created.

    The kernel creates the registry and holds its descriptor before this process
    starts, so the first cell has not run and a mismatch is a broken launch
    rather than a cell's work.
    """
    info = _entry(path)
    if (
        info is None
        or not stat.S_ISREG(info.st_mode)
        or (info.st_dev, info.st_ino) != expected
    ):
        message = (
            f"the process-group registry at {path!r} is not the file the "
            f"kernel created (expected {expected[0]}:{expected[1]}); a "
            "registry the host cannot read is a background command the "
            "host cannot end, so no command is started"
        )
        raise BashError(message)


def _opened_registry(
    path: str, identity: tuple[int, int], expected: tuple[int, int] | None
) -> None:
    """Refuse a descriptor whose inode is not the one the kernel named."""
    if expected is not None and identity != expected:
        message = (
            f"the process-group registry at {path!r} changed identity while "
            f"it was opened (expected {expected[0]}:{expected[1]}, opened "
            f"{identity[0]}:{identity[1]})"
        )
        raise BashError(message)


def close_registry() -> None:
    """Drop this interpreter's pinned group registry.

    The runtime's life is the process's, so ``serve`` never calls this: the
    descriptor closes when the process does. An in-process harness that runs
    several ``Runtime`` objects in one interpreter does, because a descriptor
    count there is a property of the process rather than of one runtime.
    """
    groups = _REGISTRY.groups
    _REGISTRY.groups = None
    if groups is not None:
        os.close(groups.fd)


def _groups_ensure(path: str) -> _Groups:
    """Return the pinned registry, created on first use."""
    groups = _REGISTRY.groups
    if groups is not None and groups.path != path:
        os.close(groups.fd)
        groups = None
    if groups is None:
        groups = _groups_create(path)
        _REGISTRY.groups = groups
    return groups


def _read_all(fd: int) -> bytes:
    """Every byte the descriptor holds, from the start."""
    chunks: list[bytes] = []
    os.lseek(fd, 0, os.SEEK_SET)
    while True:
        chunk = os.read(fd, 65536)
        if not chunk:
            return b"".join(chunks)
        chunks.append(chunk)


def _write_all(fd: int, data: bytes) -> None:
    """Replace the descriptor's content with ``data``."""
    os.lseek(fd, 0, os.SEEK_SET)
    written = 0
    while written < len(data):
        written += os.write(fd, data[written:])
    os.ftruncate(fd, len(data))


class CellWindow:
    """The window a cell's `bash()` calls run in.

    The runtime opens it around a cell, so `bash()` knows which cell's directory
    its output belongs to. Outside a cell there is no directory to write into and
    no frame that would name the result, so `bash()` refuses rather than
    guessing.
    """

    def __init__(self, stdout_path: str) -> None:
        """Name the cell's stdout file; its directories are taken when it opens."""
        self._path = stdout_path

    def __enter__(self) -> _Cell:
        """Open the cell: its directory, and the registry the kernel pinned."""
        cell = _Cell(self._path)
        # The registry is opened here, before the cell's first line, and the
        # kernel has already created the inode it will read at teardown. The
        # path is unlinked as soon as the descriptor is pinned: a cell that
        # never calls `bash()` still gets a registry the host can read, and no
        # cell ever gets a name for it. The cost is one file.
        with audit.expected("groups"):
            _groups_ensure(str(cell.root / GROUPS_FILE))
        _CURRENT.cell = cell
        return cell

    def __exit__(self, *_exc: object) -> None:
        """Close the cell, so a later `bash()` outside one is a typed refusal."""
        _CURRENT.cell = None


def bash(command: str, *, cwd: str | None = None) -> BashHandle:
    """Run ``command`` in the background and return its handle.

    The command's stdout and stderr are files under this cell's directory; the
    handle is the only thing that crosses back into the cell. ``cwd`` defaults to
    the runtime's own working directory, which is the session's workspace.

    Every argument is checked **before** any mark opens. ``command`` and ``cwd``
    are exact ``str`` and nothing else, because a subclass is cell code: its
    ``__repr__`` (which the error message would call), ``__eq__`` or
    ``__fspath__`` (which ``subprocess`` would call) would run inside
    ``expected("bash")`` and be recorded as the runtime's own event. Rejecting
    the subclass rather than coercing it is the point - ``str(command)`` is a
    call into the cell.

    ``subprocess`` is imported by :func:`_spawn` rather than at module scope
    because it is about ten milliseconds of the startup path, and the startup
    path ends at `ready`: a session that never shells out never pays for it.
    """
    # A previous cell can have replaced a slot descriptor on the class with
    # `type.__setattr__`; that write is allowed and inert for the closures, but
    # `object.__setattr__` needs the descriptor to build this handle. Repair is
    # before the spawn, so a broken class cannot leave a started process with no
    # handle.
    _restore_slots()
    cell = _CURRENT.cell
    if cell is None:
        message = "bash() runs inside a cell, and no cell is running"
        raise BashError(message)
    if type(command) is not str or not command:
        message = "bash() needs a command string"
        raise BashError(message)
    if cwd is not None and type(cwd) is not str:
        message = (
            f"bash() takes a cwd as a str, not {type(cwd).__name__}: pass the "
            "directory as a string literal"
        )
        raise BashError(message)

    directory = cell.next_directory()
    stdout_path = directory / "stdout.txt"
    stderr_path = directory / "stderr.txt"
    groups = str(cell.root / GROUPS_FILE)
    # The spawn and the two files it writes into are the *host's* work on the
    # cell's behalf, not the cell's own: `bash()` exists precisely because a cell
    # may not start a process, so the audit hook has to be told which of the two
    # a `subprocess.Popen` event is. The mark says so for the length of this
    # function, and the record keeps the reason it was given. It stays open
    # through registration and the failure cleanup, because the kill that cleans
    # up a command the host cannot be told about raises the same event a cell's
    # kill would.
    with audit.expected("bash"):
        process, stdout_id, stderr_id = _spawn(
            command, cwd, directory, stdout_path, stderr_path
        )
        # The record every exemption reads, built here - from the spawn, before
        # any handle exists - and immutable from this line on.
        pin = _Pin(
            pgid=process.pid,
            groups=groups,
            directory=str(directory),
            stdout=str(stdout_path),
            stderr=str(stderr_path),
            stdout_id=stdout_id,
            stderr_id=stderr_id,
        )
        try:
            _register(pin.pgid, pin.groups)
        except BashError:
            # The command is already running, and the host will never hear about
            # its group: end it here rather than leave a process the kernel's
            # teardown does not reach.
            try:
                process.kill()
                process.wait()
            except OSError:
                pass
            raise
    return _handle(process, pin)


def _spawn(
    command: str,
    cwd: str | None,
    directory: Path,
    stdout_path: Path,
    stderr_path: Path,
) -> tuple[_Process, tuple[int, int], tuple[int, int]]:
    """Start the command, with its output in two fresh and pinned files.

    The caller holds the `bash` mark, and `subprocess` is imported here so that
    the mark covers the import: the first `bash()` of a session is the first time
    this process reads that module, and the read is the runtime's work.
    """
    import subprocess  # noqa: PLC0415 - the mark must cover the import

    try:
        out_fd, err_fd = _prepare_outputs(directory, stdout_path, stderr_path)
        try:
            stdout_id = _identity(out_fd)
            stderr_id = _identity(err_fd)
            process = subprocess.Popen(  # noqa: S603 - the argv is the cell's command
                [BASH_PROGRAM, "-c", command],
                cwd=cwd,
                stdin=subprocess.DEVNULL,
                stdout=out_fd,
                stderr=err_fd,
                # Its own group, so `kill()` reaches what the command
                # started.
                process_group=0,
            )
        finally:
            try:
                os.close(err_fd)
            finally:
                os.close(out_fd)
    except OSError as failure:
        message = f"cannot start {command!r}: {failure}"
        raise BashError(message) from failure
    return process, stdout_id, stderr_id


def _prepare_outputs(
    directory: Path, stdout_path: Path, stderr_path: Path
) -> tuple[int, int]:
    """Create the command's directory and the two fresh files it writes into.

    The two files are opened `O_EXCL | O_NOFOLLOW`: a file this command did not
    create is a file a previous command could have pointed somewhere else, and
    the caller's mark would cover the open. The identity of what was created is
    read by :func:`_spawn`, before the handle exists, because a command can still
    replace the file afterwards and `tail()` has to notice.

    The *directory* may already exist: a cell's `out/<n>` is a session artifact
    and the next run of the same session reuses it, so the numbered bash
    directory from the previous run is still there. That is why `lstat` decides -
    a real directory is reused, a symlink is refused - and why each file is
    unlinked before it is created. An unlink removes the entry and never its
    target, so a previous run's symlink or hardlink at either path is gone
    before this spawn makes the inode the pin records.

    The caller owns the two descriptors and closes both, whatever happens to the
    spawn.
    """
    bash_dir = directory.parent
    for target in (bash_dir, directory):
        try:
            target.mkdir()
        except FileExistsError:
            if not stat.S_ISDIR(target.lstat().st_mode):
                where = str(target)
                message = f"the command's output directory {where!r} is not a directory"
                raise BashError(message) from None
    for target in (stdout_path, stderr_path):
        target.unlink(missing_ok=True)
    out_fd = os.open(
        stdout_path,
        os.O_WRONLY | os.O_CREAT | os.O_EXCL | os.O_NOFOLLOW,
        0o600,
    )
    try:
        err_fd = os.open(
            stderr_path,
            os.O_WRONLY | os.O_CREAT | os.O_EXCL | os.O_NOFOLLOW,
            0o600,
        )
    except OSError:
        os.close(out_fd)
        raise
    return out_fd, err_fd


class _Process(Protocol):
    """The four facts a handle reads from the command it started."""

    pid: int

    def poll(self) -> int | None: ...

    def wait(self) -> int: ...

    def kill(self) -> None: ...


def _handle(process: _Process, pin: _Pin) -> BashHandle:
    """Build a handle: nine names, each a copy or a closure over ``pin``.

    ``object.__new__`` rather than ``BashHandle(...)`` because the metaclass
    refuses the call, and that refusal is the finding this function answers: a
    class a cell can construct is a class a cell can construct *around anything*.
    This function is not bound where a cell can read it, and neither is
    :class:`_Pin`.
    """
    _restore_slots()
    slots: tuple[tuple[str, object], ...] = (
        ("pid", pin.pgid),
        ("pgid", pin.pgid),
        ("dir", pin.directory),
        ("stdout_path", pin.stdout),
        ("stderr_path", pin.stderr),
        ("poll", _poll(process, pin)),
        ("wait", _wait(process, pin)),
        ("tail", _tail(pin)),
        ("kill", _kill(process, pin)),
    )
    handle = object.__new__(BashHandle)
    # `object.__setattr__` because the class refuses a write, which is the point:
    # the only writer of a handle's slots is this function, and it runs before
    # the handle is bound anywhere a cell can read it.
    for name, value in slots:
        object.__setattr__(handle, name, value)
    return handle


def _poll(process: _Process, pin: _Pin) -> Callable[[], int | None]:
    """Build ``poll``: the captured process, and the group it belongs to."""

    def poll() -> int | None:
        """``None`` while the command runs, else its exit code.

        A negative code means a signal ended it, which is how a caller tells a
        command that failed from one that was killed. The process object is the
        one captured with the handle: there is no ``_process`` attribute to
        replace, so the answer is always about the command this handle started.
        """
        code = process.poll()
        if code is not None:
            _unregister(pin.pgid, pin.groups)
        return code

    return poll


def _wait(process: _Process, pin: _Pin) -> Callable[[], int]:
    """Build ``wait``: block on the captured process, then drop its group."""

    def wait() -> int:
        """Block until the command ends and return its exit code.

        The bound is the cell's own deadline: the kernel stops waiting for the
        cell, and a command that never ends is a command the session meant to
        kill. There is no timeout here because a timeout would be a second
        deadline disagreeing with the first.
        """
        code = process.wait()
        _unregister(pin.pgid, pin.groups)
        return code

    return wait


def _tail(pin: _Pin) -> Callable[..., str]:
    """Build ``tail``: the two files the captured pin names, and no other."""

    def tail(cap: int = TAIL_CAP_BYTES, stream: str = "stdout") -> str:
        """Return the last ``cap`` bytes of the command's output, as text.

        The read is bounded before it happens, and a tail that begins
        mid-character drops the continuation bytes, so the answer is text rather
        than a replacement character. The whole file is at ``h.stdout_path`` /
        ``h.stderr_path`` for a caller that wants more.

        The path comes from ``pin``, never from the handle: a cell that wrote
        ``h.stdout_path = '/etc/hostname'`` - or reached past ``__setattr__`` with
        ``object.__setattr__`` - changes a slot this function does not read.

        ``cap`` and ``stream`` are checked and converted **before** the mark
        opens. ``int(cap)`` used to run inside ``expected("bash.tail")``, so a
        cell-defined ``__int__`` did whatever it liked under the runtime's name;
        an exact ``int`` is the only thing accepted now, and ``type(cap) is int``
        refuses ``bool`` and a subclass alike.

        The file is opened ``O_NOFOLLOW`` and its ``(st_dev, st_ino)`` compared
        with the pair captured at the spawn. ``pin.stdout`` is a *path*, and a
        command the cell started can delete the file and put a symlink - or a
        different inode - where the path used to be; what the handle may read is
        the inode its command opened, and anything else is a refusal rather than
        a read under the mark.
        """
        limit = _tail_cap(cap)
        path, identity = _stream(pin, stream)
        with audit.expected("bash.tail"):
            try:
                handle = os.open(path, os.O_RDONLY | os.O_NOFOLLOW)
            except OSError:
                return ""
            try:
                info = os.fstat(handle)
                if (info.st_dev, info.st_ino) != identity:
                    message = (
                        f"the output file at {path!r} is not the one this command "
                        "opened: a file replaced after the spawn is not this "
                        "handle's to read; `bash()` the command again if you "
                        "need a new output file"
                    )
                    raise BashError(message)
                size = info.st_size
                start = max(0, size - limit)
                data = os.pread(handle, limit, start)
            finally:
                os.close(handle)
        start = 0
        while (
            start < len(data)
            and (data[start] & _UTF8_CONTINUATION_MASK) == _UTF8_CONTINUATION_BITS
        ):
            start += 1
        return data[start:].decode("utf-8", "replace")

    return tail


def _kill(process: _Process, pin: _Pin) -> Callable[[], bool]:
    """Build ``kill``: one group signal, and the captured process to reap."""

    def kill() -> bool:
        """Kill the whole group: the command and everything it started.

        ``True`` when a signal was sent, ``False`` when the group was already
        gone - which is not an error, because a command that finished on its own
        is exactly what a caller hoped for. ``SIGKILL`` rather than ``SIGTERM``:
        a command that wanted a graceful end could have been asked with
        ``bash("... ")`` and its own signal, and a cancellation that can be
        ignored is not a cancellation.

        The group is ``pin.pgid``: the value ``process_group=0`` gave the command
        at the spawn, captured before this handle existed. There is no
        comparison with ``process.pid`` any more and none is needed - a
        comparison between two fields is only a root of trust when the cell owns
        neither, and here the cell owns nothing: the process object is a closure
        variable, the group is a tuple field, and a write to either is a refusal
        rather than a change.
        """
        try:
            # `os.killpg` raises an audit event, and the hook watches it because a
            # cell that could signal a group could end the kernel's own. This one
            # is the runtime acting on the handle the cell was given, which is
            # what `expected` says - the same claim `bash()` makes for the spawn.
            with audit.expected("bash"):
                os.killpg(pin.pgid, signal.SIGKILL)
        except ProcessLookupError:
            process.poll()
            _unregister(pin.pgid, pin.groups)
            return False
        except PermissionError as failure:
            message = f"cannot kill group {pin.pgid}: {failure}"
            raise BashError(message) from failure
        process.wait()
        _unregister(pin.pgid, pin.groups)
        return True

    return kill


def _identity(fd: int) -> tuple[int, int]:
    """Return the inode an open descriptor names, as ``(st_dev, st_ino)``.

    Recorded at the spawn and compared by ``tail()``: a path can be made to name
    another file, an open descriptor cannot. The pair travels in the pin because
    it is a fact about the spawn, and a fact a cell can write is not one.
    """
    info = os.fstat(fd)
    return (info.st_dev, info.st_ino)


def _tail_cap(cap: object) -> int:
    """``cap`` as an exact non-negative ``int``, before any mark opens.

    ``int(cap)`` was the round-five door: a cell-defined ``__int__`` ran while
    ``expected("bash.tail")`` was active, so it was recorded as the runtime's own
    work. An exact ``int`` is accepted and a subclass is not - ``bool`` is the
    small reminder that ``isinstance`` would have let one through.
    """
    if type(cap) is not int:
        message = (
            f"tail() takes a cap as an int, not {type(cap).__name__}: pass the "
            "number of bytes you want"
        )
        raise BashError(message)
    return max(0, cap)


def _stream(pin: _Pin, stream: object) -> tuple[str, tuple[int, int]]:
    """Return the file and the inode one ``tail()`` stream names, from the record.

    The check on ``stream`` is here rather than inside ``tail()`` for the same
    reason ``cap``'s is: the comparison must not run cell code, and a ``str``
    subclass can override ``__eq__``. Exact ``str`` and the two literals only.
    """
    if type(stream) is not str:
        message = f"tail() reads 'stdout' or 'stderr', not {type(stream).__name__}"
        raise BashError(message)
    if stream == "stdout":
        return pin.stdout, pin.stdout_id
    if stream == "stderr":
        return pin.stderr, pin.stderr_id
    message = f"tail() reads 'stdout' or 'stderr', not {stream!r}"
    raise BashError(message)


def _register(pgid: int, path: str) -> None:
    """Add ``pgid`` to the live-group file, through the pinned descriptor.

    The old version opened the path with ``open(path, "a")`` and ignored every
    ``OSError``: a cell that made ``out/groups.txt`` a symlink had its victim
    appended to under a recorded, allowed ``expected("groups")``, and one that
    made it a directory or a loop made the append fail and the group disappear.
    There is no path open here and no silent drop: the write goes to the inode
    the kernel created and this runtime opened at the first cell, whose name was
    unlinked then. The cell has no handle to it at all.
    """
    try:
        with audit.expected("groups"):
            groups = _groups_ensure(path)
            os.lseek(groups.fd, 0, os.SEEK_END)
            os.write(groups.fd, f"{pgid}\n".encode("ascii"))
    except OSError as failure:
        message = (
            f"cannot record process group {pgid} in {path!r}: {failure}; a "
            "command whose group the host cannot be told about would outlive "
            "the kernel, so it is not started"
        )
        raise BashError(message) from failure


def _unregister(pgid: int, path: str) -> None:
    """Remove ``pgid`` from the live-group file, through the same descriptor."""
    try:
        with audit.expected("groups"):
            groups = _groups_ensure(path)
            lines = _read_all(groups.fd).decode("ascii", "replace").split()
            if str(pgid) not in lines:
                return
            kept = "".join(f"{line}\n" for line in lines if line != str(pgid))
            _write_all(groups.fd, kept.encode("ascii"))
    except OSError as failure:
        message = f"cannot update the process-group registry {path!r}: {failure}"
        raise BashError(message) from failure
