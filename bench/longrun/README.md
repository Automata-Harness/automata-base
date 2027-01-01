# Long-run harness suite

Repeatable long-running, large-context cells for the real headless harness
(`replen run`). The suite is intentionally small and deterministic: every
cell has a hidden oracle, a hard token/time cap, and a graded artifact.

## Cells

| cell     | generator   | what it grows                         | oracle                                                                            |
| -------- | ----------- | ------------------------------------- | --------------------------------------------------------------------------------- |
| `audit`  | `gen.py`    | number of modules the model must read | exact `report.json` (id -> token), skipped modules excluded, `modules/` unchanged |
| `needle` | `needle.py` | prompt size via text attachments      | exact `answer.json` (`open_total`, `exemption`)                                   |

`audit` measures whether a long multi-turn run stays exact and whether the REPL
lets the model script the audit (it does; see the report). `needle` puts the
data only in the prompt, so compaction must preserve it; the control arm is
under the 120K request budget, the large arm is over it.

## Running

```sh
# audit
python3 gen.py --out /tmp/opencode/longrun/cells/small-40/workspace --modules 40 --skip 4
python3 run.py --cell small-40 \
  --workspace /tmp/opencode/longrun/cells/small-40/workspace \
  --oracle /tmp/opencode/longrun/cells/small-40/oracle.json \
  --session small40 --out /tmp/opencode/longrun/cells/small-40/out \
  --turns 80 --max-time 900000 --max-tokens 6000000

# needle
python3 needle.py --mode gen --root /tmp/opencode/longrun/cells/needle-12/attach \
  --parts 12 --out /tmp/opencode/longrun/cells/needle-12/out
mkdir -p /tmp/opencode/longrun/cells/needle-12/workspace
python3 needle.py --mode run --root /tmp/opencode/longrun/cells/needle-12/workspace \
  --parts 12 --session needle12 --out /tmp/opencode/longrun/cells/needle-12/out \
  --turns 12 --max-time 900000 --max-tokens 12000000
```

## Fault and recovery arms

`run.py` accepts `--kill-after SECONDS` (real `SIGKILL` through `timeout -s KILL`)
and `--cancel-after MILLISECONDS` (the harness's graceful cancel). Resume with
`--resume` against the same workspace and session name.

## Budget

Every cell prints one JSON line with `peak_input_tokens`, `compactions`,
`tool_failures`, `usd` and `wall_s`; `cell.json` holds the same object. The
priced model is `deepseek-v4.1-flash-1214` with the price record copied from
the provider's abliterated route (millionths of USD per million tokens).

## Environment

The installed binary needs `REPLEN_PYTHON_PATH` to name the directory that
contains `replen_runtime`; without it `replen run` exits 2 with
`No module named replen_runtime`. This suite sets it explicitly.
