# Terminal protocol and UI review (T-13)

Date: 2026-12-25. Status: implemented and verified by T-13.

## Protocol projection

The daemon web snapshot now carries a terminal projection derived from the
session transcript and, when available, live terminal events:

- `terminals`: per-terminal summaries with `id`, `purpose`, `state`
  (idle/running/exited/interrupted/terminated), `read_only`, `cursor`,
  `unread`, `runs` and ordered `events`.
- `terminal_snapshot`: closed `replen.terminal-snapshot.v1` envelope with
  sequence, read-only flag, terminals, tombstones, subscriptions, pending
  notifications and budget.
- `terminal_deltas`: ordered `replen.terminal-delta.v1` records carrying
  events with durable cursor/seq; `rebuild_from_snapshot` applies deltas
  idempotently so reconnect from a snapshot/cursor rebuilds an identical
  transcript.
- Event kinds cover run boundaries (`run_started` with `kind: run_boundary`
  metadata), output deltas, semantic cells (diff/table/markdown), run
  completion and terminal state. Unknown kinds render through a bounded text
  fallback instead of being dropped.

Observer snapshots are marked `read_only: true` and `observer: true`; every
terminal and event is read-only and observer actions are refused with
`terminal.read_only` (HTTP 403). Owner terminal actions (`terminal_run`,
`terminal_interrupt`, `terminal_terminate`, `terminal_create`) update the
projection and broadcast through SSE.

## Client rendering and sanitization

TUI, Web/WASM and GUI consume the same terminal fields. Terminal runs replace
archived REPL cell-card rendering (legacy transcript cell blocks are skipped when
terminals are present, and the active rrepl tool returns tool.removed), show purpose/state/unread/read-only badges and attach
semantic cells to their run. Observers have no input/run/interrupt/terminate
controls; the TUI composer and Web composer are replaced by a read-only notice.
Rendered ANSI/control sequences are stripped or replaced, markdown HTML is
escaped, markdown links/images are reduced to visible labels, and text is
bounded before rendering. Rendered terminal ANSI is never returned to model
context.

## Evidence and residual risks

- Protocol tests: `replen-web/tests/terminal_protocol.rs` (projection,
  delta reconnect, run boundary, semantic cell, unknown fallback, observer
  read-only).
- TUI golden/state tests: `replen-tui/crates/replen-tui/tests/terminal_view.rs`
  plus golden frame `tests/golden/terminal-view-120x48.txt`; MCP-driven
  screenshots/checks in `replen-tui/tests/tui/mcp_terminal.py`.
- Web Playwright owner/observer/live-output/read-only reload checks and
  screenshots in `replen-daemon/tests/web/run.mjs` (artifacts
  `terminal-owner.png`, `terminal-observer.png`).
- Sanitization unit tests in both `replen-web` and `replen-ui-web`.

Residual: terminal UI edits for program terminals and full visual rework remain
T-14/T-30..T-37; the protocol projection currently derives demo/daemon cells
from transcript blocks, while the Python host remains authoritative for live
terminal execution.
