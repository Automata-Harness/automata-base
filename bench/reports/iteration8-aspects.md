# Knowledge benchmark report — iteration8-aspects

Method: fixed task suite `bench/knowledge/tasks.json`; tool-output tokens counted as ceil(chars/4);
naive_db = SQLite FTS5 over 40-line file windows + snippet, then read window;
naive_grep = grep-line search + read window; knowledge = pointer-only `tools.knowledge.search` + exact-range read.
Search/read outputs are serialized compactly for token accounting; no model inference cost is included.

Index build: `{"files": 1426, "index_targets": 34249, "knowledge_refresh_seconds": 30.85, "naive_db_build_seconds": 0.61, "refresh": {"config_targets": 4, "indexed_files": 1426, "ok": true, "removed_files": 0, "revision": 1, "targets": 34249, "unchanged_files": 0, "updated_files": 1426}}`

## Overall

| arm        | success | success rate | total tokens | mean tokens | tokens/success | tokens on success | calls on success | mean calls |
| ---------- | ------: | -----------: | -----------: | ----------: | -------------: | ----------------: | ---------------: | ---------: |
| knowledge  |   17/23 |        73.9% |        17010 |      739.57 |        1000.59 |            768.41 |            1.824 |      1.739 |
| naive_db   |    8/23 |        34.8% |        28000 |     1217.39 |         3500.0 |            1200.0 |              2.0 |        2.0 |
| naive_grep |    6/23 |        26.1% |        42840 |     1862.61 |         7140.0 |            1562.0 |              1.5 |      2.043 |

## Per category

| category    | arm        | success | mean tokens | mean calls |
| ----------- | ---------- | ------: | ----------: | ---------: |
| codename    | knowledge  |     2/3 |      393.33 |        1.0 |
| codename    | naive_db   |     0/3 |      276.67 |        1.0 |
| codename    | naive_grep |     0/3 |       355.0 |        1.0 |
| doc         | knowledge  |     3/4 |      630.25 |        1.0 |
| doc         | naive_db   |     2/4 |      591.25 |        1.0 |
| doc         | naive_grep |     2/4 |     1320.25 |        1.0 |
| external    | knowledge  |     1/1 |       556.0 |        1.0 |
| external    | naive_db   |     0/1 |       696.0 |        1.0 |
| external    | naive_grep |     0/1 |      1066.0 |        1.0 |
| identifier  | knowledge  |     2/2 |       654.5 |        2.0 |
| identifier  | naive_db   |     0/2 |      2632.0 |        4.0 |
| identifier  | naive_grep |     0/2 |      3527.0 |        4.0 |
| negative    | knowledge  |     1/2 |       188.5 |        1.0 |
| negative    | naive_db   |     0/2 |       596.5 |        1.0 |
| negative    | naive_grep |     0/2 |      1161.5 |        1.0 |
| orientation | knowledge  |     1/3 |      523.33 |        1.0 |
| orientation | naive_db   |     1/3 |      541.33 |        1.0 |
| orientation | naive_grep |     1/3 |     1176.33 |        1.0 |
| symbol      | knowledge  |     7/8 |     1187.12 |      2.875 |
| symbol      | naive_db   |     5/8 |      2003.5 |      3.125 |
| symbol      | naive_grep |     3/8 |     2815.25 |       3.25 |

## Per-task results

| task                   | category    | knowledge success/tokens/calls | naive_db success/tokens/calls | naive_grep success/tokens/calls |
| ---------------------- | ----------- | ------------------------------ | ----------------------------- | ------------------------------- |
| code-kestrel           | codename    | PASS / 510 / 1                 | FAIL / 264 / 1                | FAIL / 118 / 1                  |
| code-marlin            | codename    | PASS / 182 / 1                 | FAIL / 11 / 1                 | FAIL / 1 / 1                    |
| code-orchid            | codename    | FAIL / 488 / 1                 | FAIL / 555 / 1                | FAIL / 946 / 1                  |
| doc-absorb-index       | doc         | PASS / 660 / 1                 | FAIL / 611 / 1                | PASS / 1260 / 1                 |
| doc-context-fusion     | doc         | PASS / 629 / 1                 | FAIL / 553 / 1                | FAIL / 1441 / 1                 |
| doc-extension-surfaces | doc         | PASS / 602 / 1                 | PASS / 493 / 1                | PASS / 1424 / 1                 |
| doc-security-claims    | doc         | FAIL / 630 / 1                 | PASS / 708 / 1                | FAIL / 1156 / 1                 |
| ext-lighthouse         | external    | PASS / 556 / 1                 | FAIL / 696 / 1                | FAIL / 1066 / 1                 |
| id-corpus-index        | identifier  | PASS / 544 / 2                 | FAIL / 2657 / 4               | FAIL / 3861 / 4                 |
| id-load-manifest       | identifier  | PASS / 765 / 2                 | FAIL / 2607 / 4               | FAIL / 3193 / 4                 |
| neg-quantum            | negative    | FAIL / 274 / 1                 | FAIL / 600 / 1                | FAIL / 1266 / 1                 |
| neg-zephyr             | negative    | PASS / 103 / 1                 | FAIL / 593 / 1                | FAIL / 1057 / 1                 |
| ori-graph              | orientation | PASS / 531 / 1                 | FAIL / 491 / 1                | PASS / 1178 / 1                 |
| ori-policy             | orientation | FAIL / 512 / 1                 | FAIL / 521 / 1                | FAIL / 1212 / 1                 |
| ori-repl-tools         | orientation | FAIL / 527 / 1                 | PASS / 612 / 1                | FAIL / 1139 / 1                 |
| sym-bridge-call        | symbol      | FAIL / 1516 / 4                | FAIL / 2751 / 4               | FAIL / 3719 / 4                 |
| sym-impact             | symbol      | PASS / 1339 / 4                | FAIL / 2683 / 4               | FAIL / 3307 / 4                 |
| sym-parse-file         | symbol      | PASS / 1951 / 4                | PASS / 1966 / 3               | FAIL / 3264 / 4                 |
| sym-parse-grant        | symbol      | PASS / 849 / 2                 | PASS / 2236 / 4               | PASS / 1712 / 2                 |
| sym-reader             | symbol      | PASS / 685 / 2                 | FAIL / 2807 / 4               | FAIL / 3274 / 4                 |
| sym-repl-mcp-wrap      | symbol      | PASS / 664 / 2                 | PASS / 1231 / 2               | PASS / 1938 / 2                 |
| sym-retrieve           | symbol      | PASS / 1746 / 3                | PASS / 1159 / 2               | PASS / 1860 / 2                 |
| sym-validate-slug      | symbol      | PASS / 747 / 2                 | PASS / 1195 / 2               | FAIL / 3448 / 4                 |

## Knowledge vs naive_db

- Success: knowledge 17/23 vs naive_db 8/23
- Mean tokens: knowledge 739.57 vs naive_db 1217.39 (-39.2%)
- Mean tool calls: knowledge 1.739 vs naive_db 2.0 (-13.0%)
- Per-task token wins/losses: 16/7; success wins/losses: 11/2

## Knowledge vs naive_grep

- Success: knowledge 17/23 vs naive_grep 6/23
- Mean tokens: knowledge 739.57 vs naive_grep 1862.61 (-60.3%)
- Mean tool calls: knowledge 1.739 vs naive_grep 2.043 (-14.9%)
- Per-task token wins/losses: 21/2; success wins/losses: 11/0

## Task notes

- `sym-parse-file`: knowledge selected `crates/replen-repl-tools/src/lib.rs:529-544:None` (success=True)
- `sym-retrieve`: knowledge selected `crates/replen-knowledge/src/absorb_retrieve.rs:361-371:None` (success=True)
- `sym-bridge-call`: knowledge selected `crates/replen-workflow-host/src/host.rs:3178-3191:None` (success=False)
- `sym-repl-mcp-wrap`: knowledge selected `python/replen_runtime/ai/repl_mcp.py:101-109:None` (success=True)
- `sym-parse-grant`: knowledge selected `crates/replen-repl-tools/src/lib.rs:651-688:None` (success=True)
- `sym-reader`: knowledge selected `crates/replen-graph/src/queries.rs:1978-1980:None` (success=True)
- `sym-impact`: knowledge selected `crates/replen-graph/src/queries.rs:1046-1079:None` (success=True)
- `sym-validate-slug`: knowledge selected `crates/replen-repl-tools/src/lib.rs:690-707:None` (success=True)
- `doc-absorb-index`: knowledge selected `crates/replen-knowledge/src/absorb_index.rs` (success=True)
- `doc-context-fusion`: knowledge selected `crates/replen-knowledge/src/fusion.rs` (success=True)
- `doc-extension-surfaces`: knowledge selected `docs/extensions.md` (success=True)
- `doc-security-claims`: knowledge selected `crates/replen-kernel/PROTOCOL.md` (success=False)
- `code-kestrel`: knowledge selected `crates/replen-knowledge/src/fusion.rs` (success=True)
- `code-marlin`: knowledge selected `crates/replen-cli/src/extensions.rs` (success=True)
- `code-orchid`: knowledge selected `crates/replen-tui/src/render.rs` (success=False)
- `ext-lighthouse`: knowledge selected `external:lighthouse` (success=True)
- `ori-repl-tools`: knowledge selected `crates/replen-tools` (success=False)
- `ori-graph`: knowledge selected `crates/replen-graph` (success=True)
- `ori-policy`: knowledge selected `crates/replen-policy` (success=False)
- `id-load-manifest`: knowledge selected `crates/replen-repl-tools/src/lib.rs:1006-1019:None` (success=True)
- `id-corpus-index`: knowledge selected `crates/replen-knowledge/src/absorb_index.rs:232-235:None` (success=True)
- `neg-quantum`: knowledge selected `None` (success=False)
- `neg-zephyr`: knowledge selected `None` (success=True)
