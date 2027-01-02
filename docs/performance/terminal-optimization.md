# Terminal persistence, snapshot and cold-call optimization (T-19)

Date: 2026-12-25. Status: implemented and verified by T-19.
Fix commit: replen-base 063597a6e84252713fdad50df6888a319eb92dd0.

## Changes

- State persistence no longer recursively redacts the entire already-redacted state on every write; tombstone reason/transcript_ref and snapshot generated_from are redacted at source. JournalRecord.to_dict results are cached for immutable records, and redundant handler-level persists in create/update/notify/terminate were removed so journal intent/outcome persistence remains the single durable write path.
- Snapshot generation returns already-redacted terminal summaries, notifications, tombstones and subscriptions without a second full recursive redaction pass.
- Redactor combines token-shape patterns into one compiled regex pass.
- Package loading is namespace-lazy (todo call loads only todo) and package manifest discovery is cached by manifest size/mtime/sha256 signature so repeated hosts avoid re-parsing bundled tool.toml prompts; the profile fixture now provides session_dir so replen.todo.list_items executes successfully.

## Before/after comparison (same harness, two runs each)

Baseline revision 833f51a was checked out in a temporary worktree with the current terminal_profile.py copied in so fixture, sample counts, machine and harness were identical; the T-18 raw archived runs used the earlier harness fixture without session_dir and are retained separately.

| Metric (mean of two runs)         | Before (ms) | After (ms) | Change |
| --------------------------------- | ----------: | ---------: | -----: |
| lifecycle terminal_notify p50     |     234.586 |     23.862 | -89.8% |
| lifecycle terminal_notify p95     |     476.142 |     27.283 | -94.3% |
| lifecycle terminal_run p50        |      80.846 |     13.862 | -82.9% |
| lifecycle terminal_run p95        |     117.610 |     21.073 | -82.1% |
| lifecycle terminal_read p50       |     100.786 |     15.424 | -84.7% |
| lifecycle terminal_read p95       |     119.157 |     17.719 | -85.1% |
| lifecycle terminal_wait p50       |     123.828 |     19.058 | -84.6% |
| lifecycle terminal_wait p95       |     140.651 |     21.206 | -84.9% |
| lifecycle terminal_create p50     |      22.152 |      3.164 | -85.7% |
| lifecycle terminal_create p95     |      34.860 |      4.714 | -86.5% |
| lifecycle first_output p50        |     114.483 |     51.744 | -54.8% |
| lifecycle first_output p95        |     175.892 |     73.291 | -58.3% |
| journal_append p50                |      89.423 |     10.727 | -88.0% |
| journal_append p95                |     147.534 |     17.438 | -88.2% |
| compaction_hook p50               |      92.207 |      9.110 | -90.1% |
| compaction_hook p95               |     101.333 |      9.835 | -90.3% |
| restart_reload p50                |      45.232 |     21.000 | -53.6% |
| restart_reload p95                |      50.592 |     22.335 | -55.9% |
| rpc/tool direct_dispatch p50      |       1.405 |      1.123 | -20.0% |
| rpc/tool direct_dispatch p95      |       2.460 |      1.230 | -50.0% |
| rpc/tool rpc_socket p50           |       3.469 |      1.929 | -44.4% |
| rpc/tool rpc_socket p95           |       3.976 |      2.160 | -45.7% |
| rpc/tool tool_fs_stat p50         |      19.343 |     11.478 | -40.7% |
| rpc/tool tool_fs_stat p95         |      29.255 |     15.696 | -46.3% |
| rpc/tool tool_fs_read p50         |      17.397 |     11.104 | -36.2% |
| rpc/tool tool_fs_read p95         |      25.920 |     12.435 | -52.0% |
| rpc/tool tool_todo_list_items p50 |      27.208 |     17.642 | -35.2% |
| rpc/tool tool_todo_list_items p95 |     370.789 |    128.005 | -65.5% |
| rpc_overhead p50                  |       2.064 |      0.806 | -60.9% |
| snapshot 1 terminals p50          |       0.147 |      0.066 | -55.6% |
| snapshot 8 terminals p50          |       0.545 |      0.150 | -72.6% |
| snapshot 16 terminals p50         |       1.029 |      0.270 | -73.7% |

## Targets and results

- Persist/redaction target >=50% p50 terminal_notify and >=30% p95 terminal_run/journal_append: achieved -89.8% notify p50, -82.1% run p95, -88.2% journal_append p95.
- Compaction target >=30% p50 reduction and no snapshot p95 regression: achieved -90.1% compaction_hook p50; snapshot 16-terminal p50 improved -73.7% (1.029 -> 0.270 ms).
- REPL-Tool cold-call tail: todo p95 370.789 -> 128.005 ms (-65.5%) via lazy namespace loading and discovery caching; remaining ~128 ms is one-time worker process startup and is documented as a residual cold-start cost.
- No p95 regression beyond threshold: all measured paths improved; sub-millisecond RPC and dispatch comparisons were also rechecked with an interleaved microbenchmark (baseline p50 ~0.99-1.23 ms vs current ~1.00-1.09 ms, within noise floor) and contract tests pass unchanged.

## Contract and verification evidence

- Contract suites unchanged: 100 terminal/adversarial/profile/optimization pytest tests pass, including secret redaction across state/snapshot/journal/artifacts, crash recovery, replay/fork, ACL, stress 1000+100 (prior evidence), adversarial corpus and profile smoke.
- New guard tests: python/tests/test_terminal_optimization.py (tombstone/generated_from redaction, persist no recursive redaction, namespace-lazy package cache).
- Raw before/after JSON/logs and exits: /tmp/opencode/evidence/T-19/.
- Remaining risk: first REPL-Tool call still starts a package worker (~100-200 ms p95); worker pooling or persistent per-call transport is a future optimization. No public API or cursor/durability semantics changed.
