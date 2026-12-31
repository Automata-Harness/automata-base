# ruff: noqa: ANN401, EM102, TRY003
"""`ai.mcp.<server>.<tool>` convenience over the MCP catalog.

`ai.mcp.list`, `search`, `schema` and `call` remain the canonical surface.
For a model, a configured server is also reachable as a namespace: each tool
listed for that server becomes a callable attribute, so
`ai.mcp.notes.search(query="x")` calls `mcp.call(server="notes", tool="search", ...)`.
Unknown server/tool names raise `AttributeError` with the nearest available
names, so a typo is a normal Python error rather than a silent capability call.
"""

from __future__ import annotations

from typing import Any, override


class _ToolCallable:
    __slots__ = ("_call", "server", "tool")

    def __init__(self, server: str, tool: str, call: Any) -> None:
        self.server = server
        self.tool = tool
        self._call = call

    def __call__(self, **arguments: object) -> object:
        return self._call(self.server, self.tool, **arguments)

    @override
    def __repr__(self) -> str:
        return f"<ai.mcp.{self.server}.{self.tool}>"


class _ServerNamespace:
    __slots__ = ("_call", "_tools", "name")

    def __init__(self, name: str, tools: list[str], call: Any) -> None:
        self.name = name
        self._tools = set(tools)
        self._call = call

    def __getattr__(self, tool: str) -> _ToolCallable:
        if tool.startswith("_"):
            raise AttributeError(tool)
        if tool not in self._tools:
            known = ", ".join(sorted(self._tools)) or "<none>"
            raise AttributeError(
                f"ai.mcp.{self.name} has no tool {tool!r} (known: {known})"
            )
        return _ToolCallable(self.name, tool, self._call)

    @override
    def __dir__(self) -> list[str]:
        return sorted(self._tools)

    @override
    def __repr__(self) -> str:
        return f"<ai.mcp.{self.name}: {', '.join(sorted(self._tools))}>"


class ReplMcpRoot:
    """The `ai.mcp` object: the typed four verbs plus per-server namespaces."""

    def __init__(self, base: Any, list_tools: Any, call_tool: Any) -> None:
        self.__dict__.update(base.__dict__)
        self._base = base
        self._servers: dict[str, _ServerNamespace] = {}
        self._list_tools = list_tools
        self._call_tool = call_tool

    def __getattr__(self, name: str) -> Any:
        if name.startswith("_"):
            raise AttributeError(name)
        if hasattr(self._base, name):
            return getattr(self._base, name)
        if name not in self._servers:
            self._servers[name] = self._load_server(name)
        return self._servers[name]

    def _load_server(self, name: str) -> _ServerNamespace:
        try:
            listing = self._list_tools(name)
        except Exception as error:
            raise AttributeError(f"ai.mcp.{name}: {error}") from error
        tools = listing.get("tools", []) if isinstance(listing, dict) else []
        names = [
            str(entry.get("name"))
            for entry in tools
            if isinstance(entry, dict) and entry.get("name")
        ]
        return _ServerNamespace(name, names, self._call_tool)

    @override
    def __dir__(self) -> list[str]:
        return sorted(set(dir(self._base)) | set(self._servers))

    @override
    def __repr__(self) -> str:
        return "<ai.mcp: typed verbs and configured server namespaces>"


def wrap(base: Any, list_tools: Any, call_tool: Any) -> ReplMcpRoot:
    """Build the `ai.mcp` wrapper over the typed MCP module.

    Use it when a cell wants per-server namespaces such as `ai.mcp.notes.search`
    over the canonical list/search/schema/call verbs. Do not use it to bypass the
    broker: each namespace call delegates to the typed `call` verb and keeps its
    permission and schema checks.
    """
    return ReplMcpRoot(base, list_tools, call_tool)
