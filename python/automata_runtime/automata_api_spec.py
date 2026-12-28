# SPDX-License-Identifier: MIT OR Apache-2.0
"""Canonical automata.<module>.<tool> registry schema.

This module is the source of truth for the pre-bound `automata` package: runtime
registration, permission filters, generated stubs, generated API reference and
chat prompts all read this table. Domain behavior is wired by T-05.
"""

from __future__ import annotations

from dataclasses import dataclass

_REQUIRED = object()


class _UnsetType:
    """Sentinel for an optional update parameter that was omitted."""


UNSET = _UnsetType()


@dataclass(frozen=True, slots=True)
class ParameterSpec:
    """One typed parameter of a canonical automata tool."""

    name: str
    annotation: str
    default: object = _REQUIRED
    description: str = ""
    keyword_only: bool = False

    @property
    def required(self) -> bool:
        """Return whether the parameter has no default value."""
        return self.default is _REQUIRED

    @property
    def unset(self) -> bool:
        """Return whether the parameter is omitted unless explicitly passed."""
        return self.default is UNSET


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
    *,
    keyword_only: bool = False,
) -> ParameterSpec:
    """Build one parameter specification."""
    return ParameterSpec(name, annotation, default, description, keyword_only)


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
            "Report repository top level, branch, HEAD, upstream and in-progress operation.",
            DICT,
            _p("path", "str", ".", "Repository path."),
        ),
        _t(
            "git",
            "status",
            "Report structured staged, unstaged, untracked and conflicted paths.",
            DICT,
            _p("path", "str", ".", "Repository path."),
            _p("limit", "int", 200, "Maximum entries."),
        ),
        _t(
            "git",
            "log",
            "List commits newest first with author, time and parents.",
            DICT,
            _p("path", "str", ".", "Repository path."),
            _p("rev", "str", "HEAD", "Revision to walk."),
            _p("limit", "int", 20, "Maximum commits."),
            _p("paths", "list[str] | None", None, "Optional path filters."),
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
            _p("paths", "list[str] | None", None, "Optional path filters."),
            _p("context", "int", 3, "Patch context lines."),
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
            "changes",
            "Return structured zero-context hunks for a branch or working-tree diff.",
            DICT,
            _p("path", "str", ".", "Repository path."),
            _p("from_rev", "str | None", None, "Base revision."),
            _p("to_rev", "str | None", None, "Target revision."),
            _p("staged", "bool", default=False, description="Diff the index."),
            _p("paths", "list[str] | None", None, "Optional path filters."),
            _p(
                "merge_base",
                "bool",
                default=True,
                description="Compare from the merge base of both revisions.",
            ),
            _p("max_hunks", "int", 2000, "Maximum changed hunks."),
        ),
        _t(
            "git",
            "branch_list",
            "List local branches with head, upstream and checked-out worktree.",
            DICT,
            _p("path", "str", ".", "Repository path."),
        ),
        _t(
            "git",
            "worktree_list",
            "List registered worktrees with branch, detach, lock and managed flags.",
            DICT,
            _p("path", "str", ".", "Repository path."),
        ),
        _t(
            "git",
            "stage",
            "Stage explicit workspace-relative paths with literal pathspecs.",
            DICT,
            _p("path", "str", ".", "Repository path."),
            _p("paths", "list[str] | None", None, "Paths to stage."),
        ),
        _t(
            "git",
            "commit",
            "Create a normal commit so project hooks and signing apply.",
            DICT,
            _p("path", "str", ".", "Repository path."),
            _p("message", "str", "", "Commit message."),
        ),
        _t(
            "git",
            "branch_create",
            "Create a local branch from a validated commit without switching.",
            DICT,
            _p("path", "str", ".", "Repository path."),
            _p("name", "str", "", "New branch name."),
            _p("start", "str", "HEAD", "Start revision."),
        ),
        _t(
            "git",
            "branch_delete",
            "Delete a fully merged, unchecked-out local branch.",
            DICT,
            _p("path", "str", ".", "Repository path."),
            _p("name", "str", "", "Branch name."),
        ),
        _t(
            "git",
            "merge",
            "Merge a branch into a clean worktree, leaving conflicts with paths.",
            DICT,
            _p("path", "str", ".", "Repository path."),
            _p("branch", "str", "", "Branch to merge."),
            _p("message", "str | None", None, "Merge message."),
            _p("no_ff", "bool", default=False, description="Disable fast-forward."),
        ),
        _t(
            "git",
            "worktree_create",
            "Create a linked worktree under .automata/worktrees.",
            DICT,
            _p("name", "str", "", "Managed worktree name."),
            _p("path", "str", ".", "Repository path."),
            _p("base", "str", "HEAD", "Base revision."),
            _p("branch", "str | None", None, "Optional branch."),
            _p("detach", "bool", default=False, description="Detach HEAD."),
        ),
        _t(
            "git",
            "worktree_remove",
            "Remove a clean managed worktree, optionally deleting its merged branch.",
            DICT,
            _p("name", "str", "", "Managed worktree name."),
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
        _t(
            "knowledge",
            "status",
            "Report index coverage, freshness, target kinds, graph edge counts and revision.",
            DICT,
            _p("scope", "object | None", None, "Optional scope selector."),
        ),
        _t(
            "knowledge",
            "search",
            "Find pointer targets for query aspects or a bug/crash report.",
            DICT,
            _p("aspects", "object | None", None, "Query aspects or identifier."),
            _p("scope", "object | None", None, "Optional scope selector."),
            _p("kinds", "list[str] | None", None, "Optional target kinds."),
            _p("labels", "list[str] | None", None, "Optional required labels."),
            _p("limit", "int", 5, "Maximum results."),
            _p("budget_tokens", "int | None", None, "Answer token budget."),
            _p("detail", "bool", default=False, description="Return full metadata."),
            _p("report", "str | None", None, "Optional bug/crash report text."),
        ),
        _t(
            "knowledge",
            "resolve_many",
            "Resolve exact symbol names to compact pointer targets in one call.",
            DICT,
            _p("symbols", "object | None", None, "Symbol names to resolve."),
            _p("limit_per", "int", 1, "Maximum matches per symbol."),
        ),
        _t(
            "knowledge",
            "node",
            "Read one target's compact one-hop graph links and metadata.",
            DICT,
            _p("target_id", "str", description="Knowledge target id."),
            _p("depth", "int", 0, "Child depth."),
            _p("budget_tokens", "int", 600, "Answer token budget."),
            _p("detail", "bool", default=False, description="Return full metadata."),
        ),
        _t(
            "knowledge",
            "outline",
            "List bounded INDEX/directory/file child pointers for orientation.",
            DICT,
            _p("target", "str | None", None, "Optional target selector."),
            _p("depth", "int", 2, "Child depth."),
            _p("budget_tokens", "int", 1200, "Answer token budget."),
        ),
        _t(
            "knowledge",
            "refresh",
            "Incrementally refresh the workspace knowledge index and graph edges.",
            DICT,
            _p("scope", "object | None", None, "Optional scope selector."),
            _p("paths", "list[str] | None", None, "Optional paths to refresh."),
        ),
    ),
    "todo": (
        _t(
            "todo",
            "list_items",
            "Return the session todolist with counts, active id and derived readiness.",
            DICT,
        ),
        _t(
            "todo",
            "show_item",
            "Return one todo item with derived readiness.",
            DICT,
            _p("item_id", "str", description="Todo item id."),
        ),
        _t(
            "todo",
            "add_item",
            "Add one todo item.",
            DICT,
            _p("title", "str", description="Item title."),
            _p("kind", "str", "implement", "Item kind slug."),
            _p("description", "str", "", "Item description."),
            _p("skills", "list[str] | None", None, "Assigned skills."),
            _p("depends_on", "list[str] | None", None, "Dependency item ids."),
            _p("checks", "list[dict[str, object]] | None", None, "Validation checks."),
        ),
        _t(
            "todo",
            "update_item",
            "Update todo item content before it is started.",
            DICT,
            _p("item_id", "str", description="Todo item id."),
            _p("title", "object", UNSET, "New title.", keyword_only=True),
            _p("kind", "object", UNSET, "New kind.", keyword_only=True),
            _p("description", "object", UNSET, "New description.", keyword_only=True),
            _p("skills", "object", UNSET, "New skills.", keyword_only=True),
            _p("depends_on", "object", UNSET, "New dependencies.", keyword_only=True),
            _p("checks", "object", UNSET, "New checks.", keyword_only=True),
        ),
        _t(
            "todo",
            "start_item",
            "Start one ready todo item and freeze its contract.",
            DICT,
            _p("item_id", "str", description="Todo item id."),
        ),
        _t(
            "todo",
            "block_item",
            "Mark the active todo item blocked.",
            DICT,
            _p("item_id", "str", description="Todo item id."),
            _p("reason", "str", description="Block reason."),
        ),
        _t(
            "todo",
            "unblock_item",
            "Return a blocked todo item to open.",
            DICT,
            _p("item_id", "str", description="Todo item id."),
        ),
        _t(
            "todo",
            "complete_item",
            "Complete the active todo item after checks or judgement.",
            DICT,
            _p("item_id", "str", description="Todo item id."),
            _p("judgement", "str", "", "Rationale for unchecked items."),
        ),
        _t(
            "todo",
            "cancel_item",
            "Cancel one todo item.",
            DICT,
            _p("item_id", "str", description="Todo item id."),
        ),
    ),
    "workspace": (
        _t(
            "workspace",
            "info",
            "Report workspace root, marker, vault layout and project registry summary.",
            DICT,
        ),
        _t(
            "workspace",
            "validate",
            "Validate the project registry and return structured errors and projects.",
            DICT,
        ),
        _t(
            "workspace",
            "list_projects",
            "List validated projects declared in the workspace registry.",
            DICT,
        ),
        _t(
            "workspace",
            "show_project",
            "Show one project with resolved root, source file and dependencies.",
            DICT,
            _p("project_id", "str", description="Project id."),
        ),
        _t(
            "workspace",
            "resolve_path",
            "Resolve a workspace-relative path and attribute it to its deepest project.",
            DICT,
            _p("path", "str", ".", "Workspace-relative path."),
        ),
        _t(
            "workspace",
            "init",
            "Create or repair the .automata marker and vault folders idempotently.",
            DICT,
        ),
        _t(
            "workspace",
            "add_project",
            "Validate and add a project as a registry fragment.",
            DICT,
            _p("project_id", "str", description="Project id slug."),
            _p("name", "str", description="Project display name."),
            _p("root", "str", description="Workspace-relative project root."),
            _p("languages", "list[str]", description="Declared languages."),
            _p("ignore", "list[str] | None", None, "Ignore globs."),
            _p("build", "list[str] | None", None, "Build commands."),
            _p("default_branch", "str | None", None, "Default branch."),
            _p("parent", "str | None", None, "Parent project id."),
            _p("depends_on", "list[str] | None", None, "Dependency project ids."),
        ),
        _t(
            "workspace",
            "update_project",
            "Update a project declaration with full prospective validation.",
            DICT,
            _p("project_id", "str", description="Project id."),
            _p("name", "object", UNSET, "New display name.", keyword_only=True),
            _p("root", "object", UNSET, "New root.", keyword_only=True),
            _p("languages", "object", UNSET, "New languages.", keyword_only=True),
            _p("ignore", "object", UNSET, "New ignore globs.", keyword_only=True),
            _p("build", "object", UNSET, "New build commands.", keyword_only=True),
            _p(
                "default_branch",
                "object",
                UNSET,
                "New default branch.",
                keyword_only=True,
            ),
            _p("parent", "object", UNSET, "New parent id.", keyword_only=True),
            _p(
                "depends_on",
                "object",
                UNSET,
                "New dependency ids.",
                keyword_only=True,
            ),
        ),
        _t(
            "workspace",
            "remove_project",
            "Remove a project declaration without deleting project files.",
            DICT,
            _p("project_id", "str", description="Project id."),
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
            _p(
                "environment",
                "str | dict[str, object] | None",
                None,
                "Named classic environment profile or typed profile parameters.",
            ),
        ),
        _t(
            "terminal",
            "start",
            "Start a direct-argv program terminal.",
            DICT,
            _p("id", "str", description="Terminal slug."),
            _p("argv", "Sequence[str]", description="Direct argv without a shell."),
            _p("cwd", "str", ".", "Workspace-relative virtual cwd."),
            _p(
                "env",
                "dict[str, str] | None",
                None,
                "Allowlisted environment overrides.",
            ),
            _p("stdin", "str | None", None, "Optional initial stdin text."),
            _p(
                "environment",
                "str | dict[str, object] | None",
                None,
                "Named classic environment profile for this program run.",
            ),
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
            _p("run_id", "str | None", None, "Optional known run id target."),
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
    "environment": (
        _t(
            "environment",
            "prepare",
            "Prepare and cache a named classic Nix environment profile.",
            DICT,
            _p("profile", "str", description="Environment profile name."),
            _p(
                "parameters",
                "dict[str, str] | None",
                None,
                "Typed extension parameters allowed by the profile.",
            ),
        ),
    ),
}

ALL_TOOLS: tuple[ToolSpec, ...] = tuple(
    tool for module in MODULES.values() for tool in module
)
TOOLS_BY_CANONICAL: dict[str, ToolSpec] = {tool.canonical: tool for tool in ALL_TOOLS}
MODULE_NAMES: tuple[str, ...] = tuple(MODULES)
