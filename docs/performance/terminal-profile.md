# Terminal lifecycle, snapshot, journal and RPC profile baseline (T-18)

Date: 2026-12-25. Status: baseline captured before T-19 optimization.
Harness commit: replen-base 833f51a9934354d6f2b0733953ef5088543d384d
(profiled code revision c7fba9c9fe4edb363dfb7c59f993aa67113b0ef9).

## Command and environment

```sh
PYTHONPATH=python uv run --frozen python -m replen_runtime.terminal_profile \
  --output profile-run.json
```

- platform: Linux-7.3.10-arch1-1-x86_64-with-glibc2.44
- cpu_model: AMD Ryzen 7 2700X Eight-Core Processor
- cpu_count: 16
- memory_total: 32776456 kB
- python: 3.14.10
- rustc: rustc 1.100.0 (0ef1bc386 2026-11-09)
- cargo: cargo 1.100.0 (3acc79c0c 2026-11-05)
- git_commit: c7fba9c9fe4edb363dfb7c59f993aa67113b0ef9

Fixture: deterministic workspace with one worker terminal, 30 samples per lifecycle operation, 12 RPC/direct samples, 10 per-tool samples, snapshot fixtures at 1/8/16 terminals with 80 events/terminal (16/128/256 KB transcript text), 30 journal actions, 3 restart reloads, 16-terminal RSS child, cProfile and tracemalloc hotspots. Raw outputs: /tmp/opencode/evidence/T-18/profile-run1.json and profile-run2.json.

## Lifecycle latency (ms)

| Operation       |   n | run1 p50 | run1 p95 | run1 p99 | run2 p50 | run2 p95 | run2 p99 | mean/stddev run1 |
| --------------- | --: | -------: | -------: | -------: | -------: | -------: | -------: | ---------------: |
| terminal_create |  14 |   16.870 |   29.552 |   29.584 |   17.674 |   26.845 |   29.550 |   18.450 / 7.322 |
| terminal_run    |  30 |   73.253 |  114.516 |  117.660 |   74.091 |  114.240 |  120.194 |  76.446 / 24.449 |
| terminal_read   |  30 |   93.033 |  111.446 |  116.020 |   90.984 |  120.275 |  126.430 |  92.688 / 11.208 |
| terminal_wait   |  30 |  126.429 |  149.107 |  151.122 |  142.350 |  170.002 |  173.133 | 126.869 / 10.910 |
| terminal_notify |  30 |  251.164 |  276.913 |  292.240 |  254.170 |  287.824 |  302.876 | 249.978 / 18.953 |
| first_output    |  15 |  113.432 |  161.097 |  178.557 |  103.755 |  156.004 |  159.392 | 114.928 / 37.109 |

## RPC and per-tool latency (ms)

| Metric                      |   n | run1 p50 | run1 p95 | run2 p50 | run2 p95 | mean/stddev run1 |
| --------------------------- | --: | -------: | -------: | -------: | -------: | ---------------: |
| direct_dispatch             |  12 |    0.872 |    0.987 |    0.969 |    1.188 |    0.899 / 0.125 |
| rpc_socket                  |  12 |    1.592 |    2.021 |    1.508 |    1.765 |    1.681 / 0.261 |
| tool_fs_stat                |  10 |   10.294 |   13.053 |    9.732 |   12.510 |   10.710 / 1.089 |
| tool_fs_read                |  10 |   10.657 |   12.579 |    9.549 |   10.153 |   10.843 / 0.703 |
| tool_todo_list_items        |   3 |   17.032 |  243.813 |   15.254 |  223.676 | 91.637 / 107.612 |
| rpc_overhead_ms (p50 delta) |   - |    0.721 |        - |    0.539 |        - |                - |

## Snapshot CPU and token size (events stored in registry but not embedded in summary snapshot)

| Terminals | Events/terminal | Transcript chars | Snapshot chars | Approx tokens (chars/4) | run1 p50 ms | run1 p95 ms | run2 p50 ms | run2 p95 ms |
| --------: | --------------: | ---------------: | -------------: | ----------------------: | ----------: | ----------: | ----------: | ----------: |
|         1 |              80 |            16150 |            631 |                     158 |       0.117 |       0.136 |       0.110 |       0.161 |
|         8 |              80 |           128080 |           2551 |                     638 |       0.416 |       0.538 |       0.430 |       0.566 |
|        16 |              80 |           256480 |           4755 |                    1189 |       0.849 |       0.987 |       0.731 |       1.123 |

Default budget (8000 chars) snapshots remained untruncated in all cases; transcript events are stored in the registry and contribute to persist/reload cost, while summary snapshots stay bounded.

## Journal, compaction, restart and memory

| Metric            |            n |                         run1 p50 |                run1 p95 |                  run2 p50 |              run2 p95 | note                                          |
| ----------------- | -----------: | -------------------------------: | ----------------------: | ------------------------: | --------------------: | --------------------------------------------- |
| journal_append    |           30 |                           49.154 |                  90.092 |                    44.864 |                82.706 | 62 records, 196798 bytes                      |
| compaction_hook   |           15 |                           59.913 |                  63.415 |                    53.901 |                56.103 |                                               |
| restart_reload    |            3 |                           45.366 |                  50.333 |                    42.263 |                42.552 |                                               |
| memory RSS (run1) | 3 child runs | baseline 26726400 B / 1 terminal | 16 terminals 27062272 B | many per-terminal 22391 B | single-extra 126976 B | RSS child noise; 16-terminal delta is primary |
| memory RSS (run2) | 3 child runs | baseline 26791936 B / 1 terminal | 16 terminals 27045888 B | many per-terminal 16930 B |      single-extra 0 B | RSS child noise; 16-terminal delta is primary |

## Bottleneck ranking and hotspot evidence

Top ranking (run1 p50/p95 ms, evidence):

1. `terminal_notify`: p50 251.164 ms, p95 276.913 ms. Evidence: full registry persist/redaction per notification queue. Proposed T-19 target: append-only notification persistence.
2. `tool_todo_list_items`: p50 17.032 ms, p95 243.813 ms. Evidence: REPL-Tool package worker fork/pipe call. Proposed T-19 target: cache warm worker results and reduce worker startup overhead.
3. `terminal_run`: p50 73.253 ms, p95 114.516 ms. Evidence: journal append + Python worker thread + full registry persist/redaction. Proposed T-19 target: incremental journal/state persistence and lazy redaction.
4. `journal_append`: p50 49.154 ms, p95 90.092 ms. Evidence: journal append + persist_cpu_top: [{"function": "_persist", "file": "/workspace/replen-base/python/replen_runtime/terminal_host.py", "line": 898, "calls": 7, "cumtime_ms": 21.1258}, {"function": "redact", "file": "/workspace/replen-base/python/replen_runtime/redaction.py", "line": 73, "calls": 7, "cumtime_ms": 13.3715}]. Proposed T-19 target: avoid full-history journal/state re-encode on each append.
5. `compaction_hook`: p50 59.913 ms, p95 63.415 ms. Evidence: begin_compaction snapshot + compaction_restore + end_compaction. Proposed T-19 target: reuse bounded snapshot cache within compaction window.
6. `restart_reload`: p50 45.366 ms, p95 50.333 ms. Evidence: registry JSON decode/validation + interrupted terminal events. Proposed T-19 target: streaming registry decode and lazy journal validation.
7. `snapshot_16_terminals`: p50 0.849 ms, p95 0.987 ms. Evidence: snapshot_cpu_top: [{"function": "<lambda>", "file": "/workspace/replen-base/python/replen_runtime/terminal_profile.py", "line": 653, "calls": 7, "cumtime_ms": 14.1732}, {"function": "snapshot", "file": "/workspace/replen-base/python/replen_runtime/terminal_host.py", "line": 5081, "calls": 7, "cumtime_ms": 14.1422}]. Proposed T-19 target: incremental/bounded snapshot serialization and transcript trimming.
8. `rpc_overhead`: p50 0.721 ms, p95 None ms. Evidence: SocketTransport roundtrip minus direct dispatch p50. Proposed T-19 target: keep persistent RPC connection and avoid repeated frame overhead.

cProfile snapshot top (run1): <lambda> 14.1732ms/7 calls; snapshot 14.1422ms/7 calls; \_bounded_snapshot 13.7243ms/7 calls; redact 11.4864ms/7 calls; redact_text 4.7522ms/924 calls.

cProfile persist top (run1): \_persist 21.1258ms/7 calls; redact 13.3715ms/7 calls; redact_text 5.1234ms/903 calls; \_session_to_dict 4.1235ms/7 calls; deepcopy 4.0667ms/21 calls.

tracemalloc snapshot top (run1): /usr/lib/python3.14/tracemalloc.py:551 128B/1 blocks; /workspace/replen-base/python/replen_runtime/terminal_profile.py:656 128B/1 blocks.

## Repeatability and variance

Two identical full runs were captured back to back. p50/p95 differences were small relative to the measured values except RSS single-terminal noise (child process RSS baseline moved by ~0.1 MB, so the 16-terminal per-terminal delta is the reported memory figure). Snapshot CPU stayed sub-millisecond at 16 terminals; the dominant cost across lifecycle, journal, compaction and restart is full registry/journal persistence and recursive redaction (\_persist + Redactor.redact), with REPL-Tool first-call worker startup as the largest tail latency.

## T-19 targets

- Reduce full-state persist/redaction overhead on host actions: target >=50% p50 reduction for terminal_notify and >=30% p95 reduction for terminal_run/journal_append without weakening durability, ordering, cursors or secret redaction.
- Reduce compaction snapshot/restore cost: target >=30% p50 reduction for compaction_hook and no p95 regression in snapshot generation.
- Reduce REPL-Tool cold-call tail: target lower first-call p95 for replen.todo.list_items via warm worker reuse/startup reduction.
- Preserve RPC overhead (currently sub-millisecond delta) and all contract tests.
