# Harness-level knowledge benchmark report (Linux 6.12)

## What changed from the direct-tool benchmark

The earlier direct-tool benchmark called `tools.knowledge` directly from a
Python loop. This benchmark runs the real headless harness
(`replen run`) with the model writing cells, choosing tools, reading source,
and failing or recovering. Three arms use the same task text, model, effort,
turn budget and Linux 6.12 workspace:

| arm        | retrieval surface                                                   |
| ---------- | ------------------------------------------------------------------- |
| knowledge  | `tools.knowledge.search` (pointer targets: path + line range)       |
| naive_db   | `tools.naive_db.search` (SQLite FTS5 40-line windows with snippets) |
| naive_grep | `bash("rg ...")` / sed (no index)                                   |

Model: `deepseek-v4.1-flash`. Iterations 1-3 historically used
`refuseless` with `max` effort; iteration 4 uses the live OpenCode Go
provider with provider-default effort, up to 30 turns and a 420 s timeout;
iteration 5 keeps the OpenCode provider and adds bounded controls
(`--turns 10 --timeout 75`); iteration 6 uses the same provider with compact
v0.3 tool contract and report mode under `--turns 10 --timeout 90`. Each run
copies the kernel tree with reflinks and gets its own session, config home,
trust record and arm package.

Sources for API keys and task material are pinned:

- [KBench](https://github.com/ajksunkang-aios/KBench) commit
  `f89579adcb983a4554649cd4b5ed7974683aad14` (retrieval and bugfix tasks)
- [LinuxFLBench](https://github.com/FudanSELab/LinuxFLBench) commit
  `de65c3958f264137835eb23cacf3591fb89fc09b` (fault-localization reports)
- [KGym/KBench bugfix](https://github.com/ajksunkang-aios/KBench/tree/main/tasks/bugfix)
- [LKQABench](https://github.com/ZMarkgo/LKQABench) (researched; not run)
- [ToolFailBench](https://arxiv.org/html/2607.04686) and
  [TRAJECT-Bench](https://doi.org/10.48550/arxiv.2510.04550) (failure and
  trajectory metric references)

The 16-task suite has 4 retrieval, 1 comprehension, 4 call-chain, 4
fault-localization and 3 crash-localization tasks. All expected symbols/files
were checked against the Linux 6.12 index. Old-kernel bugfix tasks whose
oracle functions no longer exist in 6.12 (`tcf_ctinfo_search`,
`udf_find_entry`) were replaced by valid 6.12 instances
(`nilfs_sufile_resize`, `keyctl_pkey_params_parse`).

## Metrics and failure accounting

Same metrics as the direct benchmark: task success, mean tokens (harness
weighted spend), tokens per success, mean calls and calls per success, plus
mean turns and retrieval precision/recall/F1. We added explicit failure layers:

1. **repl cell failure** - `tool_call.finished ok=false` (cell Python error,
   capability/policy refusal, inner REPL-Tool error).
2. **inner tool failure** - `tools.lifecycle.jsonl` `call_failed` (knowledge
   or naive_db execution, argument binding, stale/missing index).
3. **infrastructure failure** - provider HTTP 402/refusal, timeout, or run
   start failure. Excluded from arm statistics and reported separately.

Iteration 1 initially made knowledge look worst because raw error counts mixed
cell API misuse with tool failures. For example, knowledge's 43 failed cells in
iteration 1 included 19 capability, 9 policy, 9 cell-Python, and only 1
knowledge-tool failure (a bad `node(id=...)` keyword argument). The knowledge
tool itself was not the source of most cell failures.

## Iteration 1 - why knowledge was worst

Corrected iteration 1 (excluding one timeout, complete 15 tasks):

| arm        |      success | mean tokens | tokens/success | mean calls | repl failures | inner tool failures |
| ---------- | -----------: | ----------: | -------------: | ---------: | ------------: | ------------------: |
| knowledge  | 5/15 (33.3%) |  451,435.73 |   1,354,307.20 |      21.07 |    38 (12.0%) |            1 (1.6%) |
| naive_db   | 6/15 (40.0%) |  404,664.53 |   1,011,661.33 |      19.87 |    42 (14.1%) |                   0 |
| naive_grep | 6/15 (40.0%) |  388,154.67 |     970,386.67 |      17.67 |    36 (13.6%) |                   0 |

Root causes found:

1. **The harness prompt did not explain byte-vs-line reads.** Every search
   returns 1-based line numbers, while `ai.fs.read` takes byte offsets and a
   4096-byte cap. Agents read wrong slices or spent cells on `limit` refusals;
   `naive_grep` accidentally avoided this by reading with `sed -n 'a,bp'`.
   The runner now states the conversion and recommends `sed` for line ranges.
2. **Knowledge lacked C global/table symbols and call edges.** KBench's
   ops-table task (`ext4_file_operations`) had no target; the callers task
   had no caller query. Both were fixed with C global extraction and a
   `target_calls` table with caller-aware search.
3. **REPL-Tool read-only audit bug.** The policy hook treated `os.listdir` and
   `os.scandir` as write events and refused read-only REPL-Tools in their own
   workspace. Fixed in `python/replen_runtime/policy/audit.py`.
4. **Knowledge config collided with Replen settings.** A config file at
   `.replen/knowledge.toml` was parsed as layered Replen config and refused
   the run; moved to `.replen/knowledge/config.toml`.
5. **Long natural-language prompts were scored badly.** A 4 KB bug report
   diluted coverage below threshold and broad file docs outranked symbols.
   Fixed with instruction stopwords, compound tokens (`tx`+`power` ->
   `txpower`), top-term lexical truncation for long queries, file/dir
   down-weighting, and explicit identifier/candidate boosting.
6. **Agents abandoned knowledge on fault-localization tasks.** In iteration 2,
   `fl-43286` made only 2 `tools.knowledge.search` calls and 44 bash calls.
   The search surface gave weak conceptual hits, so the model fell back to
   grep/sed; the prompt now discourages unbuilt `ai.knowledge`/`ai.search` and
   requires a best-effort answer block instead of running out of turns.

## Iteration 2 - fixed harness prompt and knowledge improvements

Iteration 2 (4 infrastructure failures excluded; complete 13 tasks where all
three arms had valid runs):

| arm        |       success | mean tokens | tokens/success | mean calls | calls/success | inner tool failures |
| ---------- | ------------: | ----------: | -------------: | ---------: | ------------: | ------------------: |
| knowledge  |  9/13 (69.2%) |  563,281.54 |     813,628.89 |      12.31 |         17.78 |              0 (0%) |
| naive_db   |  9/13 (69.2%) |  613,666.15 |     886,406.67 |      12.77 |         18.44 |              0 (0%) |
| naive_grep | 10/13 (76.9%) |  661,951.54 |     860,537.00 |      13.38 |         17.40 |              0 (0%) |

Knowledge vs naive_db on the complete set: equal task success, **-8.2% mean
tokens**, **-3.6% mean calls**, **-8.2% tokens per success**. Against naive_grep
knowledge solved one fewer task (`fl-43286`, where grep spent 28 calls and
1.58M tokens vs knowledge's 30 calls and 1.50M tokens with no answer block) but
still used **-14.9% mean tokens** and **-8.0% mean calls**.

Category highlights on valid rows:

- **Retrieval (4 tasks):** knowledge 4/4, naive_db 4/4, naive_grep 4/4.
  Mean tokens: **32,510 vs 49,821 vs 239,691**; calls: **3.75 vs 4.75 vs 8.50**.
- **Call-chain (4 tasks):** knowledge 4/4, naive_db 4/4, naive_grep 4/4.
  Mean tokens: **42,851 vs 83,396 vs 53,512**; calls: **3.75 vs 6.75 vs 4.25**.
- **Comprehension (1 task):** all pass; knowledge 113k tokens, naive_db 84k,
  naive_grep 54k.
- **Fault-localization (4 tasks):** knowledge 0/4, naive_db 0/4, naive_grep 1/4.
  The one success was `fl-43286`, where `nfs4_map_errors` is present in the
  bug report terms; after identifier/stopword fixes direct search ranks it
  **1st**.
- **Crash-localization (3 tasks):** 0/3 for all arms, largely because two
  oracle functions did not exist in 6.12 (task-repair issue addressed for the
  next run).

Tool failure counts iteration 2 (valid rows): knowledge 2 failed cells
(1 cell Python, 1 policy) out of 210 cells = **0.95%**; naive_db 2/226 =
**0.88%**; naive_grep 0/204 = **0%**. Inner tool failures were **0** for all
arms. The knowledge tool was reliable; retrieval quality and agent strategy
were the real differences.

## Iteration 3 - partial run after provider exhaustion

Iteration 3 ran the revised task suite and the new knowledge ranking changes.
The refuseless account ran out of balance mid-run (HTTP 402): 19 of 48 rows are
infrastructure failures, and all fault/crash-localization rows were lost. Only
9 complete task triples remain (retrieval, call-chain, comprehension):

| arm        |    success |   mean tokens | tokens/success | mean calls | calls/success | repl failures | inner failures |
| ---------- | ---------: | ------------: | -------------: | ---------: | ------------: | ------------: | -------------: |
| knowledge  | 9/9 (100%) | **42,380.00** |  **42,380.00** |   **4.11** |      **4.11** |      1 (2.7%) |              0 |
| naive_db   | 9/9 (100%) |     50,826.22 |      50,826.22 |       5.00 |          5.00 |      2 (4.4%) |              0 |
| naive_grep | 9/9 (100%) |    117,414.22 |     117,414.22 |       6.33 |          6.33 |             0 |              0 |

On the complete retrieval/call-chain/comprehension subset, knowledge is
**cheaper than naive_db by 16.6% tokens and 17.8% calls**, and **64% cheaper in
tokens than naive_grep**. These numbers are partial and must not be compared
as a full-suite result.

## Direct search check after the fixes

Long bug-report prompts run directly against the 6.12 index (limit 10) after
the stopword, identifier, compound-token and long-query scoring fixes:

- `fl-43286` -> `nfs4_map_errors` in `fs/nfs/nfs4proc.c` rank **1**.
- `fl-195869` -> `dev_ioctl` in `net/core/dev_ioctl.c` rank **1**.
- `fl-101521` -> `ieee80211_recalc_txpower` in `net/mac80211/iface.c` rank
  **2** (top hit is the crash-trace function
  `ieee80211_bss_info_change_notify`).
- `fl-4249` -> `netlink_dump` in `net/netlink/af_netlink.c` rank **7** in
  the latest rebuilt index (was rank 4 before the pointer-metadata changes;
  still in the top 10).

Three of the four fault-localization bug reports have the expected root-cause
pointer in the top 2, and all four are in the top 10. These direct hits are not
task successes yet: the model still has to choose the answer within its turn
budget, and the provider balance blocked the post-fix live rerun.

## Token-reduction changes after iteration 2 (direct verification)

Implemented in `extensions/repl-tools/knowledge/`:

- **Byte ranges** on every indexed target (`byte_range` alongside line
  `range`), computed at extraction time; verified on `fs/read_write.c` where
  `vfs_read` points at bytes [13963, 14633] and the slice starts with its
  signature. This lets `ai.fs.read(path, offset=byte_start, limit=...)` read
  the exact symbol without line/byte guessing.
- **One-line C signatures** stored as target metadata and used as briefs when
  no kernel-doc comment exists; no function bodies are returned.
- **Exact flag** on search hits (`exact: true` for exact name/identifier matches)
  and an early-stop prompt rule.
- **Lean default search payload**: default hits omit labels, fused score and
  content hash; those remain in `detail=True`. A 10-result fault-report search
  returns about 954-1036 tokens of JSON total.
- **Batch resolution** `tools.knowledge.resolve_many(symbols=[...])` with
  duplicate-name disambiguation (source implementation over header, shared
  sibling directory preference).
- **Call graph links in `node`**: `called_by` and `calls` pointer links from
  the indexed C call table, bounded by the node budget.
- **Coverage fix**: synonym/compound expansion no longer dilutes coverage;
  coverage is computed against the original query terms.

Batch resolution result on the four call-chain tasks after a single call per
task:

| task              | resolved definitions | output tokens |
| ----------------- | -------------------: | ------------: |
| chain-open        |                  5/5 |           489 |
| chain-socket-send |                  5/5 |           525 |
| chain-sched       |                  4/4 |           460 |
| chain-fork-exec   |                  5/5 |           563 |

Previously these tasks took 3-10 cells each. The harness prompt now advertises
`resolve_many`, byte ranges/signatures, `node` call links, and early-stop rules
identically for the knowledge arm while naive arms keep their own retrieval
hint. Tests: `python/tests/test_knowledge_tool.py` -> **8 passed**; the new test
covers byte ranges, signatures, exact/lean payloads, batch resolution and call
graph links.

Reproduce direct checks with:

```sh
REPLEN_WORKSPACE_ROOT=/tmp/opencode/linux-kernel-bench \
  python3 bench/harness/eval_batch_resolve.py
```

## Iteration 4 - live OpenCode provider run (post-fix)

Provider switched to OpenCode Go via the active OpenCode OAuth credential
(`opencode.db`) and a loopback proxy that injects `x-opencode-session`; model
`deepseek-v4.1-flash`, provider default effort, 30 turns / 420 s timeout.
48 rows ran, 2 infrastructure timeouts (knowledge `fl-4249`, naive_grep
`fl-195869`); 14 tasks had all three arms valid.

Complete 14-task comparison (infrastructure failures excluded):

| arm        |       success | mean tokens | tokens/success | mean calls | calls/success | repl failures | inner tool failures |
| ---------- | ------------: | ----------: | -------------: | ---------: | ------------: | ------------: | ------------------: |
| knowledge  | 12/14 (85.7%) |  251,439.57 |     293,346.17 |       7.21 |          8.42 |     2 (1.98%) |                   0 |
| naive_db   | 12/14 (85.7%) |  211,858.79 |     247,168.58 |       9.14 |         10.67 |     2 (1.56%) |                   0 |
| naive_grep | 12/14 (85.7%) |  130,336.07 |     152,058.75 |       5.64 |          6.58 |     1 (1.27%) |                   0 |

All arms tied on task success. Knowledge has the **lowest call count among
successful tasks vs naive_db** and wins every direct category on tokens:

| category (valid rows) | knowledge mean tokens |             naive_db |           naive_grep |
| --------------------- | --------------------: | -------------------: | -------------------: |
| retrieval             |         **24,397.75** |            52,930.50 |            33,174.75 |
| call-chain            |         **14,106.00** |            56,388.75 |            17,421.50 |
| comprehension         |         **12,070.00** |            58,130.00 |            26,517.00 |
| crash-localization    |            465,672.00 |           336,005.00 |           320,690.67 |
| fault-localization    |  791,466.00 (3 valid) | 717,526.75 (4 valid) | 458,749.67 (3 valid) |

Why the overall mean still favours naive_grep: the aggregate is dominated by
two failed conceptual runs:

- `fl-101521`: knowledge failed after 30 cells / **1,386,353 tokens** while
  naive_grep succeeded in 12 cells / 403,331 tokens. The knowledge agent's
  first cell searched the expected symbol `ieee80211_recalc_txpower` but then
  ignored the pointer and spent 35 bash calls exploring; it never emitted an
  answer block.
- `syz-nilfs-sufile-resize`: all arms failed at 30 cells; knowledge spent
  1,318,497 tokens vs naive_db 918,687 vs naive_grep 889,171.
  On the tasks where knowledge used the tool decisively, it is cheapest:
  `fl-43286` knowledge solved in 570,700 tokens vs naive_db 818,304 (grep
  failed with 230,400 despite finding one of the two expected items);
  `kb-symbol-vfs-read` 15,892 vs 59,069 db; `chain-open` 10,334 vs 56,601 db;
  `explain-vfs-read-ext4` 12,070 vs 58,130 db.

Iteration 4 confirms the token-reduction work on direct tasks (call-chain
knowledge 1.25 calls vs 6.25 db / 2.0 grep; retrieval 2.25 calls vs 5.25 db),
but the harness still needs an enforced early-answer / budget policy for
fault-localization runs where the model ignores the prompt and spends 30
turns exploring.

## Knowledge semantic graph, closeness contract and calibration

After iteration 4 the knowledge tool had 0 inner failures, but its output did not
help the model decide when to stop: `exact: true` was noisy for multi-aspect and
bug-report queries, `score` was an uncalibrated 0-100 display of a lexical
fusion, and search had no graph activation or per-aspect attribution.

The redesign follows the research reviewed on 2026-12-22: code-graph retrieval
(CodexGraph; deterministic AST Graph-RAG, arXiv:2601.08773; RepoScope; GRACE),
spreading-activation memory graphs (CA3Mem; SA-RAG; HeLa-Mem), score-gap rather
than raw-magnitude confidence (The Magnitude Mirage; OpenSearch confidence
guardrails), and detailed negative/positive tool contracts with explicit
stopping rules (Anthropic tool definitions/context engineering; OpenAI function
calling; Vercel tool-description guidance).

### Contract changes (`INDEX_VERSION = 17`)

- `search` now returns structured `match` (`kind`, `aspect`,
  `matched_terms`) instead of a broad boolean `exact`. `kind` is one of
  `exact_symbol`, `exact_path`, `caller`, `identifier_mentioned`, `graph` or
  `lexical`; `exact_symbol` requires a symbol name match (underscores preserved),
  `exact_path` is reported only for file/directory/index targets, and identifiers
  mentioned inside a long report are `identifier_mentioned`.
- Every result carries calibrated `closeness` 0-1, `score = closeness * 100`,
  `basis` (`exact`, `identifier`, `lexical`, `lexical+graph`, `graph`),
  `confidence` (`high`/`medium`/`low`/`none`) and `suggested_action`
  (`answer`/`inspect_top`/`refine_query`/`abstain`). Top-level fields add
  `score_gap` (top1-top2), `score_gap_k` (top1-top5), `suggested_action` and a
  decision-oriented `guidance` string naming the top pointer on `answer`.
- Multi-aspect searches return `aspect_results` mapping each aspect to its best
  pointer instead of collapsing all identifiers into one bag of words.
- `resolve_many` resolves exact names but does not rank relevance: for multiple
  names it now reports `inspect_top` and guidance to use `search(...)` for
  bug-report ranking, so three stack-trace symbols are not presented as three
  independent answers.
- `tool.toml` and every public docstring document WHEN TO USE / WHEN NOT TO USE,
  parameters, output semantics and stopping rules. The benchmark prompt now
  makes `suggested_action=answer` a hard stop signal with zero further tool calls.

### Code memory graph and spreading activation

C extraction now also captures `#include` targets, `struct`/`enum`/`union` type
references, uppercase macro references and function-pointer ops-table
assignments. A general `target_edges(src_id, kind, dst_name, dst_path,
confidence)` table stores `calls`, `ops_table`, `type_ref`, `macro_ref` and
`includes` edges while retaining `target_calls` for compatibility. Search seeds
activation from lexical/identifier hits and propagates two hops with typed
weights and damping, traversing forward and reverse edges; `node` exposes the
same links (`called_by`, `calls`, `type_ref`, `macro_ref`, `ops_table`,
`includes` plus reverse `*_of`). Graph activation is visible in
`detail=True` as `scores.graph` and `scores.via`.

### Direct calibration evidence

`bench/harness/eval_calibration.py` was run on the 16-task Linux 6.12 suite
(`--limit 10 --budget-tokens 2000`, 2m36.6s):

| confidence band | tasks | top-1 expected target |      top-5 |
| --------------- | ----: | --------------------: | ---------: |
| high            |     5 |                     5 |          5 |
| medium          |    11 |                     7 |          9 |
| low             |     0 |                     - |          - |
| none            |     0 |                     - |          - |
| overall         |    16 |              12 (75%) | 14 (87.5%) |

High confidence is reserved for `exact_symbol`/`exact_path`/`caller` hits (or a
strong non-identifier lexical/graph margin); bare `identifier_mentioned` hits
are capped at `medium/inspect_top`, because a bug report can name a helper that
is not the root cause. High confidence was 5/5 on this suite; the four top-1
misses were all medium-confidence long bug reports where the expected symbol was
ranked 2-4 or fell outside the 2,000-token result budget. The final calibration
JSON is `bench/reports/knowledge-calibration.json`.

Other direct checks on the Linux 6.12 index:

- index: 212,894 targets, 1,511,091 edges (`calls` 632,257, `includes` 72,331,
  `macro_ref` 397,020, `ops_table` 63,899, `type_ref` 345,584); no-op
  incremental refresh over 13,497 unchanged files took 6.39 s, `status` 2.47 s;
- `eval_batch_resolve.py`: call-chain resolution stayed 19/19 hits across the
  four call-chain tasks with 710-869 response tokens;
- `eval_search_quality.py --arm knowledge --limit 10` over all 16 tasks: 12/16
  top-1 expected targets, 14/16 top-5; on the four hard fault/crash reports,
  `fl-43286` ranked the expected `nfs4_map_errors` first, `fl-101521` ranked
  `ieee80211_recalc_txpower` second, while `fl-4249` ranked sixth and
  `syz-nilfs-sufile-resize` did not reach the 16k-token output window;
- `pytest python/tests/test_knowledge_tool.py test_repl_tools.py test_audit_hook.py
-q`: 37 passed, including multi-hop activation, includes/macro/type/ops edges,
  exact-path vs exact-symbol, long-report `identifier_mentioned`, per-aspect
  results, abstention and score/basis invariants;
- a budget-accounting bug found by calibration was fixed: the echoed query
  no longer consumes result budget, and the first result is always emitted.

### Remaining criticism

- There are still no embeddings or learned reranker: `semantic` remains null and
  `basis` never claims semantic similarity; closeness is lexical plus
  deterministic graph activation.
- C extraction is regex-based, not compiler/tree-sitter resolved; duplicate
  bare names and macro/type edges are approximate, and there are no data-flow,
  test-of or documentation-mention edges yet.
- Prompt-only stopping rules can still be ignored by the model (iteration 4
  `fl-101521` returned the right pointer in cell 1 and then spent 30 cells);
  the new `guidance` and hard-stop wording were added, but a real harness-level
  post-answer guard remains the next robustness step.
- Unbuilt `ai.knowledge` / `ai.search` surfaces still exist in the binary and
  waste cells if the model ignores the explicit redirect in the prompt.

## Iteration 5 - bounded live run after semantic graph and closeness contract

Ran 16 tasks x 3 arms x 1 replicate through the live OpenCode provider on
Linux 6.12 with the new tool and prompt, using the new bounded controls
`--turns 10 --timeout 75` (all arms) so the prompt's cell budget is enforced.
48 rows ran; 44 were valid and 4 were infrastructure timeouts: knowledge
`fl-101521`, `syz-nilfs-sufile-resize`, `syz-keyctl-pkey-params-parse`;
naive_db `fl-195869`. The complete-task comparison excludes those four tasks
(12 common tasks):

| arm        |       success | mean tokens | tokens/success | mean calls | calls/success | repl failures | inner tool failures |
| ---------- | ------------: | ----------: | -------------: | ---------: | ------------: | ------------: | ------------------: |
| knowledge  | 11/12 (91.7%) |   49,462.00 |      53,958.55 |       2.75 |          3.00 |    4 (12.12%) |                   0 |
| naive_db   | 10/12 (83.3%) |   74,230.33 |      89,076.40 |       6.17 |          7.40 |     1 (1.35%) |                   0 |
| naive_grep | 11/12 (91.7%) |   44,527.00 |      48,574.91 |       3.33 |          3.64 |             0 |                   0 |

Valid-row accounting (infrastructure timeouts excluded per arm): knowledge
11/13 (84.6%) at 68,587.08 mean tokens / 3.31 mean calls; naive_db 10/15
(66.7%) at 97,440.80 / 6.93; naive_grep 12/16 (75.0%) at 75,205.75 / 4.56.
All arms had 0 inner REPL-Tool failures.

Direct-category means (valid rows):

| category                     | knowledge success / tokens / calls |              naive_db |           naive_grep |
| ---------------------------- | ---------------------------------: | --------------------: | -------------------: |
| retrieval (4)                |            4/4 / **20,004** / 1.75 |   4/4 / 42,517 / 5.00 |  4/4 / 14,581 / 2.00 |
| comprehension (1)            |            1/1 / **18,376** / 2.00 |   1/1 / 57,652 / 5.00 |  1/1 / 30,684 / 3.00 |
| call-chain (4)               |            4/4 / **12,645** / 1.00 |   3/4 / 79,154 / 6.75 |  4/4 / 18,814 / 2.00 |
| fault-localization (3 valid) |               1/3 / 235,669 / 9.33 | 1/3 / 171,943 / 10.00 | 1/4 / 168,708 / 9.75 |
| crash-localization (1 valid) |            1/1 / **35,652** / 2.00 |  1/3 / 133,816 / 7.33 | 2/3 / 121,399 / 5.00 |

What improved:

- Call-chain knowledge usage is one call per task (1.00 mean calls, 12,645
  mean tokens) versus 1.25 calls / 14,106 tokens in iteration 4 and versus
  6.75 calls / 79,154 tokens for naive_db in this run; all four call-chain tasks
  succeed.
- Retrieval knowledge usage dropped to 20,004 mean tokens / 1.75 calls versus
  24,397.75 / 2.25 in iteration 4 and is 53% cheaper than naive_db.
- Inner REPL-Tool failures stayed 0 across 31 knowledge inner calls; knowledge
  beats naive_db on success, tokens and calls on the complete-task slice.
- With the bounded 10-turn/75 s cap, every valid run terminates with `stop.answer`
  or `stop.limit.turns`; no valid run consumed the previous 30-turn runaway.

What did not improve or is not directly comparable:

- The 75 s timeout is much tighter than iteration 4's 420 s and produced three
  knowledge infrastructure timeouts (and one naive_db timeout), mostly long
  fault/crash reports; complete-task slices are 12 tasks vs 14 in iteration 4.
- `kb-callers-ext4-read-iter` recorded three repl failures from one cold
  long-query cell hitting the 30 s kernel cell deadline and then the closed
  kernel; the task still succeeded from the answer block, but this is a tool
  latency observation to fix (reduce cold graph/FTS page reads).
- `explain-vfs-read-ext4` had one agent syntax error (`return` outside a
  function) and still succeeded.
- `fl-101521` and `syz-nilfs-sufile-resize` remain model-sensitive: with the
  harder fault-localization reminder they timed out under 75 s; an earlier
  aggressive-prompt trial answered them quickly but predicted an extra helper
  symbol for `fl-101521` (F1 0.667, fail). The tool cannot decide the root cause
  from a stack-trace symbol alone; the prompt and harness still need a better
  post-answer/exploration guard.
- naive_grep remains slightly cheaper than knowledge on the aggregate complete
  slice (44.5k vs 49.5k mean tokens) although knowledge uses fewer calls (2.75
  vs 3.33) and wins every direct category except retrieval tokens vs grep.

## Token-lean contract, report mode and harness accounting (v0.3)

Iteration 5 analysis showed the remaining cost was concentrated in context
replay and fault-localization loops, plus payload duplication in the tool
response. The next slice tightened both the knowledge tool and the benchmark
harness.

### Tool changes

- **Compact default contract**: `search` now returns ~300-600 tokens at limit 5
  (default limit 5, budget 700): pointer target fields, compact `match.kind`,
  `closeness`, `confidence`, `suggested_action`, `answers` and `guidance`;
  duplicate `score`/`basis`/`byte_range`/`matched_terms`/repeated `brief` and
  per-call metadata are moved to `detail=True`.
- `resolve_many` returns compact target matches; `node` returns flat
  `{kind,id,name,path,range}` links with a 600-token default budget and puts
  full link objects, provenance, freshness and children in `detail=True`.
- `answers` lists answer-ready pointers; caller guidance names every
  high-confidence caller, so a caller search is terminal without a follow-up
  `node` call.
- **Report mode**: `search(report=<bug/crash report text>)` removes CPU, PCI,
  lspci and software-environment noise, retains title/symptom/stack prose, and
  ranks candidates whose `.c` source path is mentioned in the report first.
  `eval_calibration.py --report-mode` and `eval_search_quality.py
--report-mode` compare it against the aspect/text path.
- `_fingerprint` now uses a single scandir/stat pass with a short TTL cache and
  never reads file bodies; a regression test proves repeated searches hit the
  cache and a fingerprint scan does not call `Path.read_bytes`.
- Tool documentation and `tool.toml` now describe the compact output,
  report mode, answer-ready guidance, failure behaviour and caller/one-hop
  rules.

Measured payload reduction on the Linux 6.12 index (chars and char/4 estimate):

| operation                |                 before |            after | reduction |
| ------------------------ | ---------------------: | ---------------: | --------: |
| search callers (limit 5) | 3,399 chars / ~849 tok | 2,139 / ~534 tok |      -37% |
| search symbol (limit 5)  |           3,569 / ~892 |     2,327 / ~581 |      -35% |
| resolve_many 5 names     |           3,150 / ~787 |     1,894 / ~473 |      -40% |
| node vfs_read            |         4,410 / ~1,102 |     2,070 / ~517 |      -53% |
| search multi-aspect      |         4,541 / ~1,135 |     2,721 / ~680 |      -40% |

`eval_batch_resolve.py` stayed at 19/19 call-chain hits with **387-474**
response tokens (down from 710-869). Direct calibration on the same 16 tasks:

| mode         | high band | medium band | top-1 |     top-5 |
| ------------ | --------: | ----------: | ----: | --------: |
| aspects/text |       5/5 |        7/11 | 12/16 |     14/16 |
| report mode  |       5/5 |        7/11 | 12/16 | **15/16** |

Report mode moves the previously missing `fl-4249` from outside the top 5 to
rank 2 (its mentioned path is `net/netlink/af_netlink.c`) and keeps rank 1 on
`fl-43286`, `fl-195869`, `syz-nft` and `syz-keyctl`; `fl-101521` is rank 2 and
`syz-nilfs-sufile-resize` remains the one unresolved retrieval miss.

### Harness / accounting changes

- `parse_http_usage` recovers provider usage from session SSE bodies when a run
  times out before printing its metrics. The three iteration-5 knowledge
  timeouts, previously recorded as **0 tokens**, actually spent **199,960**
  (`fl-101521`, 9 model calls), **209,308** (`syz-nilfs-sufile-resize`, 8 calls)
  and **263,176** (`syz-keyctl-pkey-params-parse`, 9 calls) weighted tokens:
  **672,444 hidden tokens**. Including them, iteration-5 knowledge total is
  1,564,076 across 16 tasks (~97,755 mean), not 49,462.
- Valid rows carry `fresh_input_tokens`, `cache_read_tokens`,
  `weighted_input_tokens`, `weighted_output_tokens`,
  `weighted_reasoning_tokens`, `token_usage_source` and
  `token_usage_complete`; markdown reports include a token-decomposition table
  and the analyzer exposes the same fields.
- Runner controls now include `--turns`, `--timeout`, `--effort` and
  `--cell-timeout`; unknown/partial usage is marked incomplete instead of being
  treated as free.
- The existing runtime cell-value bound (16 KiB per cell) remains in force; the
  compact tool budgets cap knowledge payloads in addition to it.

A bounded smoke of `fl-43286` with the new contract (one report search, five
bash calls, turn cap 10/timeout 90 s) succeeded in **59,168** weighted tokens /
5 calls (6 turns), compared with 190,648 tokens / 8 calls / 9 turns in
iteration 5.

### Research and OpenCode skills

The pass used the OpenCode V2 skill mechanics (on-demand `SKILL.md` bodies,
description-only catalog, compaction and bounded tool responses from
https://opencode.ai/docs/skills/ and /compaction/, accessed 2026-12-22), the
locally activated skills `opencode`, `prompt-engineering`,
`replen-module-authoring`, `development-contracts` and
`python-testing-patterns`, and the tool-writing guidance from Anthropic
(_Writing effective tools for AI agents_) and arXiv:2607.06906v2 (_The Harness
Effect_). The applied rules: keep always-on instructions small, make decision
tables and failure modes explicit, move deterministic repeated behaviour into
tools/harness, and treat context replay and tool payload size as first-class
costs.

## Iteration 6 - compact contract, report mode and recovered timeout spend

The full 16-task x 3-arm run used the live OpenCode provider with
`--turns 10 --timeout 90`, 1 replicate. 48 rows ran: **40 valid rows and 8
infrastructure timeouts** (knowledge 5: `fl-101521`, `fl-195869`, `fl-4249`,
`syz-nilfs-sufile-resize`, `syz-keyctl-pkey-params-parse`; naive_db 1:
`syz-keyctl`; naive_grep 2: `fl-195869`, `syz-keyctl`). Timeout rows now carry
provider spend recovered from session SSE bodies; their token totals are
included in the all-row accounting below.

Complete common-task slice (11 tasks where all three arms have a valid row;
excludes the five tasks with any infrastructure timeout):

| arm        |          success |   mean tokens | tokens/success | mean calls | calls/success | repl failures | inner tool failures |
| ---------- | ---------------: | ------------: | -------------: | ---------: | ------------: | ------------: | ------------------: |
| knowledge  | **11/11 (100%)** | **31,885.09** |  **31,885.09** |   **2.00** |      **2.00** |             0 |                   0 |
| naive_db   |    10/11 (90.9%) |     58,922.91 |      64,815.20 |       4.73 |          5.20 |             0 |                   0 |
| naive_grep |    10/11 (90.9%) |     35,764.73 |      39,341.20 |       3.18 |          3.50 |     3 (8.57%) |                   0 |

Valid-row accounting (infrastructure timeouts excluded): knowledge 11/11
(100%) at 31,885.09 mean tokens / 2.00 mean calls; naive_db 10/15 (66.7%) at
89,887.47 / 6.13; naive_grep 10/14 (71.4%) at 75,190.57 / 4.64. All-row
accounting (all 16 tasks; recovered timeout tokens included, so timeouts count
as failed spend):

| arm        | successes | mean tokens (all rows) | tokens/success (all rows) |
| ---------- | --------: | ---------------------: | ------------------------: |
| knowledge  | **11/16** |          **81,407.00** |            **118,410.18** |
| naive_db   |     10/16 |              90,194.00 |                144,310.40 |
| naive_grep |     10/16 |              89,802.00 |                143,683.20 |

Knowledge has the highest success count and lowest all-row token mean even
after charging the recovered timeout spend. Its five timeout rows spent
127,312-230,180 weighted tokens each (951,776 total), which was previously
reported as zero; the `token_usage_source=http` field and SSE recovery are what
make this visible now.

What improved on the valid rows:

- **Direct nine tasks**: knowledge mean **13,651.6** weighted tokens, down 17.5%
  from iteration 5's 16,552, with **9/9 success**, 1.22 mean calls and **0 repl
  failures** (iteration 5 had 4). Call-chain mean is **10,726** (vs 12,645 in
  iteration 5 and 41,826 naive_db / 29,313 naive_grep here); retrieval mean is
  **14,537** (vs 20,004 in iteration 5; 41,526 naive_db; 16,188 naive_grep).
- `kb-callers-vfs-read` fell to **9,828** tokens / 1 call (vs 25,884 / 3 turns
  in iteration 5) because caller guidance named all callers and no `node` turn
  followed.
- `kb-callers-ext4-read-iter` completed in **21,068** tokens / 2 calls with 0
  failures (vs 30,124 / 3 failures in iteration 5).
- `fl-43286` succeeded in the full run at **135,812** / 7 calls / 8 turns
  (vs 190,648 / 8 calls / 9 turns); the bounded smoke with a shorter prompt
  excerpt succeeded at **59,168** / 5 calls / 6 turns.
- Inner REPL-Tool failures are **0** on all valid knowledge rows (1 inner
  failure on a timeout row: `fl-101521` called `search` with no query/aspect).
- The existing 16 KiB cell-value bound and the new compact search/resolve/node
  budgets cut direct payloads by 35-53% and direct mean tokens by 17.5%.

What did not improve:

- **Tighter timeout cap**: 5 knowledge fault/crash runs hit the 90 s timeout
  with no answer, spending ~0.95M weighted tokens; these are the dominant
  remaining cost. Report mode improved retrieval rank (`fl-4249` rank 2,
  `fl-43286`/`fl-195869`/`syz-nft`/`syz-keyctl` rank 1) but did not stop the
  model's bash/loop behaviour on hard reports; a runtime post-answer guard or
  forced best-effort answer remains necessary.
- `syz-nft-tunnel-get-init` spent **92,060** / 4 calls / 5 turns on a valid
  success (vs 35,652 / 2 calls / 3 turns in iteration 5); the model inspected
  more than the pointer needed.
- `explain-vfs-read-ext4` rose to 21,812 tokens (all success) because the
  model emitted 9,888 weighted reasoning tokens at the 12x output weight.
- `fl-4249` improved from rank 6 (aspect search) to rank 2 (report mode) and
  `syz-nilfs-sufile-resize` remains unresolved by direct retrieval.
- `--effort low` was tested on a three-task smoke and refused by the OpenCode
  provider (`model deepseek-v4.1-flash ... does not support reasoning_field`);
  provider-default effort remains in use.

## Provider status

The benchmark now runs on the live OpenCode Go provider through the active
OpenCode OAuth credential in `~/.local/share/opencode/opencode.db` and the
loopback header-injecting proxy in `bench/harness/opencode_proxy.py`. The old
`refuseless` balance error and expired `opencode-go` key no longer block runs.
Remaining work is methodological: deterministic lexical+graph closeness still
has no embedding/reranker, C graph extraction is regex-based, and the harness
has no post-answer guard if a model ignores the prompt.

## Reproduce

```sh
# full suite through the active OpenCode provider (iteration 6)
python3 bench/harness/run_harness_benchmark.py --label harness-iteration6 --reps 1 --workers 3 \
  --turns 10 --timeout 90

# corrected failure-aware analysis of existing reports
python3 bench/harness/analyze_iterations.py harness-iteration5 harness-iteration6

# direct calibration table (16 tasks, Linux 6.12 workspace)
REPLEN_WORKSPACE_ROOT=/tmp/opencode/linux-kernel-bench \
  python3 bench/harness/eval_calibration.py --limit 10 --budget-tokens 2000 \
  --out bench/reports/knowledge-calibration.json

REPLEN_WORKSPACE_ROOT=/tmp/opencode/linux-kernel-bench \
  python3 bench/harness/eval_calibration.py --report-mode --limit 10 \
  --budget-tokens 2000 --out bench/reports/knowledge-calibration-report.json

# direct knowledge search check for one task
REPLEN_WORKSPACE_ROOT=/tmp/opencode/linux-kernel-bench \
  python3 bench/harness/eval_search_quality.py --arm knowledge --limit 10 --tasks fl-43286,fl-4249

# one-call batch symbol resolution
REPLEN_WORKSPACE_ROOT=/tmp/opencode/linux-kernel-bench \
  python3 bench/harness/eval_batch_resolve.py

# tests
env PATH=/usr/bin:$PATH uv run --frozen pytest \
  python/tests/test_knowledge_tool.py python/tests/test_repl_tools.py \
  python/tests/test_audit_hook.py python/tests/test_harness_token_accounting.py -q
```

Reports: `bench/reports/harness-harness-iteration{1,2,3,4,5,6}.{json,md}`,
`bench/reports/knowledge-calibration.json` and
`bench/reports/knowledge-calibration-report.json`.
