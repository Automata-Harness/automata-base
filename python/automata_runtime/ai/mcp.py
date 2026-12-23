"""The MCP tools: another server's capabilities, reached from a cell.

The Rust implementation is ``automata_tools::mcp`` over the client in ``automata_mcp`` (the
absorbed MCP servers' client half). Every function here is one call to that
capability through the bridge, with the same name and the same parameters.
``ai.mcp.<name>`` also reaches the capability through the dynamic namespace; this
module is the typed, documented form, and ``automata_runtime.ai.install`` binds it as
``ai.mcp``.

The contract, which the Rust surface enforces and this one must not weaken:

* **No schema is paid for twice.** ``list`` and ``search`` answer with four
  fields per tool - ``server``, ``name``, ``description``, ``destructive`` - and
  never with an input schema. ``schema`` returns exactly the one tool you name.
  A model that lists forty tools pays forty lines, not forty schemas.

* **The call is gated and audited.** ``call`` asks the permission broker for
  ``mcp.call`` on ``server/tool`` before anything is sent, and every call,
  refused or answered, records one audit line. The class default is deny, and a
  destructive tool is never released by a policy that has no rule for it: an
  ``ask`` with nobody to answer it is a denial.

* **A refusal is typed.** ``tool.unknown`` for a name the index does not hold,
  with the nearest names in ``details.closest``; ``tool.invalid_argument`` when
  the arguments miss a ``required`` property or name one the schema does not,
  and nothing is sent; ``permission.denied`` when the broker refuses; and
  ``mcp.server_unavailable`` when the server stopped answering, with the
  transport and, for a stdio server, the stderr artifact to read in
  ``details.transport``.

* **A tool that ran and failed is not a refusal.** A call whose server answered
  ``isError: true`` returns that result, exactly as the server sent it. Read
  ``isError`` the way you read ``content``.

A server is configured by the host, not by a cell: with none configured,
``list`` answers an empty ``tools`` list and ``call`` refuses with
``tool.unknown`` naming the servers that exist.
"""

from __future__ import annotations

from automata_runtime.ai._bridge import call as _call

__all__ = [
    "call",
    "list",
    "schema",
    "search",
]


def list(server: str | None = None) -> dict[str, object]:  # noqa: A001 - the capability is `ai.mcp.list`
    """List the configured servers' tools, without their schemas.

    Returns ``tools``: one entry per tool with ``server``, ``name``,
    ``description`` and ``destructive``, and no input schema. ``server`` narrows
    the answer to one configured server; ``None`` and the empty string list every
    one. A name no client holds raises ``tool.unknown`` with the nearest server
    names in ``details.closest``, so a typo is a refusal rather than an empty
    catalog.

    ``destructive`` follows MCP's annotation defaults: a tool that declares
    nothing is destructive, and ``readOnlyHint: true`` is not.

    Use this to learn a tool's name, not for its arguments: no schema comes back,
    so read :func:`schema` for the one tool you picked instead of guessing its
    parameters from the description. When the catalog is too long to read whole,
    narrow it with :func:`search` instead of scanning every entry.
    """
    return _call("mcp.list", {"server": server or ""})


def search(query: str) -> dict[str, object]:
    """Find a tool by a word in its name or its description.

    Returns ``tools`` in the shape :func:`list` answers with: four fields and no
    schema. The match is a case-insensitive substring over the name and the
    description, in each server's own order; it is not a ranking, so the same
    query answers the same list twice.

    Call this when the task names a capability and you do not know which server
    offers it, then :func:`schema` for the one tool you chose.

    It is not for choosing the best of several matches: a substring match cannot
    rank, so read each hit's ``description`` and decide, and read :func:`list`
    instead when you want the whole catalog rather than one word's matches. A
    query that names no tool answers an empty ``tools`` list, which is a miss
    rather than a suggestion.
    """
    return _call("mcp.search", {"query": query})


def schema(server: str, tool: str) -> dict[str, object]:
    """Read one discovered tool's input schema.

    Returns ``server``, ``tool`` and ``schema``. This is the only call that
    returns a schema, and it returns exactly one: the one you asked for. A tool
    that was never discovered raises ``tool.unknown`` with the nearest tool names
    in ``details.closest``; :func:`search` first.

    Read it when the arguments are the question, not for finding out what
    exists: it answers for the one tool you already named, so use :func:`list` or
    :func:`search` instead while the name is still unknown. It does not run the
    tool either: read the schema here, then pass the arguments to :func:`call`.
    """
    return _call("mcp.schema", {"server": server, "tool": tool})


def call(server: str, tool: str, **arguments: object) -> dict[str, object]:
    """Call one MCP tool, after the permission broker allows it.

    ``arguments`` are the tool's own parameters, as keywords. They are checked
    against the tool's ``inputSchema`` before the call leaves: a missing
    ``required`` property, or one the schema does not name when it declares
    ``additionalProperties: false``, raises ``tool.invalid_argument`` and nothing
    is sent. Types, enums and nested schemas are the server's to check.

    The result is the server's own, unchanged: a tool that ran and failed answers
    ``isError: true``, which is not a refusal. A refusal raises
    ``ai.CapabilityError`` with the code that says which step refused, and one
    audit line records the action, the server, the tool, the outcome and the
    code - never the arguments.

    This is the step that runs the tool, not a discovery step: the server, the
    tool and its arguments have to be known already, so use :func:`list` or
    :func:`search` to find the tool and :func:`schema` for its arguments
    instead of guessing them here, where a missing ``required`` property refuses
    the call and nothing runs.
    """
    return _call(
        "mcp.call",
        {"server": server, "tool": tool, "arguments": arguments},
    )
