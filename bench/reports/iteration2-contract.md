# Knowledge benchmark report — iteration2-contract

Method: fixed task suite `bench/knowledge/tasks.json`; tool-output tokens counted as ceil(chars/4);
naive_db = SQLite FTS5 over 40-line file windows + snippet, then read window;
naive_grep = grep-line search + read window; knowledge = pointer-only `tools.knowledge.search` + exact-range read.
Search/read outputs are serialized compactly for token accounting; no model inference cost is included.

Index build: `{"files": 1693, "index_targets": 37652, "knowledge_refresh_seconds": 1.15, "naive_db_build_seconds": 0.72, "refresh": {"config_targets": 4, "indexed_files": 1693, "ok": true, "removed_files": 0, "revision": 5, "targets": 37652, "unchanged_files": 1693, "updated_files": 0}}`

## Overall

| arm        | success | success rate | total tokens | mean tokens | tokens/success | tokens on success | calls on success | mean calls |
| ---------- | ------: | -----------: | -----------: | ----------: | -------------: | ----------------: | ---------------: | ---------: |
| knowledge  |   11/23 |        47.8% |        34617 |     1505.09 |         3147.0 |            1473.0 |            1.727 |      2.391 |
| naive_db   |   10/23 |        43.5% |        31781 |     1381.78 |         3178.1 |            1348.2 |              2.3 |      2.217 |
| naive_grep |    8/23 |        34.8% |        48085 |     2090.65 |        6010.62 |           2108.88 |             2.25 |      2.348 |

## Per category

| category    | arm        | success | mean tokens | mean calls |
| ----------- | ---------- | ------: | ----------: | ---------: |
| codename    | knowledge  |     2/3 |       601.0 |        1.0 |
| codename    | naive_db   |     0/3 |      184.33 |        1.0 |
| codename    | naive_grep |     0/3 |       316.0 |        1.0 |
| doc         | knowledge  |     2/4 |     1784.25 |       3.25 |
| doc         | naive_db   |     4/4 |     1294.25 |       2.25 |
| doc         | naive_grep |     4/4 |     2545.75 |       2.75 |
| external    | knowledge  |     1/1 |      1107.0 |        1.0 |
| external    | naive_db   |     0/1 |       617.0 |        1.0 |
| external    | naive_grep |     0/1 |       954.0 |        1.0 |
| identifier  | knowledge  |     2/2 |      3063.0 |        2.0 |
| identifier  | naive_db   |     0/2 |      2632.0 |        4.0 |
| identifier  | naive_grep |     0/2 |      3527.0 |        4.0 |
| negative    | knowledge  |     0/2 |      1147.5 |        1.0 |
| negative    | naive_db   |     0/2 |       583.5 |        1.0 |
| negative    | naive_grep |     0/2 |      1154.5 |        1.0 |
| orientation | knowledge  |     2/3 |     1163.67 |        1.0 |
| orientation | naive_db   |     1/3 |      516.67 |        1.0 |
| orientation | naive_grep |     1/3 |     1176.33 |        1.0 |
| symbol      | knowledge  |     2/8 |     1582.25 |      3.625 |
| symbol      | naive_db   |     5/8 |     2181.62 |      3.125 |
| symbol      | naive_grep |     3/8 |      2888.5 |       3.25 |

## Per-task results

| task                   | category    | knowledge success/tokens/calls | naive_db success/tokens/calls | naive_grep success/tokens/calls |
| ---------------------- | ----------- | ------------------------------ | ----------------------------- | ------------------------------- |
| code-kestrel           | codename    | PASS / 276 / 1                 | FAIL / 11 / 1                 | FAIL / 1 / 1                    |
| code-marlin            | codename    | PASS / 263 / 1                 | FAIL / 11 / 1                 | FAIL / 1 / 1                    |
| code-orchid            | codename    | FAIL / 1264 / 1                | FAIL / 531 / 1                | FAIL / 946 / 1                  |
| doc-absorb-index       | doc         | PASS / 1669 / 3                | PASS / 1325 / 2               | PASS / 2036 / 2                 |
| doc-context-fusion     | doc         | FAIL / 1594 / 4                | PASS / 1836 / 3               | PASS / 2767 / 3                 |
| doc-extension-surfaces | doc         | PASS / 1524 / 2                | PASS / 1018 / 2               | PASS / 1949 / 2                 |
| doc-security-claims    | doc         | FAIL / 2350 / 4                | PASS / 998 / 2                | PASS / 3431 / 4                 |
| ext-lighthouse         | external    | PASS / 1107 / 1                | FAIL / 617 / 1                | FAIL / 954 / 1                  |
| id-corpus-index        | identifier  | PASS / 4849 / 2                | FAIL / 2657 / 4               | FAIL / 3861 / 4                 |
| id-load-manifest       | identifier  | PASS / 1277 / 2                | FAIL / 2607 / 4               | FAIL / 3193 / 4                 |
| neg-quantum            | negative    | FAIL / 1215 / 1                | FAIL / 573 / 1                | FAIL / 1252 / 1                 |
| neg-zephyr             | negative    | FAIL / 1080 / 1                | FAIL / 594 / 1                | FAIL / 1057 / 1                 |
| ori-graph              | orientation | PASS / 1125 / 1                | FAIL / 490 / 1                | PASS / 1178 / 1                 |
| ori-policy             | orientation | PASS / 1257 / 1                | FAIL / 521 / 1                | FAIL / 1212 / 1                 |
| ori-repl-tools         | orientation | FAIL / 1109 / 1                | PASS / 539 / 1                | FAIL / 1139 / 1                 |
| sym-bridge-call        | symbol      | FAIL / 2631 / 4                | FAIL / 2752 / 4               | FAIL / 3719 / 4                 |
| sym-impact             | symbol      | FAIL / 1495 / 4                | FAIL / 4128 / 4               | FAIL / 3657 / 4                 |
| sym-parse-file         | symbol      | FAIL / 1658 / 4                | PASS / 1966 / 3               | FAIL / 3500 / 4                 |
| sym-parse-grant        | symbol      | FAIL / 1153 / 4                | PASS / 2236 / 4               | PASS / 1712 / 2                 |
| sym-reader             | symbol      | PASS / 1251 / 2                | FAIL / 2807 / 4               | FAIL / 3274 / 4                 |
| sym-repl-mcp-wrap      | symbol      | PASS / 1605 / 3                | PASS / 1209 / 2               | PASS / 1938 / 2                 |
| sym-retrieve           | symbol      | FAIL / 1311 / 4                | PASS / 1159 / 2               | PASS / 1860 / 2                 |
| sym-validate-slug      | symbol      | FAIL / 1554 / 4                | PASS / 1196 / 2               | FAIL / 3448 / 4                 |

## Knowledge vs naive_db

- Success: knowledge 11/23 vs naive_db 10/23
- Mean tokens: knowledge 1505.09 vs naive_db 1381.78 (+8.9%)
- Mean tool calls: knowledge 2.391 vs naive_db 2.217 (+7.8%)
- Per-task token wins/losses: 7/16; success wins/losses: 8/7

## Knowledge vs naive_grep

- Success: knowledge 11/23 vs naive_grep 8/23
- Mean tokens: knowledge 1505.09 vs naive_grep 2090.65 (-28.0%)
- Mean tool calls: knowledge 2.391 vs naive_grep 2.348 (+1.8%)
- Per-task token wins/losses: 16/7; success wins/losses: 7/4

## Task notes

- `sym-parse-file`: knowledge selected `crates/replen-questions/src/report.rs:88-106:from_validated` (success=False)
- `sym-retrieve`: knowledge selected `crates/replen-graph/tests/fts.rs:67-75:a_query_with_no_token_matches_nothing` (success=False)
- `sym-bridge-call`: knowledge selected `crates/replen-kernel/src/protocol.rs:433-446:ReturnRequest` (success=False)
- `sym-repl-mcp-wrap`: knowledge selected `python/replen_runtime/ai/repl_mcp.py:101-109:wrap` (success=True)
- `sym-parse-grant`: knowledge selected `crates/replen-repl-tools/src/lib.rs:162-165:FilesystemGrant` (success=False)
- `sym-reader`: knowledge selected `crates/replen-graph/src/queries.rs:582-592:reader` (success=True)
- `sym-impact`: knowledge selected `crates/replen-coverage/src/metrics.rs:429-446:compute` (success=False)
- `sym-validate-slug`: knowledge selected `crates/replen-evals/src/suite.rs:139-146:is_kebab` (success=False)
- `doc-absorb-index`: knowledge selected `crates/replen-knowledge/src/absorb_index.rs:251-285:build` (success=True)
- `doc-context-fusion`: knowledge selected `crates/replen-knowledge/src/context.rs:126-126:RANK_CONSTANT` (success=False)
- `doc-extension-surfaces`: knowledge selected `docs/extensions.md:1-16:Extensions: Skills, REPL-Tools, Go plugins and REPL-MCP` (success=True)
- `doc-security-claims`: knowledge selected `crates/replen-kernel/PROTOCOL.md:857-873:What this document does not decide` (success=False)
- `code-kestrel`: knowledge selected `crates/replen-knowledge/src/fusion.rs` (success=True)
- `code-marlin`: knowledge selected `crates/replen-cli/src/extensions.rs` (success=True)
- `code-orchid`: knowledge selected `tests/tui/artifacts/mcp/explorer/explorer-orchid-rail-mouse.txt` (success=False)
- `ext-lighthouse`: knowledge selected `external:lighthouse` (success=True)
- `ori-repl-tools`: knowledge selected `python/tests/test_session_workspace.py` (success=False)
- `ori-graph`: knowledge selected `crates/replen-graph/src/queries.rs` (success=True)
- `ori-policy`: knowledge selected `python/replen_runtime/policy/imports.py` (success=True)
- `id-load-manifest`: knowledge selected `crates/replen-repl-tools/src/lib.rs:1006-1019:load_manifest` (success=True)
- `id-corpus-index`: knowledge selected `crates/replen-knowledge/src/absorb_index.rs:237-596:CorpusIndex` (success=True)
- `neg-quantum`: knowledge selected `None` (success=False)
- `neg-zephyr`: knowledge selected `None` (success=False)
