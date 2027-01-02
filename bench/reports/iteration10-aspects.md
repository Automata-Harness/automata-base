# Knowledge benchmark report — iteration10-aspects

Method: fixed task suite `bench/knowledge/tasks.json`; tool-output tokens counted as ceil(chars/4);
naive_db = SQLite FTS5 over 40-line file windows + snippet, then read window;
naive_grep = grep-line search + read window; knowledge = pointer-only `tools.knowledge.search` + exact-range read.
Search/read outputs are serialized compactly for token accounting; no model inference cost is included.

Index build: `{"files": 1425, "index_targets": 34245, "knowledge_refresh_seconds": 29.18, "naive_db_build_seconds": 0.71, "refresh": {"config_targets": 4, "indexed_files": 1425, "ok": true, "removed_files": 0, "revision": 1, "targets": 34245, "unchanged_files": 0, "updated_files": 1425}}`

## Overall

| arm        | success | success rate | total tokens | mean tokens | tokens/success | tokens on success | calls on success | mean calls |
| ---------- | ------: | -----------: | -----------: | ----------: | -------------: | ----------------: | ---------------: | ---------: |
| knowledge  |   19/23 |        82.6% |        16290 |      708.26 |         857.37 |            677.16 |            1.684 |      1.826 |
| naive_db   |    8/23 |        34.8% |        28756 |     1250.26 |         3594.5 |           1205.75 |              2.0 |        2.0 |
| naive_grep |    6/23 |        26.1% |        43168 |     1876.87 |        7194.67 |            1562.0 |              1.5 |      2.043 |

## Per category

| category    | arm        | success | mean tokens | mean calls |
| ----------- | ---------- | ------: | ----------: | ---------: |
| codename    | knowledge  |     3/3 |       284.0 |        1.0 |
| codename    | naive_db   |     0/3 |      192.33 |        1.0 |
| codename    | naive_grep |     0/3 |       316.0 |        1.0 |
| doc         | knowledge  |     2/4 |      585.75 |        1.0 |
| doc         | naive_db   |     2/4 |      602.75 |        1.0 |
| doc         | naive_grep |     2/4 |      1316.5 |        1.0 |
| external    | knowledge  |     1/1 |       556.0 |        1.0 |
| external    | naive_db   |     0/1 |       617.0 |        1.0 |
| external    | naive_grep |     0/1 |       954.0 |        1.0 |
| identifier  | knowledge  |     2/2 |       645.0 |        2.0 |
| identifier  | naive_db   |     0/2 |      2631.5 |        4.0 |
| identifier  | naive_grep |     0/2 |      3527.0 |        4.0 |
| negative    | knowledge  |     2/2 |       103.5 |        1.0 |
| negative    | naive_db   |     0/2 |       583.0 |        1.0 |
| negative    | naive_grep |     0/2 |      1154.5 |        1.0 |
| orientation | knowledge  |     3/3 |       564.0 |        1.0 |
| orientation | naive_db   |     1/3 |       541.0 |        1.0 |
| orientation | naive_grep |     1/3 |     1176.33 |        1.0 |
| symbol      | knowledge  |     6/8 |     1168.75 |      3.125 |
| symbol      | naive_db   |     5/8 |     2137.38 |      3.125 |
| symbol      | naive_grep |     3/8 |      2888.5 |       3.25 |

## Per-task results

| task                   | category    | knowledge success/tokens/calls | naive_db success/tokens/calls | naive_grep success/tokens/calls |
| ---------------------- | ----------- | ------------------------------ | ----------------------------- | ------------------------------- |
| code-kestrel           | codename    | PASS / 187 / 1                 | FAIL / 11 / 1                 | FAIL / 1 / 1                    |
| code-marlin            | codename    | PASS / 182 / 1                 | FAIL / 11 / 1                 | FAIL / 1 / 1                    |
| code-orchid            | codename    | PASS / 483 / 1                 | FAIL / 555 / 1                | FAIL / 946 / 1                  |
| doc-absorb-index       | doc         | PASS / 660 / 1                 | FAIL / 612 / 1                | PASS / 1260 / 1                 |
| doc-context-fusion     | doc         | FAIL / 609 / 1                 | FAIL / 552 / 1                | FAIL / 1441 / 1                 |
| doc-extension-surfaces | doc         | PASS / 486 / 1                 | PASS / 493 / 1                | PASS / 1424 / 1                 |
| doc-security-claims    | doc         | FAIL / 588 / 1                 | PASS / 754 / 1                | FAIL / 1141 / 1                 |
| ext-lighthouse         | external    | PASS / 556 / 1                 | FAIL / 617 / 1                | FAIL / 954 / 1                  |
| id-corpus-index        | identifier  | PASS / 543 / 2                 | FAIL / 2657 / 4               | FAIL / 3861 / 4                 |
| id-load-manifest       | identifier  | PASS / 747 / 2                 | FAIL / 2606 / 4               | FAIL / 3193 / 4                 |
| neg-quantum            | negative    | PASS / 104 / 1                 | FAIL / 573 / 1                | FAIL / 1252 / 1                 |
| neg-zephyr             | negative    | PASS / 103 / 1                 | FAIL / 593 / 1                | FAIL / 1057 / 1                 |
| ori-graph              | orientation | PASS / 531 / 1                 | FAIL / 490 / 1                | PASS / 1178 / 1                 |
| ori-policy             | orientation | PASS / 540 / 1                 | FAIL / 521 / 1                | FAIL / 1212 / 1                 |
| ori-repl-tools         | orientation | PASS / 621 / 1                 | PASS / 612 / 1                | FAIL / 1139 / 1                 |
| sym-bridge-call        | symbol      | FAIL / 1426 / 4                | FAIL / 2751 / 4               | FAIL / 3719 / 4                 |
| sym-impact             | symbol      | PASS / 1340 / 4                | FAIL / 3754 / 4               | FAIL / 3657 / 4                 |
| sym-parse-file         | symbol      | PASS / 1950 / 4                | PASS / 1967 / 3               | FAIL / 3500 / 4                 |
| sym-parse-grant        | symbol      | FAIL / 801 / 4                 | PASS / 2236 / 4               | PASS / 1712 / 2                 |
| sym-reader             | symbol      | PASS / 685 / 2                 | FAIL / 2807 / 4               | FAIL / 3274 / 4                 |
| sym-repl-mcp-wrap      | symbol      | PASS / 664 / 2                 | PASS / 1230 / 2               | PASS / 1938 / 2                 |
| sym-retrieve           | symbol      | PASS / 1747 / 3                | PASS / 1159 / 2               | PASS / 1860 / 2                 |
| sym-validate-slug      | symbol      | PASS / 737 / 2                 | PASS / 1195 / 2               | FAIL / 3448 / 4                 |

## Knowledge vs naive_db

- Success: knowledge 19/23 vs naive_db 8/23
- Mean tokens: knowledge 708.26 vs naive_db 1250.26 (-43.4%)
- Mean tool calls: knowledge 1.826 vs naive_db 2.0 (-8.7%)
- Per-task token wins/losses: 15/8; success wins/losses: 13/2

## Knowledge vs naive_grep

- Success: knowledge 19/23 vs naive_grep 6/23
- Mean tokens: knowledge 708.26 vs naive_grep 1876.87 (-62.3%)
- Mean tool calls: knowledge 1.826 vs naive_grep 2.043 (-10.6%)
- Per-task token wins/losses: 21/2; success wins/losses: 14/1

## Task notes

- `sym-parse-file`: knowledge selected `crates/replen-repl-tools/src/lib.rs:529-544:None` (success=True)
- `sym-retrieve`: knowledge selected `crates/replen-knowledge/src/absorb_retrieve.rs:361-371:None` (success=True)
- `sym-bridge-call`: knowledge selected `crates/replen-net/src/client.rs:374-378:None` (success=False)
- `sym-repl-mcp-wrap`: knowledge selected `python/replen_runtime/ai/repl_mcp.py:101-109:None` (success=True)
- `sym-parse-grant`: knowledge selected `crates/replen-repl-tools/src/lib.rs:162-165:None` (success=False)
- `sym-reader`: knowledge selected `crates/replen-graph/src/queries.rs:1978-1980:None` (success=True)
- `sym-impact`: knowledge selected `crates/replen-graph/src/queries.rs:1046-1079:None` (success=True)
- `sym-validate-slug`: knowledge selected `crates/replen-repl-tools/src/lib.rs:690-707:None` (success=True)
- `doc-absorb-index`: knowledge selected `crates/replen-knowledge/src/absorb_index.rs` (success=True)
- `doc-context-fusion`: knowledge selected `crates/replen-labels/src/router.rs` (success=False)
- `doc-extension-surfaces`: knowledge selected `docs/extensions.md` (success=True)
- `doc-security-claims`: knowledge selected `docs/extensions.md` (success=False)
- `code-kestrel`: knowledge selected `crates/replen-knowledge/src/fusion.rs` (success=True)
- `code-marlin`: knowledge selected `crates/replen-cli/src/extensions.rs` (success=True)
- `code-orchid`: knowledge selected `python/replen_runtime/policy/imports.py` (success=True)
- `ext-lighthouse`: knowledge selected `external:lighthouse` (success=True)
- `ori-repl-tools`: knowledge selected `crates/replen-repl-tools` (success=True)
- `ori-graph`: knowledge selected `crates/replen-graph/src` (success=True)
- `ori-policy`: knowledge selected `python/replen_runtime/policy` (success=True)
- `id-load-manifest`: knowledge selected `crates/replen-repl-tools/src/lib.rs:1006-1019:None` (success=True)
- `id-corpus-index`: knowledge selected `crates/replen-knowledge/src/absorb_index.rs:232-235:None` (success=True)
- `neg-quantum`: knowledge selected `None` (success=True)
- `neg-zephyr`: knowledge selected `None` (success=True)
