# Knowledge benchmark report — iteration3-labels

Method: fixed task suite `bench/knowledge/tasks.json`; tool-output tokens counted as ceil(chars/4);
naive_db = SQLite FTS5 over 40-line file windows + snippet, then read window;
naive_grep = grep-line search + read window; knowledge = pointer-only `tools.knowledge.search` + exact-range read.
Search/read outputs are serialized compactly for token accounting; no model inference cost is included.

Index build: `{"files": 1425, "index_targets": 37382, "knowledge_refresh_seconds": 0.82, "naive_db_build_seconds": 0.65, "refresh": {"config_targets": 4, "indexed_files": 1425, "ok": true, "removed_files": 268, "revision": 6, "targets": 37382, "unchanged_files": 1424, "updated_files": 1}}`

## Overall

| arm        | success | success rate | total tokens | mean tokens | tokens/success | tokens on success | calls on success | mean calls |
| ---------- | ------: | -----------: | -----------: | ----------: | -------------: | ----------------: | ---------------: | ---------: |
| knowledge  |   14/23 |        60.9% |        48175 |     2094.57 |        3441.07 |           2676.79 |            1.714 |      2.348 |
| naive_db   |   10/23 |        43.5% |        32905 |     1430.65 |         3290.5 |            1458.3 |              2.4 |      2.261 |
| naive_grep |    8/23 |        34.8% |        48085 |     2090.65 |        6010.62 |           2108.88 |             2.25 |      2.348 |

## Per category

| category    | arm        | success | mean tokens | mean calls |
| ----------- | ---------- | ------: | ----------: | ---------: |
| codename    | knowledge  |     3/3 |      408.67 |        1.0 |
| codename    | naive_db   |     0/3 |      192.33 |        1.0 |
| codename    | naive_grep |     0/3 |       316.0 |        1.0 |
| doc         | knowledge  |     3/4 |     7794.25 |        3.0 |
| doc         | naive_db   |     4/4 |     1550.75 |        2.5 |
| doc         | naive_grep |     4/4 |     2545.75 |       2.75 |
| external    | knowledge  |     1/1 |       856.0 |        1.0 |
| external    | naive_db   |     0/1 |       617.0 |        1.0 |
| external    | naive_grep |     0/1 |       954.0 |        1.0 |
| identifier  | knowledge  |     1/2 |       855.0 |        3.0 |
| identifier  | naive_db   |     0/2 |      2632.0 |        4.0 |
| identifier  | naive_grep |     0/2 |      3527.0 |        4.0 |
| negative    | knowledge  |     1/2 |       439.5 |        1.0 |
| negative    | naive_db   |     0/2 |       583.5 |        1.0 |
| negative    | naive_grep |     0/2 |      1154.5 |        1.0 |
| orientation | knowledge  |     2/3 |      859.33 |        1.0 |
| orientation | naive_db   |     1/3 |       535.0 |        1.0 |
| orientation | naive_grep |     1/3 |     1176.33 |        1.0 |
| symbol      | knowledge  |     3/8 |     1218.62 |      3.375 |
| symbol      | naive_db   |     5/8 |      2184.0 |      3.125 |
| symbol      | naive_grep |     3/8 |      2888.5 |       3.25 |

## Per-task results

| task                   | category    | knowledge success/tokens/calls | naive_db success/tokens/calls | naive_grep success/tokens/calls |
| ---------------------- | ----------- | ------------------------------ | ----------------------------- | ------------------------------- |
| code-kestrel           | codename    | PASS / 219 / 1                 | FAIL / 11 / 1                 | FAIL / 1 / 1                    |
| code-marlin            | codename    | PASS / 212 / 1                 | FAIL / 11 / 1                 | FAIL / 1 / 1                    |
| code-orchid            | codename    | PASS / 795 / 1                 | FAIL / 555 / 1                | FAIL / 946 / 1                  |
| doc-absorb-index       | doc         | PASS / 1268 / 3                | PASS / 2351 / 3               | PASS / 2036 / 2                 |
| doc-context-fusion     | doc         | PASS / 26941 / 3               | PASS / 1836 / 3               | PASS / 2767 / 3                 |
| doc-extension-surfaces | doc         | PASS / 1184 / 2                | PASS / 1018 / 2               | PASS / 1949 / 2                 |
| doc-security-claims    | doc         | FAIL / 1784 / 4                | PASS / 998 / 2                | PASS / 3431 / 4                 |
| ext-lighthouse         | external    | PASS / 856 / 1                 | FAIL / 617 / 1                | FAIL / 954 / 1                  |
| id-corpus-index        | identifier  | FAIL / 701 / 4                 | FAIL / 2657 / 4               | FAIL / 3861 / 4                 |
| id-load-manifest       | identifier  | PASS / 1009 / 2                | FAIL / 2607 / 4               | FAIL / 3193 / 4                 |
| neg-quantum            | negative    | PASS / 89 / 1                  | FAIL / 573 / 1                | FAIL / 1252 / 1                 |
| neg-zephyr             | negative    | FAIL / 790 / 1                 | FAIL / 594 / 1                | FAIL / 1057 / 1                 |
| ori-graph              | orientation | PASS / 881 / 1                 | FAIL / 490 / 1                | PASS / 1178 / 1                 |
| ori-policy             | orientation | PASS / 842 / 1                 | FAIL / 521 / 1                | FAIL / 1212 / 1                 |
| ori-repl-tools         | orientation | FAIL / 855 / 1                 | PASS / 594 / 1                | FAIL / 1139 / 1                 |
| sym-bridge-call        | symbol      | FAIL / 1593 / 4                | FAIL / 2751 / 4               | FAIL / 3719 / 4                 |
| sym-impact             | symbol      | FAIL / 1197 / 4                | FAIL / 4128 / 4               | FAIL / 3657 / 4                 |
| sym-parse-file         | symbol      | FAIL / 952 / 4                 | PASS / 1967 / 3               | FAIL / 3500 / 4                 |
| sym-parse-grant        | symbol      | FAIL / 904 / 4                 | PASS / 2235 / 4               | PASS / 1712 / 2                 |
| sym-reader             | symbol      | PASS / 976 / 2                 | FAIL / 2807 / 4               | FAIL / 3274 / 4                 |
| sym-repl-mcp-wrap      | symbol      | PASS / 968 / 2                 | PASS / 1230 / 2               | PASS / 1938 / 2                 |
| sym-retrieve           | symbol      | FAIL / 1924 / 4                | PASS / 1159 / 2               | PASS / 1860 / 2                 |
| sym-validate-slug      | symbol      | PASS / 1235 / 3                | PASS / 1195 / 2               | FAIL / 3448 / 4                 |

## Knowledge vs naive_db

- Success: knowledge 14/23 vs naive_db 10/23
- Mean tokens: knowledge 2094.57 vs naive_db 1430.65 (+46.4%)
- Mean tool calls: knowledge 2.348 vs naive_db 2.261 (+3.8%)
- Per-task token wins/losses: 10/13; success wins/losses: 9/5

## Knowledge vs naive_grep

- Success: knowledge 14/23 vs naive_grep 8/23
- Mean tokens: knowledge 2094.57 vs naive_grep 2090.65 (+0.2%)
- Mean tool calls: knowledge 2.348 vs naive_grep 2.348 (+0.0%)
- Per-task token wins/losses: 19/4; success wins/losses: 9/3

## Task notes

- `sym-parse-file`: knowledge selected `crates/replen-roles/src/schema.rs:145-148:Validated` (success=False)
- `sym-retrieve`: knowledge selected `crates/replen-plan/src/tools.rs:476-614:Revision` (success=False)
- `sym-bridge-call`: knowledge selected `crates/replen-kernel/src/transport.rs:46-46:send` (success=False)
- `sym-repl-mcp-wrap`: knowledge selected `python/replen_runtime/ai/repl_mcp.py:101-109:wrap` (success=True)
- `sym-parse-grant`: knowledge selected `crates/replen-repl-tools/src/lib.rs:162-165:FilesystemGrant` (success=False)
- `sym-reader`: knowledge selected `crates/replen-graph/src/queries.rs:582-592:reader` (success=True)
- `sym-impact`: knowledge selected `crates/replen-graph/src/api.rs:1002-1007:ScopeClosure` (success=False)
- `sym-validate-slug`: knowledge selected `crates/replen-repl-tools/src/lib.rs:690-707:validate_slug` (success=True)
- `doc-absorb-index`: knowledge selected `crates/replen-knowledge/src/absorb_index.rs:251-285:build` (success=True)
- `doc-context-fusion`: knowledge selected `crates/replen-knowledge/src/fusion.rs:1-2732:fusion.rs` (success=True)
- `doc-extension-surfaces`: knowledge selected `docs/extensions.md:1-16:Extensions: Skills, REPL-Tools, Go plugins and REPL-MCP` (success=True)
- `doc-security-claims`: knowledge selected `crates/replen-skills/src/lifecycle.rs:804-815:Untrusted` (success=False)
- `code-kestrel`: knowledge selected `crates/replen-knowledge/src/fusion.rs` (success=True)
- `code-marlin`: knowledge selected `crates/replen-cli/src/extensions.rs` (success=True)
- `code-orchid`: knowledge selected `python/replen_runtime/policy/imports.py` (success=True)
- `ext-lighthouse`: knowledge selected `external:lighthouse` (success=True)
- `ori-repl-tools`: knowledge selected `crates/replen-decide/src/event.rs` (success=False)
- `ori-graph`: knowledge selected `crates/replen-graph/src/queries.rs` (success=True)
- `ori-policy`: knowledge selected `python/replen_runtime/policy/imports.py` (success=True)
- `id-load-manifest`: knowledge selected `crates/replen-repl-tools/src/lib.rs:1006-1019:load_manifest` (success=True)
- `id-corpus-index`: knowledge selected `fixtures/golden/corpus/tooling:1-1:tooling` (success=False)
- `neg-quantum`: knowledge selected `None` (success=True)
- `neg-zephyr`: knowledge selected `None` (success=False)
