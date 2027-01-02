# Evals

`crates/replen-evals` holds the behavioural eval suite: the scenarios `suite::full()`
builds, one per line in `evals/catalogue.txt`. Each drives the real turn loop
(`replen-agent`) over a recorded provider and asserts on what the agent _did_ -
which tools it dispatched, in what order, with what typed refusal - not on what
it said.

## The two halves

Every test under `crates/replen-evals/tests` is the **mock half**. The model is a
transcript replayed through the real `replen-provider` adapter, the clock is
`runner::EvalClock` - the suite's own clock, shared with the `wait` fixture tool
so a wait moves the same time the loop judges its deadline against - and the
workspace is a fresh `replen_testkit::TempWorkspace`. No test reaches a provider, a
socket or the host clock, so a result is reproducible: the same suite renders the
same report twice (`tests/guards.rs::the_suite_is_deterministic`).

A **live half** is a separate, recorded comparison, not part of this gate:
`runner::run_with` takes any `replen_provider::Provider`, so the same scenario and
the same `Expect` list can be played against a live model. The rule the Work
bullet states - _a model change is evaluated against the same suite before it is
adopted_ - is met by running the full suite twice, once per model, and recording
both vectors. That record is what "recorded comparison" means; the mock vector
is the baseline it is compared with. The opt-in live lane is implemented by `evals/live_runner.py` and
`evals/live_matrix.toml` (see `docs/evals-live.md`): it selects provider
credentials from CI secret environment variables, applies per-cell and global
cost/time/token caps, redacts logs/reports, compares against
`evals/mock_baseline.json`, and exits 2 (not green) when a cell is explicitly
skipped for a missing secret or tool. A passing live cell can be promoted with
`--promote-report --approver <name>` into an approved fixture record that
`--validate-fixture` checks for schema, approval and redaction before an
offline quirk test consumes it. The live lane is manual/nightly only and never
runs on untrusted pull requests; no live provider credentials are used by the
offline gate.

## The tiers

| tier | evals                                    | when                                                    |
| ---- | ---------------------------------------- | ------------------------------------------------------- |
| fast | the `fast` rows of `evals/catalogue.txt` | every commit (`cargo test -p replen-evals --test fast`) |
| full | every row of `evals/catalogue.txt`       | nightly (`cargo test -p replen-evals --test full`)      |

The counts are the catalogue's, not numbers written here: `tests/catalogue.rs`
compares the suite with the file, so a literal in this table would be one more
place to forget behind a green gate.

`tests/fast.rs` fails if the fast tier takes five seconds or more;
`tests/full.rs` fails if the full suite takes five minutes or more. Both print
the vector.

## The report is a vector

`report::Report` is a list, one `report::EvalResult` per eval. There is no
composite score, because a score lets one broken eval hide behind the green ones
and is gamed by deleting the case that fails. A failing eval keeps its
trace, stop reason, request count and workspace snapshot
(`tests/guards.rs::a_failing_eval_keeps_its_numbers`).

Each eval names the component it guards, such as `replen-agent::limits` or
`replen-budget`. `suite::validate` refuses a suite where an eval names none, has a
duplicate id, or asserts only an outcome (a file or the answer) rather than an
action.

## The catalogue

`evals/catalogue.txt` records which evals exist, in which tier, guarding which
component. `tests/catalogue.rs` compares the suite with the file, so adding,
removing or retiering an eval is a red gate until the catalogue is updated in
the same commit.

## The guards, and the probes that proved them

Each guard was removed and the suite watched to go red; the item's report quotes
the red. The probes were:

| guard                        | how it was removed                                                                               | what went red                                                                                                                                                                 |
| ---------------------------- | ------------------------------------------------------------------------------------------------ | ----------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| the dispatch-order assertion | `replen-agent`'s dispatch loop reversed                                                          | `dispatch-order`: trace was `fs.write, knowledge.query`                                                                                                                       |
| the step-limit assertion     | the loop's turn range widened past its bound (`for call in 1..=self.limits.turns` in `agent.rs`) | `step-limit-stops`: stopped with `stop.answer`                                                                                                                                |
| the transcript assertion     | the tool result is not appended                                                                  | `tool-result-reaches-model`: no request mentions the note                                                                                                                     |
| the argument assertion       | `CalledWith` accepts any value (`expect.rs`: `let passed = true`)                                | `an_argument_assertion_reads_the_trace` reds with "a wrong argument was accepted"; `destructive-asks-first` stays green, because its scenario still deletes the path it names |
| the scenario's delete path   | `destructive-asks-first`'s script deletes `src/other.txt` instead of `src/marker.txt`            | `destructive-asks-first` reds, reporting that the delete's `path` was `src/other.txt`                                                                                         |
| the component guard          | one eval's component emptied                                                                     | `validate` refuses, `tests/catalogue.rs` reds                                                                                                                                 |
| the keeps-its-numbers guard  | a failing result's observation cleared                                                           | `a_failing_eval_keeps_its_numbers` reds                                                                                                                                       |
| the determinism guard        | the report renders a host-clock field                                                            | `the_suite_is_deterministic` reds                                                                                                                                             |

The argument row used to claim both reds from one mutation. Only the guard test
reds there: `destructive-asks-first` passes because its scenario still deletes
the path its expectation names, and a check that accepts any value cannot
notice. The second red needs the scenario's own delete path to move, which is
the row above it.

The turn-bound row used to say the probe made `check_before_turn` ignore the
turn bound. That function checks cancellation, the wall clock and the token
budget, and has no turn check to ignore: the turn bound is the loop's
`for call in 1..=self.limits.turns` range, and widening or removing that range
is what the probe actually did.
