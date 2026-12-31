//! Hand-written prompts for the two REPL modules the runtime itself owns.
//!
//! `ai.aio` and `ai.stat` are bound by the Python runtime rather than declared
//! as capabilities on the bridge, so their prompts live here and every host
//! appends them to the bridge's namespace prompts. The runtime receives the
//! same text through `AUTOMATA_MODULE_PROMPTS` and exposes it as
//! `ai.aio.__prompt__` and `ai.stat.__prompt__`.

/// The hand-written prompt for `ai.aio`.
pub const AIO_PROMPT: &str = r"### ai.aio
Namespace: ai.aio
Available tools: sleep, gather, timeout, run

Purpose:
  The only concurrency a cell may have: asyncio is not importable, so the
  runtime owns one event loop and exposes four calls on it.

When to use / when not to use:
  Use it when a task benefits from waiting on several waits or coroutines at
  once. Do not use it to start background work that outlives a cell; a cell's
  work must finish before it returns.

How to use:
  sleep(seconds) awaits a delay; gather(*awaitables) awaits all and returns
  their results in order; timeout(seconds, awaitable) awaits one and raises
  TimeoutError when the bound passes; run(awaitable) drives one to completion
  from a cell that is not itself inside the loop. Async functions a cell writes
  can await sleep, gather and timeout.

Good practices:
- Await the awaitables inside a cell's async function and call ai.aio.run once
  at the top level of the cell.
- Combine independent waits with gather.

Bad practices:
- Do not try to import asyncio or create a second event loop.
- Do not call ai.aio.run from inside a coroutine already running on the loop.
- Do not leave a task running after the cell returns.";

/// The hand-written prompt for `ai.stat`.
pub const STAT_PROMPT: &str = r"### ai.stat
Namespace: ai.stat
Available tools: verdict, score, preference

Purpose:
  Record the session's own judgments about its work: a checkable verdict, a
  reasoned score and a pairwise preference.

When to use / when not to use:
  Use verdict when a claim can be checked (an exit code, an artifact or a test);
  use score sparingly for a subjective judgment; use preference at session end
  between two approaches the session actually took. Do not record a claim you
  cannot evidence.

How to use:
  verdict(label, ok, evidence) requires evidence as `kind:detail` where kind is
  exit, artifact or test (for example exit:0, artifact:path, test:name).
  score(value, why) takes a 1-10 integer and a one-line reason.
  preference(left, right, chosen) requires chosen to name left or right.

Good practices:
- Name the exact checkable evidence in verdict, and claim ok honestly.
- Give one concrete reason for a score.
- Compare real approaches you tried in preference.

Bad practices:
- Do not pass uncheckable evidence or an empty reason.
- Do not use score as a substitute for a verdict that evidence can settle.
- Do not prefer an approach you did not actually take.";

/// The canonical `automata.fs` prompt for the pre-bound package.
pub const AUTOMATA_FS_PROMPT: &str = r"### automata.fs
Namespace: automata.fs
Available tools: list, read, write, edit, delete, move, stat

Purpose:
  Workspace-confined file reads and writes through the canonical automata package.

When to use / when not to use:
  Use read/list/stat for inspection and write/edit/delete/move for changes. Do not use shell commands or Python file APIs; do not use it for git history or knowledge search.

How to use:
  read(path, offset=0, limit=2000) returns the text slice (line offset and count);
  list(path='.') returns entry objects {name, kind, bytes};
  stat(path) returns metadata; write(path, content) writes one file; edit(path, old, new, count=1) replaces bounded text; delete(path, recursive=False) removes a path; move(source, destination) moves a path.

Good practices:
- Read or stat before editing and keep paths workspace-relative.
- Use edit for small changes and write for new files.

Bad practices:
- Do not use shell commands for file work.
- Do not pass paths outside the workspace.";

/// The canonical automata module prompts supplied alongside the bridge prompts.
#[must_use]
pub const fn canonical_prompts() -> [(&'static str, &'static str); 1] {
    [("automata.fs", AUTOMATA_FS_PROMPT)]
}

/// The runtime-owned module prompts, in namespace order.
#[must_use]
pub const fn prompts() -> [(&'static str, &'static str); 2] {
    [("aio", AIO_PROMPT), ("stat", STAT_PROMPT)]
}
