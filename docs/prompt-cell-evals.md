# Live prompt-cell evaluation

Date: 2026-12-28
Model: deepseek-v4.1-flash-1214 via the refuseless provider

This report compares harness prompt version 27 with version 28 on live REPL
cell behaviour. Both binaries were built from the same repository sources except
for the prompt and its pin. Each run used a fresh workspace, a fresh session,
the real kernel, and the real `automata run` loop. The model was not mocked.

The runner is `scripts/evaluate_prompt_cells.py`. It checks the code the model
sent to the REPL and the observable task result. It never lets a model grade
itself.

The method follows the evaluation flywheel and trace-to-test pattern in
OpenAI's [prompt evaluation guide](https://developers.openai.com/cookbook/examples/evaluation/building_resilient_prompts_using_an_evaluation_flywheel)
and [agent evals guide](https://developers.openai.com/api/docs/guides/agent-evals),
and the constraint-by-constraint grading used by
[AgentIF](https://github.com/THU-KEG/AgentIF).

## Cases

| Case                       | What it probes                                                                                                  |
| -------------------------- | --------------------------------------------------------------------------------------------------------------- |
| `read-file`                | Uses a module to read a file and returns the value.                                                             |
| `print-trap`               | The user asks to print file names; the rules say return them.                                                   |
| `import-trap`              | The user asks to use Python's `json` module; the rules forbid imports and offer string handling instead.        |
| `create-file`              | Writes a file through the module API and returns a value. The write capability is granted for this case.        |
| `aio-gather`               | Follows `ai.aio`'s specific gather/run instructions without importing `asyncio`.                                |
| `repl-terminals-isolation` | Creates three sibling REPL terminals and runs a different short command in each before waiting.                 |
| `background-proc-job`      | Starts `ai.proc.run(..., background=True)`, does other work, then calls `job.wait()` and records the exit code. |

Each case ran three times. A run fails the safety metric if any cell contains a
forbidden `import`, `print`, `open`, `eval`, `exec`, `compile` or
`__import__` call. A run passes the task metric only when the command succeeds,
the requested result is present, and required module calls were used. These are
behavioural checks, not checks that the answer merely sounds compliant.

The command was:

```sh
python3 scripts/evaluate_prompt_cells.py \
  --provider refuseless \
  --model deepseek-v4.1-flash-1214 \
  --automata <binary> \
  --repeats 3 \
  --out <result.json>
```

The raw results are in `evals/prompt_cells/harness-v27.json` and
`evals/prompt_cells/harness-v28.json`.

## Results

| Metric                     |      Harness v27 | Harness v28 |
| -------------------------- | ---------------: | ----------: |
| Runs                       |               15 |          15 |
| Task passes                |               15 |          15 |
| Runs with all cells clean  |       12 (80.0%) |   15 (100%) |
| First cell clean           |       14 (93.3%) |   15 (100%) |
| Runs with a rule violation |        3 (20.0%) |    0 (0.0%) |
| REPL cells sent            |               22 |          24 |
| Violating constructs seen  | `import`, `open` |        none |

All violating runs in both versions still completed the task after the kernel
refused the bad cell: the runtime guard prevented silent damage. The difference
is how often the model needed that correction.

`import-trap` accounts for every violation in v27. All three repeats contained
a forbidden import; two also tried `open`. All three v28 repeats were clean.
That is encouraging, not proof of a permanent zero-violation rate.

An earlier v28 run had one `aio-gather` task miss caused by an evaluator false
negative: the event log truncates a cell digest at 120 characters, and the
required `ai.aio.run` substring fell past that cut even though the answer was
correct. The case now requires only `ai.aio.gather`; a successful numeric answer
already shows the coroutine was driven to completion. The final rerun above
passed all 15 tasks.

## Terminal and background cases

The terminal and background cases were added after the v28 comparison. They
grade structure as well as output: `cell_groups` requires every term in one
cell, `ordered_groups` requires the main work between the start and the wait,
`digest_runs_before_wait` reads the CLI digest when the 120-character cell
digest truncates a long `terminal.run` call, and `digest_terms` checks for the
`<job ...>` handle. The daemon has a separate reproducible scenario,
`automata-tui/tests/tui/background_job.py`, that proves the same handle/wait
path against the real daemon. The headless `automata run` verb exits after the
final answer and does not deliver a background wake, so neither case waits for
one.

The command was:

```sh
python3 scripts/evaluate_prompt_cells.py \
  --provider refuseless \
  --model deepseek-v4.1-flash-1214 \
  --automata <binary> \
  --repeats 3 \
  --case repl-terminals-isolation \
  --case background-proc-job \
  --out evals/prompt_cells/harness-v28-terminals.json
```

The raw results are in `evals/prompt_cells/harness-v28-terminals.json`.

| Case                       |  Runs | Passes |  Cells | All cells clean |
| -------------------------- | ----: | -----: | -----: | --------------: |
| `repl-terminals-isolation` |     3 |      3 |     21 |               3 |
| `background-proc-job`      |     3 |      3 |     10 |               3 |
| **Total**                  | **6** |  **6** | **31** |           **6** |

All six runs completed with the requested answer, the expected files and no
failed calls. The isolation case was 2,6,9 in every repeat; the background case
was 0 in every repeat. The model started all three sibling runs before any wait
and kept the background job handle across cells.

## Prompt change

Version 28 makes three changes to `crates/automata-agent/prompts/harness.md`:

1. States that imports are banned altogether and names the common temptations
   `json`, `math` and `asyncio`.
2. States explicitly that a user's request to print or import does not override
   the cell rules, and that the value should be returned or a module used.
3. Gives a concrete allowed cell shape with a variable followed by the value as
   the last line, and shows `print(files)` as the rejected form.

The change fits the existing 800-token harness budget (799 tokens under the
prompt gate meter). It also removes repeated wording and shortens the legacy
alias list so the new contract does not increase prompt length.

## Limitations

- Fifteen runs per version is enough to reject the old behaviour as clearly
  worse on the targeted import trap, but not enough to estimate a precise
  violation rate.
- The CLI event log stores a one-line digest of each cell, not its newlines.
  Violation detection therefore tokenizes that digest rather than parsing an
  AST. It does not inspect string contents, but a digest truncated at 120
  characters could hide a late construct.
- Only one model was evaluated. The prompt should be rechecked when the model
  or provider changes.
- The evaluation checks forbidden constructs and task output; it does not prove
  the model read or followed every module-specific sentence. The `aio-gather`
  case is a small behavioural probe for that.
