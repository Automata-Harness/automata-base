#!/usr/bin/env python3
# SPDX-License-Identifier: MIT OR Apache-2.0
"""Validate the REPL terminal contract, schemas, mapping and command map."""

from __future__ import annotations

import argparse
import json
import pathlib
import re
import subprocess
import sys
from typing import Any

ROOT = pathlib.Path(__file__).resolve().parents[2]
FIXTURES = pathlib.Path("fixtures/repl-terminals")
EXPECTED_TOOLS = {
    "terminal_create",
    "terminal_start",
    "terminal_run",
    "terminal_read",
    "terminal_wait",
    "terminal_notify",
    "terminal_interrupt",
    "terminal_terminate",
    "terminal_list",
    "terminal_status",
    "terminal_update",
}
ALLOWED_ERRORS = {
    "terminal.invalid_id",
    "terminal.id_exists",
    "terminal.terminated",
    "terminal.not_found",
    "terminal.busy",
    "terminal.invalid_state",
    "terminal.limit_reached",
    "terminal.read_only",
    "terminal.forbidden",
    "terminal.invalid_argument",
    "terminal.unavailable",
    "terminal.no_active_run",
    "replen.policy.shell_forbidden",
}
ALLOWED_ACCESS = {"owner", "observer_read_only"}
SCHEMAS = {
    "terminal.schema.json",
    "run.schema.json",
    "snapshot.schema.json",
    "event.schema.json",
    "journal.schema.json",
    "batch.schema.json",
}
REQUIRED_EXAMPLES = {
    "create-run-batch.json",
    "multiple-creates.json",
    "observer-snapshot.json",
    "compaction-snapshot.json",
    "replay-fork-journal.json",
}
REQUIRED_COMMANDS = {
    "contract",
    "contract_test",
    "unit",
    "repl_tool",
    "protocol",
    "tui",
    "web_e2e",
    "gui",
    "gate",
    "profile",
    "benchmark",
    "docs",
}
REQUIRED_DOC_MARKERS = [
    "## Terminal and run states",
    "## Identity, ownership and read-only matrix",
    "## Canonical JSON and Python tool mapping",
    "## Batch ordering and idempotency",
    "## Cursors, output bounds and compaction snapshots",
    "## Waits, notifications and subscriptions",
    "## Journal and replay",
    "## Forbidden-shell policy and program-terminal decision",
    "## Secret redaction policy",
    "## Canonical examples",
    "## Test and command map",
    "replen.policy.shell_forbidden",
    "terminal.id_exists",
    "terminal.terminated",
    "exact_recorded",
    "fork_replay",
    "live_reexecution",
]


def is_json_type(value: Any, kind: str) -> bool:
    if kind == "object":
        return isinstance(value, dict)
    if kind == "array":
        return isinstance(value, list)
    if kind == "string":
        return isinstance(value, str)
    if kind == "integer":
        return isinstance(value, int) and not isinstance(value, bool)
    if kind == "number":
        return isinstance(value, (int, float)) and not isinstance(value, bool)
    if kind == "boolean":
        return isinstance(value, bool)
    if kind == "null":
        return value is None
    return True


def load_json(path: pathlib.Path, problems: list[str]) -> Any | None:
    try:
        return json.loads(path.read_text(encoding="utf-8"))
    except (OSError, json.JSONDecodeError) as error:
        problems.append(f"{path}: invalid JSON: {error}")
        return None


def resolve_ref(
    ref: str, base: pathlib.Path, cache: dict[pathlib.Path, Any]
) -> tuple[Any, pathlib.Path] | None:
    if ref.startswith("#/"):
        return None, base
    target = (base.parent / ref).resolve()
    data = cache.get(target)
    if data is None:
        data = json.loads(target.read_text(encoding="utf-8"))
        cache[target] = data
    return data, target


def validate_instance(
    value: Any,
    schema: dict[str, Any],
    schema_path: pathlib.Path,
    path: str,
    problems: list[str],
    cache: dict[pathlib.Path, Any],
) -> None:
    if "$ref" in schema:
        ref = schema["$ref"]
        if ref.startswith("#/"):
            target = schema
            for part in ref[2:].split("/"):
                target = target[part]
            validate_instance(value, target, schema_path, path, problems, cache)
            return
        loaded = resolve_ref(ref, schema_path, cache)
        if loaded is None:
            problems.append(f"{schema_path}: unsupported ref {ref}")
            return
        target_schema, target_path = loaded
        validate_instance(value, target_schema, target_path, path, problems, cache)
        return
    expected_type = schema.get("type")
    if expected_type is not None:
        types = expected_type if isinstance(expected_type, list) else [expected_type]
        if not any(is_json_type(value, item) for item in types):
            problems.append(
                f"{path}: expected type {types}, got {type(value).__name__}"
            )
            return
    if "const" in schema and value != schema["const"]:
        problems.append(f"{path}: expected const {schema['const']!r}, got {value!r}")
    if "enum" in schema and value not in schema["enum"]:
        problems.append(f"{path}: value {value!r} not in {schema['enum']}")
    if isinstance(value, str):
        if "pattern" in schema and re.search(schema["pattern"], value) is None:
            problems.append(f"{path}: {value!r} does not match {schema['pattern']}")
        if "minLength" in schema and len(value) < schema["minLength"]:
            problems.append(f"{path}: shorter than {schema['minLength']}")
        if "maxLength" in schema and len(value) > schema["maxLength"]:
            problems.append(f"{path}: longer than {schema['maxLength']}")
    if isinstance(value, (int, float)) and not isinstance(value, bool):
        if "minimum" in schema and value < schema["minimum"]:
            problems.append(f"{path}: below minimum {schema['minimum']}")
        if "maximum" in schema and value > schema["maximum"]:
            problems.append(f"{path}: above maximum {schema['maximum']}")
    if isinstance(value, dict):
        for key in schema.get("required", []):
            if key not in value:
                problems.append(f"{path}: missing required field {key}")
        properties = schema.get("properties", {})
        for key, item in value.items():
            if key in properties:
                validate_instance(
                    item, properties[key], schema_path, f"{path}.{key}", problems, cache
                )
            elif schema.get("additionalProperties") is False:
                problems.append(f"{path}: unexpected field {key}")
    if isinstance(value, list):
        if "minItems" in schema and len(value) < schema["minItems"]:
            problems.append(f"{path}: fewer than {schema['minItems']} items")
        if "items" in schema:
            for index, item in enumerate(value):
                validate_instance(
                    item,
                    schema["items"],
                    schema_path,
                    f"{path}[{index}]",
                    problems,
                    cache,
                )


def check_schema_refs(
    schema: dict[str, Any],
    path: pathlib.Path,
    problems: list[str],
    cache: dict[pathlib.Path, Any],
) -> None:
    def walk(node: Any) -> None:
        if isinstance(node, dict):
            ref = node.get("$ref")
            if isinstance(ref, str) and not ref.startswith("#/"):
                try:
                    resolve_ref(ref, path, cache)
                except (OSError, json.JSONDecodeError) as error:
                    problems.append(f"{path}: unresolved ref {ref}: {error}")
            for item in node.values():
                walk(item)
        elif isinstance(node, list):
            for item in node:
                walk(item)

    walk(schema)


def check(root: pathlib.Path, run_discovery: bool = True) -> list[str]:
    problems: list[str] = []
    contract_path = root / "docs" / "repl-terminals.md"
    fixture_root = root / FIXTURES
    if not contract_path.is_file():
        return [f"missing {contract_path}"]
    contract_bytes = contract_path.read_bytes()
    if any(byte >= 128 for byte in contract_bytes):
        problems.append(f"{contract_path}: non-ASCII bytes")
    contract = contract_bytes.decode("utf-8")
    for marker in REQUIRED_DOC_MARKERS:
        if marker not in contract:
            problems.append(f"{contract_path}: missing marker {marker}")

    schemas: dict[str, dict[str, Any]] = {}
    cache: dict[pathlib.Path, Any] = {}
    schema_ids: set[str] = set()
    for name in sorted(SCHEMAS):
        path = fixture_root / name
        if not path.is_file():
            problems.append(f"missing schema {name}")
            continue
        schema = load_json(path, problems)
        if not isinstance(schema, dict):
            continue
        schemas[name] = schema
        if schema.get("$schema") != "https://json-schema.org/draft/2020-12/schema":
            problems.append(f"{name}: wrong draft schema")
        schema_id = schema.get("$id")
        if not isinstance(schema_id, str) or not schema_id.startswith(
            "https://replen.local/schemas/repl-terminals/"
        ):
            problems.append(f"{name}: invalid $id")
        elif schema_id in schema_ids:
            problems.append(f"{name}: duplicate $id {schema_id}")
        else:
            schema_ids.add(schema_id)
        if (
            not schema.get("title")
            or schema.get("type") != "object"
            or schema.get("additionalProperties") is not False
        ):
            problems.append(f"{name}: top-level schema must be a closed titled object")
        check_schema_refs(schema, path, problems, cache)

    tools_path = fixture_root / "tools.json"
    tools_data = load_json(tools_path, problems) if tools_path.is_file() else None
    if isinstance(tools_data, dict):
        if tools_data.get("schema") != "replen.repl-terminal-tools.v1":
            problems.append("tools.json: wrong schema")
        entries = tools_data.get("tools")
        if not isinstance(entries, list):
            problems.append("tools.json: tools must be a list")
        else:
            names = [
                entry.get("json_tool") for entry in entries if isinstance(entry, dict)
            ]
            if set(names) != EXPECTED_TOOLS or len(names) != len(EXPECTED_TOOLS):
                problems.append(
                    f"tools.json: expected tools {sorted(EXPECTED_TOOLS)}, got {sorted(str(n) for n in names)}"
                )
            for entry in entries:
                if not isinstance(entry, dict):
                    problems.append("tools.json: entry must be an object")
                    continue
                if set(entry) != {
                    "json_tool",
                    "python_tool",
                    "access",
                    "state_change",
                    "errors",
                    "implicit",
                }:
                    problems.append(
                        f"tools.json: {entry.get('json_tool')}: unexpected field set"
                    )
                json_tool = entry.get("json_tool", "")
                python_tool = entry.get("python_tool", "")
                expected_python = "replen.terminal." + str(json_tool).removeprefix(
                    "terminal_"
                )
                if python_tool != expected_python:
                    problems.append(
                        f"tools.json: {json_tool}: python_tool {python_tool!r} != {expected_python!r}"
                    )
                access = entry.get("access")
                if (
                    not isinstance(access, list)
                    or not access
                    or not set(access) <= ALLOWED_ACCESS
                ):
                    problems.append(
                        f"tools.json: {json_tool}: invalid access {access!r}"
                    )
                if not isinstance(entry.get("state_change"), bool):
                    problems.append(
                        f"tools.json: {json_tool}: state_change must be boolean"
                    )
                errors = entry.get("errors")
                if (
                    not isinstance(errors, list)
                    or not errors
                    or not set(errors) <= ALLOWED_ERRORS
                ):
                    problems.append(
                        f"tools.json: {json_tool}: invalid errors {errors!r}"
                    )
                if not isinstance(entry.get("implicit"), str) or not entry.get(
                    "implicit"
                ):
                    problems.append(
                        f"tools.json: {json_tool}: implicit description missing"
                    )
                if json_tool not in contract or python_tool not in contract:
                    problems.append(
                        f"docs/repl-terminals.md: missing mapping for {json_tool}/{python_tool}"
                    )
                elif f"| `{json_tool}` | `{python_tool}` |" not in contract:
                    problems.append(
                        f"docs/repl-terminals.md: mapping table row missing for {json_tool}"
                    )
                for code in errors or []:
                    if f"`{code}`" not in contract:
                        problems.append(
                            f"docs/repl-terminals.md: missing error code {code}"
                        )

    schema_by_const = {
        schema.get("properties", {}).get("schema", {}).get("const"): name
        for name, schema in schemas.items()
    }
    examples_dir = fixture_root / "examples"
    example_names = (
        {path.name for path in sorted(examples_dir.glob("*.json"))}
        if examples_dir.is_dir()
        else set()
    )
    if not REQUIRED_EXAMPLES <= example_names:
        problems.append(
            f"examples: missing {sorted(REQUIRED_EXAMPLES - example_names)}"
        )
    for name in sorted(example_names):
        example = load_json(examples_dir / name, problems)
        if not isinstance(example, dict):
            continue
        schema_name = schema_by_const.get(example.get("schema"))
        if schema_name is None:
            problems.append(f"examples/{name}: no schema for {example.get('schema')!r}")
            continue
        validate_instance(
            example,
            schemas[schema_name],
            fixture_root / schema_name,
            f"examples/{name}",
            problems,
            cache,
        )

    commands_path = fixture_root / "commands.json"
    commands_data = (
        load_json(commands_path, problems) if commands_path.is_file() else None
    )
    if isinstance(commands_data, dict):
        if commands_data.get("schema") != "replen.repl-terminal-commands.v1":
            problems.append("commands.json: wrong schema")
        entries = commands_data.get("commands")
        if not isinstance(entries, list):
            problems.append("commands.json: commands must be a list")
        else:
            categories = {
                entry.get("category") for entry in entries if isinstance(entry, dict)
            }
            if not REQUIRED_COMMANDS <= categories:
                problems.append(
                    f"commands.json: missing categories {sorted(REQUIRED_COMMANDS - categories)}"
                )
            for entry in entries:
                if not isinstance(entry, dict):
                    problems.append("commands.json: entry must be an object")
                    continue
                category = entry.get("category")
                path_text = entry.get("path")
                command = entry.get("command")
                discovery = entry.get("discovery")
                if not isinstance(path_text, str) or not (root / path_text).exists():
                    problems.append(
                        f"commands.json: {category}: path does not exist: {path_text!r}"
                    )
                if not isinstance(command, str) or not command.strip():
                    problems.append(f"commands.json: {category}: command missing")
                if (
                    not isinstance(discovery, list)
                    or not discovery
                    or not all(isinstance(item, str) for item in discovery)
                ):
                    problems.append(
                        f"commands.json: {category}: discovery list invalid"
                    )
                elif run_discovery:
                    try:
                        result = subprocess.run(
                            discovery,
                            cwd=root,
                            capture_output=True,
                            text=True,
                            timeout=30,
                            check=False,
                        )
                    except (OSError, subprocess.TimeoutExpired) as error:
                        problems.append(
                            f"commands.json: {category}: discovery failed to run: {error}"
                        )
                    else:
                        if result.returncode != 0:
                            problems.append(
                                f"commands.json: {category}: discovery exit {result.returncode}: {discovery}"
                            )
    return problems


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.parse_args()
    problems = check(ROOT)
    if problems:
        for problem in problems:
            print(f"repl-terminals-contract: {problem}", file=sys.stderr)
        return 1
    print(
        "repl-terminals-contract: schemas, examples, tool map and command discovery validate"
    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
