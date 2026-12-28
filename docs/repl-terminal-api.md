# Canonical Python terminal API reference

Generated from automata_runtime/automata_api_spec.py by
`python3 -m automata_runtime.automata_stubgen`. Do not edit by hand.

## automata.fs

| Canonical tool | Signature | Summary |
| --- | --- | --- |
| `automata.fs.list` | `automata.fs.list(path: str = ".") -> Sequence[dict[str, object]]` | List one directory in the workspace through the daemon bridge. |
| `automata.fs.read` | `automata.fs.read(path: str, offset: int = 0, limit: int = 2000) -> str` | Read a bounded slice of one workspace text file. |
| `automata.fs.write` | `automata.fs.write(path: str, content: str) -> dict[str, object]` | Write a workspace text file through permission checks. |
| `automata.fs.edit` | `automata.fs.edit(path: str, old: str, new: str, count: int = 1) -> dict[str, object]` | Replace bounded occurrences of text in a workspace file. |
| `automata.fs.delete` | `automata.fs.delete(path: str, recursive: bool = False) -> dict[str, object]` | Delete a workspace file or directory through permission checks. |
| `automata.fs.move` | `automata.fs.move(source: str, destination: str) -> dict[str, object]` | Move a workspace file or directory. |
| `automata.fs.stat` | `automata.fs.stat(path: str) -> dict[str, object]` | Return bounded metadata for one workspace path. |

## automata.git

| Canonical tool | Signature | Summary |
| --- | --- | --- |
| `automata.git.repo_info` | `automata.git.repo_info(path: str = ".") -> dict[str, object]` | Report repository top level, branch, HEAD, upstream and in-progress operation. |
| `automata.git.status` | `automata.git.status(path: str = ".", limit: int = 200) -> dict[str, object]` | Report structured staged, unstaged, untracked and conflicted paths. |
| `automata.git.log` | `automata.git.log(path: str = ".", rev: str = "HEAD", limit: int = 20, paths: list[str] \| None = None) -> dict[str, object]` | List commits newest first with author, time and parents. |
| `automata.git.diff` | `automata.git.diff(path: str = ".", from_rev: str \| None = None, to_rev: str \| None = None, staged: bool = False, paths: list[str] \| None = None, context: int = 3, max_chars: int = 12000) -> dict[str, object]` | Show a bounded patch for commits or the worktree. |
| `automata.git.show` | `automata.git.show(path: str = ".", rev: str = "HEAD", max_chars: int = 12000) -> dict[str, object]` | Show one commit metadata and bounded patch. |
| `automata.git.changes` | `automata.git.changes(path: str = ".", from_rev: str \| None = None, to_rev: str \| None = None, staged: bool = False, paths: list[str] \| None = None, merge_base: bool = True, max_hunks: int = 2000) -> dict[str, object]` | Return structured zero-context hunks for a branch or working-tree diff. |
| `automata.git.branch_list` | `automata.git.branch_list(path: str = ".") -> dict[str, object]` | List local branches with head, upstream and checked-out worktree. |
| `automata.git.worktree_list` | `automata.git.worktree_list(path: str = ".") -> dict[str, object]` | List registered worktrees with branch, detach, lock and managed flags. |
| `automata.git.stage` | `automata.git.stage(path: str = ".", paths: list[str] \| None = None) -> dict[str, object]` | Stage explicit workspace-relative paths with literal pathspecs. |
| `automata.git.commit` | `automata.git.commit(path: str = ".", message: str = "") -> dict[str, object]` | Create a normal commit so project hooks and signing apply. |
| `automata.git.branch_create` | `automata.git.branch_create(path: str = ".", name: str = "", start: str = "HEAD") -> dict[str, object]` | Create a local branch from a validated commit without switching. |
| `automata.git.branch_delete` | `automata.git.branch_delete(path: str = ".", name: str = "") -> dict[str, object]` | Delete a fully merged, unchecked-out local branch. |
| `automata.git.merge` | `automata.git.merge(path: str = ".", branch: str = "", message: str \| None = None, no_ff: bool = False) -> dict[str, object]` | Merge a branch into a clean worktree, leaving conflicts with paths. |
| `automata.git.worktree_create` | `automata.git.worktree_create(name: str = "", path: str = ".", base: str = "HEAD", branch: str \| None = None, detach: bool = False) -> dict[str, object]` | Create a linked worktree under .automata/worktrees. |
| `automata.git.worktree_remove` | `automata.git.worktree_remove(name: str = "", path: str = ".", delete_branch: bool = False) -> dict[str, object]` | Remove a clean managed worktree, optionally deleting its merged branch. |

## automata.knowledge

| Canonical tool | Signature | Summary |
| --- | --- | --- |
| `automata.knowledge.status` | `automata.knowledge.status(scope: object \| None = None) -> dict[str, object]` | Report index coverage, freshness, target kinds, graph edge counts and revision. |
| `automata.knowledge.search` | `automata.knowledge.search(aspects: object \| None = None, scope: object \| None = None, kinds: list[str] \| None = None, labels: list[str] \| None = None, limit: int = 5, budget_tokens: int \| None = None, detail: bool = False, report: str \| None = None) -> dict[str, object]` | Find pointer targets for query aspects or a bug/crash report. |
| `automata.knowledge.resolve_many` | `automata.knowledge.resolve_many(symbols: object \| None = None, limit_per: int = 1) -> dict[str, object]` | Resolve exact symbol names to compact pointer targets in one call. |
| `automata.knowledge.node` | `automata.knowledge.node(target_id: str, depth: int = 0, budget_tokens: int = 600, detail: bool = False) -> dict[str, object]` | Read one target's compact one-hop graph links and metadata. |
| `automata.knowledge.outline` | `automata.knowledge.outline(target: str \| None = None, depth: int = 2, budget_tokens: int = 1200) -> dict[str, object]` | List bounded INDEX/directory/file child pointers for orientation. |
| `automata.knowledge.refresh` | `automata.knowledge.refresh(scope: object \| None = None, paths: list[str] \| None = None) -> dict[str, object]` | Incrementally refresh the workspace knowledge index and graph edges. |

## automata.todo

| Canonical tool | Signature | Summary |
| --- | --- | --- |
| `automata.todo.list_items` | `automata.todo.list_items() -> dict[str, object]` | Return the session todolist with counts, active id and derived readiness. |
| `automata.todo.show_item` | `automata.todo.show_item(item_id: str) -> dict[str, object]` | Return one todo item with derived readiness. |
| `automata.todo.add_item` | `automata.todo.add_item(title: str, kind: str = "implement", description: str = "", skills: list[str] \| None = None, depends_on: list[str] \| None = None, checks: list[dict[str, object]] \| None = None) -> dict[str, object]` | Add one todo item. |
| `automata.todo.update_item` | `automata.todo.update_item(item_id: str, title: object = _UNSET, kind: object = _UNSET, description: object = _UNSET, skills: object = _UNSET, depends_on: object = _UNSET, checks: object = _UNSET) -> dict[str, object]` | Update todo item content before it is started. |
| `automata.todo.start_item` | `automata.todo.start_item(item_id: str) -> dict[str, object]` | Start one ready todo item and freeze its contract. |
| `automata.todo.block_item` | `automata.todo.block_item(item_id: str, reason: str) -> dict[str, object]` | Mark the active todo item blocked. |
| `automata.todo.unblock_item` | `automata.todo.unblock_item(item_id: str) -> dict[str, object]` | Return a blocked todo item to open. |
| `automata.todo.complete_item` | `automata.todo.complete_item(item_id: str, judgement: str = "") -> dict[str, object]` | Complete the active todo item after checks or judgement. |
| `automata.todo.cancel_item` | `automata.todo.cancel_item(item_id: str) -> dict[str, object]` | Cancel one todo item. |

## automata.workspace

| Canonical tool | Signature | Summary |
| --- | --- | --- |
| `automata.workspace.info` | `automata.workspace.info() -> dict[str, object]` | Report workspace root, marker, vault layout and project registry summary. |
| `automata.workspace.validate` | `automata.workspace.validate() -> dict[str, object]` | Validate the project registry and return structured errors and projects. |
| `automata.workspace.list_projects` | `automata.workspace.list_projects() -> dict[str, object]` | List validated projects declared in the workspace registry. |
| `automata.workspace.show_project` | `automata.workspace.show_project(project_id: str) -> dict[str, object]` | Show one project with resolved root, source file and dependencies. |
| `automata.workspace.resolve_path` | `automata.workspace.resolve_path(path: str = ".") -> dict[str, object]` | Resolve a workspace-relative path and attribute it to its deepest project. |
| `automata.workspace.init` | `automata.workspace.init() -> dict[str, object]` | Create or repair the .automata marker and vault folders idempotently. |
| `automata.workspace.add_project` | `automata.workspace.add_project(project_id: str, name: str, root: str, languages: list[str], ignore: list[str] \| None = None, build: list[str] \| None = None, default_branch: str \| None = None, parent: str \| None = None, depends_on: list[str] \| None = None) -> dict[str, object]` | Validate and add a project as a registry fragment. |
| `automata.workspace.update_project` | `automata.workspace.update_project(project_id: str, name: object = _UNSET, root: object = _UNSET, languages: object = _UNSET, ignore: object = _UNSET, build: object = _UNSET, default_branch: object = _UNSET, parent: object = _UNSET, depends_on: object = _UNSET) -> dict[str, object]` | Update a project declaration with full prospective validation. |
| `automata.workspace.remove_project` | `automata.workspace.remove_project(project_id: str) -> dict[str, object]` | Remove a project declaration without deleting project files. |

## automata.terminal

| Canonical tool | Signature | Summary |
| --- | --- | --- |
| `automata.terminal.create` | `automata.terminal.create(id: str, kind: str = "python", purpose: str = "", environment: str \| dict[str, object] \| None = None) -> dict[str, object]` | Create a sibling terminal. |
| `automata.terminal.start` | `automata.terminal.start(id: str, argv: Sequence[str], cwd: str = ".", env: dict[str, str] \| None = None, stdin: str \| None = None, environment: str \| dict[str, object] \| None = None) -> dict[str, object]` | Start a direct-argv program terminal. |
| `automata.terminal.run` | `automata.terminal.run(code: str, id: str = "main", timeout_ms: int = 30000) -> dict[str, object]` | Run Python code in a terminal. |
| `automata.terminal.read` | `automata.terminal.read(id: str = "main", cursor: str \| None = None, limit: int = 16384) -> dict[str, object]` | Read bounded terminal output from a cursor. |
| `automata.terminal.wait` | `automata.terminal.wait(id: str = "main", cursor: str \| None = None, timeout_ms: int = 30000) -> dict[str, object]` | Wait for terminal state or output at a cursor. |
| `automata.terminal.notify` | `automata.terminal.notify(id: str, cursor: str \| None = None, run_id: str \| None = None) -> dict[str, object]` | Register a bounded notification subscription. |
| `automata.terminal.status` | `automata.terminal.status(id: str) -> dict[str, object]` | Read one terminal status projection. |
| `automata.terminal.list` | `automata.terminal.list() -> Sequence[dict[str, object]]` | List visible terminals for the caller. |
| `automata.terminal.interrupt` | `automata.terminal.interrupt(id: str) -> dict[str, object]` | Interrupt the active run. |
| `automata.terminal.terminate` | `automata.terminal.terminate(id: str, reason: str, transcript_ref: str) -> dict[str, object]` | Retire a terminal into a tombstone. |
| `automata.terminal.update` | `automata.terminal.update(id: str, purpose: str) -> dict[str, object]` | Update terminal purpose metadata. |

## automata.environment

| Canonical tool | Signature | Summary |
| --- | --- | --- |
| `automata.environment.prepare` | `automata.environment.prepare(profile: str, parameters: dict[str, str] \| None = None) -> dict[str, object]` | Prepare and cache a named classic Nix environment profile. |
