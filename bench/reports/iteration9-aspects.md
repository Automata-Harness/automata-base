# Knowledge benchmark report — iteration9-aspects

Method: fixed task suite `bench/knowledge/tasks.json`; tool-output tokens counted as ceil(chars/4);
naive_db = SQLite FTS5 over 40-line file windows + snippet, then read window;
naive_grep = grep-line search + read window; knowledge = pointer-only `tools.knowledge.search` + exact-range read.
Search/read outputs are serialized compactly for token accounting; no model inference cost is included.

Index build: `{"files": 1425, "index_targets": 34244, "knowledge_refresh_seconds": 30.08, "naive_db_build_seconds": 0.65, "refresh": {"config_targets": 4, "indexed_files": 1425, "ok": true, "removed_files": 0, "revision": 1, "targets": 34244, "unchanged_files": 0, "updated_files": 1425}}`

## Overall

| arm        | success | success rate | total tokens | mean tokens | tokens/success | tokens on success | calls on success | mean calls |
| ---------- | ------: | -----------: | -----------: | ----------: | -------------: | ----------------: | ---------------: | ---------: |
| knowledge  |   18/23 |        78.3% |        28690 |     1247.39 |        1593.89 |            632.67 |            1.611 |      1.739 |
| naive_db   |    8/23 |        34.8% |        28758 |     1250.35 |        3594.75 |           1205.88 |              2.0 |        2.0 |
| naive_grep |    6/23 |        26.1% |        43168 |     1876.87 |        7194.67 |            1562.0 |              1.5 |      2.043 |

## Per category

| category    | arm        | success | mean tokens | mean calls |
| ----------- | ---------- | ------: | ----------: | ---------: |
| codename    | knowledge  |     3/3 |      285.33 |        1.0 |
| codename    | naive_db   |     0/3 |      192.33 |        1.0 |
| codename    | naive_grep |     0/3 |       316.0 |        1.0 |
| doc         | knowledge  |     2/4 |      630.25 |        1.0 |
| doc         | naive_db   |     2/4 |       602.5 |        1.0 |
| doc         | naive_grep |     2/4 |      1316.5 |        1.0 |
| external    | knowledge  |     1/1 |       556.0 |        1.0 |
| external    | naive_db   |     0/1 |       617.0 |        1.0 |
| external    | naive_grep |     0/1 |       954.0 |        1.0 |
| identifier  | knowledge  |     2/2 |       654.5 |        2.0 |
| identifier  | naive_db   |     0/2 |      2632.0 |        4.0 |
| identifier  | naive_grep |     0/2 |      3527.0 |        4.0 |
| negative    | knowledge  |     2/2 |       103.5 |        1.0 |
| negative    | naive_db   |     0/2 |       583.0 |        1.0 |
| negative    | naive_grep |     0/2 |      1154.5 |        1.0 |
| orientation | knowledge  |     2/3 |      556.67 |        1.0 |
| orientation | naive_db   |     1/3 |      541.33 |        1.0 |
| orientation | naive_grep |     1/3 |     1176.33 |        1.0 |
| symbol      | knowledge  |     6/8 |     2696.38 |      2.875 |
| symbol      | naive_db   |     5/8 |      2137.5 |      3.125 |
| symbol      | naive_grep |     3/8 |      2888.5 |       3.25 |

## Per-task results

| task                   | category    | knowledge success/tokens/calls | naive_db success/tokens/calls | naive_grep success/tokens/calls |
| ---------------------- | ----------- | ------------------------------ | ----------------------------- | ------------------------------- |
| code-kestrel           | codename    | PASS / 187 / 1                 | FAIL / 11 / 1                 | FAIL / 1 / 1                    |
| code-marlin            | codename    | PASS / 182 / 1                 | FAIL / 11 / 1                 | FAIL / 1 / 1                    |
| code-orchid            | codename    | PASS / 487 / 1                 | FAIL / 555 / 1                | FAIL / 946 / 1                  |
| doc-absorb-index       | doc         | PASS / 660 / 1                 | FAIL / 611 / 1                | PASS / 1260 / 1                 |
| doc-context-fusion     | doc         | PASS / 628 / 1                 | FAIL / 552 / 1                | FAIL / 1441 / 1                 |
| doc-extension-surfaces | doc         | FAIL / 603 / 1                 | PASS / 494 / 1                | PASS / 1424 / 1                 |
| doc-security-claims    | doc         | FAIL / 630 / 1                 | PASS / 753 / 1                | FAIL / 1141 / 1                 |
| ext-lighthouse         | external    | PASS / 556 / 1                 | FAIL / 617 / 1                | FAIL / 954 / 1                  |
| id-corpus-index        | identifier  | PASS / 544 / 2                 | FAIL / 2657 / 4               | FAIL / 3861 / 4                 |
| id-load-manifest       | identifier  | PASS / 765 / 2                 | FAIL / 2607 / 4               | FAIL / 3193 / 4                 |
| neg-quantum            | negative    | PASS / 104 / 1                 | FAIL / 573 / 1                | FAIL / 1252 / 1                 |
| neg-zephyr             | negative    | PASS / 103 / 1                 | FAIL / 593 / 1                | FAIL / 1057 / 1                 |
| ori-graph              | orientation | PASS / 625 / 1                 | FAIL / 491 / 1                | PASS / 1178 / 1                 |
| ori-policy             | orientation | PASS / 518 / 1                 | FAIL / 521 / 1                | FAIL / 1212 / 1                 |
| ori-repl-tools         | orientation | FAIL / 527 / 1                 | PASS / 612 / 1                | FAIL / 1139 / 1                 |
| sym-bridge-call        | symbol      | FAIL / 1516 / 4                | FAIL / 2751 / 4               | FAIL / 3719 / 4                 |
| sym-impact             | symbol      | PASS / 1339 / 4                | FAIL / 3754 / 4               | FAIL / 3657 / 4                 |
| sym-parse-file         | symbol      | FAIL / 14026 / 4               | PASS / 1967 / 3               | FAIL / 3500 / 4                 |
| sym-parse-grant        | symbol      | PASS / 848 / 2                 | PASS / 2236 / 4               | PASS / 1712 / 2                 |
| sym-reader             | symbol      | PASS / 685 / 2                 | FAIL / 2807 / 4               | FAIL / 3274 / 4                 |
| sym-repl-mcp-wrap      | symbol      | PASS / 664 / 2                 | PASS / 1230 / 2               | PASS / 1938 / 2                 |
| sym-retrieve           | symbol      | PASS / 1746 / 3                | PASS / 1159 / 2               | PASS / 1860 / 2                 |
| sym-validate-slug      | symbol      | PASS / 747 / 2                 | PASS / 1196 / 2               | FAIL / 3448 / 4                 |

## Knowledge vs naive_db

- Success: knowledge 18/23 vs naive_db 8/23
- Mean tokens: knowledge 1247.39 vs naive_db 1250.35 (-0.2%)
- Mean tool calls: knowledge 1.739 vs naive_db 2.0 (-13.0%)
- Per-task token wins/losses: 15/8; success wins/losses: 14/4

## Knowledge vs naive_grep

- Success: knowledge 18/23 vs naive_grep 6/23
- Mean tokens: knowledge 1247.39 vs naive_grep 1876.87 (-33.5%)
- Mean tool calls: knowledge 1.739 vs naive_grep 2.043 (-14.9%)
- Per-task token wins/losses: 20/3; success wins/losses: 13/1

## Task notes

- `sym-parse-file`: knowledge selected `python/replen_runtime/repl_tools.py:279-372:None` (success=False)
- `sym-retrieve`: knowledge selected `crates/replen-knowledge/src/absorb_retrieve.rs:361-371:None` (success=True)
- `sym-bridge-call`: knowledge selected `crates/replen-workflow-host/src/host.rs:3178-3191:None` (success=False)
- `sym-repl-mcp-wrap`: knowledge selected `python/replen_runtime/ai/repl_mcp.py:101-109:None` (success=True)
- `sym-parse-grant`: knowledge selected `crates/replen-repl-tools/src/lib.rs:651-688:None` (success=True)
- `sym-reader`: knowledge selected `crates/replen-graph/src/queries.rs:1978-1980:None` (success=True)
- `sym-impact`: knowledge selected `crates/replen-graph/src/queries.rs:1046-1079:None` (success=True)
- `sym-validate-slug`: knowledge selected `crates/replen-repl-tools/src/lib.rs:690-707:None` (success=True)
- `doc-absorb-index`: knowledge selected `crates/replen-knowledge/src/absorb_index.rs` (success=True)
- `doc-context-fusion`: knowledge selected `crates/replen-knowledge/src/fusion.rs` (success=True)
- `doc-extension-surfaces`: knowledge selected `crates/replen-cli/src/extensions.rs` (success=False)
- `doc-security-claims`: knowledge selected `crates/replen-cli/src/extensions.rs` (success=False)
- `code-kestrel`: knowledge selected `crates/replen-knowledge/src/fusion.rs` (success=True)
- `code-marlin`: knowledge selected `crates/replen-cli/src/extensions.rs` (success=True)
- `code-orchid`: knowledge selected `python/replen_runtime/policy/imports.py` (success=True)
- `ext-lighthouse`: knowledge selected `external:lighthouse` (success=True)
- `ori-repl-tools`: knowledge selected `crates/replen-tools` (success=False)
- `ori-graph`: knowledge selected `crates/replen-graph` (success=True)
- `ori-policy`: knowledge selected `python/replen_runtime/policy/imports.py` (success=True)
- `id-load-manifest`: knowledge selected `crates/replen-repl-tools/src/lib.rs:1006-1019:None` (success=True)
- `id-corpus-index`: knowledge selected `crates/replen-knowledge/src/absorb_index.rs:232-235:None` (success=True)
- `neg-quantum`: knowledge selected `None` (success=True)
- `neg-zephyr`: knowledge selected `None` (success=True)
