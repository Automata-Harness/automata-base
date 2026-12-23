"""The kernel protocol, from the runtime's side: the caps and the version.

Every value here mirrors one in ``crates/automata-kernel/src/protocol.rs``. The
mirror is deliberate - a Python runtime cannot import a Rust constant - and it
is held to the Rust side by a test
(``crates/automata-kernel/tests/stub_runtime.rs``, ``the_python_caps_match_the_rust_caps``),
because two copies of one number are a defect waiting for a second editor.

Nothing here decides a frame's shape. The shape is ``crates/automata-kernel/PROTOCOL.md``
and the runtime builds frames to match it.
"""

from __future__ import annotations

#: The wire version, ``major.minor``.
#:
#: `2.2`: a `done` frame may carry `namespace`, the delta the cell left. `2.1`:
#: a `call` event may carry `background` and a later cell may write `wait` for
#: the job's outcome. `2.0` added the snapshot identity a restore requires. A
#: peer that does not speak the same version is refused at `ready` rather than
#: failing separately and quietly.
KERNEL_PROTOCOL = "2.2"

#: The cap on one string a frame carries, in characters.
TEXT_CAP_CHARS = 1_048_576

#: The cap on a result that may travel inside a frame, in characters.
RESULT_INLINE_CAP_CHARS = 16_384

#: The most names one `snapshot` or `restored` report may list.
MAX_REPORTED_BINDINGS = 4096

#: The most names one list of a `done` frame's namespace delta may hold.
#:
#: Each of the two lists - the names a cell added and the earlier names it read -
#: is capped here, and the delta's `hidden` count says how many names the caps
#: dropped. A cell can bind five hundred names in one statement, and a report
#: that grew with the cell would be the largest frame on the wire; a report that
#: clipped silently would read as a complete one.
MAX_DELTA_NAMES = 256

#: The longest name one delta entry may carry, in characters.
#:
#: The host refuses a longer one, so the runtime drops it here and counts it in
#: `hidden`: a legal cell cannot bind a name the host would reject the frame
#: over, and a 257-character identifier is legal Python. Mirrors
#: ``MAX_DELTA_NAME_CHARS`` in ``crates/automata-kernel/src/protocol.rs``.
MAX_DELTA_NAME_CHARS = 256

#: The cap on one display fact's `data`, in characters of its JSON.
#:
#: Mirrors ``MAX_DISPLAY_CHARS`` in ``crates/automata-kernel/src/protocol.rs``, for
#: the same reason: a frame the host would refuse is a defect seen from the other
#: side, and two copies of one number are held together by
#: ``crates/automata-kernel/tests/stub_runtime.rs``.
MAX_DISPLAY_CHARS = 16_384

#: The integers a JSON reader carries exactly.
#:
#: A Python ``int`` is unbounded. ``serde_json`` reads ``i64::MIN..=u64::MAX``
#: exactly; a larger literal is read as an ``f64`` the renderer's ``as_u64``
#: ignores, and a literal past ``f64``'s range is refused, which closes the
#: stream. The display emitters and the wire writer share this one bound.
JSON_INT_MIN = -(2**63)
JSON_INT_MAX = 2**64 - 1

#: The deepest a frame's value may nest, in containers.
#:
#: ``serde_json`` refuses a document nested past 128 containers, and a refused
#: frame is a kernel teardown rather than a failed call. This bound leaves room
#: for the frame's own objects around a value. The display emitters and the wire
#: writer share it; ``ui`` uses the same number for a fact's value.
JSON_MAX_DEPTH = 100


def truncate(text: str, cap: int = TEXT_CAP_CHARS) -> tuple[str, bool]:
    """Clip ``text`` to ``cap`` characters, reporting whether it was clipped.

    The one truncation the protocol permits, so a runtime cannot invent a
    second spelling of "this was cut".
    """
    if len(text) <= cap:
        return text, False
    return text[:cap], True
