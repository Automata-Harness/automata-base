# Terminal event stress, concurrency and reload-under-load (T-15)

Date: 2026-12-25. Status: implemented and verified by T-15.

## Stress harness and tracing

`python/replen_runtime/terminal_stress.py` is the committed randomized
stress harness and CLI:

```sh
PYTHONPATH=python uv run --frozen python -m replen_runtime.terminal_stress \
  --schedules 1000 --reload-schedules 100 \
  --trace-out stress-trace.jsonl --reload-trace-out reload-trace.jsonl
```

Each schedule is seeded and records trace events with operation sequence,
terminal event sequence, cursor, notification event id, run id and generation.
The invariant checker verifies contiguous event sequences and cursors,
exactly-once notification delivery and unique pending ids, monotonic durable
delta sequences across consume/reload, snapshot terminal/pending consistency,
compaction tool catalog and journal schema/generations. Schedules cover
compaction begin/end/restore, quick completions, concurrent long runs and
interrupts, notification coalescing/delivery, clean reload and running-crash
reload with active subscriptions. Reload schedules additionally stage config/
provider TOML, failed plugin manifests/imports/syntax, successful plugin swaps,
permission tightening, old-call drain, same-terminal new-generation calls,
compaction snapshots, notifications and crash reload.

## Defects found, root causes and fixes

Fix commit: `replen-base d5a12c7c9db1b08049b78f3bb761a7a9d76d89f9` (all
six fixes and stress harness below). Baseline failing-before logs are archived
in `/tmp/opencode/evidence/T-15/`.

1. **Concurrent Python runs corrupted process stdout/stderr.**
   - Symptom: two concurrent terminal runs used process-global
     `contextlib.redirect_stdout/stderr`; one worker restored another worker's
     event stream as `sys.stdout`, losing host output and cross-contaminating
     terminal output.
   - Trace: baseline `test_concurrent_terminal_runs_isolate_output_and_restore_stdout`
     failed with `sys.stdout` equal to `_EventStream` instead of the original
     stream.
   - Root cause/fix: replaced global redirects with a ref-counted
     thread-routed stdio proxy (`_ThreadRoutedStream`/`_route_stdio`) mapping
     worker thread id to its `_EventStream` and delegating non-terminal threads
     to the saved original streams.
   - Regression: `test_concurrent_terminal_runs_isolate_output_and_restore_stdout`.

2. **Delta sequence numbers were reused after consume/reload.**
   - Symptom: `_record_delta` derived seq from `len(deltas)+1`; consuming
     cleared the list and the next batch restarted at seq 1, so clients could
     not distinguish new events from old ones.
   - Trace: baseline `test_delta_sequence_survives_consume_and_reload` failed
     `assert 1 > 1`.
   - Root cause/fix: durable per-chat `_delta_seq` counter persisted as
     `delta_seq` in the registry store and restored on load (with legacy
     max-seq fallback).
   - Regression: `test_delta_sequence_survives_consume_and_reload`.

3. **Run start did not emit a running-state delta.**
   - Symptom: `terminal_run` persisted run_started event but emitted no delta,
     leaving delta-only clients on stale idle state.
   - Trace: baseline `test_run_start_emits_running_state_delta` found no
     running delta.
   - Root cause/fix: record a `state` delta after run_started under the lock.
   - Regression: `test_run_start_emits_running_state_delta`.

4. **Duplicate active subscriptions produced duplicate notifications.**
   - Symptom: auto-subscribe plus repeated explicit `terminal_notify` for the
     same active caller/terminal/run created multiple active subscriptions and
     queued duplicate completion notifications.
   - Trace: baseline test saw `3 == 1` active subscriptions.
   - Root cause/fix: `_add_subscription` reuses an active matching
     subscription (terminal, owner, caller, run id, read-only) before appending.
   - Regression: `test_duplicate_notify_while_running_reuses_active_subscription`.

5. **Daemon restart lost interrupted notifications for active subscriptions.**
   - Symptom: `_load_state` marked running terminals interrupted and appended
     an event/unread increment before subscriptions were loaded, but never
     queued the `interrupted` notification to active subscriptions.
   - Trace: baseline restart test had `pending == []`.
   - Root cause/fix: track newly interrupted sessions during load and publish
     `interrupted` notifications after subscriptions load.
   - Regression: `test_restart_reload_publishes_interrupted_notification_for_active_subscription`.

6. **Plugin generation hash ignored package implementation content.**
   - Symptom: swapping a plugin/tool implementation in a new directory with
     the same namespace/tool names did not change the host/plugin generation
     hash, defeating hot-reload/journal generation identity.
   - Trace: baseline `test_package_generation_hash_tracks_package_content`
     returned identical `gen-f66ab...` before/after content change.
   - Root cause/fix: `_package_generation_payload` now includes a content hash
     of package files (excluding `__pycache__`/pyc), and staging/commit
     invalidates the package generation cache atomically.
   - Regression: `test_package_generation_hash_tracks_package_content`.

## Reload-under-load evidence

`ReloadController` stages immutable candidates and commits atomically under
the host lock: TOML validation, plugin descriptor validation/staged package
build, permission policy swap, atomic config/provider file replace, package
cache/descriptor/generation swap, and retired package drain. Failure matrix
covers invalid manifest, syntax error and import error; failed stages leave the
old generation callable. Old in-flight calls complete on v1 while new calls in
existing terminals use v2, tightened permissions deny the next write without
side effects, and journal spans keep old components while post-commit actions
record new components. Crash reload preserves compaction state, marks the
running terminal interrupted and keeps pending notifications.

## Evidence and remaining risks

- Raw logs and traces: `/tmp/opencode/evidence/T-15/` (trace JSONL, sample
  traces, summary, ruff/ty/pytest exits, baseline failing-before logs).
- 1000 randomized general schedules + 100 reload schedules completed with zero
  lost/duplicated/reordered events and zero stale terminal state; see
  `stress-summary.json` and `stress-trace.jsonl`.
- Remaining limitations: stdout routing is thread-local so child threads
  spawned by user code write to the host fallback stream; fixed-clock patches
  are process-global and serialized (T-17); reload-under-load uses the Python
  host staging controller while daemon Rust/provider/Go-plugin pipeline wiring
  remains T-26/T-27/T-28; kernel Landlock/seccomp enforcement of the reloaded
  terminal process remains T-03/T-16.
