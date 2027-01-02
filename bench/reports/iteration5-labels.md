# Knowledge benchmark report — iteration5-labels

Method: fixed task suite `bench/knowledge/tasks.json`; tool-output tokens counted as ceil(chars/4);
naive_db = SQLite FTS5 over 40-line file windows + snippet, then read window;
naive_grep = grep-line search + read window; knowledge = pointer-only `tools.knowledge.search` + exact-range read.
Search/read outputs are serialized compactly for token accounting; no model inference cost is included.

Index build: `{"files": 1425, "index_targets": 37382, "knowledge_refresh_seconds": 0.77, "naive_db_build_seconds": 0.66, "refresh": {"config_targets": 4, "indexed_files": 1425, "ok": true, "removed_files": 0, "revision": 2, "targets": 37382, "unchanged_files": 1425, "updated_files": 0}}`

## Overall

| arm        | success | success rate | total tokens | mean tokens | tokens/success | tokens on success | calls on success | mean calls |
| ---------- | ------: | -----------: | -----------: | ----------: | -------------: | ----------------: | ---------------: | ---------: |
| knowledge  |   18/23 |        78.3% |        57699 |     2508.65 |         3205.5 |           2473.78 |            1.611 |        2.0 |
| naive_db   |   10/23 |        43.5% |        32905 |     1430.65 |         3290.5 |            1458.3 |              2.4 |      2.261 |
| naive_grep |    8/23 |        34.8% |        48085 |     2090.65 |        6010.62 |           2108.88 |             2.25 |      2.348 |

## Per category

| category    | arm        | success | mean tokens | mean calls |
| ----------- | ---------- | ------: | ----------: | ---------: |
| codename    | knowledge  |     3/3 |       391.0 |        1.0 |
| codename    | naive_db   |     0/3 |      192.33 |        1.0 |
| codename    | naive_grep |     0/3 |       316.0 |        1.0 |
| doc         | knowledge  |     3/4 |     9347.75 |        2.5 |
| doc         | naive_db   |     4/4 |     1550.75 |        2.5 |
| doc         | naive_grep |     4/4 |     2545.75 |       2.75 |
| external    | knowledge  |     1/1 |       836.0 |        1.0 |
| external    | naive_db   |     0/1 |       617.0 |        1.0 |
| external    | naive_grep |     0/1 |       954.0 |        1.0 |
| identifier  | knowledge  |     2/2 |      2761.5 |        2.0 |
| identifier  | naive_db   |     0/2 |      2631.5 |        4.0 |
| identifier  | naive_grep |     0/2 |      3527.0 |        4.0 |
| negative    | knowledge  |     2/2 |        88.0 |        1.0 |
| negative    | naive_db   |     0/2 |       584.0 |        1.0 |
| negative    | naive_grep |     0/2 |      1154.5 |        1.0 |
| orientation | knowledge  |     2/3 |      790.67 |        1.0 |
| orientation | naive_db   |     1/3 |       535.0 |        1.0 |
| orientation | naive_grep |     1/3 |     1176.33 |        1.0 |
| symbol      | knowledge  |     5/8 |      1278.5 |      2.875 |
| symbol      | naive_db   |     5/8 |      2184.0 |      3.125 |
| symbol      | naive_grep |     3/8 |      2888.5 |       3.25 |

## Per-task results

| task                   | category    | knowledge success/tokens/calls | naive_db success/tokens/calls | naive_grep success/tokens/calls |
| ---------------------- | ----------- | ------------------------------ | ----------------------------- | ------------------------------- |
| code-kestrel           | codename    | PASS / 219 / 1                 | FAIL / 11 / 1                 | FAIL / 1 / 1                    |
| code-marlin            | codename    | PASS / 212 / 1                 | FAIL / 11 / 1                 | FAIL / 1 / 1                    |
| code-orchid            | codename    | PASS / 742 / 1                 | FAIL / 555 / 1                | FAIL / 946 / 1                  |
| doc-absorb-index       | doc         | PASS / 1321 / 2                | PASS / 2351 / 3               | PASS / 2036 / 2                 |
| doc-context-fusion     | doc         | PASS / 26650 / 2               | PASS / 1836 / 3               | PASS / 2767 / 3                 |
| doc-extension-surfaces | doc         | PASS / 1133 / 2                | PASS / 1018 / 2               | PASS / 1949 / 2                 |
| doc-security-claims    | doc         | FAIL / 8287 / 4                | PASS / 998 / 2                | PASS / 3431 / 4                 |
| ext-lighthouse         | external    | PASS / 836 / 1                 | FAIL / 617 / 1                | FAIL / 954 / 1                  |
| id-corpus-index        | identifier  | PASS / 4501 / 2                | FAIL / 2657 / 4               | FAIL / 3861 / 4                 |
| id-load-manifest       | identifier  | PASS / 1022 / 2                | FAIL / 2606 / 4               | FAIL / 3193 / 4                 |
| neg-quantum            | negative    | PASS / 89 / 1                  | FAIL / 574 / 1                | FAIL / 1252 / 1                 |
| neg-zephyr             | negative    | PASS / 87 / 1                  | FAIL / 594 / 1                | FAIL / 1057 / 1                 |
| ori-graph              | orientation | PASS / 778 / 1                 | FAIL / 490 / 1                | PASS / 1178 / 1                 |
| ori-policy             | orientation | PASS / 751 / 1                 | FAIL / 521 / 1                | FAIL / 1212 / 1                 |
| ori-repl-tools         | orientation | FAIL / 843 / 1                 | PASS / 594 / 1                | FAIL / 1139 / 1                 |
| sym-bridge-call        | symbol      | FAIL / 2138 / 4                | FAIL / 2751 / 4               | FAIL / 3719 / 4                 |
| sym-impact             | symbol      | FAIL / 1056 / 4                | FAIL / 4128 / 4               | FAIL / 3657 / 4                 |
| sym-parse-file         | symbol      | PASS / 2130 / 3                | PASS / 1966 / 3               | FAIL / 3500 / 4                 |
| sym-parse-grant        | symbol      | FAIL / 847 / 4                 | PASS / 2236 / 4               | PASS / 1712 / 2                 |
| sym-reader             | symbol      | PASS / 1003 / 2                | FAIL / 2807 / 4               | FAIL / 3274 / 4                 |
| sym-repl-mcp-wrap      | symbol      | PASS / 940 / 2                 | PASS / 1230 / 2               | PASS / 1938 / 2                 |
| sym-retrieve           | symbol      | PASS / 1083 / 2                | PASS / 1159 / 2               | PASS / 1860 / 2                 |
| sym-validate-slug      | symbol      | PASS / 1031 / 2                | PASS / 1195 / 2               | FAIL / 3448 / 4                 |

## Knowledge vs naive_db

- Success: knowledge 18/23 vs naive_db 10/23
- Mean tokens: knowledge 2508.65 vs naive_db 1430.65 (+75.4%)
- Mean tool calls: knowledge 2.0 vs naive_db 2.261 (-11.5%)
- Per-task token wins/losses: 11/12; success wins/losses: 11/3

## Knowledge vs naive_grep

- Success: knowledge 18/23 vs naive_grep 8/23
- Mean tokens: knowledge 2508.65 vs naive_grep 2090.65 (+20.0%)
- Mean tool calls: knowledge 2.0 vs naive_grep 2.348 (-14.8%)
- Per-task token wins/losses: 18/5; success wins/losses: 12/2

## Task notes

- `sym-parse-file`: knowledge selected `crates/replen-repl-tools/src/lib.rs:529-544:parse_file` (success=True)
- `sym-retrieve`: knowledge selected `crates/replen-knowledge/src/absorb_retrieve.rs:361-371:retrieve` (success=True)
- `sym-bridge-call`: knowledge selected `crates/replen-kernel/src/protocol.rs:433-446:ReturnRequest` (success=False)
- `sym-repl-mcp-wrap`: knowledge selected `python/replen_runtime/ai/repl_mcp.py:101-109:wrap` (success=True)
- `sym-parse-grant`: knowledge selected `crates/replen-repl-tools/src/lib.rs:169-174:Access` (success=False)
- `sym-reader`: knowledge selected `crates/replen-graph/src/queries.rs:582-592:reader` (success=True)
- `sym-impact`: knowledge selected `crates/replen-graph/src/api.rs:438-440:scope` (success=False)
- `sym-validate-slug`: knowledge selected `crates/replen-repl-tools/src/lib.rs:690-707:validate_slug` (success=True)
- `doc-absorb-index`: knowledge selected `crates/replen-knowledge/src/absorb_index.rs:251-285:build` (success=True)
- `doc-context-fusion`: knowledge selected `crates/replen-knowledge/src/fusion.rs:1-2732:fusion.rs` (success=True)
- `doc-extension-surfaces`: knowledge selected `docs/extensions.md:1-16:Extensions: Skills, REPL-Tools, Go plugins and REPL-MCP` (success=True)
- `doc-security-claims`: knowledge selected `crates/replen-sandbox-exec/src/landlock.rs:1-724:landlock.rs` (success=False)
- `code-kestrel`: knowledge selected `crates/replen-knowledge/src/fusion.rs` (success=True)
- `code-marlin`: knowledge selected `crates/replen-cli/src/extensions.rs` (success=True)
- `code-orchid`: knowledge selected `python/replen_runtime/policy/imports.py` (success=True)
- `ext-lighthouse`: knowledge selected `external:lighthouse` (success=True)
- `ori-repl-tools`: knowledge selected `crates/replen-cli/src/extensions.rs` (success=False)
- `ori-graph`: knowledge selected `crates/replen-graph/src/queries.rs` (success=True)
- `ori-policy`: knowledge selected `python/replen_runtime/policy` (success=True)
- `id-load-manifest`: knowledge selected `crates/replen-repl-tools/src/lib.rs:1006-1019:load_manifest` (success=True)
- `id-corpus-index`: knowledge selected `crates/replen-knowledge/src/absorb_index.rs:237-596:CorpusIndex` (success=True)
- `neg-quantum`: knowledge selected `None` (success=True)
- `neg-zephyr`: knowledge selected `None` (success=True)
