"""The entry point: read rows, then render and summarize them."""

from tooling.report import render, summarize


def main(argv):
    """Read the rows, print the report, then the counts."""
    rows = [line.split(",") for line in argv]
    print(render(rows))
    print(summarize(rows))
    return 0
