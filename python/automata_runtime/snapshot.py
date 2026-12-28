"""Snapshot and restore: a namespace that outlives its process.

The container is a small, versioned one of this package's own, and the values
inside it are serialized by `dill` when it is installed and by the standard
library's `pickle` when it is not. Three rules follow from that, and they are the
whole of the design.

* **One binding is serialized at a time.** A namespace is a bag of unrelated
  objects; one object that cannot be pickled must not cost the other ninety-nine.
  A binding that fails is left out of the payload and *named* in the report with a
  closed-set reason, because a snapshot that silently drops a name makes a restore
  that silently loses it, and the model finds out one cell later with a
  ``NameError`` that says nothing about the snapshot.
* **The backend is recorded in the file.** A snapshot written by a runtime with
  `dill` cannot be read by one without it, and the frame says which one it was
  rather than failing with an import error from inside a deserializer.
* **A restore replaces, it does not merge.** The names that come back are the
  names the snapshot held. Merging would make the result depend on which cells ran
  between the snapshot and the restore, which is the one thing a restore exists
  to remove.

# The file is an object, not a name

The host names the file and the cell can pre-create the name, so both directions
treat it as an object. The write removes the entry, creates a fresh inode
`O_EXCL | O_NOFOLLOW`, writes through that descriptor and then checks the name
still resolves to it; its report carries the inode's `(device, inode)`. The read
opens `O_NOFOLLOW`, refuses anything that is not one regular file with one name,
and compares the opened descriptor's pair with the one the restore request
carries before reading a byte. A symlink, a hardlink and a FIFO at the name are
each refused or replaced rather than followed, and a regular file renamed over
the name between the two requests is a refusal rather than a namespace.

The pair is the host's to keep: `Kernel::snapshot` records what the reply
reported and `Kernel::restore` sends it back, so the runtime never has to guess
what the name should mean. A host that did not record an identity has nothing to
send, and the restore is refused before this module opens anything; restoring a
snapshot across sessions needs the identity recorded somewhere durable, which is
a separate feature.

What a snapshot does **not** preserve, and the report does not pretend
otherwise. A value whose identity is a live operating-system resource is either
refused by the serializer (a socket, a generator: it lands in ``omitted`` with
``unpicklable``) or comes back as a *different* object that is not the original (a
lock comes back unlocked; an open file comes back opened again). Neither is a
process clone. The interpreter's own state is not captured either: the working
directory, the import table and a module's side effects are process state, and a
restored process keeps its own. A module binding travels *by reference*, so a
restored ``math`` is the new process's ``math``, not the old one's.
"""

from __future__ import annotations

import importlib.util
import os
import pickle
import stat
from collections.abc import Callable
from contextlib import suppress
from functools import partial
from pathlib import Path
from typing import TYPE_CHECKING, cast

from automata_runtime import wire
from automata_runtime.namespace import is_carried

if TYPE_CHECKING:
    from types import ModuleType

#: One binding's serializer, and one binding's loader. The two backends agree
#: on these two shapes; what differs is what they can carry.
_Dumps = Callable[[object], bytes]
_Loads = Callable[[bytes], object]

#: The first bytes of every snapshot, so a file that is not one is refused as a
#: format error rather than read as a corrupt one.
MAGIC = b"automata-namespace-1\n"

#: The container's own version, written into the header.
FORMAT = "automata-namespace-1"

#: The protocol's closed-set failure kinds. One spelling each, because the kind
#: travels in the frame and a host switches on it: a second spelling of
#: `unwritable` is a kind the host does not know.
KIND_BACKEND = "backend"
KIND_FORMAT = "format"
KIND_INTERNAL = "internal"
KIND_UNREADABLE = "unreadable"
KIND_UNWRITABLE = "unwritable"


class SnapshotFailureError(Exception):
    """The operation failed, with the protocol's closed-set kind."""

    def __init__(self, kind: str, message: str) -> None:
        """Carry the closed-set kind and the sentence the frame reports."""
        super().__init__(message)
        self.kind = kind
        self.message = message


def _serializer(backend: str | None = None) -> tuple[str, _Dumps, _Loads]:
    """Pick one value serializer: ``dill`` when installed, else ``pickle``.

    ``backend`` forces one, which a restore uses to read a file with the
    serializer that wrote it rather than with whatever this process happens to
    prefer today.
    """
    if backend in (None, "dill"):
        try:
            import dill  # noqa: PLC0415 - optional, and only a snapshot needs it
        except ImportError:
            if backend == "dill":
                message = "this snapshot was written with dill, which is not installed"
                raise SnapshotFailureError(KIND_BACKEND, message) from None
        else:
            return "dill", _dill_dumps(dill), cast("_Loads", dill.loads)
    if backend not in (None, "pickle"):
        raise SnapshotFailureError(KIND_FORMAT, f"unknown snapshot backend {backend!r}")
    return "pickle", cast("_Dumps", pickle.dumps), cast("_Loads", pickle.loads)


def backend_name() -> str:
    """Which serializer this runtime would use, without importing it.

    A failed snapshot still has to name a backend in its frame, and naming one it
    would not have used would be a small lie in a report whose whole job is to be
    exact. ``find_spec`` answers the question without paying the import.
    """
    try:
        found = importlib.util.find_spec("dill")
    except ImportError, ValueError:
        found = None
    return "dill" if found is not None else "pickle"


def _dill_dumps(dill: ModuleType) -> _Dumps:
    """``dill.dumps`` with recursion on, so a closure travels with its cells."""
    return cast("_Dumps", partial(dill.dumps, recurse=True))


def _snapshot_identity(info: os.stat_result, path: str, kind: str) -> tuple[int, int]:
    """Read the ``(st_dev, st_ino)`` of the file a snapshot operation opened.

    A snapshot is one regular file with one name. Anything else was left at the
    host's name by a cell: a FIFO is not a file, and an inode with a second name
    is an inode the cell can write between this operation and the host's read.
    The identity is returned rather than assumed, so the write can compare it
    with what the name means when it is done.
    """
    if not stat.S_ISREG(info.st_mode):
        raise SnapshotFailureError(
            kind,
            f"{path} is not a snapshot this runtime wrote: it is not a regular "
            "file, and a FIFO or a directory is a name that cannot hold one",
        )
    if info.st_nlink != 1:
        raise SnapshotFailureError(
            kind,
            f"{path} is not a snapshot this runtime wrote: it has "
            f"{info.st_nlink} names, and a second name is a second writer",
        )
    return (info.st_dev, info.st_ino)


def _names_the_pinned(path: str, identity: tuple[int, int]) -> bool:
    """Whether ``path`` still names ``identity``'s inode, and only that name."""
    try:
        info = os.lstat(path)
    except OSError:
        return False
    return (
        stat.S_ISREG(info.st_mode)
        and (info.st_dev, info.st_ino) == identity
        and info.st_nlink == 1
    )


def _parse_identity(identity: str, path: str) -> tuple[int, int]:
    """``device:inode`` as a pair, refusing a restore that names no file."""
    try:
        device, inode = identity.split(":", 1)
        return (int(device), int(inode))
    except AttributeError, TypeError, ValueError:
        message = (
            f"{path}: the restore identity {identity!r} is not `device:inode`, so "
            "this runtime cannot prove which file the name means"
        )
        raise SnapshotFailureError(KIND_UNREADABLE, message) from None


def write(
    namespace: dict[str, object],
    path: str,
    skills: tuple[str, ...] = (),
) -> dict[str, object]:
    """Write ``namespace`` to ``path`` and return the report's fields.

    The report is the payload of the frame, minus the id and the duration: this
    function knows what travelled and what did not, and the caller adds the
    request's identity. ``skills`` is the bound skill set the process was
    started with; it is written into the header so a restore in another process
    can name a skill that disappeared.
    """
    skill_names = sorted(set(skills))
    backend, dumps, _loads = _serializer()
    payload, bindings, omitted = _payload(namespace, dumps)
    header = {
        "format": FORMAT,
        "backend": backend,
        "bindings": payload,
        "skills": skill_names,
    }
    data = MAGIC + pickle.dumps(header, protocol=4)
    identity = _write_pinned(path, data)
    return {
        "status": "ok",
        "path": path,
        "bytes": len(data),
        "backend": backend,
        "bindings": bindings,
        "omitted": omitted,
        "skills": skill_names,
        "missing_skills": [],
        # The identity the host records and sends back on the restore. It is
        # taken from the descriptor this call created, so it is a fact about the
        # file rather than about the name the frame spells.
        "identity": f"{identity[0]}:{identity[1]}",
    }


def _payload(
    namespace: dict[str, object], dumps: _Dumps
) -> tuple[dict[str, bytes], list[str], list[dict[str, str]]]:
    """Serialize the model's bindings one at a time, naming the ones that fail.

    Returns the bytes to carry, the names that travelled in `sorted` order, and
    the names a serializer refused with the closed-set reason.
    """
    payload: dict[str, bytes] = {}
    bindings: list[str] = []
    omitted: list[dict[str, str]] = []
    for name in sorted(namespace):
        if type(name) is not str:
            # The report's `bindings` list and the header's payload keys are
            # names the protocol reads as strings; a key that is not one cannot
            # be reported or restored, and a picklable one would reach
            # `json.dumps` and close the stream. Refuse the snapshot by name
            # rather than carrying a value the frame cannot describe.
            message = (
                "the namespace holds a key that is not a string; "
                "a snapshot carries names"
            )
            raise SnapshotFailureError(KIND_INTERNAL, message)
        if not is_carried(name):
            continue
        try:
            blob = dumps(namespace[name])
        except BaseException:  # noqa: BLE001 - a cell's reduce may raise anything
            # A value a cell wrote can raise anything from `__reduce__`,
            # including a `BaseException`. One binding must not cost the
            # snapshot, and it must not end the runtime; it is named as
            # unpicklable like any other value no serializer carries.
            omitted.append({"name": name, "reason": "unpicklable"})
            continue
        payload[name] = blob
        bindings.append(name)
    return payload, bindings, omitted


def _write_pinned(path: str, data: bytes) -> tuple[int, int]:
    """Create `path` fresh, write `data` through it, and return its identity."""
    # The host names the file and the cell can pre-create that name: the
    # directory a snapshot is written to is in the workspace, and the cell's own
    # `bash()` writes there. A plain `open(path, "wb")` therefore followed a
    # symlink into its target, truncated the inode behind a hardlink, and waited
    # on a FIFO for a reader that was not the host. The entry is removed first -
    # an unlink drops the name and never its target, so a plant loses its only
    # claim on the file - and the new inode is created `O_EXCL | O_NOFOLLOW`.
    # Every byte goes through the descriptor that was created, and the name is
    # checked against its identity afterwards because the host will read the
    # name, not this descriptor.
    try:
        with suppress(FileNotFoundError):
            # An unlink drops the name and never its target, so a plant loses
            # its only claim on the file.
            Path(path).unlink()
        descriptor = os.open(
            path, os.O_WRONLY | os.O_CREAT | os.O_EXCL | os.O_NOFOLLOW, 0o600
        )
    except OSError as error:
        message = f"cannot write {path}: {error}"
        raise SnapshotFailureError(KIND_UNWRITABLE, message) from error
    try:
        identity = _snapshot_identity(os.fstat(descriptor), path, KIND_UNWRITABLE)
        with os.fdopen(descriptor, "wb") as handle:
            descriptor = -1
            handle.write(data)
    except OSError as error:
        message = f"cannot write {path}: {error}"
        raise SnapshotFailureError(KIND_UNWRITABLE, message) from error
    finally:
        if descriptor != -1:
            os.close(descriptor)
    if not _names_the_pinned(path, identity):
        message = (
            f"cannot write {path}: the name was replaced while the snapshot was "
            "written, so the host would read a file this runtime did not write"
        )
        raise SnapshotFailureError(KIND_UNWRITABLE, message)
    return identity


def read(
    namespace: dict[str, object],
    path: str,
    current_skills: tuple[str, ...] = (),
    *,
    identity: str,
) -> dict[str, object]:
    """Read ``path`` into ``namespace``, replacing its bindings.

    Returns the report's fields, with the names that were installed and the names
    that could not be, each with its reason. A name that fails to load is left out
    and named; the rest of the namespace is still installed, because half a
    namespace the model can see is better than none it cannot.

    The snapshot's skill names are compared with ``current_skills``. A name the
    snapshot carried and this process was not started with is reported in
    ``missing_skills``: the skill disappeared between the two runs, and a restore
    that said nothing would leave the model to discover it as a ``NameError``.

    ``identity`` is the ``device:inode`` the host recorded when it wrote the
    snapshot, and it is required. The snapshot and the restore are two requests,
    and the directory between them is one the cell's own `bash()` writes: a cell
    can rename a regular file it wrote over the path, and every check on the name
    passes because the name is a regular file with one name. The descriptor's
    identity is the only thing the two requests share, so it is compared before a
    byte is read, and a mismatch is a refusal rather than another namespace.
    """
    expected = _parse_identity(identity, path)
    data, opened = _read_pinned(path, expected)
    backend, payload, skills = _header(data, path)
    missing_skills = sorted(set(skills) - set(current_skills))
    _backend, _dumps, loads = _serializer(backend)
    restored, omitted = _load_bindings(payload, loads)

    for name in [name for name in namespace if is_carried(name)]:
        del namespace[name]
    namespace.update(restored)
    return {
        "status": "ok",
        "path": path,
        "bytes": len(data),
        "backend": backend,
        "bindings": sorted(restored),
        "omitted": omitted,
        "skills": sorted(set(skills)),
        "missing_skills": missing_skills,
        # The pair the descriptor reported and the request named; the frame
        # repeats it so the host can see which file the namespace came from.
        "identity": f"{opened[0]}:{opened[1]}",
    }


def _read_pinned(path: str, expected: tuple[int, int]) -> tuple[bytes, tuple[int, int]]:
    """Read the one file the restore named, and report the identity it opened."""
    try:
        descriptor = os.open(path, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK)
    except OSError as error:
        message = f"cannot read {path}: {error}"
        raise SnapshotFailureError(KIND_UNREADABLE, message) from error
    try:
        opened = _snapshot_identity(os.fstat(descriptor), path, KIND_UNREADABLE)
        if opened != expected:
            message = (
                f"{path} is not the file the snapshot reported: the name now "
                f"means {opened[0]}:{opened[1]} and the restore names "
                f"{expected[0]}:{expected[1]}; a file renamed over the snapshot "
                "is not the snapshot"
            )
            raise SnapshotFailureError(KIND_UNREADABLE, message)
        with os.fdopen(descriptor, "rb") as handle:
            descriptor = -1
            return handle.read(), opened
    except OSError as error:
        message = f"cannot read {path}: {error}"
        raise SnapshotFailureError(KIND_UNREADABLE, message) from error
    finally:
        if descriptor != -1:
            os.close(descriptor)


def _header(data: bytes, path: str) -> tuple[str, dict[str, object], list[str]]:
    """Parse the container's own header, refusing a file that is not one."""
    if not data.startswith(MAGIC):
        message = f"{path} is not an automata namespace snapshot"
        raise SnapshotFailureError(KIND_FORMAT, message)
    try:
        # The identity check above pins the inode this runtime created; it does
        # not pin the bytes, and no digest is compared. A file rewritten between
        # the two requests reaches this `loads`. The cell runs in this process
        # and its `bash()` writes the snapshot directory, so a load the cell
        # arranged grants it nothing its own code could not already do.
        header = pickle.loads(data[len(MAGIC) :])  # noqa: S301 - see above
    except BaseException as error:
        message = f"{path} has an unreadable header: {wire.describe(error)}"
        raise SnapshotFailureError(KIND_FORMAT, message) from error
    if not isinstance(header, dict) or header.get("format") != FORMAT:
        message = f"{path} is a snapshot of another format"
        raise SnapshotFailureError(KIND_FORMAT, message)
    backend = header.get("backend")
    if not isinstance(backend, str):
        message = f"{path} names no backend"
        raise SnapshotFailureError(KIND_FORMAT, message)
    payload = header.get("bindings")
    if not isinstance(payload, dict):
        message = f"{path} holds no bindings"
        raise SnapshotFailureError(KIND_FORMAT, message)
    skills = header.get("skills", [])
    if not isinstance(skills, list) or not all(
        isinstance(name, str) for name in skills
    ):
        message = f"{path} holds a malformed skill list"
        raise SnapshotFailureError(KIND_FORMAT, message)
    # The checks above are the guard; the casts are for the checker, which
    # cannot see that `all(isinstance(name, str) ...)` types a list it never
    # rebuilt.
    return (
        backend,
        cast("dict[str, object]", payload),
        cast("list[str]", skills),
    )


def _load_bindings(
    payload: dict[str, object], loads: _Loads
) -> tuple[dict[str, object], list[dict[str, str]]]:
    """Load every carried binding, naming the ones this process cannot."""
    restored: dict[str, object] = {}
    omitted: list[dict[str, str]] = []
    for name in sorted(payload):
        if not is_carried(name):
            continue
        # The header is arbitrary bytes until a loader has read it; a binding
        # that is not the bytes the header claims fails in `loads` and is named.
        blob = cast("bytes", payload[name])
        try:
            restored[name] = loads(blob)
        except ModuleNotFoundError:
            omitted.append({"name": name, "reason": "module_missing"})
        except BaseException:  # noqa: BLE001 - a hostile setstate names one
            # Same rule as a write: a hostile `__setstate__` names one failed
            # binding instead of ending the restore or the runtime.
            omitted.append({"name": name, "reason": "load_failed"})
    return restored, omitted
