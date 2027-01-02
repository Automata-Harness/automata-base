# Knowledge benchmark report — iteration4-labels

Method: fixed task suite `bench/knowledge/tasks.json`; tool-output tokens counted as ceil(chars/4);
naive_db = SQLite FTS5 over 40-line file windows + snippet, then read window;
naive_grep = grep-line search + read window; knowledge = pointer-only `tools.knowledge.search` + exact-range read.
Search/read outputs are serialized compactly for token accounting; no model inference cost is included.

Index build: `{"files": 1425, "index_targets": 37382, "knowledge_refresh_seconds": 30.41, "naive_db_build_seconds": 0.64, "refresh": {"config_targets": 4, "indexed_files": 1425, "ok": true, "removed_files": 0, "revision": 1, "targets": 37382, "unchanged_files": 0, "updated_files": 1425}}`

## Overall

| arm        | success | success rate | total tokens | mean tokens | tokens/success | tokens on success | calls on success | mean calls |
| ---------- | ------: | -----------: | -----------: | ----------: | -------------: | ----------------: | ---------------: | ---------: |
| knowledge  |   15/23 |        65.2% |        57707 |      2509.0 |        3847.13 |           2757.73 |            1.933 |      2.261 |
| naive_db   |   10/23 |        43.5% |        32905 |     1430.65 |         3290.5 |            1458.3 |              2.4 |      2.261 |
| naive_grep |    8/23 |        34.8% |        48085 |     2090.65 |        6010.62 |           2108.88 |             2.25 |      2.348 |

## Per category

| category    | arm        | success | mean tokens | mean calls |
| ----------- | ---------- | ------: | ----------: | ---------: |
| codename    | knowledge  |     2/3 |      392.33 |        1.0 |
| codename    | naive_db   |     0/3 |      192.33 |        1.0 |
| codename    | naive_grep |     0/3 |       316.0 |        1.0 |
| doc         | knowledge  |     3/4 |      9316.0 |        2.5 |
| doc         | naive_db   |     4/4 |      1550.5 |        2.5 |
| doc         | naive_grep |     4/4 |     2545.75 |       2.75 |
| external    | knowledge  |     1/1 |       842.0 |        1.0 |
| external    | naive_db   |     0/1 |       617.0 |        1.0 |
| external    | naive_grep |     0/1 |       954.0 |        1.0 |
| identifier  | knowledge  |     2/2 |      2765.0 |        2.0 |
| identifier  | naive_db   |     0/2 |      2632.0 |        4.0 |
| identifier  | naive_grep |     0/2 |      3527.0 |        4.0 |
| negative    | knowledge  |     2/2 |        88.0 |        1.0 |
| negative    | naive_db   |     0/2 |       583.5 |        1.0 |
| negative    | naive_grep |     0/2 |      1154.5 |        1.0 |
| orientation | knowledge  |     1/3 |      824.33 |        1.0 |
| orientation | naive_db   |     1/3 |       535.0 |        1.0 |
| orientation | naive_grep |     1/3 |     1176.33 |        1.0 |
| symbol      | knowledge  |     4/8 |     1280.62 |      3.625 |
| symbol      | naive_db   |     5/8 |     2184.12 |      3.125 |
| symbol      | naive_grep |     3/8 |      2888.5 |       3.25 |

## Per-task results

| task                   | category    | knowledge success/tokens/calls | naive_db success/tokens/calls | naive_grep success/tokens/calls |
| ---------------------- | ----------- | ------------------------------ | ----------------------------- | ------------------------------- |
| code-kestrel           | codename    | PASS / 220 / 1                 | FAIL / 11 / 1                 | FAIL / 1 / 1                    |
| code-marlin            | codename    | PASS / 213 / 1                 | FAIL / 11 / 1                 | FAIL / 1 / 1                    |
| code-orchid            | codename    | FAIL / 744 / 1                 | FAIL / 555 / 1                | FAIL / 946 / 1                  |
| doc-absorb-index       | doc         | PASS / 1258 / 2                | PASS / 2350 / 3               | PASS / 2036 / 2                 |
| doc-context-fusion     | doc         | PASS / 26578 / 2               | PASS / 1836 / 3               | PASS / 2767 / 3                 |
| doc-extension-surfaces | doc         | PASS / 1137 / 2                | PASS / 1018 / 2               | PASS / 1949 / 2                 |
| doc-security-claims    | doc         | FAIL / 8291 / 4                | PASS / 998 / 2                | PASS / 3431 / 4                 |
| ext-lighthouse         | external    | PASS / 842 / 1                 | FAIL / 617 / 1                | FAIL / 954 / 1                  |
| id-corpus-index        | identifier  | PASS / 4504 / 2                | FAIL / 2657 / 4               | FAIL / 3861 / 4                 |
| id-load-manifest       | identifier  | PASS / 1026 / 2                | FAIL / 2607 / 4               | FAIL / 3193 / 4                 |
| neg-quantum            | negative    | PASS / 89 / 1                  | FAIL / 573 / 1                | FAIL / 1252 / 1                 |
| neg-zephyr             | negative    | PASS / 87 / 1                  | FAIL / 594 / 1                | FAIL / 1057 / 1                 |
| ori-graph              | orientation | PASS / 781 / 1                 | FAIL / 490 / 1                | PASS / 1178 / 1                 |
| ori-policy             | orientation | FAIL / 844 / 1                 | FAIL / 521 / 1                | FAIL / 1212 / 1                 |
| ori-repl-tools         | orientation | FAIL / 848 / 1                 | PASS / 594 / 1                | FAIL / 1139 / 1                 |
| sym-bridge-call        | symbol      | FAIL / 1940 / 4                | FAIL / 2751 / 4               | FAIL / 3719 / 4                 |
| sym-impact             | symbol      | FAIL / 1049 / 4                | FAIL / 4128 / 4               | FAIL / 3657 / 4                 |
| sym-parse-file         | symbol      | FAIL / 1759 / 4                | PASS / 1967 / 3               | FAIL / 3500 / 4                 |
| sym-parse-grant        | symbol      | FAIL / 866 / 4                 | PASS / 2236 / 4               | PASS / 1712 / 2                 |
| sym-reader             | symbol      | PASS / 1008 / 2                | FAIL / 2807 / 4               | FAIL / 3274 / 4                 |
| sym-repl-mcp-wrap      | symbol      | PASS / 1308 / 3                | PASS / 1230 / 2               | PASS / 1938 / 2                 |
| sym-retrieve           | symbol      | PASS / 1228 / 4                | PASS / 1159 / 2               | PASS / 1860 / 2                 |
| sym-validate-slug      | symbol      | PASS / 1087 / 4                | PASS / 1195 / 2               | FAIL / 3448 / 4                 |

## Knowledge vs naive_db

- Success: knowledge 15/23 vs naive_db 10/23
- Mean tokens: knowledge 2509.0 vs naive_db 1430.65 (+75.4%)
- Mean tool calls: knowledge 2.261 vs naive_db 2.261 (+0.0%)
- Per-task token wins/losses: 10/13; success wins/losses: 9/4

## Knowledge vs naive_grep

- Success: knowledge 15/23 vs naive_grep 8/23
- Mean tokens: knowledge 2509.0 vs naive_grep 2090.65 (+20.0%)
- Mean tool calls: knowledge 2.261 vs naive_grep 2.348 (-3.7%)
- Per-task token wins/losses: 18/5; success wins/losses: 9/2

## Task notes

- `sym-parse-file`: knowledge selected `crates/replen-skills/src/author.rs:423-489:promote` (success=False)
- `sym-retrieve`: knowledge selected `crates/replen-knowledge/src/absorb_retrieve.rs:361-371:retrieve` (success=True)
- `sym-bridge-call`: knowledge selected `crates/replen-lsp/src/rpc.rs:48-48:AnswerSender` (success=False)
- `sym-repl-mcp-wrap`: knowledge selected `python/replen_runtime/ai/repl_mcp.py:101-109:wrap` (success=True)
- `sym-parse-grant`: knowledge selected `crates/replen-skills/src/schema.rs:438-440:filesystem` (success=False)
- `sym-reader`: knowledge selected `crates/replen-graph/src/queries.rs:582-592:reader` (success=True)
- `sym-impact`: knowledge selected `crates/replen-graph/src/api.rs:438-440:scope` (success=False)
- `sym-validate-slug`: knowledge selected `crates/replen-repl-tools/src/lib.rs:690-707:validate_slug` (success=True)
- `doc-absorb-index`: knowledge selected `crates/replen-knowledge/src/absorb_index.rs:251-285:build` (success=True)
- `doc-context-fusion`: knowledge selected `crates/replen-knowledge/src/fusion.rs:1-2732:fusion.rs` (success=True)
- `doc-extension-surfaces`: knowledge selected `docs/extensions.md:1-16:Extensions: Skills, REPL-Tools, Go plugins and REPL-MCP` (success=True)
- `doc-security-claims`: knowledge selected `crates/replen-sandbox-exec/src/landlock.rs:1-724:landlock.rs` (success=False)
- `code-kestrel`: knowledge selected `crates/replen-knowledge/src/fusion.rs` (success=True)
- `code-marlin`: knowledge selected `crates/replen-cli/src/extensions.rs` (success=True)
- `code-orchid`: knowledge selected `crates/replen-tui/src/render.rs` (success=False)
- `ext-lighthouse`: knowledge selected `external:lighthouse` (success=True)
- `ori-repl-tools`: knowledge selected `crates/replen-decide/src/event.rs` (success=False)
- `ori-graph`: knowledge selected `crates/replen-graph/src/api.rs` (success=True)
- `ori-policy`: knowledge selected `crates/replen-policy/src/check.rs` (success=False)
- `id-load-manifest`: knowledge selected `crates/replen-repl-tools/src/lib.rs:1006-1019:load_manifest` (success=True)
- `id-corpus-index`: knowledge selected `crates/replen-knowledge/src/absorb_index.rs:237-596:CorpusIndex` (success=True)
- `neg-quantum`: knowledge selected `None` (success=True)
- `neg-zephyr`: knowledge selected `None` (success=True)
