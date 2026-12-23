"""Group build-log failures by target.

Pure JSON in, JSON out: no file is opened here and no process is spawned. The
caller passes the log text it already read under `permissions.filesystem`, and
gets back the failures grouped by target plus the first actionable error.
"""

import re

# `error[E0308]: mismatched types` or `error: could not compile` on a target.
_ERROR = re.compile(r"^(?:error(?:\[(?P<code>[A-Z]\d+)\])?): (?P<message>.+)$")
_TARGET = re.compile(r"^error: could not compile `(?P<target>[^`]+)`")


def triage(log):
    """Return the failures grouped by target and the first actionable error."""
    grouped = {}
    first = None
    for line in log.splitlines():
        target = _TARGET.match(line)
        if target is not None:
            grouped.setdefault(target.group("target"), 0)
            continue
        error = _ERROR.match(line)
        if error is not None and first is None:
            first = {"code": error.group("code"), "message": error.group("message")}
        if error is not None:
            for target_name in grouped:
                grouped[target_name] += 1
    return {"failures": grouped, "first": first}
