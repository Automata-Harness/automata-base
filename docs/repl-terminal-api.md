# Canonical Python terminal API reference

Generated from replen_runtime/replen_api_spec.py by
`python3 -m replen_runtime.replen_stubgen`. Do not edit by hand.

## replen.fs

| Canonical tool | Signature | Summary |
| --- | --- | --- |
| `replen.fs.list` | `replen.fs.list(path: str = ".") -> Sequence[dict[str, object]]` | List one directory in the workspace through the daemon bridge. |
| `replen.fs.read` | `replen.fs.read(path: str, offset: int = 0, limit: int = 2000) -> str` | Read a bounded slice of one workspace text file. |
| `replen.fs.write` | `replen.fs.write(path: str, content: str) -> dict[str, object]` | Write a workspace text file through permission checks. |
| `replen.fs.edit` | `replen.fs.edit(path: str, old: str, new: str, count: int = 1) -> dict[str, object]` | Replace bounded occurrences of text in a workspace file. |
| `replen.fs.delete` | `replen.fs.delete(path: str, recursive: bool = False) -> dict[str, object]` | Delete a workspace file or directory through permission checks. |
| `replen.fs.move` | `replen.fs.move(source: str, destination: str) -> dict[str, object]` | Move a workspace file or directory. |
| `replen.fs.stat` | `replen.fs.stat(path: str) -> dict[str, object]` | Return bounded metadata for one workspace path. |

## replen.git

| Canonical tool | Signature | Summary |
| --- | --- | --- |
| `replen.git.repo_info` | `replen.git.repo_info(path: str = ".") -> dict[str, object]` | Report repository top level, branch, HEAD, upstream and in-progress operation. |
| `replen.git.status` | `replen.git.status(path: str = ".", limit: int = 200) -> dict[str, object]` | Report structured staged, unstaged, untracked and conflicted paths. |
| `replen.git.log` | `replen.git.log(path: str = ".", rev: str = "HEAD", limit: int = 20, paths: list[str] \| None = None) -> dict[str, object]` | List commits newest first with author, time and parents. |
| `replen.git.diff` | `replen.git.diff(path: str = ".", from_rev: str \| None = None, to_rev: str \| None = None, staged: bool = False, paths: list[str] \| None = None, context: int = 3, max_chars: int = 12000) -> dict[str, object]` | Show a bounded patch for commits or the worktree. |
| `replen.git.show` | `replen.git.show(path: str = ".", rev: str = "HEAD", max_chars: int = 12000) -> dict[str, object]` | Show one commit metadata and bounded patch. |
| `replen.git.changes` | `replen.git.changes(path: str = ".", from_rev: str \| None = None, to_rev: str \| None = None, staged: bool = False, paths: list[str] \| None = None, merge_base: bool = True, max_hunks: int = 2000) -> dict[str, object]` | Return structured zero-context hunks for a branch or working-tree diff. |
| `replen.git.branch_list` | `replen.git.branch_list(path: str = ".") -> dict[str, object]` | List local branches with head, upstream and checked-out worktree. |
| `replen.git.worktree_list` | `replen.git.worktree_list(path: str = ".") -> dict[str, object]` | List registered worktrees with branch, detach, lock and managed flags. |
| `replen.git.stage` | `replen.git.stage(path: str = ".", paths: list[str] \| None = None) -> dict[str, object]` | Stage explicit workspace-relative paths with literal pathspecs. |
| `replen.git.commit` | `replen.git.commit(path: str = ".", message: str = "") -> dict[str, object]` | Create a normal commit so project hooks and signing apply. |
| `replen.git.branch_create` | `replen.git.branch_create(path: str = ".", name: str = "", start: str = "HEAD") -> dict[str, object]` | Create a local branch from a validated commit without switching. |
| `replen.git.branch_delete` | `replen.git.branch_delete(path: str = ".", name: str = "") -> dict[str, object]` | Delete a fully merged, unchecked-out local branch. |
| `replen.git.merge` | `replen.git.merge(path: str = ".", branch: str = "", message: str \| None = None, no_ff: bool = False) -> dict[str, object]` | Merge a branch into a clean worktree, leaving conflicts with paths. |
| `replen.git.worktree_create` | `replen.git.worktree_create(name: str = "", path: str = ".", base: str = "HEAD", branch: str \| None = None, detach: bool = False) -> dict[str, object]` | Create a linked worktree under .replen/worktrees. |
| `replen.git.worktree_remove` | `replen.git.worktree_remove(name: str = "", path: str = ".", delete_branch: bool = False) -> dict[str, object]` | Remove a clean managed worktree, optionally deleting its merged branch. |

## replen.knowledge

| Canonical tool | Signature | Summary |
| --- | --- | --- |
| `replen.knowledge.status` | `replen.knowledge.status(scope: object \| None = None) -> dict[str, object]` | Report index coverage, freshness, target kinds, graph edge counts and revision. |
| `replen.knowledge.search` | `replen.knowledge.search(aspects: object \| None = None, scope: object \| None = None, kinds: list[str] \| None = None, labels: list[str] \| None = None, limit: int = 5, budget_tokens: int \| None = None, detail: bool = False, report: str \| None = None) -> dict[str, object]` | Find pointer targets for query aspects or a bug/crash report. |
| `replen.knowledge.resolve_many` | `replen.knowledge.resolve_many(symbols: object \| None = None, limit_per: int = 1) -> dict[str, object]` | Resolve exact symbol names to compact pointer targets in one call. |
| `replen.knowledge.node` | `replen.knowledge.node(target_id: str, depth: int = 0, budget_tokens: int = 600, detail: bool = False) -> dict[str, object]` | Read one target's compact one-hop graph links and metadata. |
| `replen.knowledge.outline` | `replen.knowledge.outline(target: str \| None = None, depth: int = 2, budget_tokens: int = 1200) -> dict[str, object]` | List bounded INDEX/directory/file child pointers for orientation. |
| `replen.knowledge.refresh` | `replen.knowledge.refresh(scope: object \| None = None, paths: list[str] \| None = None) -> dict[str, object]` | Incrementally refresh the workspace knowledge index and graph edges. |

## replen.todo

| Canonical tool | Signature | Summary |
| --- | --- | --- |
| `replen.todo.list_items` | `replen.todo.list_items() -> dict[str, object]` | Return the session todolist with counts, active id and derived readiness. |
| `replen.todo.show_item` | `replen.todo.show_item(item_id: str) -> dict[str, object]` | Return one todo item with derived readiness. |
| `replen.todo.add_item` | `replen.todo.add_item(title: str, kind: str = "implement", description: str = "", skills: list[str] \| None = None, depends_on: list[str] \| None = None, checks: list[dict[str, object]] \| None = None) -> dict[str, object]` | Add one todo item. |
| `replen.todo.update_item` | `replen.todo.update_item(item_id: str, title: object = _UNSET, kind: object = _UNSET, description: object = _UNSET, skills: object = _UNSET, depends_on: object = _UNSET, checks: object = _UNSET) -> dict[str, object]` | Update todo item content before it is started. |
| `replen.todo.start_item` | `replen.todo.start_item(item_id: str) -> dict[str, object]` | Start one ready todo item and freeze its contract. |
| `replen.todo.block_item` | `replen.todo.block_item(item_id: str, reason: str) -> dict[str, object]` | Mark the active todo item blocked. |
| `replen.todo.unblock_item` | `replen.todo.unblock_item(item_id: str) -> dict[str, object]` | Return a blocked todo item to open. |
| `replen.todo.complete_item` | `replen.todo.complete_item(item_id: str, judgement: str = "") -> dict[str, object]` | Complete the active todo item after checks or judgement. |
| `replen.todo.cancel_item` | `replen.todo.cancel_item(item_id: str) -> dict[str, object]` | Cancel one todo item. |

## replen.workspace

| Canonical tool | Signature | Summary |
| --- | --- | --- |
| `replen.workspace.info` | `replen.workspace.info() -> dict[str, object]` | Report workspace root, marker, vault layout and project registry summary. |
| `replen.workspace.validate` | `replen.workspace.validate() -> dict[str, object]` | Validate the project registry and return structured errors and projects. |
| `replen.workspace.list_projects` | `replen.workspace.list_projects() -> dict[str, object]` | List validated projects declared in the workspace registry. |
| `replen.workspace.show_project` | `replen.workspace.show_project(project_id: str) -> dict[str, object]` | Show one project with resolved root, source file and dependencies. |
| `replen.workspace.resolve_path` | `replen.workspace.resolve_path(path: str = ".") -> dict[str, object]` | Resolve a workspace-relative path and attribute it to its deepest project. |
| `replen.workspace.init` | `replen.workspace.init() -> dict[str, object]` | Create or repair the .replen marker and vault folders idempotently. |
| `replen.workspace.add_project` | `replen.workspace.add_project(project_id: str, name: str, root: str, languages: list[str], ignore: list[str] \| None = None, build: list[str] \| None = None, default_branch: str \| None = None, parent: str \| None = None, depends_on: list[str] \| None = None) -> dict[str, object]` | Validate and add a project as a registry fragment. |
| `replen.workspace.update_project` | `replen.workspace.update_project(project_id: str, name: object = _UNSET, root: object = _UNSET, languages: object = _UNSET, ignore: object = _UNSET, build: object = _UNSET, default_branch: object = _UNSET, parent: object = _UNSET, depends_on: object = _UNSET) -> dict[str, object]` | Update a project declaration with full prospective validation. |
| `replen.workspace.remove_project` | `replen.workspace.remove_project(project_id: str) -> dict[str, object]` | Remove a project declaration without deleting project files. |

## replen.terminal

| Canonical tool | Signature | Summary |
| --- | --- | --- |
| `replen.terminal.create` | `replen.terminal.create(id: str, kind: str = "python", purpose: str = "", environment: str \| dict[str, object] \| None = None) -> dict[str, object]` | Create a sibling terminal. |
| `replen.terminal.start` | `replen.terminal.start(id: str, argv: Sequence[str], cwd: str = ".", env: dict[str, str] \| None = None, stdin: str \| None = None, environment: str \| dict[str, object] \| None = None) -> dict[str, object]` | Start a direct-argv program terminal. |
| `replen.terminal.run` | `replen.terminal.run(code: str, id: str = "main", timeout_ms: int = 30000) -> dict[str, object]` | Run Python code in a terminal. |
| `replen.terminal.read` | `replen.terminal.read(id: str = "main", cursor: str \| None = None, limit: int = 16384) -> dict[str, object]` | Read bounded terminal output from a cursor. |
| `replen.terminal.wait` | `replen.terminal.wait(id: str = "main", cursor: str \| None = None, timeout_ms: int = 30000) -> dict[str, object]` | Wait for terminal state or output at a cursor. |
| `replen.terminal.notify` | `replen.terminal.notify(id: str, cursor: str \| None = None, run_id: str \| None = None) -> dict[str, object]` | Register a bounded notification subscription. |
| `replen.terminal.status` | `replen.terminal.status(id: str) -> dict[str, object]` | Read one terminal status projection. |
| `replen.terminal.list` | `replen.terminal.list() -> Sequence[dict[str, object]]` | List visible terminals for the caller. |
| `replen.terminal.interrupt` | `replen.terminal.interrupt(id: str) -> dict[str, object]` | Interrupt the active run. |
| `replen.terminal.terminate` | `replen.terminal.terminate(id: str, reason: str, transcript_ref: str) -> dict[str, object]` | Retire a terminal into a tombstone. |
| `replen.terminal.update` | `replen.terminal.update(id: str, purpose: str) -> dict[str, object]` | Update terminal purpose metadata. |

## replen.environment

| Canonical tool | Signature | Summary |
| --- | --- | --- |
| `replen.environment.prepare` | `replen.environment.prepare(profile: str, parameters: dict[str, str] \| None = None) -> dict[str, object]` | Prepare and cache a named classic Nix environment profile. |
