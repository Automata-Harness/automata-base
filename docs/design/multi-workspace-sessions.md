# Multi-workspace sessions

Status: implementation plan, 2026-12-28. Target: one multi-workspace daemon
process, workspace-scoped session databases, TUI folder navigation, and
GUI/web views over every registered workspace.

## Invariants

- One `replend` process owns every workspace runtime. There is one discovery
  record, one HTTP/web surface and one socket namespace for clients.
- A session belongs to exactly one workspace. Its durable event log stays at
  `<workspace>/.replen/sessions/<session>/events.sqlite`.
- A workspace runtime keeps its own config layers, trust gate, permission
  policy, provider/generation manager, plugin runtime, event-log root, protocol
  hub and private socket. Nothing from one workspace is evaluated under
  another workspace's policy.
- GUI and web see every session in every registered workspace. The TUI sees the
  sessions of its focused workspace.
- Two TUI processes focused on the same workspace share that workspace's
  session list. Each TUI keeps its own selected session.
- A TUI can focus any directory at any time. Focusing a directory that is not a
  workspace registers and bootstraps it.

## Daemon

New `WorkspaceSupervisor` in `replen-daemon`:

- Owns `BTreeMap<PathBuf, WorkspaceHandle>` and `BTreeMap<SessionId, PathBuf>`.
- `ensure(root)` canonicalizes the path, bootstraps `.replen`, resolves the
  workspace's layers, builds its runtime, binds its private socket, loads its
  persisted sessions and indexes their ids.
- `list(filter)` returns the union, or one workspace's sessions.
- Routes every session method to the owning workspace before dispatch.
- Persists the workspace registry at `<machine state>/workspaces.json`
  (atomic write, `0700` directory, `0600` file).
- On startup, loads the registry, ensures each entry, then the initial
  `--root`.
- Refuses a session id already owned by a different workspace.
- Marks a workspace missing when its root or `.replen` disappears; it is not
  deleted implicitly.

Each workspace runtime reuses the existing single-workspace construction:
`ensure_workspace_ready`, `Layers::discover`, `resolve`,
`GenerationManager`, `PluginRuntime`, `SessionEventLogs`, `TurnHost`, `Hub`.
The initial workspace keeps the `--socket` path. Additional sockets use
`<machine state>/workspaces/<key>/run/replen.sock`.

The daemon starts one web server. Workspace workers run with the embedded web
server disabled. The web server receives a `WorkspaceControl` implementation
from the supervisor so it can add a workspace at runtime.

## Workspace control

The socket protocol stays one workspace per hub. The web layer owns the
aggregate:

- `POST /api/action {"type":"workspace_ensure","workspace":"<path>"}`
  starts a workspace runtime at runtime and returns the merged snapshot.
- `/api/tui/state` reads `X-Replen-Focus-Workspace` and filters the TUI
  session list to that workspace.
- `/api/state` and the web frontend read the unfiltered state and see every
  workspace.
- `session.create` stays a per-workspace hub method; the multi-runtime routes
  it to the selected workspace.

## Web and UI state

`replen-daemon/crates/replen-web`:

- `DaemonRuntime` holds one protocol client per workspace and one global
  `DaemonUi`.
- `DaemonSession` gains `workspace` and per-workspace `last_seq`.
- Per-workspace event subscriptions merge into the global state.
- Snapshots carry `workspace` on every session row and a `workspaces` array.
- Actions route by session id to the owning workspace client.
- `new_session` uses its `workspace` field; absent means the selected
  session's workspace, else the initial workspace.
- HTTP header `X-Replen-Focus-Workspace` filters the TUI snapshot.
- GUI/web requests omit the header and receive every session.
- The active session remains daemon-global, so TUIs focused on the same
  workspace share the selected session; each TUI still stores its own
  per-workspace selection.

## TUI

- `:cd <path>` and a fuzzy folder picker switch the focused workspace.
- Focus switches update the two headers, refetch state, and restore this TUI's
  last session for that workspace.
- Per-TUI store: `<workspace>/.replen/state/tui-sessions.json`, keyed by
  `--instance` / `REPLEN_TUI_INSTANCE`, else TTY, then
  `TMUX_PANE`/`WT_SESSION`/`TERM_SESSION_ID`/`KITTY_WINDOW_ID`, else
  `default`. Locked read-modify-write, atomic rename, `0600`.
- `Ctrl+N` creates a session in the focused workspace.
- The TUI tab strip lists only the focused workspace's sessions.
- The selected session is daemon-global; two TUIs on the same workspace share
  it, which is the intended "share sessions" behaviour. The per-instance store
  keeps their last selection across focus switches and restarts.

## GUI and web

- Both receive the unfiltered snapshot and show every session grouped by
  workspace.
- Selecting a session changes the global active session; actions route to its
  workspace.
- New sessions default to the selected session's workspace; a workspace picker
  chooses another.
- "Add workspace" calls `workspace.ensure`.
- No new single-instance limits.

## Discovery

- `workspaces.json` is the machine registry.
- A workspace is registered by the TUI, GUI/web add-folder, `--workspace`, or
  daemon startup.
- Optional `workspace.scan_roots` walks configured roots for
  `.replen/sessions` on startup/refresh. The daemon never scans the whole
  filesystem implicitly.

## Compatibility

- Single-workspace `replend serve --root` keeps working; it is a one-entry
  supervisor.
- Existing sessions are discovered from their workspace event logs.
- Sessions mislabeled by the old cosmetic "new session in another workspace"
  action remain under the daemon root and are shown there.
- Old clients that omit the new fields keep using the initial workspace.

## Tests

- Daemon: two workspaces; create, list, prompt and cancel in each; policy and
  event-log isolation; restart restores both; duplicate id refused.
- Web: aggregate snapshot; focus filter; view projection; action routing;
  workspace.ensure at runtime.
- TUI: `:cd` and picker; store per workspace; two TUIs same workspace share
  sessions; two TUIs different workspaces keep independent views.
- GUI/web: grouped list, cross-workspace selection, new-session workspace.
- Existing single-workspace tests and gates stay green.

## Phases

1. Protocol fields and workspace supervisor; single-workspace behavior
   unchanged.
2. Multi-workspace web runtime and HTTP focus/view headers.
3. TUI navigation and per-workspace view store.
4. GUI/web grouping and workspace picker.
5. Docs, migration notes, pins and gates.
