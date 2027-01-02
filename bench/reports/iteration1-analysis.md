# Iteration 1 analysis and planned modifications

## Results (23 tasks)

| arm        |       success | mean tokens | mean calls |
| ---------- | ------------: | ----------: | ---------: |
| knowledge  | 11/23 (47.8%) |     3242.91 |      2.609 |
| naive_db   | 11/23 (47.8%) |     1459.74 |      2.348 |
| naive_grep | 10/23 (43.5%) |     2339.30 |      2.478 |

Knowledge matched naive_db on success but lost badly on tokens and lost 5 of 8
symbol tasks. It won identifier lookup (2/2 vs 0/2), external target (1/1 vs
0/1), and two of three orientation tasks; naive_db won all four doc tasks and
five of eight symbol tasks.

## Why knowledge was worse

1. **Testing symbols polluted ranking.** The index ranks test functions
   (`test_*`, `a_*` in `*/tests/*`) above production symbols because their
   names/docstrings contain query words. In `sym-parse-file`, `sym-retrieve`,
   `sym-validate-slug`, and `sym-impact` the top hits were test names, not
   the expected symbol.
2. **No morphological normalisation.** Query `validated` did not match the
   docstring word `validate`; `representation` did not match `represent`;
   query tokens with generic words (read/tool/package/file) let long bodies
   outrank the actual symbol name.
3. **Path terms dominated labels.** Labels baked in path tokens
   (`crates/replen/repl/tools/src/lib/rs`) so every symbol in a crate received
   similar label mass. Rust extraction also mis-named `const fn` as symbol
   `fn` and labelled `#[derive]` attributes as briefs (fixed only partially
   before the run; rerun after the fix still exposes the remaining issues).
4. **Response JSON was verbose.** A five-result search cost ~1.1k tokens
   because every result repeated provenance, freshness, four score components
   and a long label list; naive_db snippets were ~500 tokens. Pointer-only is
   only a token win once the pointer envelope is compact.
5. **Codename targets were whole-file pointers.** Config path aliases attached
   labels to the file target, so verifying the codename read the whole
   1,500-line file (26k tokens for Kestrel, 12k for Marlin). A codename answer
   is a location task: the pointer itself should be enough unless a range
   target is specified.
6. **No abstention threshold.** Negative tasks returned weak matches on one
   shared generic word (`telemetry`, `ledger`), so both tools failed the
   no-gold check. A coverage/relative-score threshold should make knowledge
   abstain when query evidence is absent.
7. **No aspect/alias expansion.** The query is one string, but several tasks
   describe a behaviour in prose; splitting clauses and boosting exact-name
   matches and docstring phrase matches should improve symbol tasks.

## What knowledge already did better

- Identifier tasks (`load_manifest`, `CorpusIndex`): naive_db/grep needed 4
  calls and failed, while knowledge found exact targets in 1 read.
- External target (`Lighthouse`) and codenames: naive baselines cannot see
  config-declared external/alias information; knowledge found them.
- `sym-reader`: knowledge found `reader` in one search + read; both naive
  arms failed after four calls.

## Planned branches

1. **`bench/knowledge-labels`** — deterministic label and ranking repair:
   exclude/down-weight test symbols; stem tokens; remove generic path tokens
   from labels; stronger name/brief weights and length-normalised body;
   compact result envelope (top-level provenance/freshness, compact scores,
   fewer repeated labels); abstention threshold. Expected: fix symbol/doc
   success and reduce search tokens.
2. **`bench/knowledge-aspects`** — aspect/clause decomposition, phrase and
   alias-aware ranking, config range/symbol targeting for codenames, parent
   INDEX scope smoke test, and search speed prefilter. Expected: improve
   remaining codename/doc/orientation tasks and calls/tokens.
3. Re-run the fixed 23-task suite after each merge and compare; keep tasks
   where naive remains better and record why. Final report must show
   knowledge clearly ahead on success, tokens per solved task, and tool calls.
