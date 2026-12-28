# SPDX-License-Identifier: MIT OR Apache-2.0
"""Replay divergence diagnostics for journal and live re-execution reports (T-17)."""

from __future__ import annotations

import argparse
import json
import sys
from pathlib import Path
from typing import cast

from automata_runtime.journal import JournalRecord

DIAGNOSTICS_SCHEMA = "automata.terminal-replay-diagnostics.v1"
MAX_DIFF_ITEMS = 64
MAX_BOUNDED_CHARS = 4096


def _bounded(value: object) -> object:
    if isinstance(value, str) and len(value) > MAX_BOUNDED_CHARS:
        return value[:MAX_BOUNDED_CHARS] + "...[truncated]"
    if isinstance(value, dict):
        return {str(key): _bounded(item) for key, item in value.items()}
    if isinstance(value, list):
        return [_bounded(item) for item in value[:128]]
    return value


def diff_values(  # noqa: C901
    recorded: object, replayed: object, *, path: str = "", limit: int = MAX_DIFF_ITEMS
) -> list[dict[str, object]]:
    """Return deterministic recursive differences between two JSON-like values."""
    diffs: list[dict[str, object]] = []

    def walk(left: object, right: object, current: str) -> None:  # noqa: C901, PLR0912
        if len(diffs) >= limit:
            return
        if isinstance(left, dict) and isinstance(right, dict):
            left_map = cast("dict[str, object]", left)
            right_map = cast("dict[str, object]", right)
            for key in sorted(set(left_map) | set(right_map)):
                child = f"{current}.{key}" if current else str(key)
                if key not in left_map:
                    diffs.append(
                        {
                            "path": child,
                            "kind": "missing_recorded",
                            "recorded": None,
                            "replayed": _bounded(right_map[key]),
                        }
                    )
                elif key not in right_map:
                    diffs.append(
                        {
                            "path": child,
                            "kind": "missing_replayed",
                            "recorded": _bounded(left_map[key]),
                            "replayed": None,
                        }
                    )
                else:
                    walk(left_map[key], right_map[key], child)
                if len(diffs) >= limit:
                    return
            return
        if isinstance(left, list) and isinstance(right, list):
            left_items = cast("list[object]", left)
            right_items = cast("list[object]", right)
            for index in range(max(len(left_items), len(right_items))):
                child = f"{current}[{index}]" if current else f"[{index}]"
                if index >= len(left_items):
                    diffs.append(
                        {
                            "path": child,
                            "kind": "missing_recorded",
                            "recorded": None,
                            "replayed": _bounded(right_items[index]),
                        }
                    )
                elif index >= len(right_items):
                    diffs.append(
                        {
                            "path": child,
                            "kind": "missing_replayed",
                            "recorded": _bounded(left_items[index]),
                            "replayed": None,
                        }
                    )
                else:
                    walk(left_items[index], right_items[index], child)
                if len(diffs) >= limit:
                    return
            return
        if left != right:
            diffs.append(
                {
                    "path": current or "$",
                    "kind": "changed",
                    "recorded": _bounded(left),
                    "replayed": _bounded(right),
                }
            )

    walk(recorded, replayed, path)
    return diffs


def _output_payload(result: object) -> dict[str, object]:
    if not isinstance(result, dict):
        return {"result": result}
    data = cast("dict[str, object]", result)
    keys = (
        "stdout_text",
        "stderr_text",
        "last_expression",
        "exception",
        "state",
        "run_state",
        "exit_status",
        "exit_code",
    )
    return {key: data[key] for key in keys if key in data}


def _record_dict(record: JournalRecord | dict[str, object]) -> dict[str, object]:
    return record.to_dict() if isinstance(record, JournalRecord) else record


def diagnose_action(  # noqa: PLR0913
    recorded: JournalRecord | dict[str, object],
    *,
    replayed_result: object,
    replayed_output_digest: str | None,
    replayed_result_digest: str | None,
    replayed_transcript: list[dict[str, object]] | None = None,
    reasons: list[str] | None = None,
    replayed_status: str | None = None,
) -> dict[str, object]:
    """Build one structured action divergence record."""
    record = _record_dict(recorded)
    recorded_result = record.get("result_redacted")
    recorded_transcript = [
        dict(cast("dict[str, object]", item))
        for item in cast("list[object]", record.get("transcript") or [])
        if isinstance(item, dict)
    ]
    replayed_transcript = replayed_transcript or []
    recorded_artifacts = [
        dict(cast("dict[str, object]", item))
        for item in cast("list[object]", record.get("artifacts") or [])
        if isinstance(item, dict)
    ]
    replayed_artifacts: list[dict[str, object]] = []
    if isinstance(replayed_result, dict):
        raw = cast("dict[str, object]", replayed_result).get("artifacts")
        if isinstance(raw, list):
            replayed_artifacts.extend(
                dict(cast("dict[str, object]", item))
                for item in raw
                if isinstance(item, dict)
            )
    hash_diff = {
        "output": {
            "recorded": record.get("output_digest"),
            "replayed": replayed_output_digest,
            "match": record.get("output_digest") == replayed_output_digest,
        },
        "result": {
            "recorded": record.get("result_digest"),
            "replayed": replayed_result_digest,
            "match": record.get("result_digest") == replayed_result_digest,
        },
    }
    return {
        "schema": DIAGNOSTICS_SCHEMA,
        "action_id": record.get("span_id") or f"a{record.get('seq')}",
        "source_seq": record.get("seq"),
        "run_id": record.get("run_id"),
        "tool": record.get("tool") or record.get("canonical"),
        "terminal_id": record.get("terminal_id"),
        "reasons": list(reasons or []),
        "status": {
            "recorded": record.get("status"),
            "replayed": replayed_status,
        },
        "tool_call": {
            "recorded": {
                "tool": record.get("tool") or record.get("canonical"),
                "arguments": _bounded(record.get("args_redacted")),
                "terminal_id": record.get("terminal_id"),
                "run_id": record.get("run_id"),
            },
            "replayed": {
                "tool": record.get("tool") or record.get("canonical"),
                "arguments": _bounded(record.get("args_redacted")),
                "terminal_id": record.get("terminal_id"),
                "run_id": record.get("run_id"),
            },
        },
        "hash_diff": hash_diff,
        "output_diff": diff_values(
            _output_payload(recorded_result), _output_payload(replayed_result)
        ),
        "result_diff": diff_values(recorded_result, replayed_result),
        "transcript_diff": diff_values(recorded_transcript, replayed_transcript),
        "artifacts": {
            "recorded": recorded_artifacts,
            "replayed": replayed_artifacts,
            "missing": [
                item for item in recorded_artifacts if item not in replayed_artifacts
            ],
        },
    }


def _journal_list(data: object) -> list[dict[str, object]]:
    if isinstance(data, list):
        raw = cast("list[object]", data)
    elif isinstance(data, dict):
        mapping = cast("dict[str, object]", data)
        candidate = mapping.get("journal", mapping.get("records", []))
        raw = cast("list[object]", candidate) if isinstance(candidate, list) else []
    else:
        raw = []
    records: list[dict[str, object]] = []
    for item in raw:
        if isinstance(item, dict):
            record = cast("dict[str, object]", item)
            if "tool" not in record and isinstance(record.get("canonical"), str):
                record = dict(record)
                record["tool"] = record["canonical"]
            records.append(record)
    return records


def diagnose_report(  # noqa: C901, PLR0912, PLR0915
    journal: object, replay_report: dict[str, object]
) -> dict[str, object]:
    """Compare recorded journal outcomes with a replay/fork report."""
    records = _journal_list(journal)
    outcomes = [
        record
        for record in records
        if record.get("kind", "outcome") == "outcome"
        and record.get("status") != "pending"
        and record.get("replay_mode", "none") == "none"
    ]
    by_action = {
        str(record.get("span_id") or f"a{record.get('seq')}"): record
        for record in outcomes
    }
    by_seq = {str(record.get("seq")): record for record in outcomes}
    raw_actions = replay_report.get("actions", [])
    actions = (
        [
            cast("dict[str, object]", item)
            for item in cast("list[object]", raw_actions)
            if isinstance(item, dict)
        ]
        if isinstance(raw_actions, list)
        else []
    )
    entries: list[dict[str, object]] = []
    seen: set[str] = set()
    for action in actions:
        source_id = action.get("source_action_id") or action.get("action_id")
        recorded = by_action.get(str(source_id))
        if recorded is None and action.get("source_seq") is not None:
            recorded = by_seq.get(str(action.get("source_seq")))
        if recorded is None:
            continue
        action_id = str(recorded.get("span_id") or f"a{recorded.get('seq')}")
        seen.add(action_id)
        reasons: list[str] = []
        recorded_tool = recorded.get("tool") or recorded.get("canonical")
        replayed_tool = action.get("tool", recorded_tool)
        if replayed_tool != recorded_tool:
            reasons.append("tool_mismatch")
        if action.get("source_seq") is not None and str(
            action.get("source_seq")
        ) != str(recorded.get("seq")):
            reasons.append("sequence_mismatch")
        if (
            action.get("run_id") not in {recorded.get("run_id"), None}
            and recorded.get("run_id") is not None
        ):
            reasons.append("run_id_mismatch")
        recorded_digest = cast("str | None", recorded.get("result_digest"))
        replayed_digest = cast("str | None", action.get("replayed_result_digest"))
        if replayed_digest is not None and recorded_digest != replayed_digest:
            reasons.append("result_hash_mismatch")
        recorded_output = cast("str | None", recorded.get("output_digest"))
        replayed_output = cast("str | None", action.get("replayed_output_digest"))
        if replayed_output is not None and recorded_output != replayed_output:
            reasons.append("output_hash_mismatch")
        if action.get("diverged") is True:
            reasons.append(str(action.get("reason") or "reported_divergence"))
        if action.get("status") == "diverged" and not reasons:
            reasons.append(str(action.get("reason") or "reported_divergence"))
        if action.get("status") == "skipped" and action.get("match") is not True:
            reasons.append("skip_mismatch")
        action_replayed = action.get("replayed_result")
        if action_replayed is None:
            action_replayed = action.get("response")
        if action_replayed is not None:
            recorded_result = recorded.get("result_redacted")
            if recorded_result != action_replayed and not reasons:
                reasons.append("result_value_mismatch")
        entry = diagnose_action(
            recorded,
            replayed_result=(
                action_replayed
                if action_replayed is not None
                else recorded.get("result_redacted")
            ),
            replayed_output_digest=(
                replayed_output if replayed_output is not None else recorded_output
            ),
            replayed_result_digest=(
                replayed_digest if replayed_digest is not None else recorded_digest
            ),
            reasons=reasons,
            replayed_status=str(action.get("status", "ok")),
        )
        tool_call = entry.get("tool_call")
        if replayed_tool != recorded_tool and isinstance(tool_call, dict):
            replayed_map = cast("dict[str, object]", tool_call).get("replayed")
            if isinstance(replayed_map, dict):
                cast("dict[str, object]", replayed_map)["tool"] = replayed_tool
        entry["match"] = not reasons
        entries.append(entry)
    missing_actions = sorted(set(by_action) - seen)
    for action_id in missing_actions:
        recorded = by_action[action_id]
        entry = diagnose_action(
            recorded,
            replayed_result=None,
            replayed_output_digest=None,
            replayed_result_digest=None,
            reasons=["action_missing_from_replay"],
        )
        entry["match"] = False
        entries.append(entry)
    diverged_entries = [entry for entry in entries if not entry.get("match")]
    return {
        "schema": DIAGNOSTICS_SCHEMA,
        "mode": str(
            replay_report.get("mode", replay_report.get("replay_mode", "unknown"))
        ),
        "chat_session_id": replay_report.get("source_chat_session_id"),
        "fork_chat_session_id": replay_report.get("fork_chat_session_id"),
        "action_count": len(entries),
        "matched_count": len(entries) - len(diverged_entries),
        "diverged_count": len(diverged_entries),
        "missing_action_count": len(missing_actions),
        "diverged": bool(diverged_entries),
        "entries": entries,
    }


def _read_json(path: str) -> object:
    return json.loads(Path(path).read_text(encoding="utf-8"))


def main(argv: list[str] | None = None) -> int:
    """CLI: compare a persisted journal and replay report JSON file."""
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--journal", required=True, help="journal JSON or registry state"
    )
    parser.add_argument(
        "--replay", required=True, help="live or fork replay report JSON"
    )
    parser.add_argument("--fail-on-divergence", action="store_true")
    args = parser.parse_args(argv)
    journal = _read_json(args.journal)
    replay = _read_json(args.replay)
    if not isinstance(replay, dict):
        message = "replay report must be a JSON object"
        raise SystemExit(message)
    report = diagnose_report(journal, cast("dict[str, object]", replay))
    sys.stdout.write(
        json.dumps(report, sort_keys=True, indent=2, ensure_ascii=True) + "\n"
    )
    if args.fail_on_divergence and report["diverged"]:
        return 1
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
