# SPDX-License-Identifier: MIT OR Apache-2.0
"""Canonical automata.<module>.<tool> registry schema.

This module is the source of truth for the pre-bound `automata` package: runtime
registration, permission filters, generated stubs, generated API reference and
chat prompts all read this table. Domain behavior is wired by T-05.
"""

from __future__ import annotations

from dataclasses import dataclass

_REQUIRED = object()


@dataclass(frozen=True, slots=True)
class ParameterSpec:
    """One typed parameter of a canonical automata tool."""

    name: str
    annotation: str
    default: object = _REQUIRED
    description: str = ""

    @property
    def required(self) -> bool:
        """Return whether the parameter has no default value."""
        return self.default is _REQUIRED


@dataclass(frozen=True, slots=True)
class ToolSpec:
    """One canonical automata.<module>.<tool> function contract."""

    module: str
    name: str
    summary: str
    returns: str
    parameters: tuple[ParameterSpec, ...] = ()

    @property
    def canonical(self) -> str:
        """Return the stable canonical identity."""
        return f"automata.{self.module}.{self.name}"


def _p(
    name: str,
    annotation: str,
    default: object = _REQUIRED,
    description: str = "",
) -> ParameterSpec:
    """Build one parameter specification."""
    return ParameterSpec(name, annotation, default, description)


def _t(
    module: str,
    name: str,
    summary: str,
    returns: str,
    *parameters: ParameterSpec,
) -> ToolSpec:
    """Build one tool specification."""
    return ToolSpec(module, name, summary, returns, parameters)


DICT = "dict[str, object]"
ENTRIES = "Sequence[dict[str, object]]"

MODULES: dict[str, tuple[ToolSpec, ...]] = {
    "fs": (
        _t(
            "fs",
            "list",
            "List one directory in the workspace through the daemon bridge.",
            ENTRIES,
            _p("path", "str", ".", "Workspace-relative directory path."),
        ),
        _t(
            "fs",
            "read",
            "Read a bounded slice of one workspace text file.",
            "str",
            _p("path", "str", description="Workspace-relative file path."),
            _p("offset", "int", 0, "Zero-based line offset."),
            _p("limit", "int", 2000, "Maximum lines to return."),
        ),
        _t(
            "fs",
            "write",
            "Write a workspace text file through permission checks.",
            DICT,
            _p("path", "str", description="Workspace-relative file path."),
            _p("content", "str", description="Text content to write."),
        ),
        _t(
            "fs",
            "edit",
            "Replace bounded occurrences of text in a workspace file.",
            DICT,
            _p("path", "str", description="Workspace-relative file path."),
            _p("old", "str", description="Exact text to replace."),
            _p("new", "str", description="Replacement text."),
            _p("count", "int", 1, "Maximum replacements."),
        ),
        _t(
            "fs",
            "delete",
            "Delete a workspace file or directory through permission checks.",
            DICT,
            _p("path", "str", description="Workspace-relative target path."),
            _p(
                "recursive",
                "bool",
                default=False,
                description="Allow recursive directory deletion.",
            ),
        ),
        _t(
            "fs",
            "move",
            "Move a workspace file or directory.",
            DICT,
            _p("source", "str", description="Workspace-relative source path."),
            _p(
                "destination", "str", description="Workspace-relative destination path."
            ),
        ),
        _t(
            "fs",
            "stat",
            "Return bounded metadata for one workspace path.",
            DICT,
            _p("path", "str", description="Workspace-relative path."),
        ),
    ),
    "git": (
        _t(
            "git",
            "repo_info",
            "Report repository root, branch, head and state.",
            DICT,
            _p("path", "str", ".", "Repository path."),
        ),
        _t(
            "git",
            "status",
            "Report staged, unstaged, untracked and conflicted paths.",
            DICT,
            _p("path", "str", ".", "Repository path."),
            _p("limit", "int", 200, "Maximum entries."),
        ),
        _t(
            "git",
            "log",
            "List commits newest first.",
            DICT,
            _p("path", "str", ".", "Repository path."),
            _p("rev", "str", "HEAD", "Revision to walk."),
            _p("limit", "int", 20, "Maximum commits."),
        ),
        _t(
            "git",
            "diff",
            "Show a bounded patch for commits or the worktree.",
            DICT,
            _p("path", "str", ".", "Repository path."),
            _p("from_rev", "str | None", None, "Base revision."),
            _p("to_rev", "str | None", None, "Target revision."),
            _p("staged", "bool", default=False, description="Diff the index."),
            _p("max_chars", "int", 12000, "Patch bound."),
        ),
        _t(
            "git",
            "show",
            "Show one commit metadata and bounded patch.",
            DICT,
            _p("path", "str", ".", "Repository path."),
            _p("rev", "str", "HEAD", "Commit revision."),
            _p("max_chars", "int", 12000, "Patch bound."),
        ),
        _t(
            "git",
            "branch_list",
            "List local branches and worktrees.",
            DICT,
            _p("path", "str", ".", "Repository path."),
        ),
        _t(
            "git",
            "worktree_list",
            "List registered worktrees.",
            DICT,
            _p("path", "str", ".", "Repository path."),
        ),
        _t(
            "git",
            "stage",
            "Stage explicit workspace-relative paths.",
            DICT,
            _p("paths", "Sequence[str]", description="Paths to stage."),
            _p("path", "str", ".", "Repository path."),
        ),
        _t(
            "git",
            "commit",
            "Create a normal commit with hooks and signing.",
            DICT,
            _p("message", "str", description="Commit message."),
            _p("path", "str", ".", "Repository path."),
        ),
        _t(
            "git",
            "branch_create",
            "Create a branch without switching.",
            DICT,
            _p("name", "str", description="New branch name."),
            _p("path", "str", ".", "Repository path."),
            _p("start", "str", "HEAD", "Start revision."),
        ),
        _t(
            "git",
            "branch_delete",
            "Delete a merged unchecked-out branch.",
            DICT,
            _p("name", "str", description="Branch name."),
            _p("path", "str", ".", "Repository path."),
        ),
        _t(
            "git",
            "merge",
            "Merge a clean branch.",
            DICT,
            _p("branch", "str", description="Branch to merge."),
            _p("path", "str", ".", "Repository path."),
            _p("message", "str | None", None, "Merge message."),
            _p("no_ff", "bool", default=False, description="Disable fast-forward."),
        ),
        _t(
            "git",
            "worktree_create",
            "Create a managed linked worktree.",
            DICT,
            _p("name", "str", description="Managed worktree name."),
            _p("path", "str", ".", "Repository path."),
            _p("base", "str", "HEAD", "Base revision."),
            _p("branch", "str | None", None, "Optional branch."),
            _p("detach", "bool", default=False, description="Detach HEAD."),
        ),
        _t(
            "git",
            "worktree_remove",
            "Remove a clean managed worktree.",
            DICT,
            _p("name", "str", description="Managed worktree name."),
            _p("path", "str", ".", "Repository path."),
            _p(
                "delete_branch",
                "bool",
                default=False,
                description="Delete merged branch.",
            ),
        ),
    ),
    "knowledge": (
        _t("knowledge", "status", "Report knowledge index status.", DICT),
        _t(
            "knowledge",
            "search",
            "Search indexed workspace knowledge.",
            DICT,
            _p("query", "str", description="Search query."),
            _p("budget_tokens", "int", 1600, "Answer token budget."),
        ),
        _t(
            "knowledge",
            "resolve_many",
            "Resolve knowledge identities.",
            DICT,
            _p("keys", "Sequence[str]", description="Keys to resolve."),
        ),
        _t(
            "knowledge",
            "node",
            "Read one knowledge node.",
            DICT,
            _p("key", "str", description="Knowledge node key."),
        ),
        _t(
            "knowledge",
            "outline",
            "Read one file outline.",
            DICT,
            _p("path", "str", description="Workspace-relative file path."),
        ),
        _t("knowledge", "refresh", "Refresh derived knowledge data.", DICT),
    ),
    "todo": (
        _t("todo", "list_items", "List todo items.", ENTRIES),
        _t(
            "todo",
            "show_item",
            "Show one todo item.",
            DICT,
            _p("id", "str", description="Todo item id."),
        ),
        _t(
            "todo",
            "add_item",
            "Add a todo item.",
            DICT,
            _p("title", "str", description="Item title."),
            _p("description", "str", "", "Item description."),
        ),
        _t(
            "todo",
            "update_item",
            "Update todo metadata.",
            DICT,
            _p("id", "str", description="Todo item id."),
            _p("title", "str | None", None, "New title."),
            _p("description", "str | None", None, "New description."),
        ),
        _t(
            "todo",
            "start_item",
            "Mark one todo item in progress.",
            DICT,
            _p("id", "str", description="Todo item id."),
        ),
        _t(
            "todo",
            "block_item",
            "Mark one todo item blocked.",
            DICT,
            _p("id", "str", description="Todo item id."),
            _p("reason", "str", "", "Block reason."),
        ),
        _t(
            "todo",
            "unblock_item",
            "Unblock one todo item.",
            DICT,
            _p("id", "str", description="Todo item id."),
        ),
        _t(
            "todo",
            "complete_item",
            "Complete one todo item.",
            DICT,
            _p("id", "str", description="Todo item id."),
        ),
        _t(
            "todo",
            "cancel_item",
            "Cancel one todo item.",
            DICT,
            _p("id", "str", description="Todo item id."),
        ),
    ),
    "workspace": (
        _t(
            "workspace",
            "info",
            "Report workspace configuration summary.",
            DICT,
            _p("path", "str", ".", "Workspace path."),
        ),
        _t("workspace", "validate", "Validate workspace configuration.", DICT),
        _t("workspace", "list_projects", "List workspace projects.", ENTRIES),
        _t(
            "workspace",
            "show_project",
            "Show one project configuration.",
            DICT,
            _p("name", "str", description="Project name."),
        ),
        _t(
            "workspace",
            "resolve_path",
            "Resolve one workspace path safely.",
            DICT,
            _p("path", "str", description="Path to resolve."),
        ),
        _t(
            "workspace",
            "init",
            "Initialize a workspace project registry.",
            DICT,
            _p("name", "str", description="Project name."),
        ),
        _t(
            "workspace",
            "add_project",
            "Add one workspace project.",
            DICT,
            _p("name", "str", description="Project name."),
            _p("path", "str", description="Project path."),
        ),
        _t(
            "workspace",
            "update_project",
            "Update one workspace project.",
            DICT,
            _p("name", "str", description="Project name."),
            _p("path", "str | None", None, "New project path."),
        ),
        _t(
            "workspace",
            "remove_project",
            "Remove one workspace project.",
            DICT,
            _p("name", "str", description="Project name."),
        ),
    ),
    "terminal": (
        _t(
            "terminal",
            "create",
            "Create a sibling terminal.",
            DICT,
            _p("id", "str", description="Terminal slug."),
            _p("kind", "str", "python", "Terminal kind."),
            _p("purpose", "str", "", "Purpose metadata."),
        ),
        _t(
            "terminal",
            "start",
            "Start a direct-argv program terminal.",
            DICT,
            _p("id", "str", description="Terminal slug."),
            _p("argv", "Sequence[str]", description="Direct argv without a shell."),
        ),
        _t(
            "terminal",
            "run",
            "Run Python code in a terminal.",
            DICT,
            _p("code", "str", description="Python source."),
            _p("id", "str", "main", "Terminal id."),
            _p("timeout_ms", "int", 30000, "Run timeout."),
        ),
        _t(
            "terminal",
            "read",
            "Read bounded terminal output from a cursor.",
            DICT,
            _p("id", "str", "main", "Terminal id."),
            _p("cursor", "str | None", None, "Opaque cursor."),
            _p("limit", "int", 16384, "Byte bound."),
        ),
        _t(
            "terminal",
            "wait",
            "Wait for terminal state or output at a cursor.",
            DICT,
            _p("id", "str", "main", "Terminal id."),
            _p("cursor", "str | None", None, "Opaque cursor."),
            _p("timeout_ms", "int", 30000, "Wait timeout."),
        ),
        _t(
            "terminal",
            "notify",
            "Register a bounded notification subscription.",
            DICT,
            _p("id", "str", description="Terminal id."),
            _p("cursor", "str | None", None, "Opaque cursor."),
        ),
        _t(
            "terminal",
            "status",
            "Read one terminal status projection.",
            DICT,
            _p("id", "str", description="Terminal id."),
        ),
        _t("terminal", "list", "List visible terminals for the caller.", ENTRIES),
        _t(
            "terminal",
            "interrupt",
            "Interrupt the active run.",
            DICT,
            _p("id", "str", description="Terminal id."),
        ),
        _t(
            "terminal",
            "terminate",
            "Retire a terminal into a tombstone.",
            DICT,
            _p("id", "str", description="Terminal id."),
            _p("reason", "str", description="Termination reason."),
            _p("transcript_ref", "str", description="Transcript reference."),
        ),
        _t(
            "terminal",
            "update",
            "Update terminal purpose metadata.",
            DICT,
            _p("id", "str", description="Terminal id."),
            _p("purpose", "str", description="New purpose."),
        ),
    ),
}

ALL_TOOLS: tuple[ToolSpec, ...] = tuple(
    tool for module in MODULES.values() for tool in module
)
TOOLS_BY_CANONICAL: dict[str, ToolSpec] = {tool.canonical: tool for tool in ALL_TOOLS}
MODULE_NAMES: tuple[str, ...] = tuple(MODULES)
