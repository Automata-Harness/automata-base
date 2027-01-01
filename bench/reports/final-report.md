# Final knowledge benchmark report

Worktree: `.ai/worktrees/knowledge-bench` (branch `ai/dev-knowledge-bench`)
Task suite: `bench/knowledge/tasks.json` (23 tasks: symbol, doc, codename,
external, orientation, identifier and negative/no-gold).
Final run: **iteration11-final** (`bench/reports/iteration11-final.json/.md`).

## Headline

| arm           |   success | success rate | mean tokens | tokens/success | mean calls |
| ------------- | --------: | -----------: | ----------: | -------------: | ---------: |
| **knowledge** | **20/23** |    **87.0%** |  **711.48** |      **818.2** |  **1.783** |
| naive_db      |      8/23 |        34.8% |     1250.30 |        3594.62 |      2.000 |
| naive_grep    |      6/23 |        26.1% |     1876.87 |        7194.67 |      2.043 |

Knowledge beats naive_db by **+13 tasks (+52.2 percentage points)** of success,
**-43.1% mean tokens**, **-77.2% tokens per success** (818 vs 3595), and
**-10.9% mean tool calls**. Against naive_grep it wins +14 tasks (+60.9 pp),
-62.1% mean tokens, -88.6% tokens per success and -12.7% calls.

## Per-category results (knowledge / naive_db / naive_grep)

| category    | knowledge | naive_db | naive_grep |
| ----------- | --------: | -------: | ---------: |
| codename    |       3/3 |      0/3 |        0/3 |
| doc         |       2/4 |      2/4 |        2/4 |
| external    |       1/1 |      0/1 |        0/1 |
| identifier  |       2/2 |      0/2 |        0/2 |
| negative    |       2/2 |      0/2 |        0/2 |
| orientation |       3/3 |      1/3 |        1/3 |
| symbol      |       7/8 |      5/8 |        3/8 |

## Per-task outcome table

| task                   | knowledge   | naive_db    | naive_grep  | note                     |
| ---------------------- | ----------- | ----------- | ----------- | ------------------------ |
| sym-parse-file         | PASS 1984/4 | PASS 1967/3 | FAIL        | naive slightly cheaper   |
| sym-retrieve           | PASS 1747/3 | PASS 1159/2 | PASS        | naive cheaper            |
| sym-bridge-call        | FAIL 1333/4 | FAIL 2751/4 | FAIL        | ambiguous shared failure |
| sym-repl-mcp-wrap      | PASS 664/2  | PASS 1230/2 | PASS        | knowledge cheaper        |
| sym-parse-grant        | PASS 855/3  | PASS 2236/4 | PASS 1712/2 | knowledge cheaper        |
| sym-reader             | PASS 762/2  | FAIL 2807/4 | FAIL 3274/4 | knowledge win            |
| sym-impact             | PASS 1340/4 | FAIL 3754/4 | FAIL 3657/4 | knowledge win            |
| sym-validate-slug      | PASS 738/2  | PASS 1196/2 | FAIL        | knowledge cheaper        |
| doc-absorb-index       | PASS 660/1  | FAIL 611/1  | PASS 1260/1 | knowledge win            |
| doc-context-fusion     | FAIL 608/1  | FAIL 552/1  | FAIL 1441/1 | shared failure           |
| doc-extension-surfaces | PASS 486/1  | PASS 492/1  | PASS 1424/1 | comparable               |
| doc-security-claims    | FAIL 588/1  | PASS 754/1  | FAIL 1141/1 | naive win                |
| ext-lighthouse         | PASS 556/1  | FAIL 617/1  | FAIL 954/1  | knowledge win            |
| ori-repl-tools         | PASS 621/1  | PASS 612/1  | FAIL        | naive slightly cheaper   |
| ori-graph              | PASS 531/1  | FAIL 491/1  | PASS 1178/1 | knowledge win            |
| ori-policy             | PASS 540/1  | FAIL 521/1  | FAIL 1212/1 | knowledge win            |
| id-load-manifest       | PASS 749/2  | FAIL 2606/4 | FAIL 3193/4 | knowledge win            |
| id-corpus-index        | PASS 543/2  | FAIL 2657/4 | FAIL 3861/4 | knowledge win            |
| code-kestrel           | PASS 187/1  | FAIL 11/1   | FAIL 1/1    | knowledge win (alias)    |
| code-marlin            | PASS 182/1  | FAIL 11/1   | FAIL 1/1    | knowledge win (alias)    |
| code-orchid            | PASS 483/1  | FAIL 555/1  | FAIL 946/1  | knowledge win (alias)    |
| neg-quantum            | PASS 104/1  | FAIL 573/1  | FAIL 1252/1 | knowledge abstains       |
| neg-zephyr             | PASS 103/1  | FAIL 594/1  | FAIL 1057/1 | knowledge abstains       |

Tokens/calls are shown as `tokens/tool_calls`. Values with FAIL are spend on
failed attempts; tokens/success in the headline is the fair cost comparison.

## Why knowledge is better

- **Pointer-only return:** compact target JSON (id/kind/path/range/brief/labels/
  score/hash) plus an exact symbol/range read avoids whole-body snippets and
  80-line read windows; search never returns file bodies.
- **Targeted annotations/ranking:** deterministic labels, stems, test
  down-weight, function/action bias, signature keyword labels, project INDEX
  and config aliases recover exact symbols and codenames instead of test
  helpers and incidental mentions.
- **Config external/alias targets:** codenames and external specs exist only in
  `knowledge.toml` and point to files/URLs, never content.
- **Abstention:** coverage threshold returns zero matches on no-gold probes;
  naive OR queries always find a shared word.
- **Incremental freshness:** content-hash manifest detects edits/deletes and
  search refreshes before returning stale pointers.

## Where naive remains better or both fail

- `doc-security-claims`: naive FTS lands on `docs/security.md`; knowledge
  over-expands trust-boundary synonyms and ranks `PROTOCOL.md` and
  `docs/extensions.md` ranges first. Query lacks the word "security".
- `sym-bridge-call`: query is ambiguous across kernel, transport and Python
  bridge `answer`/`call`/`send` functions; both tools fail.
- `doc-context-fusion`: expected `fusion.rs`; top knowledge symbol is
  `reciprocal` in replen-labels, and both tools miss the expected path.
- On three literal top-hit tasks (`sym-parse-file`, `sym-retrieve`,
  `ori-repl-tools`) naive_db stays slightly cheaper in tokens.

These are genuine limits, not hidden: the benchmark records failures and the
iteration analysis (`bench/reports/iterations-analysis.md`) names the next
ideas (document heading/path prior, optional local reranker/embeddings, rotated
task suite), not a claim that knowledge wins every task.

## Verification evidence

- Benchmark command: `python3 bench/knowledge/run_benchmark.py --label iteration11-final`
  (wrote `iteration11-final.json` and `.md`).
- Summary line:
  `SUMMARY knowledge: success=20/23 rate=0.8696 mean_tokens=711.48 mean_calls=1.783`
  `SUMMARY naive_db: success=8/23 rate=0.3478 mean_tokens=1250.3 mean_calls=2.0`
  `SUMMARY naive_grep: success=6/23 rate=0.2609 mean_tokens=1876.87 mean_calls=2.043`
- Unit/integration tests: `env PATH=/usr/bin:$PATH uv run --frozen pytest python/tests/test_knowledge_tool.py -q`
  → **5 passed** (pointer-only responses, incremental refresh/delete, alias/
  abstention ranking, REPL runtime binding, parent index scope).
- Iteration history: `python3 bench/knowledge/compare_reports.py` and
  `bench/reports/iterations-analysis.md`.

## Branches exercised

- `bench/benchmark-contract` — pointer-only locate contract and per-success metrics.
- `bench/knowledge-labels` — labels, stems, ranking, compact results, abstention.
- `bench/locate-contract` — doc/codename locate tasks no longer force file reads.
- `bench/knowledge-aspects` — aspects/synonyms, project INDEX, config alias
  precision, signature labels, index exclusion, parent scope, final iteration.
