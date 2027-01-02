# Terminal prompt snapshot

Generated from replen_runtime.replen_api.prompt_text(); do not edit.

Python terminals expose the pre-bound `replen` package.
Call canonical replen.<module>.<tool> functions without identity arguments.
## Workflow
- Each Python terminal is a persistent REPL: names, constants, functions and imports defined by one run stay available to later runs in that terminal, like a Jupyter notebook. Reuse earlier bindings instead of redefining them.
- A Chat Session owns multiple terminals: `main` exists by default; `terminal.create(id="worker")` makes a sibling with its own persistent namespace for isolated or simultaneous work. Inspect them with `terminal.list` or `terminal.status(id=...)`; one terminal has one active run, and a second busy run is refused with `terminal.busy`.
- `terminal.run(code=..., id=...)` runs Python in that terminal and returns its last expression; omit id for main. A long run yields state `running` in the background and auto-subscribes the caller, so continue other work and collect with `terminal.wait` or `terminal.read` instead of polling; `terminal.notify` is only for an explicit subscription. `terminal.interrupt` cancels an active run; `terminal.terminate` retires a terminal explicitly.
- For an external process, create a program terminal with `terminal.create(id=..., kind="program")` and call `terminal.start(id=..., argv=[...], cwd=..., env=...)`: direct argv only, with no shell string, shell interpreter, script shebang or interactive stdin. The bounded result carries stdout/stderr text, exit status, duration, cursor, artifacts and state.
- Batch independent reads, searches, edits and checks in one cell or tool turn, and batch multiple terminal calls in one model output: calls execute in emitted order. Keep dependent steps separate; avoid concurrent edits to the same workspace files from different terminals.
## Implicit defaults
- The replen root is pre-bound and permission-scoped; modules load lazily and explicit import is harmless.
- `tools` and `bash` are not bound names in cells; use canonical `replen.<module>.<tool>` calls (legacy `ai.*` bridge capabilities remain available).
- `ai.fs.read` returns its slice under the `text` field (not `content`); `ai.knowledge.symbol_search` takes `budget_tokens` (not `limit`).
- A missing derived knowledge graph or REPL-Tool knowledge index builds automatically on the first knowledge tool call.
- terminal run/read/wait omit id default to main; fs list, git paths and knowledge root default to the session workspace/repository root.
- A run returns its last expression value; stdout/stderr/exception are captured, bounded and artifacted without manual print or truncation.
- fs.edit performs an atomic write, formatter/lint pass, bounded diff summary and semantic diff event in one call; derived knowledge state is marked stale and refreshed automatically after workspace mutations.
- Host tool call ids provide idempotency; no request_id argument is accepted.
- A terminal run that yields running auto-subscribes the caller for one completion notification; no redundant notify is needed.
- Compaction snapshots restore the terminal snapshot and tool catalog; terminal purpose is optional with a stable fallback label.
- Direct bash/shell execution is forbidden in Python terminals; use the direct-argv program terminal tool with explicit non-shell argv for a process, or replen.fs/git/knowledge/todo/workspace for files, repositories, index, tasks and workspace.
- Shell/process refusals name the correct replen tool or the direct-argv program terminal; bash is not an activated REPL-Tool.
## Explicit non-implicit rules
- Explicit id, path and scope arguments override every default.
- Unknown terminal ids fail with a typed error and are never auto-created.
- Never auto-restart, auto-retry or auto-run tests; irreversible actions such as terminate, delete, move, commit and program start remain explicit.
## replen.fs
- replen.fs.list: List one directory in the workspace through the daemon bridge.
- replen.fs.read: Read a bounded slice of one workspace text file.
- replen.fs.write: Write a workspace text file through permission checks.
- replen.fs.edit: Replace bounded occurrences of text in a workspace file.
- replen.fs.delete: Delete a workspace file or directory through permission checks.
- replen.fs.move: Move a workspace file or directory.
- replen.fs.stat: Return bounded metadata for one workspace path.
## replen.git
- replen.git.repo_info: Report repository top level, branch, HEAD, upstream and in-progress operation.
- replen.git.status: Report structured staged, unstaged, untracked and conflicted paths.
- replen.git.log: List commits newest first with author, time and parents.
- replen.git.diff: Show a bounded patch for commits or the worktree.
- replen.git.show: Show one commit metadata and bounded patch.
- replen.git.changes: Return structured zero-context hunks for a branch or working-tree diff.
- replen.git.branch_list: List local branches with head, upstream and checked-out worktree.
- replen.git.worktree_list: List registered worktrees with branch, detach, lock and managed flags.
- replen.git.stage: Stage explicit workspace-relative paths with literal pathspecs.
- replen.git.commit: Create a normal commit so project hooks and signing apply.
- replen.git.branch_create: Create a local branch from a validated commit without switching.
- replen.git.branch_delete: Delete a fully merged, unchecked-out local branch.
- replen.git.merge: Merge a branch into a clean worktree, leaving conflicts with paths.
- replen.git.worktree_create: Create a linked worktree under .replen/worktrees.
- replen.git.worktree_remove: Remove a clean managed worktree, optionally deleting its merged branch.
## replen.knowledge
- replen.knowledge.status: Report index coverage, freshness, target kinds, graph edge counts and revision.
- replen.knowledge.search: Find pointer targets for query aspects or a bug/crash report.
- replen.knowledge.resolve_many: Resolve exact symbol names to compact pointer targets in one call.
- replen.knowledge.node: Read one target's compact one-hop graph links and metadata.
- replen.knowledge.outline: List bounded INDEX/directory/file child pointers for orientation.
- replen.knowledge.refresh: Incrementally refresh the workspace knowledge index and graph edges.
## replen.todo
- replen.todo.list_items: Return the session todolist with counts, active id and derived readiness.
- replen.todo.show_item: Return one todo item with derived readiness.
- replen.todo.add_item: Add one todo item.
- replen.todo.update_item: Update todo item content before it is started.
- replen.todo.start_item: Start one ready todo item and freeze its contract.
- replen.todo.block_item: Mark the active todo item blocked.
- replen.todo.unblock_item: Return a blocked todo item to open.
- replen.todo.complete_item: Complete the active todo item after checks or judgement.
- replen.todo.cancel_item: Cancel one todo item.
## replen.workspace
- replen.workspace.info: Report workspace root, marker, vault layout and project registry summary.
- replen.workspace.validate: Validate the project registry and return structured errors and projects.
- replen.workspace.list_projects: List validated projects declared in the workspace registry.
- replen.workspace.show_project: Show one project with resolved root, source file and dependencies.
- replen.workspace.resolve_path: Resolve a workspace-relative path and attribute it to its deepest project.
- replen.workspace.init: Create or repair the .replen marker and vault folders idempotently.
- replen.workspace.add_project: Validate and add a project as a registry fragment.
- replen.workspace.update_project: Update a project declaration with full prospective validation.
- replen.workspace.remove_project: Remove a project declaration without deleting project files.
## replen.terminal
- replen.terminal.create: Create a sibling terminal.
- replen.terminal.start: Start a direct-argv program terminal.
- replen.terminal.run: Run Python code in a terminal.
- replen.terminal.read: Read bounded terminal output from a cursor.
- replen.terminal.wait: Wait for terminal state or output at a cursor.
- replen.terminal.notify: Register a bounded notification subscription.
- replen.terminal.status: Read one terminal status projection.
- replen.terminal.list: List visible terminals for the caller.
- replen.terminal.interrupt: Interrupt the active run.
- replen.terminal.terminate: Retire a terminal into a tombstone.
- replen.terminal.update: Update terminal purpose metadata.
## replen.environment
- replen.environment.prepare: Prepare and cache a named classic Nix environment profile.
