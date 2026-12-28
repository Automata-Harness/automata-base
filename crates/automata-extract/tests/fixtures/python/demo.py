"""Fixture: a small Python module for the extractor's golden outline."""

import os
from collections import OrderedDict

LIMIT = 10


class Counter:
    """Counts things."""

    step = 1

    def __init__(self, step=1):
        self.step = step
        self.total = 0

    def bump(self):
        """Adds one step."""
        self.total += self.step


def add(left, right):
    """Adds two numbers."""
    return left + right


def _private_helper():
    return os.getcwd()


def main():
    counter = Counter()
    counter.bump()
    print(add(counter.total, LIMIT), OrderedDict)
