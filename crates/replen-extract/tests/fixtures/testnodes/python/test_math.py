"""Fixture workspace: a pytest test reached through a local fixture.

The fixture is defined in this module rather than in ``conftest.py`` because the
producer resolves names inside one file: a ``conftest`` fixture is another
file's symbol, and the reader reports that gap as a blind spot instead of
inventing an edge.
"""

import pytest


def open_db():
    """The function a test reaches through the fixture."""
    return {"row": 1}


@pytest.fixture
def database():
    """The setup a test names in its signature."""
    return open_db()


def test_reads(database):
    assert database["row"] == 1


def test_reaches_nothing():
    assert True
