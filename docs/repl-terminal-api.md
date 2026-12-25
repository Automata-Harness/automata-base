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
| `automata.git.repo_info` | `automata.git.repo_info(path: str = ".") -> dict[str, object]` | Report repository root, branch, head and state. |
| `automata.git.status` | `automata.git.status(path: str = ".", limit: int = 200) -> dict[str, object]` | Report staged, unstaged, untracked and conflicted paths. |
| `automata.git.log` | `automata.git.log(path: str = ".", rev: str = "HEAD", limit: int = 20) -> dict[str, object]` | List commits newest first. |
| `automata.git.diff` | `automata.git.diff(path: str = ".", from_rev: str | None = None, to_rev: str | None = None, staged: bool = False, max_chars: int = 12000) -> dict[str, object]` | Show a bounded patch for commits or the worktree. |
| `automata.git.show` | `automata.git.show(path: str = ".", rev: str = "HEAD", max_chars: int = 12000) -> dict[str, object]` | Show one commit metadata and bounded patch. |
| `automata.git.branch_list` | `automata.git.branch_list(path: str = ".") -> dict[str, object]` | List local branches and worktrees. |
| `automata.git.worktree_list` | `automata.git.worktree_list(path: str = ".") -> dict[str, object]` | List registered worktrees. |
| `automata.git.stage` | `automata.git.stage(paths: Sequence[str], path: str = ".") -> dict[str, object]` | Stage explicit workspace-relative paths. |
| `automata.git.commit` | `automata.git.commit(message: str, path: str = ".") -> dict[str, object]` | Create a normal commit with hooks and signing. |
| `automata.git.branch_create` | `automata.git.branch_create(name: str, path: str = ".", start: str = "HEAD") -> dict[str, object]` | Create a branch without switching. |
| `automata.git.branch_delete` | `automata.git.branch_delete(name: str, path: str = ".") -> dict[str, object]` | Delete a merged unchecked-out branch. |
| `automata.git.merge` | `automata.git.merge(branch: str, path: str = ".", message: str | None = None, no_ff: bool = False) -> dict[str, object]` | Merge a clean branch. |
| `automata.git.worktree_create` | `automata.git.worktree_create(name: str, path: str = ".", base: str = "HEAD", branch: str | None = None, detach: bool = False) -> dict[str, object]` | Create a managed linked worktree. |
| `automata.git.worktree_remove` | `automata.git.worktree_remove(name: str, path: str = ".", delete_branch: bool = False) -> dict[str, object]` | Remove a clean managed worktree. |

## automata.knowledge

| Canonical tool | Signature | Summary |
| --- | --- | --- |
| `automata.knowledge.status` | `automata.knowledge.status() -> dict[str, object]` | Report knowledge index status. |
| `automata.knowledge.search` | `automata.knowledge.search(query: str, budget_tokens: int = 1600) -> dict[str, object]` | Search indexed workspace knowledge. |
| `automata.knowledge.resolve_many` | `automata.knowledge.resolve_many(keys: Sequence[str]) -> dict[str, object]` | Resolve knowledge identities. |
| `automata.knowledge.node` | `automata.knowledge.node(key: str) -> dict[str, object]` | Read one knowledge node. |
| `automata.knowledge.outline` | `automata.knowledge.outline(path: str) -> dict[str, object]` | Read one file outline. |
| `automata.knowledge.refresh` | `automata.knowledge.refresh() -> dict[str, object]` | Refresh derived knowledge data. |

## automata.todo

| Canonical tool | Signature | Summary |
| --- | --- | --- |
| `automata.todo.list_items` | `automata.todo.list_items() -> Sequence[dict[str, object]]` | List todo items. |
| `automata.todo.show_item` | `automata.todo.show_item(id: str) -> dict[str, object]` | Show one todo item. |
| `automata.todo.add_item` | `automata.todo.add_item(title: str, description: str = "") -> dict[str, object]` | Add a todo item. |
| `automata.todo.update_item` | `automata.todo.update_item(id: str, title: str | None = None, description: str | None = None) -> dict[str, object]` | Update todo metadata. |
| `automata.todo.start_item` | `automata.todo.start_item(id: str) -> dict[str, object]` | Mark one todo item in progress. |
| `automata.todo.block_item` | `automata.todo.block_item(id: str, reason: str = "") -> dict[str, object]` | Mark one todo item blocked. |
| `automata.todo.unblock_item` | `automata.todo.unblock_item(id: str) -> dict[str, object]` | Unblock one todo item. |
| `automata.todo.complete_item` | `automata.todo.complete_item(id: str) -> dict[str, object]` | Complete one todo item. |
| `automata.todo.cancel_item` | `automata.todo.cancel_item(id: str) -> dict[str, object]` | Cancel one todo item. |

## automata.workspace

| Canonical tool | Signature | Summary |
| --- | --- | --- |
| `automata.workspace.info` | `automata.workspace.info(path: str = ".") -> dict[str, object]` | Report workspace configuration summary. |
| `automata.workspace.validate` | `automata.workspace.validate() -> dict[str, object]` | Validate workspace configuration. |
| `automata.workspace.list_projects` | `automata.workspace.list_projects() -> Sequence[dict[str, object]]` | List workspace projects. |
| `automata.workspace.show_project` | `automata.workspace.show_project(name: str) -> dict[str, object]` | Show one project configuration. |
| `automata.workspace.resolve_path` | `automata.workspace.resolve_path(path: str) -> dict[str, object]` | Resolve one workspace path safely. |
| `automata.workspace.init` | `automata.workspace.init(name: str) -> dict[str, object]` | Initialize a workspace project registry. |
| `automata.workspace.add_project` | `automata.workspace.add_project(name: str, path: str) -> dict[str, object]` | Add one workspace project. |
| `automata.workspace.update_project` | `automata.workspace.update_project(name: str, path: str | None = None) -> dict[str, object]` | Update one workspace project. |
| `automata.workspace.remove_project` | `automata.workspace.remove_project(name: str) -> dict[str, object]` | Remove one workspace project. |

## automata.terminal

| Canonical tool | Signature | Summary |
| --- | --- | --- |
| `automata.terminal.create` | `automata.terminal.create(id: str, kind: str = "python", purpose: str = "") -> dict[str, object]` | Create a sibling terminal. |
| `automata.terminal.start` | `automata.terminal.start(id: str, argv: Sequence[str]) -> dict[str, object]` | Start a direct-argv program terminal. |
| `automata.terminal.run` | `automata.terminal.run(code: str, id: str = "main", timeout_ms: int = 30000) -> dict[str, object]` | Run Python code in a terminal. |
| `automata.terminal.read` | `automata.terminal.read(id: str = "main", cursor: str | None = None, limit: int = 16384) -> dict[str, object]` | Read bounded terminal output from a cursor. |
| `automata.terminal.wait` | `automata.terminal.wait(id: str = "main", cursor: str | None = None, timeout_ms: int = 30000) -> dict[str, object]` | Wait for terminal state or output at a cursor. |
| `automata.terminal.notify` | `automata.terminal.notify(id: str, cursor: str | None = None) -> dict[str, object]` | Register a bounded notification subscription. |
| `automata.terminal.status` | `automata.terminal.status(id: str) -> dict[str, object]` | Read one terminal status projection. |
| `automata.terminal.list` | `automata.terminal.list() -> Sequence[dict[str, object]]` | List visible terminals for the caller. |
| `automata.terminal.interrupt` | `automata.terminal.interrupt(id: str) -> dict[str, object]` | Interrupt the active run. |
| `automata.terminal.terminate` | `automata.terminal.terminate(id: str, reason: str, transcript_ref: str) -> dict[str, object]` | Retire a terminal into a tombstone. |
| `automata.terminal.update` | `automata.terminal.update(id: str, purpose: str) -> dict[str, object]` | Update terminal purpose metadata. |
