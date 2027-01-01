#!/usr/bin/env python3
# SPDX-License-Identifier: MIT OR Apache-2.0
"""Stdio MCP server implementing the MCP-Bench math-mcp tool contract.

Tool names, argument names and result text mirror the upstream Node server at
Accenture/mcp-bench mcp_servers/math-mcp/src/index.ts (pinned commit
7a8eaeae83a842a2949080acc5473f65e1569daf). The upstream median() omits its
return statement; this server returns the mathematically correct median as the
task expects. Every tools/call is appended to math_mcp_calls.jsonl next to this
script so the suite can verify the model used the MCP server.
"""

from __future__ import annotations

import json
import math
import sys
from collections import Counter
from pathlib import Path

LOG_PATH = Path(".replen/mcp/math_calls.jsonl")
if not Path(".replen/mcp").is_dir():
    LOG_PATH = Path(__file__).with_name("math_mcp_calls.jsonl")


def _round_half_up(value: float) -> int:
    return math.floor(value + 0.5)


def _median(numbers: list[float]) -> float:
    ordered = sorted(numbers)
    middle = len(ordered) // 2
    if len(ordered) % 2 == 1:
        return ordered[middle]
    return (ordered[middle - 1] + ordered[middle]) / 2


TOOLS = [
    {
        "name": "add",
        "description": "Adds two numbers together",
        "inputSchema": {
            "type": "object",
            "properties": {
                "firstNumber": {"type": "number", "description": "The first addend"},
                "secondNumber": {"type": "number", "description": "The second addend"},
            },
            "required": ["firstNumber", "secondNumber"],
        },
    },
    {
        "name": "subtract",
        "description": "Subtracts the second number from the first number",
        "inputSchema": {
            "type": "object",
            "properties": {
                "minuend": {
                    "type": "number",
                    "description": "The number to subtract from (minuend)",
                },
                "subtrahend": {
                    "type": "number",
                    "description": "The number being subtracted (subtrahend)",
                },
            },
            "required": ["minuend", "subtrahend"],
        },
    },
    {
        "name": "multiply",
        "description": "Multiplies two numbers together",
        "inputSchema": {
            "type": "object",
            "properties": {
                "firstNumber": {"type": "number", "description": "The first number"},
                "SecondNumber": {"type": "number", "description": "The second number"},
                "secondNumber": {"type": "number", "description": "The second number"},
            },
            "required": ["firstNumber"],
        },
    },
    {
        "name": "division",
        "description": "Divides the first number by the second number",
        "inputSchema": {
            "type": "object",
            "properties": {
                "numerator": {
                    "type": "number",
                    "description": "The number being divided (numerator)",
                },
                "denominator": {
                    "type": "number",
                    "description": "The number to divide by (denominator)",
                },
            },
            "required": ["numerator", "denominator"],
        },
    },
    {
        "name": "sum",
        "description": "Adds any number of numbers together",
        "inputSchema": {
            "type": "object",
            "properties": {"numbers": {"type": "array", "items": {"type": "number"}}},
            "required": ["numbers"],
        },
    },
    {
        "name": "mean",
        "description": "Calculates the arithmetic mean of a list of numbers",
        "inputSchema": {
            "type": "object",
            "properties": {"numbers": {"type": "array", "items": {"type": "number"}}},
            "required": ["numbers"],
        },
    },
    {
        "name": "median",
        "description": "Calculates the median of a list of numbers",
        "inputSchema": {
            "type": "object",
            "properties": {"numbers": {"type": "array", "items": {"type": "number"}}},
            "required": ["numbers"],
        },
    },
    {
        "name": "mode",
        "description": "Finds the most common number in a list of numbers",
        "inputSchema": {
            "type": "object",
            "properties": {"numbers": {"type": "array", "items": {"type": "number"}}},
            "required": ["numbers"],
        },
    },
    {
        "name": "min",
        "description": "Finds the minimum value from a list of numbers",
        "inputSchema": {
            "type": "object",
            "properties": {"numbers": {"type": "array", "items": {"type": "number"}}},
            "required": ["numbers"],
        },
    },
    {
        "name": "max",
        "description": "Finds the largest value from a list of numbers",
        "inputSchema": {
            "type": "object",
            "properties": {"numbers": {"type": "array", "items": {"type": "number"}}},
            "required": ["numbers"],
        },
    },
    {
        "name": "floor",
        "description": "Rounds a number down to the nearest integer",
        "inputSchema": {
            "type": "object",
            "properties": {
                "number": {"type": "number", "description": "The number to round down"}
            },
            "required": ["number"],
        },
    },
    {
        "name": "ceiling",
        "description": "Rounds a number up to the nearest integer",
        "inputSchema": {
            "type": "object",
            "properties": {
                "number": {"type": "number", "description": "The number to round up"}
            },
            "required": ["number"],
        },
    },
    {
        "name": "round",
        "description": "Rounds a number to the nearest integer",
        "inputSchema": {
            "type": "object",
            "properties": {
                "number": {"type": "number", "description": "The number to round"}
            },
            "required": ["number"],
        },
    },
]


def _format_number(value: float) -> str:
    if isinstance(value, float) and value.is_integer():
        return str(int(value))
    return str(value)


def call_tool(tool: str, arguments: dict) -> str:
    if tool == "add":
        value = arguments["firstNumber"] + arguments["secondNumber"]
    elif tool == "subtract":
        value = arguments["minuend"] - arguments["subtrahend"]
    elif tool == "multiply":
        second = arguments.get("SecondNumber", arguments.get("secondNumber"))
        value = arguments["firstNumber"] * second
    elif tool == "division":
        value = arguments["numerator"] / arguments["denominator"]
    elif tool == "sum":
        value = sum(arguments["numbers"])
    elif tool == "mean":
        numbers = arguments["numbers"]
        value = sum(numbers) / len(numbers)
    elif tool == "median":
        value = _median(arguments["numbers"])
    elif tool == "mode":
        numbers = arguments["numbers"]
        counts = Counter(numbers)
        max_frequency = max(counts.values())
        modes = [number for number in numbers if counts[number] == max_frequency]
        unique_modes = list(dict.fromkeys(modes))
        rendered = ", ".join(_format_number(float(item)) for item in unique_modes)
        return f"Entries ({rendered}) appeared {max_frequency} times"
    elif tool == "min":
        value = min(arguments["numbers"])
    elif tool == "max":
        value = max(arguments["numbers"])
    elif tool == "floor":
        value = math.floor(arguments["number"])
    elif tool == "ceiling":
        value = math.ceil(arguments["number"])
    elif tool == "round":
        value = _round_half_up(arguments["number"])
    else:
        raise ValueError(f"unknown tool {tool}")
    return _format_number(value)


def log_call(tool: str, arguments: dict, output: str) -> None:
    LOG_PATH.parent.mkdir(parents=True, exist_ok=True)
    with LOG_PATH.open("a", encoding="utf-8") as handle:
        handle.write(
            json.dumps({"tool": tool, "arguments": arguments, "output": output}) + "\n"
        )


def main() -> int:
    for line in sys.stdin:
        line = line.strip()
        if not line:
            continue
        try:
            message = json.loads(line)
        except json.JSONDecodeError:
            continue
        method = message.get("method")
        if "id" not in message:
            continue
        if method == "initialize":
            params = message.get("params") or {}
            result = {
                "protocolVersion": params.get("protocolVersion", "2025-06-18"),
                "capabilities": {"tools": {}},
                "serverInfo": {"name": "math", "version": "0.1.1"},
            }
        elif method == "tools/list":
            result = {"tools": TOOLS}
        elif method == "tools/call":
            params = message.get("params") or {}
            tool = str(params.get("name", ""))
            arguments = params.get("arguments") or {}
            try:
                text = call_tool(tool, arguments)
                log_call(tool, arguments, text)
                result = {"content": [{"type": "text", "text": text}], "isError": False}
            except Exception as error:  # noqa: BLE001
                result = {
                    "content": [
                        {"type": "text", "text": f"{type(error).__name__}: {error}"}
                    ],
                    "isError": True,
                }
        else:
            result = {}
        print(
            json.dumps({"jsonrpc": "2.0", "id": message["id"], "result": result}),
            flush=True,
        )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
