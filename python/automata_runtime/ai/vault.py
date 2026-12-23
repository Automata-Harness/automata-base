"""The vault annotation tools: the Python names the REPL exposes.

The Rust implementation is ``automata_vault::tools`` over the disk store
(``automata_vault::store::DiskStore``), declared by the daemon as the ``vault``
namespace. Every function here is one call to that capability through the
bridge, with the same name and the same parameters. ``ai.vault.<name>`` also
reaches the capability through the dynamic namespace; this module is the typed,
documented form for a caller that imports it, and the suite runs it through the
real runtime so a name or an argument that drifts is caught.

The contract, which the Rust surface enforces and this one must not weaken:

* **A write carries the content hash the caller read.** ``note_read`` returns
  the hash, and every write takes it as ``hash``. The store compares it at the
  moment of the write; a mismatch raises with ``STALE_STATE`` and carries three
  facts: the hash the caller expected, the note as it is now, and the draft the
  caller was about to write. Nothing is dropped, so a collision costs a re-read
  and never the work. A create has no prior note; its precondition is absence,
  and a note that appeared first is the same stale refusal.

* **There is no write without a precondition.** No function here has a "force"
  argument, a missing ``hash`` default, or a path that skips the check. A caller
  that does not have the hash calls ``note_read`` first.

* **A write goes through the permission broker as ``vault.write``.** The
  authority is checked before the tool reads or computes anything, and a move
  checks both paths because both change. A refusal is the broker's typed
  decision, never a downgrade to an allow.

* **A section update touches only its section.** It keeps every byte outside the
  target section: frontmatter order, comments, trailing spaces, CRLF endings and
  a missing final newline all survive. A section whose anchor names no heading
  is a typed ``path.not_found`` refusal, not an append at the end.

* **A frontmatter update merges keys.** It replaces the value of a key that
  exists, appends a key that does not, and keeps every other key, comment and
  blank line. It never replaces or re-renders the block.

* **The agent leaves a mark.** ``note_create`` writes ``origin: agent`` and
  ``session: <id>`` into the note's frontmatter. The mark records who wrote the
  file; it is not part of the note's identity, and the content hash is a
  precondition and a return value, never an anchor key.

* **A refusal is a typed code with a sentence, not a bare exception.** The codes
  are the ones the Rust surface returns: ``state.conflict`` (the item's
  ``STALE_STATE``), ``permission.denied``, ``path.not_found``, ``path.invalid``,
  ``tool.invalid_argument``, ``tool.failed`` and ``schema.invalid``.
"""

from __future__ import annotations

from automata_runtime.ai._bridge import call as _call

__all__ = [
    "STALE_STATE",
    "VAULT_WRITE",
    "frontmatter_update",
    "note_create",
    "note_delete",
    "note_link",
    "note_move",
    "note_read",
    "note_unlink",
    "note_update",
    "section_update",
]

#: The permission action every write asks the broker for.
VAULT_WRITE = "vault.write"

#: The code a write whose content-hash precondition no longer holds raises.
#: The item calls this error ``STALE_STATE``; ``state.conflict`` is the code in
#: ``docs/errors.md``, and the closed set is the one a caller branches on.
STALE_STATE = "state.conflict"


def note_read(path: str) -> dict[str, object]:
    """Read one note and return the hash the next write must carry.

    ``path`` is vault-relative with ``/`` separators and a ``.md`` extension.
    The answer carries ``path``, ``source`` and ``hash``. Nothing is cached and
    nothing is written; the hash is read from the bytes as they are now, which
    is why a later write with it is a real precondition.

    A path outside the vault, or one that is not a note path, is
    ``path.invalid``; a note that is not there is ``path.not_found``.
    """
    return _call("vault.note_read", {"path": path})


def note_create(path: str, source: str, session: str) -> dict[str, object]:
    """Create a note, marked with the agent origin and the session.

    The note must not exist: a create whose path was taken between the caller's
    look and the write raises ``STALE_STATE`` with the note that is there, and
    writes nothing. ``source`` is the whole note the agent is creating. The
    frontmatter is merged, not replaced: ``origin: agent`` and
    ``session: <session>`` are written, and every key, comment and value the
    source already holds is kept.

    Returns the created snapshot: ``path``, ``source`` and ``hash``.
    """
    return _call(
        "vault.note_create", {"path": path, "source": source, "session": session}
    )


def note_update(
    path: str,
    hash: str,  # noqa: A002 - the capability's argument is named hash
    source: str,
) -> dict[str, object]:
    """Replace a note's bytes in full, if it still has the hash the caller read.

    ``hash`` is the value ``note_read`` returned. A different hash raises
    ``STALE_STATE`` with the current snapshot and ``source`` kept as the draft.
    The bytes are written as given; this tool does not normalise a note.

    Returns the new snapshot: ``path``, ``source`` and ``hash``.
    """
    return _call("vault.note_update", {"path": path, "hash": hash, "source": source})


def section_update(
    path: str,
    hash: str,  # noqa: A002 - the capability's argument is named hash
    section: str,
    body: str,
) -> dict[str, object]:
    """Replace one section's content, keeping every other byte of the note.

    ``section`` is a ``path#anchor`` address, as ``ai.vault.note_read`` and the
    index spell it. The section starts at the heading the anchor names and ends
    before the next heading of the same or a higher level; nested subsections
    travel with it. The heading line itself is kept verbatim, and ``body`` is
    supplied without the heading.

    Every byte outside the section is unchanged: frontmatter order, comments,
    trailing spaces, CRLF and a missing final newline. An anchor the note does
    not have is ``path.not_found``, not an append. A stale ``hash`` raises
    ``STALE_STATE`` and keeps ``body`` as the draft.

    Returns the new snapshot: ``path``, ``source`` and ``hash``.
    """
    return _call(
        "vault.section_update",
        {"path": path, "hash": hash, "section": section, "body": body},
    )


def frontmatter_update(
    path: str,
    hash: str,  # noqa: A002 - the capability's argument is named hash
    keys: dict[str, str],
) -> dict[str, object]:
    """Merge keys into the note's frontmatter, keeping every other key.

    Each key in ``keys`` is set: an existing key's value is replaced and its old
    continuation lines are removed, and a key the block does not have is
    appended before the closing ``---``. Every other entry, comment and blank
    line stays where it was, and the block is never sorted or re-rendered. A
    note with no frontmatter gets one.

    A key or value this writer cannot spell as a YAML string - a quote, a
    backslash or a control character in the value, a key with a colon or
    whitespace - is ``tool.invalid_argument``; it refuses rather than writing
    it wrongly. A value that is safe only when quoted - a YAML indicator, a
    leading or trailing space, ``yes``/``off``/``null``, a number or a date -
    is written inside double quotes, so the reader sees the string the caller
    set. A stale ``hash`` raises ``STALE_STATE`` and keeps ``keys`` as the
    draft.

    Returns the new snapshot: ``path``, ``source`` and ``hash``.
    """
    return _call("vault.frontmatter_update", {"path": path, "hash": hash, "keys": keys})


def note_link(
    path: str,
    hash: str,  # noqa: A002 - the capability's argument is named hash
    target: str,
) -> dict[str, object]:
    """Append ``[[target]]`` to the note, keeping every other byte.

    ``target`` is the inside of the wikilink, such as ``other`` or
    ``other#heading``. The link is appended after the note's last byte; a note
    that did not end with a terminator gets one first, so the link is on its
    own line. A target that cannot be a wikilink - empty, with a bracket or a
    line break - is ``tool.invalid_argument``. A stale ``hash`` raises
    ``STALE_STATE`` and keeps ``target`` as the draft.

    Returns the new snapshot: ``path``, ``source`` and ``hash``.
    """
    return _call("vault.note_link", {"path": path, "hash": hash, "target": target})


def note_unlink(
    path: str,
    hash: str,  # noqa: A002 - the capability's argument is named hash
    target: str,
) -> dict[str, object]:
    """Remove every wikilink to ``target``, keeping every other byte.

    A link with an alias to the same destination is removed too: the
    destination is what ``target`` names, and ``[[Other|label]]`` names
    ``Other``. A heading or a block anchor makes a different destination, so
    ``[[Other#heading]]`` and ``[[Other^block]]`` are kept when ``target`` is
    ``Other``: they point inside the note rather than at it. Only the link's
    bytes go; prose, other links and line terminators stay. A note that does
    not link to ``target`` is ``tool.invalid_argument`` rather than a silent
    no-op. A stale ``hash`` raises ``STALE_STATE`` and keeps ``target`` as the
    draft.

    Returns the new snapshot: ``path``, ``source`` and ``hash``.
    """
    return _call("vault.note_unlink", {"path": path, "hash": hash, "target": target})


def note_move(
    path: str,
    hash: str,  # noqa: A002 - the capability's argument is named hash
    to: str,
) -> dict[str, object]:
    """Move a note, keeping its bytes, if it still has the hash the caller read.

    Both ``path`` and ``to`` are checked with the broker as ``vault.write``: the
    source loses a note and the destination gains one. The destination must not
    exist; a note that appeared there first is ``STALE_STATE`` on ``to``, with
    that note as the current state. A stale ``hash`` on the source is
    ``STALE_STATE`` with the source as it is now. Moving a note onto itself is
    ``tool.invalid_argument``.

    Returns the snapshot at ``to``: ``path``, ``source`` and ``hash``.
    """
    return _call("vault.note_move", {"path": path, "hash": hash, "to": to})


def note_delete(
    path: str,
    hash: str,  # noqa: A002 - the capability's argument is named hash
) -> dict[str, object]:
    """Delete a note if it still has the hash the caller read.

    A stale ``hash``, or a note that was already deleted, raises
    ``STALE_STATE`` with the current state and keeps the deletion as the draft.
    There is no force option and no path that skips the check.

    Returns the snapshot that was deleted: ``path``, ``source`` and ``hash``.
    """
    return _call("vault.note_delete", {"path": path, "hash": hash})
