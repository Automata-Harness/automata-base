# Durable terminal registry and snapshots (T-09)

Date: 2026-12-25. Status: implemented and verified by T-09.

## Durable store

When `TerminalHost` receives a `state_dir`, it persists the per-Chat-Session
terminal registry to `state_dir/terminal-registry.json` (schema
`automata.terminal-registry-store.v1`, directory mode 0700, file mode 0600)
with atomic replace. The store contains:

- per-chat policy profile (`terminal-default`) and limits
  (`max_terminals`, `max_purpose_chars`);
- each terminal's id, owner chat, kind, purpose, state, timestamps, current run,
  cursor/unread delivery position, runs/last-result summary, program metadata
  and result, transcript events and interrupt reason;
- retired tombstones with reason, timestamp and transcript reference;
- archived transcripts, pending subscriptions, pending notifications,
  notification sequence, registry deltas, compaction flags and the redacted
  action journal;
- full-output artifacts under `state_dir/artifacts/<sha256>`.

On reload after daemon restart, every previously live terminal is marked
`interrupted` with reason `daemon_restart`, a `terminal_state` event is
appended, active processes are cleared, and transcripts, tombstones,
subscriptions, pending notifications and journal entries are preserved. Active
subscriptions for newly interrupted terminals receive an `interrupted`
notification after reload (T-15), and interrupted events remain exactly-once.
A live program process group is killed by `TerminalHost.close()`; reload never
reports a live terminal as `idle`.

## Snapshots, deltas and compaction

`TerminalHost.snapshot(caller_chat, chat_session_id, generated_from=...,
max_chars=8000)` generates a compact snapshot directly from the daemon
registry (never a conversation summary). It carries the T-01 snapshot fields
plus optional `sequence`, `compacting`, `tombstones`, `subscriptions`,
`pending_notifications` and `budget` (`max_chars`, `used_chars`,
`truncated`). `sequence` is the append-only journal sequence, so T-11 intent
and outcome records advance it by two per action; the golden snapshots were
intentionally regenerated for that schema-semantic change. Lists are
deterministically ordered and trimmed until the compact JSON fits
`max_chars`.

`pending_deltas(chat_session_id, consume=False)` returns registry deltas
(`automata.terminal-delta.v1`, kinds `created`, `updated`, `terminated`,
`state`) recorded when terminals are created/updated/terminated and when a
run starts/completes, including terminals created from inside Python via
`automata.terminal.create`; no `terminal_list` call is required. Delta
`seq` is a durable per-chat monotonic counter persisted in `delta_seq`;
consuming a batch clears the pending list without reusing sequence numbers
(T-15). Concurrent Python terminal runs isolate stdout/stderr per terminal
through a thread-routed stream proxy and restore process stdout/stderr after
all runs drain.

`begin_compaction` / `end_compaction` mark a forced context-compaction window.
Notifications queued during the window remain durable; `deliver_notifications`
drains a caller's pending notifications exactly once, including across a host
reload, and snapshots expose pending notifications/subscriptions until delivery.

## Golden snapshots

`docs/golden/terminal-snapshots/` contains deterministic golden snapshots for
zero non-main terminals, one helper terminal, many terminals under a 1200-char
budget, and mixed idle/running/exited/terminated/long-id states. The golden
files are generated with a fixed millisecond clock and compared byte-for-byte
by `python/tests/test_terminal_durability.py`.

## Stress and reload verification (T-15)

`python/automata_runtime/terminal_stress.py` is the seeded randomized stress
harness and CLI (`python -m automata_runtime.terminal_stress --schedules 1000
--reload-schedules 100`). It records trace events by operation sequence,
terminal event sequence, cursor and notification event id; checks contiguous
terminal events/cursors, exactly-once notifications, monotonic durable deltas,
snapshot consistency, journal schema/generations and compaction restore; and
runs reload-under-load stages for config/provider swaps, failed plugin stages,
successful plugin swaps, permission tightening, old-call drain, compaction and
restart. See umbrella `docs/security/terminal-stress.md` for the debug report
and evidence.
