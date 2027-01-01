# Old REPL cells vs explicit terminals vs implicit terminals benchmark (T-20)

Date: 2026-12-25. Status: implemented and verified by T-20.

## Preregistered protocol and rubric

Frozen protocol: benchmarks/repl-terminals/protocol.json (schema replen.repl-terminals-benchmark.protocol/1, status frozen, frozen_baseline_revision 063597a6e84252713fdad50df6888a319eb92dd0).
Task fixtures: benchmarks/repl-terminals/tasks.json (7 tasks: bug fix with tests, knowledge query, direct fs edit+diff, multi-terminal parallel analysis, long run with notification, compaction/resume continuity, shell-forbidden recovery).
Mode: offline deterministic reference executor (provider/model reference-script, temperature 0, max_tokens 4096, no network/model call). Live provider runs require operator credentials and explicit provider/model naming; no credentials are available in pre-production.
Rubric: task acceptance check, model turns/actions, tool/cell calls, failed/refused calls, reference estimated tokens (ceil(chars/4) over system prompt, assistant action text and bounded observations), reference cost micro-credits (input 500000 / output 1500000 per million), wall time, plus notification delivery, semantic diff events, compaction retention and journal records. Repetitions: 3 per task/arm (63 runs).

Reproduce:

```sh
PYTHONPATH=python uv run --frozen python -m replen_runtime.terminal_benchmark \
  --output report.json --check-baseline benchmarks/repl-terminals/baseline.json
```

## Aggregate results (3 repetitions x 7 tasks = 21 runs per arm)

| Arm                |      Success | Tool calls mean | Turns mean | Failed/refused mean | Tokens in mean | Tokens out mean | Cost micros mean | Wall ms mean (stddev) | Notifications | Semantic diffs | Compaction retained |
| ------------------ | -----------: | --------------: | ---------: | ------------------: | -------------: | --------------: | ---------------: | --------------------: | ------------: | -------------: | ------------------: |
| legacy_cells       | 21/21 (100%) |           1.714 |      1.857 |               0.143 |          58.29 |           37.71 |            85.57 |         10.63 (17.67) |         0.000 |          0.000 |                 14% |
| explicit_terminals | 21/21 (100%) |           4.714 |      4.857 |               0.143 |         550.71 |           90.71 |           411.29 |         66.64 (34.42) |         0.143 |          0.286 |                 14% |
| implicit_terminals | 21/21 (100%) |           2.286 |      2.429 |               0.143 |         359.00 |           47.57 |           250.57 |         55.98 (28.99) |         0.143 |          0.286 |                 14% |

## Per-task results (success/tool calls/turns)

| Task                     | legacy_cells                       | explicit_terminals                  | implicit_terminals                 |
| ------------------------ | ---------------------------------- | ----------------------------------- | ---------------------------------- |
| bug-fix-with-tests       | 3/3, 2.0 calls, 2.0 turns, 96 tok  | 3/3, 7.0 calls, 7.0 turns, 1062 tok | 3/3, 3.0 calls, 3.0 turns, 594 tok |
| compaction-resume        | 3/3, 2.0 calls, 3.0 turns, 85 tok  | 3/3, 4.0 calls, 5.0 turns, 530 tok  | 3/3, 2.0 calls, 3.0 turns, 353 tok |
| fs-edit-diff             | 3/3, 2.0 calls, 2.0 turns, 94 tok  | 3/3, 3.0 calls, 3.0 turns, 506 tok  | 3/3, 1.0 calls, 1.0 turns, 341 tok |
| knowledge-query          | 3/3, 2.0 calls, 2.0 turns, 90 tok  | 3/3, 4.0 calls, 4.0 turns, 513 tok  | 3/3, 1.0 calls, 1.0 turns, 233 tok |
| long-program-notify      | 3/3, 1.0 calls, 1.0 turns, 70 tok  | 3/3, 5.0 calls, 5.0 turns, 560 tok  | 3/3, 3.0 calls, 3.0 turns, 351 tok |
| multi-terminal-parallel  | 3/3, 1.0 calls, 1.0 turns, 131 tok | 3/3, 6.0 calls, 6.0 turns, 830 tok  | 3/3, 4.0 calls, 4.0 turns, 660 tok |
| shell-forbidden-recovery | 3/3, 2.0 calls, 2.0 turns, 106 tok | 3/3, 4.0 calls, 4.0 turns, 489 tok  | 3/3, 2.0 calls, 2.0 turns, 314 tok |

## Analysis

- implicit vs explicit: tool calls 51.52% reduction, turns 50.0% reduction, tokens 36.61% reduction, success delta 0.0.
- implicit vs legacy: tool calls -33.33% reduction, turns -30.77% reduction, tokens -323.51% reduction, success delta 0.0.
- Legacy cells can remain compact for simple single-cell tasks, while terminal arms add explicit notification, semantic diff, program-terminal and compaction snapshot evidence.
- This is an offline deterministic reference-executor benchmark (provider/model reference-script), not a live model or leaderboard claim; live provider runs require credentials and explicit provider/model settings.

Answers to the item questions:

- Implicit terminals reduce explicit boilerplate: -51.52% tool calls, -50.0% turns and -36.61% reference tokens vs explicit terminals, with zero success-rate regression (21/21 vs 21/21) and matching notification/diff/compaction evidence.
- Terminals meet old cells on task success (100% both) and provide required terminal capabilities (notifications 0.143/run, semantic diff 0.286/run, program-terminal start and compaction snapshot restore). In this deterministic reference script the legacy cell arm uses fewer tool calls/turns and fewer reference tokens on simple tasks because one Python cell can perform multiple file operations with a shorter prompt; this is recorded as a surface tradeoff rather than hidden, and no success regression was found.
- No blocker or success regression requires a new follow-up item; a future optimization could reduce implicit terminal prompt/tool-schema token overhead while preserving capabilities.

## Evidence and reviewer check

- Raw report and baseline: benchmarks/repl-terminals/baseline.json (63 runs, actions, journal excerpts, environment metadata, protocol, aggregates, analysis).
- Evidence directory /tmp/opencode/evidence/T-20/: baseline report, reproduction run1/run2 logs and JSON, baseline-check exit 0, pytest/ruff/ty/docs exits.
- Reviewer check: command reproduced from a fresh shell twice (repro1/repro2) with identical deterministic aggregates and wall times within tolerance; baseline check exit 0; sign-off opencode 2026-12-25.
- Limitations: offline reference executor, not a live model/leaderboard score; token estimates are chars/4; live provider execution is owner-credential-gated and must name provider/model/settings.
