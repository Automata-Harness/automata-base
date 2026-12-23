"""`_aio`'s one loop per process, and the rebuild after it closes.

`ai.aio.run` drives the loop the runtime keeps, not one a cell made: one
scheduler per process, and an interrupt reaches the thread that executes cells.
Keeping the loop is not the whole rule. A closed loop drives nothing, so `_loop`
rebuilds instead of returning the dead one - the case a restored snapshot and a
cell that closed the loop both leave behind. This is the witness: an
implementation that caches the loop, or returns it without the `is_closed`
check, hands the closed loop back and the identity assertion fails.

This file carries the same `INP001` under the strict rule set as every other
module in `python/tests/` - the directory is a namespace package and the
question is the whole directory's, which is R2.30c's - so it is left for that
slice rather than silenced here with a noqa.
"""

from __future__ import annotations

from automata_runtime.ai import _aio


def test_a_closed_loop_is_rebuilt_rather_than_handed_back() -> None:
    """`_loop` answers an open loop even when the one it held has closed.

    Closing the held loop stands in for what a restore leaves behind, and for a
    cell that closed it. No cell runs here: `_loop` is the runtime's own
    function, and the property is about the object it returns, not about a
    coroutine on it.
    """
    first = _aio._loop()
    first.close()
    assert first.is_closed(), "closing the first loop did not close it"

    second = _aio._loop()
    try:
        assert second is not first, "the closed loop was handed back"
        assert not second.is_closed(), "the rebuilt loop is closed"
    finally:
        second.close()
