# The benchmark corpus

H8.9: every harness this project is compared against is ranked by a published
number, and this repository had none. This directory is the list of tasks, the
recorded reference attempt, and the committed baseline that together produce
the four numbers the runner publishes.

Run it from the repository root:

```sh
bash scripts/bench/run.sh --subset 3 --dry-run     # the plan; no model, no network
bash scripts/bench/run.sh --report                 # the recorded reference report
bash scripts/bench/run.sh --baseline --force       # regenerate the committed baseline
bash scripts/bench/run.sh --live --provider NAME --model ID --out report.txt
```

## The four numbers

Per task, and then aggregated:

| Number | Field | Where it comes from |
|---|---|---|
| Pass | `accepted` | the task's acceptance check, in `crates/automata-bench/src/check.rs` |
| Cost | `cost_micros` | what the budget ledger settled, in millionths of a credit |
| Wall clock | `wall_ms` | measured around the attempt |
| Tokens | `tokens_in`, `tokens_out` | the run's own `model_call` rows, apart |

A report that is missing any of them is refused, with the absent number's name;
a missing number is never read as zero. `crates/automata-bench/tests/report.rs` is
the `a_report_has_four_numbers` evidence.

The aggregate adds the pass rate, the mean and median of each number, and
`cost_per_point_micros`: the total cost divided by the pass rate in percentage
points. That is the figure the published comparisons can be placed on - 55% at
$1.04 is 1.04/55 per point, and 66% at $14.19 is 14.19/66 - and the only one
that compares two harnesses across two models without arguing about pass rate
alone.

## What the corpus is, and what it is not

Six tasks, deliberately:

```
csv-total        sum a CSV column into a file
dedupe-tags      sort and deduplicate a JSON array
json-repair      repair an invalid JSON document
normalise-paths  collapse repeated slashes and drop . segments
pad-dates        zero-pad date components
rename-key       rename a JSON object key, keeping its value
```

Each is a real (if small) software task: the agent is given the statement and a
seeded workspace, and it must leave the workspace in a state a check accepts.
Every task ships `initial/` (the seed) and `solution/` (a committed reference
solution), and every check is proven to refuse the unsolved seed and accept the
solution (`crates/automata-bench/tests/checks.rs`).

This is **a choice, recorded rather than made silently**, as H8.9 requires:

- **Small enough to run in a wave.** Six tasks run in seconds against the
  reference attempt, so the machine is exercised in the offline gate and the
  baseline regenerates without a long wait. A hundred-task corpus that nobody
  runs is a document, not a benchmark.
- **Data-shaped, with no toolchain in the check.** Every acceptance check reads
  and parses files; none spawns a compiler, an interpreter or a shell. A check
  that compiled a solution would make a pass number move when the machine image
  did, and the corpus is meant to measure the harness, not the host.
- **Not a Terminal-Bench 4.0 mirror.** Whether this corpus should mirror
  Terminal-Bench's task shape, CodeScaleBench's cross-repo shape, or both, is a
  decision H8.9 records but does not make silently. It is recorded here: the
  present corpus is a seed, chosen for determinism and speed, and widening it
  toward a published benchmark is the next decision, argued in a later item.
- **Cheatable in principle.** The checks that leave their input in place compare
  its bytes with the seed, so editing the question is a refusal. A task whose
  answer is an output file can still be satisfied by any way of producing that
  output; this is a benchmark of outcomes, not of process, which is the same
  distinction that separates H8.9 from H8.1's behavioural evals.

## Files

- `corpus.toml` - the task list. One `[[task]]` row per task: `id`, `title`,
  `statement` (what the agent is told), `check` (an acceptance check this build
  implements; an unknown name is refused), and `initial` (the seed directory,
  relative to this file and not allowed to escape it). Tasks are read in id
  order, so `--subset 3` is the first three ids regardless of row order, and a
  duplicate id is refused.
- `tasks/<id>/initial/` - the seed. Copied into a fresh workspace per task.
- `tasks/<id>/solution/` - the committed solution, laid over the seed by the
  reference executor. It is a fixture: it exercises the check, it does not claim
  a model wrote it.
- `reference.toml` - the recorded reference attempt: per task, the wall clock,
  the tokens and the settled weighted tokens. It carries a `note` saying what it
  is, and a report produced from it says `source reference` on its face.
- `baseline.txt` - the report the reference attempt produces. It is committed so
  a regression is a `diff`: `crates/automata-bench/tests/runner.rs` regenerates it and
  compares the bytes. Regenerate it deliberately with
  `bash scripts/bench/run.sh --baseline --force`, and read the diff before
  committing it.

## The report format

```
schema automata.bench/1
source reference
provider reference-script
model reference-script
cost_unit credits-micros
currency not-recorded
tasks 6
accepted 6
task id=csv-total accepted=yes cost_micros=1528000 wall_ms=41200 tokens_in=12400 tokens_out=640
...
aggregate pass_rate 6/6
aggregate mean cost_micros=... wall_ms=... tokens_in=... tokens_out=...
aggregate median cost_micros=... wall_ms=... tokens_in=... tokens_out=...
aggregate cost_per_point_micros ...
```

The task lines are sorted by id. The aggregate is derived from them on every
read, and the parser recomputes it: a document whose mean says something its
rows do not is refused, so a hand-edited baseline cannot start lying. Means and
medians are integer floor division, never floats, because a float would render
differently on another platform and make the baseline host-dependent.

`currency not-recorded` is the truthful answer, not a placeholder: the budget
ledger records weighted tokens and credits, and no event records a price, so a
currency would be a number the machine invented. `automata_telemetry::cost::NOT_RECORDED`
states the same absence for `automata cost`, and a test holds the two sentences to
each other.

## Live runs

`--live` requires both `--provider` and `--model`: a published number that does
not name the model it was measured against is not comparable, and a provider's
default model can change under a report. The live executor runs the shipped
harness (`automata run`) in each task's workspace, measures the wall clock around the
child, and opens the session log the run wrote read-only. The tokens and the
cost are folded from that log by `automata_telemetry::cost::CostReport` - the same
fold `automata cost` prints - so the report is the ledger's accounting, not a second
one. A run that wrote no log is refused naming the task, because a row of zeroes
would be a number nobody measured.

A live run needs a provider and a credential, so it is the live gate's work and
not the offline gate's. `scripts/bench/run.sh --report` and the committed
baseline exist so the machine itself is checked with no model at all.

## Adding a task

1. Add `tasks/<id>/initial/` and `tasks/<id>/solution/`.
2. Add the check to `Check::ALL`, `Check::as_str`, `Check::parse` and
   `Check::run` in `crates/automata-bench/src/check.rs`, and derive its expectation
   from the seed where the seed parses; write it out in the check only where it
   does not (as `json-repair` does, because an invalid document cannot be
   parsed).
3. Add the corpus row, and a row to `reference.toml` with a note in the record
   saying what the numbers are.
4. `cargo test -p automata-bench --locked` proves the new check discriminates, and
   `bash scripts/bench/run.sh --baseline --force` regenerates the baseline; read
   the diff.
