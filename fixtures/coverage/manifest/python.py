"""A module whose public surface is its explicit export list."""

__all__ = [
    "open",
    "close",
    "Kernel",
]

__all__ += ["open"]  # a repeated name is still one entry


def open() -> None:
    """Open the kernel."""


def close() -> None:
    """Close the kernel."""


class Kernel:
    """A kernel handle."""


def _hidden() -> None:
    """Not exported, so not public API."""
