"""The namespace's frame check and its caller-contract refusal, watched firing.

Two behaviours landed in R2.30f without a test, and both are refusals: the class
this board keeps finding untested, because a guard nothing asks to refuse is a
guard nobody has watched fire.

* **The frame check is a containment question, not a prefix question.**
  ``format_traceback`` drops the runtime's own frames so a model reads the line
  in the cell instead of the two frames of this package above it. It asks
  whether a frame's file is *inside* the package directory, and the first
  spelling was ``os.path.abspath(f).startswith(dir)``, which is also true for a
  **sibling** directory whose name begins with the package's:
  ``.../automata_runtime_extra/planted.py`` was stripped as if it were the runtime's
  own. The check is ``Path(f).resolve().is_relative_to(dir)`` now, and
  ``test_a_sibling_directory_is_not_a_runtime_frame`` builds exactly the sibling
  the old shape swallowed. The old line, restored, reds that test and only that
  test - which is the point: the positive case passes under both spellings, so
  it can never be the one that proves the fix.

  The package directory is a fixture rather than the real ``python/automata_runtime``
  because the case needs a sibling *of* it, and the repository's own directory
  has no writable neighbour a test may create. The frames are the interpreter's
  own code objects with only ``co_filename`` renamed, raised for real, so what
  the check walks is a frame the interpreter built rather than a string the test
  formatted. ``_named`` says why it is not ``exec``: the tree's audit hook
  refuses an ``exec`` from a path outside the skill roots, which is the kind of
  order-dependent red this suite has already been bitten by.

* **``UnpinnedDirectoryError`` is the caller contract, and its sentence is the
  contract.** ``write_result`` runs inside ``_done`` and ``Redirect.close`` runs
  after ``_done`` returns, so no path through ``Runtime`` reaches the raise
  today: it fires for a caller that asks a ``Redirect`` for its directory once
  the redirect has been unwound, which is a bug in that caller. The item offered
  two ways to record that - a docstring saying it is unreachable, or a test that
  drives the access - and this is the second, because a refusal that has been
  watched is worth more than a sentence claiming it cannot happen.

No test here asserts merely that an error was raised. ``UnpinnedDirectoryError``
carries no separate code field: its class is the code and its one sentence is
the message, so both are compared exactly - a renamed or re-worded refusal would
otherwise pass - and each negative is paired with the access that must *not*
refuse.
"""

from __future__ import annotations

import os
import stat
from pathlib import Path
from types import FunctionType
from typing import TYPE_CHECKING

import pytest
from automata_runtime import namespace
from automata_runtime.namespace import Redirect, UnpinnedDirectoryError

if TYPE_CHECKING:
    from collections.abc import Callable
    from types import CodeType

#: The whole of what ``UnpinnedDirectoryError`` says, character for character.
UNPINNED = "the cell directory is not pinned"


def _raise_probe() -> None:
    """Raise the exception the traceback under test is about."""
    raise ValueError("probe")


def _call(inner: Callable[[], None]) -> None:
    """Call ``inner``, so the traceback has a frame above the raising one."""
    inner()


def _named(filename: str, code: CodeType) -> FunctionType:
    """Build the function ``code`` describes, its frame reported as ``filename``.

    The code object is the interpreter's own - compiled from this file - and only
    ``co_filename`` is replaced, which is the one field ``format_traceback``
    reads. Calling it is not an ``exec``: the tree installs an audit hook
    (:func:`automata_runtime.skill_paths._audit`) that refuses an ``exec`` whose code
    object names a file outside the skill roots, so a helper built with
    ``exec(compile(source, path, ...))`` runs alone and is refused in the full
    suite. The frames here are real frames of a real raise either way.
    """
    return FunctionType(code.replace(co_filename=filename), globals())


def _raised_at(frame: str, caller: str | None = None) -> ValueError:
    """Build a ``ValueError`` whose traceback starts at a frame named ``frame``.

    The raise happens in a real frame, so the traceback entries carry the
    interpreter's ``lasti`` and line numbers rather than a test's guesses. The
    entry for *this* call is dropped, so what ``format_traceback`` walks is the
    shape a cell's raise has: ``caller`` leads when it is given - the runtime's
    own frames do, and the cell's follows - and ``frame`` is the raise.
    """
    inner = _named(frame, _raise_probe.__code__)
    try:
        if caller is None:
            inner()
        else:
            _named(caller, _call.__code__)(inner)
    except ValueError as error:
        tb = error.__traceback__
        assert tb is not None
        inner_tb = tb.tb_next
        assert inner_tb is not None, "the raising frame is missing from the traceback"
        error.__traceback__ = inner_tb
        return error
    raise AssertionError("the probe did not raise")


def _formatted(
    monkeypatch: pytest.MonkeyPatch,
    package: Path,
    frame: str,
    caller: str | None = None,
) -> str:
    """``format_traceback``'s text, with ``package`` as the runtime's directory."""
    monkeypatch.setattr(namespace, "_PACKAGE_DIR", package)
    return namespace.format_traceback(_raised_at(frame, caller))


def test_the_runtime_frames_above_the_cell_are_stripped(
    monkeypatch: pytest.MonkeyPatch, tmp_path: Path
) -> None:
    """The frames inside the package are dropped and the cell's is kept.

    The positive control the sibling case needs: a check that refused everything
    would pass the sibling test and delete the traceback. The runtime frame leads
    and the cell's follows, which is the shape a cell's raise has, and the text
    opens at the cell - not with ``Traceback (most recent call last):`` and two
    frames of ``namespace.py`` that say nothing about the cell.
    """
    root = tmp_path.resolve()
    package = root / "automata_runtime"
    package.mkdir()
    runtime_frame = str(package / "namespace.py")
    cell_frame = str(root / "out" / "1" / "cell.py")
    text = _formatted(monkeypatch, package, cell_frame, runtime_frame)
    assert f'File "{runtime_frame}"' not in text, text
    assert f'File "{cell_frame}"' in text, text
    assert text.startswith("Traceback (most recent call last):"), text
    assert text.endswith("ValueError: probe\n"), text


def test_a_sibling_directory_is_not_a_runtime_frame(
    monkeypatch: pytest.MonkeyPatch, tmp_path: Path
) -> None:
    """A directory whose name prefixes the package's is not inside it.

    This is the semantic fix R2.30f made and nobody exercised. ``automata_runtime_extra``
    is a sibling of ``automata_runtime``: a path inside it does **not** begin with the
    package directory plus a separator, but it does begin with the package
    directory's name, which is all ``abspath().startswith()`` asked. Restoring
    that line reds this test - the frame is dropped and the traceback is left with
    the exception line alone - while the positive case above stays green, so this
    is the only test that tells the two spellings apart.
    """
    root = tmp_path.resolve()
    package = root / "automata_runtime"
    package.mkdir()
    sibling = root / "automata_runtime_extra"
    sibling.mkdir()
    frame = str(sibling / "planted.py")
    # The case, stated as the old check saw it: a prefix, and not a child.
    assert frame.startswith(str(package)), frame
    assert not Path(frame).resolve().is_relative_to(package), frame
    text = _formatted(monkeypatch, package, frame)
    assert f'File "{frame}"' in text, text
    assert text.endswith("ValueError: probe\n"), text


def test_a_directory_dropped_by_close_is_refused_by_its_sentence(
    runtime_root: Path,
) -> None:
    """The after-close access is refused, by type and by sentence.

    ``write_result`` runs inside ``_done`` and ``close`` runs after ``_done``
    returns, so today nothing in ``Runtime`` reaches this raise: it is the guard
    for a caller that asks for the pinned directory once the redirect is over.
    The test is that caller. The pinned half is asserted first - a directory
    descriptor that is a real directory, a result written through it - because a
    guard that refused every access would otherwise pass the refusal alone.
    """
    directory = runtime_root / "out" / "1"
    directory.mkdir(parents=True)
    stdout_path = directory / "stdout.txt"
    stderr_path = directory / "stderr.txt"
    stdout_path.write_bytes(b"")
    stderr_path.write_bytes(b"")

    redirect = Redirect(str(stdout_path), str(stderr_path))
    with redirect:
        pinned = redirect.directory_fd
        assert stat.S_ISDIR(os.fstat(pinned).st_mode), pinned
        written = redirect.write_result("pinned\n")
        assert Path(written) == directory / "result.txt", written
        assert Path(written).read_text(encoding="utf-8") == "pinned\n"
    # `__exit__` closed the directory, because this redirect was not asked to
    # keep it - which is the state a caller that races `close` is left in.
    assert redirect._directory is None

    with pytest.raises(UnpinnedDirectoryError) as raised:
        _ = redirect.directory_fd
    assert type(raised.value) is UnpinnedDirectoryError
    assert str(raised.value) == UNPINNED
    # Still a `RuntimeError`, which is what this raise has always been: a caller
    # that caught the old type keeps catching it.
    assert isinstance(raised.value, RuntimeError)

    with pytest.raises(UnpinnedDirectoryError) as late:
        redirect.write_result("late\n")
    assert type(late.value) is UnpinnedDirectoryError
    assert str(late.value) == UNPINNED
    assert sorted(path.name for path in directory.iterdir()) == [
        "result.txt",
        "stderr.txt",
        "stdout.txt",
    ]
