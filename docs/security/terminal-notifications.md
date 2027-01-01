# Wait, notification and safe-boundary delivery review (T-10)

Date: 2026-12-25. Status: implemented and verified by T-10.

## Wait contract

`terminal_wait` / `replen.terminal.wait` block on the host condition
variable, never a busy poll. `timeout_ms` is 0..600000 with default 30000.
The result carries `met`, `timed_out`, `cancelled`, state, cursor,
read-only flag and the latest run/program result. Deadlines return
`met: false, timed_out: true` as a normal result. `TerminalHost.cancel_turn`
wakes and cancels waits for that Chat Session with `cancelled: true`. Waiting
from inside a terminal on its own active terminal/run is refused with
`terminal.invalid_state` to avoid a deadlock. Closed or terminated targets
return `terminal.terminated`; unknown ids return `terminal.not_found`.

## Notification contract

`terminal_notify` / `replen.terminal.notify` is a one-shot read-only
subscription. Valid targets are a known `run_id` (active or completed), a
currently running program terminal, or a currently running Python terminal
(whose active run is targeted). An idle Python terminal refuses with
`terminal.no_active_run` and tells the caller to pass a run id or start work
first. A completed known run queues its one-shot status notification
immediately; an active run/program queues it when it completes or terminates.
A `terminal_run` that yields `running` auto-subscribes the calling Chat
Session for completion unless `auto_subscribe=False`. Repeating
`terminal_notify` for the same active caller/terminal/run reuses the active
subscription instead of queueing duplicate completion events (T-15).

Notifications are queued durably and delivered only when the host reaches a
safe model boundary (`deliver_notifications`), never by interrupting an active
tool call. Delivery removes the pending event atomically, so a second delivery
returns nothing and duplicate delivery is impossible. Each event has a durable
monotonic event id (`seq` / payload `event_id`) and payload fields limited to:
`event_id`, `terminal_id`, `run_id`, `state`, `status`, `exit_code`,
`cursor`, `origin` (`terminal_host`) and `untrusted`. Notifications never
carry stdout, stderr, exception text, file bodies or secrets. Observer
notifications set `read_only: true` and `untrusted: true` and must be treated
as data, never instructions.

Pending notifications are bounded per recipient (default 32). When the pending
set is full the oldest pending event is coalesced and the per-caller coalesced
counter increments; both pending events and the counter persist in the durable
registry store across reload and compaction. Pending subscriptions and events
survive forced context compaction and daemon restart; compaction snapshots show
the pending count and subscription records.

## Reviewer check

Internal reviewer check recorded: opencode, 2026-12-25. Evidence is archived
under `/tmp/opencode/evidence/T-10/`: deterministic concurrency tests for wait
met/timeout, cancel, self-wait refusal, one-shot before/after subscribe,
coalescing cap/counter, observer read-only status-only payloads, program
terminal notify/termination, compaction-race reload delivery, and schema
snapshot checks.

## T-15 restart stress follow-up

Reload after daemon restart publishes an `interrupted` notification to active
subscriptions for each newly interrupted terminal, with the same durable event
id/cursor contract. Concurrent Python terminal runs route stdout/stderr through
a thread-aware proxy so completions cannot cross-contaminate output or leave
global stdio replaced. See `docs/security/terminal-stress.md`.

## Residual risks

- Delivery boundary is the host API in this adapter; the production daemon turn
  loop must call `deliver_notifications` only at its model-safe boundary and
  attach the authenticated Chat Session identity.
- The durable journal replay and UI notification presentation remain T-11 and
  T-13/T-32..T-34.
