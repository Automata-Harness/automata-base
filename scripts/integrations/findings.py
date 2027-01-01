# SPDX-License-Identifier: MIT OR Apache-2.0
"""Structured review findings: strict validation, markers and markdown."""

from __future__ import annotations

import hashlib
import json
import re

SEVERITIES = ("blocker", "major", "minor", "suggestion")
FINDING_KEYS = {"path", "line", "severity", "title", "body"}
MAX_PATH = 400
MAX_TITLE = 200
MAX_BODY = 3000
MAX_LINE = 1_000_000
FENCE = re.compile(r"```(?:json)?\s*(.*?)```", re.DOTALL)


class FindingsError(ValueError):
    """The model reply did not match the structured findings contract."""


def _extract_json(text: str):
    stripped = text.strip()
    candidates = [stripped]
    candidates.extend(match.group(1).strip() for match in FENCE.finditer(text))
    for opener, closer in (("{", "}"), ("[", "]")):
        start = stripped.find(opener)
        end = stripped.rfind(closer)
        if start != -1 and end > start:
            candidates.append(stripped[start : end + 1])
    for candidate in candidates:
        if not candidate:
            continue
        try:
            return json.loads(candidate)
        except json.JSONDecodeError:
            continue
    raise FindingsError("review reply contained no JSON findings object")


def _validate_path(value: object) -> str:
    if not isinstance(value, str):
        raise FindingsError("finding.path must be a string")
    path = value.strip().replace("\\", "/")
    while path.startswith("./"):
        path = path[2:]
    if (
        not path
        or len(path) > MAX_PATH
        or path.startswith("/")
        or "\x00" in path
        or any(ord(char) < 32 for char in path)
        or any(part in ("", ".", "..") for part in path.split("/"))
    ):
        raise FindingsError(f"finding.path {value!r} is not a safe relative path")
    return path


def validate_finding(item: object, index: int) -> dict:
    """Validate one finding object and answer its normalized dict."""
    if not isinstance(item, dict):
        raise FindingsError(f"finding {index} is not an object")
    unknown = set(item) - FINDING_KEYS
    if unknown:
        raise FindingsError(
            f"finding {index} has unknown fields: {', '.join(sorted(unknown))}"
        )
    missing = FINDING_KEYS - set(item)
    if missing:
        raise FindingsError(f"finding {index} is missing: {', '.join(sorted(missing))}")
    path = _validate_path(item["path"])
    line = item["line"]
    if isinstance(line, bool) or not isinstance(line, int) or not 1 <= line <= MAX_LINE:
        raise FindingsError(f"finding {index} line must be an integer in 1..{MAX_LINE}")
    severity = item["severity"]
    if not isinstance(severity, str) or severity.strip().lower() not in SEVERITIES:
        raise FindingsError(
            f"finding {index} severity must be one of {', '.join(SEVERITIES)}"
        )
    severity = severity.strip().lower()
    title = item["title"]
    if (
        not isinstance(title, str)
        or not title.strip()
        or len(title.strip()) > MAX_TITLE
        or "\n" in title
        or "\r" in title
    ):
        raise FindingsError(f"finding {index} title is empty, too long or multiline")
    body = item["body"]
    if (
        not isinstance(body, str)
        or not body.strip()
        or len(body.strip()) > MAX_BODY
        or "\x00" in body
    ):
        raise FindingsError(f"finding {index} body is empty, too long or invalid")
    return {
        "path": path,
        "line": line,
        "severity": severity,
        "title": title.strip(),
        "body": body.strip(),
    }


def parse_findings(text: str, max_findings: int = 20) -> list[dict]:
    """Parse and validate the model's JSON findings reply."""
    payload = _extract_json(text)
    if isinstance(payload, dict):
        if "findings" not in payload:
            raise FindingsError("findings object must have a findings array")
        payload = payload["findings"]
    if not isinstance(payload, list):
        raise FindingsError("findings must be a JSON array")
    findings: list[dict] = []
    seen: set[tuple] = set()
    for index, item in enumerate(payload):
        finding = validate_finding(item, index)
        key = (
            finding["path"],
            finding["line"],
            finding["severity"],
            finding["title"],
            finding["body"],
        )
        if key in seen:
            continue
        seen.add(key)
        if len(findings) < max_findings:
            findings.append(finding)
    return findings


def fingerprint(finding: dict) -> str:
    """A stable short fingerprint for one finding."""
    encoded = json.dumps(
        [
            finding["path"],
            finding["line"],
            finding["severity"],
            finding["title"],
            finding["body"],
        ],
        separators=(",", ":"),
        ensure_ascii=True,
    ).encode("utf-8")
    return hashlib.sha256(encoded).hexdigest()[:16]


def run_marker(run_key: str) -> str:
    """The hidden marker written on each comment from one review run."""
    return f"<!-- replen:review-run:{run_key} -->"


def finding_marker(run_key: str, finding: dict) -> str:
    """The hidden marker used to deduplicate one finding comment."""
    return f"<!-- replen:review:{run_key}:{fingerprint(finding)} -->"


def finding_markdown(run_key: str, finding: dict) -> str:
    """Render one validated finding as a bounded markdown comment."""
    body = finding["body"].replace("```", "```text")
    return (
        f"**[{finding['severity']}] {finding['title']}**\n\n"
        f"`{finding['path']}:{finding['line']}`\n\n"
        f"{body}\n\n{finding_marker(run_key, finding)}"
    )


def summary_markdown(run_key: str, count: int) -> str:
    """Render the single summary comment for a review run."""
    plural = "finding" if count == 1 else "findings"
    return (
        f"Replen review completed with {count} {plural}. "
        "This PR is not merged automatically; a human decides.\n\n"
        f"{run_marker(run_key)}"
    )
