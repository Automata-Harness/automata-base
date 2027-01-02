# Performance, scale and soak budgets

Replen tracks two complementary performance surfaces:

- **Deterministic benchmark corpus** (`docs/benchmarks.md`): six fixture tasks
  reporting pass/fail, cost, wall time and tokens against a committed baseline.
- **Scale and soak gate** (`scripts/perf/scale_bench.py`): repeated (5+ reps)
  measurements of large-session web snapshots, synthetic 10k-event replay,
  server RSS/disk/fd growth and a bounded soak loop. Thresholds live in
  `scripts/perf/thresholds.json`; `--gate` fails on any regression and
  `--soak` runs the bounded recovery/leak loop.

## Workloads and method

1. **Large session snapshot** (`web_state`): start `replen-web`, reset the
   deterministic `long` scenario (96 cells), warm once then time repeated
   `GET /api/state` and `GET /api/tui/state` fetches. Report median/p95 latency,
   payload bytes, server RSS (from `/proc/<pid>/status` VmRSS) and workspace
   state disk bytes.
2. **Large event replay** (`event_replay`): generate 10,000 versioned event
   records, encode/write/read/decode and fold a deterministic projection in
   three reps; report median/p95 latency, event bytes and pass rate. This is a
   synthetic event-volume workload (the durable store's own Python/Rust tests
   cover SQLite specifics; the size gives a repeatable upper-bound check).
3. **Soak** (`--soak`): repeat reset + snapshot fetches and event replay for
   the configured iterations, sampling RSS/fd/disk before and after; fail if
   memory/fd growth exceeds thresholds and verify replay checksum stays stable.

Thresholds are stored in `scripts/perf/thresholds.json` and include p95
latency, payload size, RSS, replay latency/size, soak growth and iteration
count. Runs print JSON and optionally write `--out`; a threshold miss exits 1,
a missing tool exits 2 (never green).

## Baseline and after

The local evidence table in `/tmp/opencode/evidence/QA-03/` records baseline
and post-change runs for the same commit, with medians/p95, RSS, disk and fd
counts. The committed thresholds are the regression contract; the CI
`perf-smoke` job builds the web backend and runs `--mode quick --gate` so a
regression fails before merge/release. Mutation proof:
`--gate --thresholds <tightened-file>` exits 1 on the synthetic regression and
is recorded in the QA-03 evidence.

## Capacity and tuning

Measured capacities are workload-specific and documented with each run. For
large sessions keep the TUI on `/api/tui/state`/`/api/tui/context` (lean
payload), prefer graph warm-up after indexing, and keep `.replen/index` and
session logs on a local disk with enough headroom for WAL growth. Image/log
retention and generated web assets remain ignored runtime data; disk growth in
soak is bounded by the per-run event-log fixture and cleanup. Full browser
memory profiling and long-duration multi-hour soak on stable hardware remain
owner-run production checks; this gate is deterministic and CI-sized.

## Terminal UI protocol and rendering budgets

The terminal-first Web/TUI/GUI surfaces share the projection in
`replen-web/src/terminal.rs` and enforce bounded rendering in
`replen-ui-web`:

| Surface budget                      | Limit                                                                                                              | Test / evidence                                                                                                  |
| ----------------------------------- | ------------------------------------------------------------------------------------------------------------------ | ---------------------------------------------------------------------------------------------------------------- |
| Terminal transcript events rendered | 512 most recent events per terminal; omission marker names hidden count                                            | `replen-ui-web` `terminal_tabs_replay_journal_observer_and_bounds`                                               |
| Replay journal runs rendered        | 64 most recent runs per terminal; omission marker names hidden count                                               | `replen-ui-web` `large_terminal_output_render_is_bounded_and_fast`                                               |
| Expanded replay detail events       | 64 most recent events per run                                                                                      | `replen-ui-web` `terminal_tabs_replay_journal_observer_and_bounds`                                               |
| Large-output render bound           | 5,000-event terminal fixture renders under 200,000 DOM bytes and under 250 ms locally                              | `cargo test -p replen-ui-web --lib large_terminal_output_render_is_bounded_and_fast`                             |
| Reconnect rebuild bound             | 10,000 terminal snapshot+deltas rebuild under 2,000 ms                                                             | `cargo test -p replen-web --test terminal_protocol hostile_terminal_events_and_large_reconnect_stay_bounded`     |
| Cross-surface parity                | Web/TUI/GUI owner projections equal; observer projection read-only; snapshot+deltas rebuild equals full projection | `cargo test -p replen-web --test terminal_protocol multi_surface_snapshot_observer_and_reconnect_are_equivalent` |

The TUI `/api/events` replacement is a compact `{epoch, revision}` stream at `/api/tui/events`; the fixture sends a 24-byte signal instead of a ~410 KiB snapshot, and the scale gate carries `tui_signal_bytes` / `tui_signal_update_ms` thresholds. Conversation rendering incrementally reuses the unchanged transcript prefix (including a bounded 4,096-entry Markdown flow cache) and skips whole-transcript fingerprinting when the interactive loop supplies its revision generation. Terminal views cache the built terminal document per generation/layout, and lean TUI snapshots omit the web-only terminal envelope and hidden transcript while projecting terminals without cloning delta records, and `/api/tui/state` actually serves that lean projection (fixture long scenario: 164,611 bytes vs 406,885 for `/api/state`; p95 ~64 ms vs ~92 ms locally).

Set `REPLEN_TUI_PROFILE_LOG=<path>` to record frame loop phases (`fetch_ms`, `render_ms`, `total_ms`) whenever a frame exceeds `REPLEN_TUI_STALL_MS` (default 50 ms); `REPLEN_TUI_PROFILE_ALL=1` records every frame.

Run `python3 scripts/perf/tui_live_stress.py --cells 24 --output 8192` for the end-to-end live-daemon plus PTY TUI workload: it records TUI frame phases (`feed_parse_ms`, `fetch_ms`, `parse_ms`, `render_ms`, and key-input `input_ms` via `REPLEN_TUI_PROFILE_LOG`), CPU/RSS/thread counts for web, daemon and TUI, and fails when render p95 > 100 ms, fetch p95 > 200 ms, loop p95 > 250 ms, thread growth > 4 or RSS growth > 200 MiB. A 48-cell, 16 KiB-output local run recorded 46 live frames: fetch p95 42.95 ms, render p95 3.72 ms, loop-work p95 47.72 ms, lean state 291,824 bytes versus full web state 693,512 bytes, TUI CPU 6.5% (2 threads), web 64.9% (22 threads), daemon 44.4% (11 threads), with zero thread growth; the 24-cell gate run passed with no violations.

Run the live-daemon REPL burst stress test with `REPLEN_STRESS_CELLS=24 REPLEN_STRESS_OUTPUT=8192 cargo test --release -p replen-web --test daemon daemon_mode_tui_stress_repl_burst_stays_responsive -- --nocapture`; it starts `replend`, runs real REPL cells, and reports lean versus full snapshot bytes and p95 latency.

Run `cargo run --release -p replen-tui --example bench_render -- 160 640 1600` for deterministic render scaling across tabs, streaming updates, idle frames, search, detached scroll and session switch. Accepted cold-paint budget for that 1600-block corpus: Conversation cold <= 150 ms, session switch <= 150 ms, streaming update <= 10 ms, and DebugRaw cold <= 50 ms; observed local release ranges are 54-99 ms cold/switch, ~2-3 ms streaming and 4-10 ms DebugRaw. A regression past these budgets blocks completion.

The scale gate (`scripts/perf/scale_bench.py --mode quick --gate` and
`--mode soak --gate`) remains the end-to-end regression contract for Web
snapshot latency/bytes, server RSS/fd growth and 10k-event replay. T-35
evidence under `/tmp/opencode/evidence/T-35/` records a quick run and a
24-iteration soak run passing all thresholds (Web state p95 under 100 ms,
payload 404,200 bytes, RSS ~30-35 MiB, 0 fd growth, stable 10k replay
checksum). Re-run both commands after changing terminal rendering bounds or
the `/api/state` projection.
