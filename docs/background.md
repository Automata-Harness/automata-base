# Background tasks, isolated worktrees and worker leases

Background tasks let one workspace run several independent workers at once
without sharing a checkout, credential environment or artifact directory. The
lease store is file-backed under `<workspace>/.replen/state/background/`
(`tasks.json`, `limits.json`, per-task `stdout.log`, `stderr.log`, `brief.txt`,
`inbox.log`, `exit` and `artifacts/`, all mode `0600` inside mode `0700`).
Each task also owns one git worktree and branch:

```text
<workspace>/.replen/worktrees/<task-id>   branch bg/<task-id>
```

The worker model is deliberately closed and versioned:

- `worker = "local_worktree"` (implemented): detached git worktree under the
  workspace marker, process group per task, sanitized environment, explicit
  network policy, per-task artifact directory.
- `container`, `micro_vm`, `remote` are reserved enum values with the same
  lease/status/audit contract; this build refuses them before creating a
  worktree or process rather than pretending they run.

## Lease and limit model

`replen bg limits` persists the limits used by every later CLI and web
action:

| Field                    | Meaning                                  | Default |
| ------------------------ | ---------------------------------------- | ------- |
| `max_concurrency`        | running or paused workers holding a lane | 2       |
| `max_depth`              | fork/delegation depth (root is zero)     | 4       |
| `queue_capacity`         | active plus queued tasks accepted        | 16      |
| `rate_limit_per_minute`  | worker starts in the rolling last 60 s   | 30      |
| `budget_tokens_total`    | token reservation across active lanes    | 200000  |
| `budget_tokens_per_task` | default reservation for one task         | 4000    |

A task enters `queued` when a lane, rate slot or token reservation is not
available; queued tasks are ordered by priority then submission time and are
started by the next refresh. A full queue is refused with a typed error, not
silently dropped. Cancelling or finishing a task releases its lane and
reservation. Every mutation rewrites `tasks.json` atomically.

## Worker environment, network and artifacts

Workers are started in their own process group with `env_clear()` and only
these variables are set: `PATH`, `LANG=C.UTF-8`, `HOME`, `TMPDIR`,
`XDG_CACHE_HOME`, `REPLEN_HOME`, `REPLEN_STATE_DIR`, `REPLEN_TASK_ID`,
`REPLEN_TASK_BRIEF`, `REPLEN_TASK_INBOX`, `REPLEN_TASK_ARTIFACTS`,
`REPLEN_TASK_EXIT`, `REPLEN_NETWORK`, plus explicit safe `KEY=VALUE`
entries declared at start. Any explicit name containing `KEY`, `TOKEN`,
`SECRET`, `PASSWORD`, `CREDENTIAL`, `AUTH` or `COOKIE` is refused by name, so a
parent provider credential cannot arrive by environment inheritance.

`network` is `off` by default; `on` and `proxy:HOST:PORT` are explicit worker
policy values exported as `REPLEN_NETWORK` for the worker/sandbox launcher to
honour. The launcher is responsible for enforcing the sandbox boundary; this
layer enforces workspace isolation, environment hygiene, per-task artifact
transfer/cleanup and bounded lifecycle.

## CLI commands

```sh
replen bg limits --max-concurrency 2 --rate-limit 30 --budget-total 200000
replen bg start --title "fix parser" --priority 2 --brief "fix tests" \
  -- /path/to/worker --flag
replen bg list
replen bg status --id <task-id>
replen bg logs --id <task-id> --tail 4000
replen bg pause --id <task-id>
replen bg resume --id <task-id>
replen bg steer --id <task-id> --message "focus on the failing case"
replen bg fork --id <task-id>
replen bg diff --id <task-id>
replen bg cleanup --id <task-id> [--force]
replen bg recover
```

Output is JSON for every verb. `steer` appends a timestamped line to the task
inbox (exposed as `REPLEN_TASK_INBOX`); pause/resume send `SIGSTOP`/`SIGCONT`
to the worker process group; cancel sends `SIGKILL` to the group. `fork` creates
a fresh task and worktree with the same worker spec and a parent link for depth
accounting. `diff` returns `git status --short`, diff stat, diff body and bounded
previews of untracked files in the task worktree for review before any merge.
`cleanup` refuses a dirty worktree unless `--force` is passed and then removes
the worktree, `bg/<id>` branch and task artifact directory. `recover` kills any
live orphan process group from a previous manager process, marks the task
`orphaned`, and removes clean orphan worktrees; dirty orphan worktrees are kept
and reported for review.

## Web actions and inspector

Snapshots carry `background: {limits, tasks: [...]}` and the Web inspector has a
Background tab (task status/reason, Start demo task, Refresh, Pause/Resume,
Cancel, Fork, Review diff and Cleanup). Backend actions are:

- `background_limits`, `background_start`, `background_list`, `background_status`
- `background_logs`, `background_pause`, `background_resume`, `background_cancel`
- `background_steer`, `background_fork`, `background_diff`, `background_cleanup`
- `background_recover`

They pass through the same same-origin marker, action rate limit and file
store as the CLI. `background_start` accepts the `TaskSpec` fields directly
(`title`, `program`, `args`, `brief`, `env`, `priority`, `budget_tokens`,
`network`, `parent`). Background commands are explicit local operator actions;
the loopback backend is trusted at the same level as `replen run`.

## Benchmarks and thresholds

`scripts/bench_background.py` measures N parallel workers through the built CLI
on the local test host (spawn, steer and completion, summed worker `VmRSS`,
workspace disk before/after cleanup, and recovery of one orphan). The documented
regression thresholds are intentionally conservative for a local host:

- 1/2/4 task completion: `start+complete < 500 ms` at each N;
- throughput: at least 20 tasks/s at N >= 2;
- worker RSS: less than 16 MiB per worker at N = 4;
- active disk: less than 128 KiB per task;
- cleanup: less than 100 ms per task;
- orphan recovery: less than 250 ms and disk after recovery under 64 KiB.

Measured evidence in `/tmp/opencode/evidence/SW-07/benchmark.log` (2026-12-25):
N=1 25.5 ms complete-equivalent and 39.3 tasks/s; N=2 41.3 ms and 48.4
tasks/s; N=4 86.5 ms and 46.2 tasks/s; peak worker RSS 5.8/11.7/23.4 MiB for
1/2/4 workers; active disk 31/34/39 KiB; cleanup 15/28/64 ms; recovery 19.4 ms
with the orphan killed, cleaned and marked `orphaned`. These numbers are
informational and thresholds are the regression contract.
