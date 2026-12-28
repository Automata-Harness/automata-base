#!/usr/bin/env python3
# SPDX-License-Identifier: MIT OR Apache-2.0
"""Generate canonical automata package stubs and API reference from the spec."""

from __future__ import annotations

import argparse
import json
import pathlib
import sys

from automata_runtime.automata_api_spec import (
    ALL_TOOLS,
    MODULE_NAMES,
    MODULES,
    UNSET,
    ParameterSpec,
    ToolSpec,
)

ROOT = pathlib.Path(__file__).resolve().parents[1]
BASE = ROOT.parent
PACKAGE = ROOT / "automata"
API_DOC = BASE / "docs" / "repl-terminal-api.md"
Q = '"' * 3
LINE_LIMIT = 88
PARAMETER_NOQA_LIMIT = 5


def literal(value: object) -> str:
    """Render one Python literal for a generated default value."""
    if value is UNSET:
        return "_UNSET"
    if isinstance(value, str):
        return json.dumps(value)
    if value is True:
        return "True"
    if value is False:
        return "False"
    if value is None:
        return "None"
    return str(value)


def parameter_text(param: ParameterSpec) -> str:
    """Render one parameter with annotation and optional default."""
    if param.required:
        return f"{param.name}: {param.annotation}"
    return f"{param.name}: {param.annotation} = {literal(param.default)}"


def render_definition(tool: ToolSpec) -> str:  # noqa: C901, PLR0912, PLR0915
    """Render one generated function definition."""
    params: list[str] = []
    keyword_only = False
    for param in tool.parameters:
        if (param.keyword_only or param.annotation == "bool") and not keyword_only:
            params.append("*")
            keyword_only = True
        params.append(parameter_text(param))
    single = f"def {tool.name}({', '.join(params)}) -> {tool.returns}:"
    noqa_codes: list[str] = []
    if tool.name == "list":
        noqa_codes.append("A001")
    if any(param.name == "id" for param in tool.parameters):
        noqa_codes.append("A002")
    if len(tool.parameters) > PARAMETER_NOQA_LIMIT:
        noqa_codes.append("PLR0913")
    positional = 0
    for param in tool.parameters:
        if param.keyword_only or param.annotation == "bool":
            break
        positional += 1
    if positional > PARAMETER_NOQA_LIMIT:
        noqa_codes.append("PLR0917")
    noqa_header = f"  # noqa: {', '.join(noqa_codes)}" if noqa_codes else ""
    if len(single) <= LINE_LIMIT:
        header = single + noqa_header
    else:
        header_codes = [code for code in noqa_codes if code != "A002"]
        header_multi = f"  # noqa: {', '.join(header_codes)}" if header_codes else ""
        lines = [f"def {tool.name}(" + header_multi]
        param_index = 0
        for text in params:
            if text == "*":
                lines.append("    *,")
                continue
            param = tool.parameters[param_index]
            param_index += 1
            suffix = "  # noqa: A002" if param.name == "id" else ""
            lines.append(f"    {text},{suffix}")
        lines.append(f") -> {tool.returns}:")
        header = "\n".join(lines)
    signature = f"{tool.canonical}({', '.join(params)}) -> {tool.returns}"
    doc_lines = [
        tool.summary,
        "",
        "Signature:",
        f"    {signature}",
    ]
    if tool.parameters:
        doc_lines.extend(["", "Args:"])
        for param in tool.parameters:
            description = param.description or "Parameter value."
            doc_lines.append(f"    {param.name}: {description}")
    doc_lines.append("")
    docstring = (
        doc_lines[0]
        + "\n"
        + "\n".join(f"    {line}" if line else "" for line in doc_lines[1:])
    )
    return_type = json.dumps(tool.returns)
    if any(param.unset for param in tool.parameters):
        lines = ["    arguments: dict[str, object] = {"]
        for param in tool.parameters:
            if not param.unset:
                lines.append(f"        {json.dumps(param.name)}: {param.name},")
        lines.append("    }")
        for param in tool.parameters:
            if param.unset:
                lines.append(f"    if {param.name} is not _UNSET:")
                lines.append(
                    f"        arguments[{json.dumps(param.name)}] = {param.name}"
                )
        lines.extend(
            [
                "    return cast(",
                f"        {return_type},",
                f"        _invoke({json.dumps(tool.canonical)}, arguments),",
                "    )",
            ]
        )
        body = "\n".join(lines)
    else:
        arguments = ", ".join(
            f"{json.dumps(param.name)}: {param.name}" for param in tool.parameters
        )
        dict_text = "{" + arguments + "}"
        single_return = (
            f"    return cast({return_type}, "
            f"_invoke({json.dumps(tool.canonical)}, {dict_text}))"
        )
        if len(single_return) <= LINE_LIMIT:
            body = single_return
        else:
            if tool.parameters:
                dict_lines = ",\n".join(
                    f"                {json.dumps(param.name)}: {param.name}"
                    for param in tool.parameters
                )
                dict_body = "{\n" + dict_lines + ",\n            }"
            else:
                dict_body = "{}"
            body = (
                "    return cast(\n"
                f"        {return_type},\n"
                "        _invoke(\n"
                f"            {json.dumps(tool.canonical)},\n"
                f"            {dict_body},\n"
                "        ),\n"
                "    )"
            )
    return header + "\n    " + Q + docstring + "\n    " + Q + "\n" + body


def render_module(module: str) -> str:
    """Render one generated automata.<module> stub module."""
    tools = MODULES[module]
    names = sorted(tool.name for tool in tools)
    all_text = "\n".join(f"    {json.dumps(name)}," for name in names)
    functions = "\n\n\n".join(render_definition(tool) for tool in tools)
    header = "# SPDX-License-Identifier: MIT OR Apache-2.0\n"
    header += (
        Q + f"Canonical automata.{module} tools (generated; do not edit)." + Q + "\n\n"
    )
    header += "from __future__ import annotations\n\n"
    header += "from typing import TYPE_CHECKING, cast\n\n"
    header += "from automata_runtime.automata_api import (\n"
    header += "    invoke as _invoke,\n"
    header += ")\n"
    header += "from automata_runtime.automata_api import (\n"
    header += "    module_attribute_error as _module_attribute_error,\n"
    header += ")\n"
    if any(param.unset for tool in tools for param in tool.parameters):
        header += "from automata_runtime.automata_api_spec import UNSET as _UNSET\n"
    header += "\n"
    header += "if TYPE_CHECKING:\n"
    header += "    import builtins\n"
    if any(
        "Sequence" in param.annotation or "Sequence" in tool.returns
        for tool in tools
        for param in tool.parameters
    ):
        header += "    from collections.abc import Sequence\n"
    header += "\n"
    header += "__all__ = [\n" + all_text + "\n]\n\n\n"
    footer = "\n\n\ndef __getattr__(name: str) -> object:\n"
    footer += "    " + Q + "Refuse an unknown tool with the module catalog." + Q + "\n"
    footer += f"    module_name = {json.dumps(module)}\n"
    footer += "    raise _module_attribute_error(module_name, name)\n\n\n"
    footer += "def __dir__() -> builtins.list[str]:\n"
    footer += "    " + Q + "Return the module's canonical tool names." + Q + "\n"
    footer += "    return sorted(__all__)\n"
    return header + functions + footer


def render_api_doc() -> str:
    """Render the generated canonical API reference."""
    lines = [
        "# Canonical Python terminal API reference",
        "",
        "Generated from automata_runtime/automata_api_spec.py by",
        "`python3 -m automata_runtime.automata_stubgen`. Do not edit by hand.",
        "",
    ]
    for module in MODULE_NAMES:
        lines.extend(
            [
                f"## automata.{module}",
                "",
                "| Canonical tool | Signature | Summary |",
                "| --- | --- | --- |",
            ]
        )
        for tool in MODULES[module]:
            params = ", ".join(parameter_text(param) for param in tool.parameters)
            signature = f"{tool.canonical}({params}) -> {tool.returns}".replace(
                "|", "\\|"
            )
            summary = tool.summary.replace("|", "\\|")
            lines.append(f"| `{tool.canonical}` | `{signature}` | {summary} |")
        lines.append("")
    return "\n".join(lines)


def expected_files() -> dict[pathlib.Path, str]:
    """Return every generated file and its exact content."""
    files = {PACKAGE / f"{module}.py": render_module(module) for module in MODULE_NAMES}
    files[API_DOC] = render_api_doc()
    return files


def main() -> int:
    """Write or check generated stubs and API reference."""
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--check", action="store_true", help="check for drift without writing"
    )
    args = parser.parse_args()
    files = expected_files()
    if args.check:
        problems = []
        for path, text in files.items():
            if not path.is_file():
                problems.append(f"missing {path.relative_to(BASE)}")
            elif path.read_text(encoding="utf-8") != text:
                problems.append(f"stale {path.relative_to(BASE)}")
        if problems:
            for problem in problems:
                sys.stderr.write(f"automata-stubs: {problem}\n")
            return 1
        sys.stdout.write(
            f"automata-stubs: {len(files)} generated files match the spec "
            f"({len(ALL_TOOLS)} tools)\n"
        )
        return 0
    PACKAGE.mkdir(parents=True, exist_ok=True)
    for path, text in files.items():
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(text, encoding="utf-8")
        sys.stdout.write(f"automata-stubs: wrote {path.relative_to(BASE)}\n")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
