"""Fixture workspace: a conftest fixture whose setup calls a function.

A test in another file that asks for ``database`` cannot be wired by the
producer: the fixture edge needs both ends in one outline. What the producer
can see is the fixture's own call, which is what this file pins. A suite that
depends on it stays ``unattributed`` and the reader names the ``fixture`` blind
spot.
"""

import pytest


def connect():
    """The function the fixture's setup calls."""
    return {"row": 1}


@pytest.fixture
def database():
    """Setup that a test elsewhere requests by name."""
    return connect()
