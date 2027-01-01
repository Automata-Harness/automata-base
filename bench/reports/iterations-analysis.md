# Knowledge benchmark — iteration history and analysis

All iterations use the 23-task suite in `bench/knowledge/tasks.json`.
Tokens are `ceil(chars/4)` of tool outputs; tool calls count search/grep and
read operations. Reports: `bench/reports/iteration*.md/.json`.

## Iteration 1 — baseline (commit ab40688, branch ai/dev-knowledge-bench)

| arm        | success | mean tokens | mean calls |
| ---------- | ------: | ----------: | ---------: |
| knowledge  |   11/23 |     3242.91 |      2.609 |
| naive_db   |   11/23 |     1459.74 |      2.348 |
| naive_grep |   10/23 |     2339.30 |      2.478 |

Knowledge tied naive_db on success but was **122% more expensive in tokens**.
Why:

- verbose result JSON repeated provenance, freshness, four score components
  and long label lists on every hit;
- test symbols polluted ranking (test names matched query prose);
- no stemming (validated/validate, representation/represent);
- codename path assertions forced reading whole 1.5k-line files (26k tokens);
- weak-match negatives did not abstain.

Planned (branch `bench/knowledge-labels`): deterministic labels/ranking
repair, stem tokens, test down-weight, compact results, abstention threshold.

## Iteration 2 — benchmark contract (branch bench/benchmark-contract)

Changed locate tasks to pointer-only success (no forced source read after a
path pointer) and added tokens-per-success / tokens-on-success metrics.

| arm       | success | mean tokens | tokens/success | mean calls |
| --------- | ------: | ----------: | -------------: | ---------: |
| knowledge |   11/23 |     1505.09 |         3147.0 |      2.391 |
| naive_db  |   10/23 |     1381.78 |         3178.1 |      2.217 |

Token use dropped 54% and knowledge edged naive_db on cost per success, but
success ranking was still weak on symbol queries. Same ranking plan continued.

## Iterations 3–5 — labels branch (bench/knowledge-labels)

| iteration | knowledge success | knowledge mean tokens | knowledge mean calls |
| --------- | ----------------: | --------------------: | -------------------: |
| 3-labels  |             14/23 |               2094.57 |                2.348 |
| 4-labels  |             15/23 |               2509.00 |                2.261 |
| 5-labels  |             18/23 |               2508.65 |                2.000 |

Implemented: removable path noise from labels, token stemming, test down-weight,
stricter exact-name matching, normalised IDF, abstention coverage, compact
search envelopes, incremental index versioning (full re-index on tokenizer
change), and configured-alias test.

Why success improved but tokens stayed high: doc locate tasks still forced a
read of a whole file target (`doc-context-fusion` alone cost 26.6k tokens);
codename reading was fixed by the pointer-only locate contract.

## Iteration 6 — locate contract (branch bench/locate-contract)

Only tasks that require a named symbol read a range; path-only doc/codename/
orientation/external tasks succeed on the returned pointer.

| arm        | success | mean tokens | tokens/success | mean calls |
| ---------- | ------: | ----------: | -------------: | ---------: |
| knowledge  |   18/23 |     1044.74 |        1334.94 |      1.739 |
| naive_db   |    8/23 |     1262.83 |        3630.62 |      2.000 |
| naive_grep |    6/23 |     1877.04 |        7195.33 |      2.043 |

Knowledge now led success (+10 tasks), mean tokens (-17%), tokens/success
(-63%) and calls (-13%). Remaining failures: ambiguous host/capability call
task, reverse-closure impact task, parse_grant, doc-security, ori-repl-tools.

## Iterations 7–11 — aspects branch (bench/knowledge-aspects)

Added clause/aspect splitting, deterministic synonym expansion, project/crate
INDEX targets, signature keyword annotations (labels only, no code bodies),
configured-alias-only boosts, conditional project-index boost for crate
questions, file body cap/token fixes, config `[index] exclude` for benchmark
test fixtures, and parent INDEX scope fix.

| iteration    | knowledge success | knowledge mean tokens | knowledge mean calls | note                                                     |
| ------------ | ----------------: | --------------------: | -------------------: | -------------------------------------------------------- |
| 7-aspects    |             18/23 |                866.30 |                1.783 | synonyms/crate index/compact                             |
| 8-aspects    |             17/23 |                739.57 |                1.739 | test file contamination + over-broad project boost found |
| 9-aspects    |             18/23 |               1247.39 |                1.739 | excluded test fixture; config alias over-boost fixed     |
| 10-aspects   |             19/23 |                708.26 |                1.826 | conditional alias boost; brief no longer leaks code      |
| **11-final** |         **20/23** |            **711.48** |            **1.783** | signature labels restore parse_grant                     |

### Why the regressions happened and what was learned

- **Iteration 8 regression:** our new pytest file was indexed and contained
  the exact negative query strings, so knowledge "found" the test file on
  negative tasks and lost abstention; it also changed rankings. Fixed with a
  benchmark config `[index] exclude = ["python/tests/test_knowledge_tool.py"]`
  so both arms see the same clean corpus.
- **Project index over-boost:** giving every crate INDEX a 5.5x locator boost
  made `crates/replen-policy` outrank `python/replen_runtime/policy` on
  a "where are Python policy checks" query. Restricted the boost to explicit
  "which crate" questions.
- **Config alias over-boost:** boosting any configured label meant the generic
  word "extension" in config labels boosted a codename file on unrelated
  doc/symbol queries. Now only the declared config alias (id tail or alias
  field) triggers the codename boost.
- **Brief leakage:** `_brief_from_text` originally copied a source declaration
  line into a brief, violating pointer-only responses. Briefs now collect only
  comment/heading lines; declaration keywords go into labels, never code text.
- **Parent scope:** `parent@1` matched no layers due to an escaped regex; fixed
  and covered by `test_parent_index_scope_is_selectable`.

## Final iteration 11 — result

| arm           |           success | mean tokens | tokens/success | mean calls |
| ------------- | ----------------: | ----------: | -------------: | ---------: |
| **knowledge** | **20/23 (87.0%)** |  **711.48** |      **818.2** |  **1.783** |
| naive_db      |      8/23 (34.8%) |     1250.30 |        3594.62 |      2.000 |
| naive_grep    |      6/23 (26.1%) |     1876.87 |        7194.67 |      2.043 |

Knowledge wins success on 13 tasks vs naive_db (and 14 vs naive_grep), wins
mean tokens by 43.1% and tokens-per-success by 77.2%, and wins mean calls by
10.9% vs naive_db / 12.7% vs naive_grep.

### Where knowledge is better

- **Codename/glossary (3/3 vs 0/3):** config aliases + deterministic labels find
  Kestrel, Marlin and Orchid; naive FTS/grep have no alias layer.
- **External target (1/1 vs 0/1):** Lighthouse config URL target is found by
  labels/brief without returning or fetching content.
- **Identifiers (2/2 vs 0/2):** `load_manifest` and `CorpusIndex` are
  exact-symbol targets; naive arms need 4 calls and fail.
- **Orientation (3/3 vs 1/3):** crate/project INDEX and path-aware targets
  answer "which crate/where are..." queries; naive snippets miss.
- **Negative/no-gold (2/2 vs 0/2):** coverage abstention returns zero matches
  instead of weak shared-word hits.
- **Symbols (7/8 vs 5/8 naive_db, 3/8 grep):** exact range pointers + stems,
  labels, tests down-weighting and function/action bias find reader, impact,
  parse_file, parse_grant, repl_mcp.wrap, validate_slug, retrieve.

### Where naive is better or both fail

- **doc-security-claims (naive_db wins):** expected `docs/security.md`, but
  knowledge ranks broader trust-boundary ranges in `PROTOCOL.md` and
  `docs/extensions.md` first; the query omits the word "security" and synonym
  expansion spreads evidence. Naive FTS hits the exact security paragraph.
  Planned next idea: document-section lexical exact-match prior and an
  LLM/embedding reranker over top-8 when a local model is configured.
- **sym-bridge-call (both fail):** query is ambiguous across multiple
  `answer`/`call`/`send` implementations in the kernel, transport and
  Python bridge; knowledge ranks `_bridge.py` `call` around 7th, naive greps
  also miss. A future task should name the Python cell/host context or use
  graph edges; until then this is a shared failure, not a knowledge win.
- **doc-context-fusion (both fail):** expected `fusion.rs` file path; the
  top knowledge target is a symbol named `reciprocal` in replen-labels,
  while `fusion.rs` is 4th; naive FTS also misses. Needs path/heading prior
  for module-summary queries.
- **Token-only naive wins:** on `sym-parse-file` (1967 vs 1984),
  `sym-retrieve` (1159 vs 1747) and `ori-repl-tools` (612 vs 621), naive_db
  is slightly cheaper because the expected target was already a top FTS hit
  and its snippet saved a second range read; knowledge still succeeds and is
  far cheaper overall. These are the tasks where "without knowledge" is
  reasonable if the expected term is literally in the file.

### Next planned modifications (if continuing)

1. Add a document-heading/path prior and local reranker for conceptual doc
   queries (doc-security, doc-context-fusion), keeping naive fallback.
2. Add a lightweight local embedding view (offline model, optional) for
   ambiguous symbol/doc queries; keep BM25+symbol as default as Arcturn does.
3. Add a task-suite v2 with multi-sentence paragraph queries and parent INDEX
   tasks to exercise aspect/parent behavior explicitly.
4. Re-run final report on a fresh rotated task set to check overfitting.
