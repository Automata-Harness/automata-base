# The golden retrieval corpus

A fixed index over committed source trees, the questions a task would ask of it,
and the answers a human would name. `scripts/gates/retrieval.sh` runs it;
`crates/automata-knowledge/tests/golden.rs` is the harness that reads these files.

## Layout

| Path | What it is |
|---|---|
| `corpus/<project>/...` | Real source, one directory per project. The directory name is the project slug, and the path under it is the path the graph stores. |
| `queries.jsonl` | One query per line: `id`, `category`, `language`, `query`, `expected`, `min_precision`, `min_recall`, `xfail`, `note`, `floor_note`. |
| `baseline.json` | The measured report of the last reviewed run. Generated; never hand-edited. |

An answer is a symbol key, `project:path#qualified-name` - the identity the graph
stores, not a line number, so an unrelated edit above a definition does not fail
the golden and a wrong symbol still does.

The numbers are measured on the fused answer: the harness calls
`context_for_task` on a scratch workspace built from the corpus, keeps its
symbol signal in answer order, and cuts at `k`. The gate scores the answer a
caller gets, not the raw full-text search underneath it.

`expected` is a set. Where a query is genuinely ambiguous (`open` on two types,
`render` in two projects) the whole candidate set is the answer: the graph is
allowed to be ambiguous, and is not allowed to be silently arbitrary. An empty
`expected` is the strongest claim in the file - the graph must answer nothing.

Categories: `task`, `ambiguous`, `import`, `cross-project`, `comment`.

## The set is pinned to the commit

`corpus/` and `queries.jsonl` must be committed, and must be what git carries: an
untracked corpus file, a corpus file an ignore rule swallows, or an uncommitted
query line makes the gate red before it measures anything. The numbers a lane
measures are then the numbers its commit holds, and a reviewer's frozen tree
cannot measure something else.

`baseline.json` is deliberately not pinned: it is the measurement's output, and a
regenerate is supposed to show as a diff before it is committed. The gate is
green over a regenerated baseline exactly when the measurement agrees with it.

The gate also refuses a golden run in which a test other than `regenerate` was
`#[ignore]`d. It reads an exit code and a totals line, so a skipped control looks
exactly like a control that passed.

## The floor

`min_precision` and `min_recall` are the score a query **should** reach, not the
score it reaches today. The floor lives in the query, never in the baseline, so
regenerating the baseline cannot move it.

- The gate fails when a measured score is below its own floor.
- `regenerate` refuses to write a baseline containing a score below a floor,
  names the query, and writes nothing. The baseline may move; the floor is a
  promise.
- Lowering a floor is an edit to `queries.jsonl` in a reviewed diff. That is the
  only place a promise can be renegotiated, which is the point: a regenerate can
  never do it quietly.

### `xfail`

Where today's score is below its floor, the query carries `"xfail": true` and a
`floor_note` saying what would raise it. It stays in the corpus, it is printed
in the digest, and it does not fail the gate until the item that fixes the
ranking lands. A deleted query is a question nobody is asking any more.

An `xfail` that starts meeting its floor is a **red gate**: the marker is a
recorded gap, not a permanent exemption, and it has to be removed the day the
score reaches the floor. Otherwise `xfail` becomes the next place a decay can
hide.

`floor_note` is required on an `xfail` and optional on the others. It is where
the decision is argued: why the floor is that number, and which change reaches
it.

## Adding a query

1. Add the line to `queries.jsonl`, with the answer written from reading the
   source rather than from running the graph. An expectation copied from the
   output measures nothing. Set the floors to what the graph should answer; if
   it does not answer that well today, mark the query `xfail` and say in
   `floor_note` what would raise it.
2. Run `bash scripts/gates/retrieval.sh`. A miss is the graph's problem to
   explain, not the expectation's problem to fit.
3. Regenerate the baseline and read the diff:

   ```
   cargo test -p automata-knowledge --test golden -- --ignored regenerate
   ```

Every retrieval defect found in practice gets a query here, so the defect is
measured forever rather than fixed once.

## Reading the numbers

- `recall` is `found / expected`, `precision` is `found / returned`, per query
  and in aggregate.
- `ranks` is where each expected symbol landed, 1-based. A demotion inside `k`
  is visible even when recall is unchanged.
- `stray` is what precision paid for: returned symbols nobody expected.
- Every query line ends with its floor and its standing: `ok`, `xfail`, or
  `BELOW FLOOR`. A query that is below its floor without being `xfail` is a red
  gate.
- The gate is red on a miss, on a stray where nothing was expected, on a score
  below its floor, on a stale `xfail`, and on any difference from
  `baseline.json` - a regression and an improvement alike, because both change
  what the graph answers and both deserve a review.

`crates/automata-knowledge/tests/golden.rs` explains why the corpus holds the shapes
it holds, and what it cannot measure yet.
