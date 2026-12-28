# SPDX-License-Identifier: MIT OR Apache-2.0
"""Per-cell symbol metadata: names, kinds, source sizes and timestamps."""

from typing import cast

from automata_runtime import symbols
from automata_runtime.namespace import new_namespace


def test_report_kinds_sizes_and_removal() -> None:
    namespace = new_namespace()
    meta: dict[str, dict[str, object]] = {}
    before = symbols.delta.bound_names(namespace)
    code = "alpha = 1\n\ndef gamma(x):\n    return x + 1\n\nclass Box:\n    pass\n"
    exec(code, namespace)  # noqa: S102
    report = symbols.report(
        namespace,
        code,
        before,
        meta,
        cell="cell-0",
        timestamp_ms=1234,
    )
    rows = {
        str(row["name"]): row
        for row in cast("list[dict[str, object]]", report["symbols"])
    }
    assert rows["alpha"]["kind"] == "variable"
    assert rows["gamma"]["kind"] == "function"
    assert rows["Box"]["kind"] == "class"
    assert rows["gamma"]["size"] == len(b"def gamma(x):\n    return x + 1")
    assert rows["gamma"]["date"] == 1234
    assert rows["gamma"]["cell"] == "cell-0"

    before = symbols.delta.bound_names(namespace)
    namespace.pop("alpha")
    exec("beta = 2", namespace)  # noqa: S102
    report = symbols.report(
        namespace,
        "beta = 2",
        before,
        meta,
        cell="cell-1",
        timestamp_ms=2345,
    )
    assert report["removed"] == ["alpha"]
    rows = cast("list[dict[str, object]]", report["symbols"])
    assert [row["name"] for row in rows] == ["beta"]
