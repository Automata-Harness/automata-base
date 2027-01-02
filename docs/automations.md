# Automations

Durable automations let users and plugins run typed actions from a cron
schedule, fixed interval, typed event match or explicit manual invocation. The
store is schema version 1 and lives under the workspace ignored state directory
at `.replen/state/automations/state.json`; writes are atomic temp-file +
fsync + rename with owner-only permissions (0600 on Unix). A corrupt file is
quarantined beside the state file and the daemon starts with an empty store.

## Schema

An automation contains `id` (safe identifier), `name`, optional
`description`, `enabled`, a closed `trigger`, optional conditions, a closed
`action`, policy bounds and `catch_up` policy. Unknown fields, invalid
ids, unsupported timezones, malformed cron expressions, unknown event topics,
unknown action types and out-of-range policies are rejected atomically before
anything is persisted.

Triggers:

- `manual` fires only from run-now actions.
- `interval` takes `seconds` in `60..=31536000`, anchored at creation time.
- `cron` takes a five-field expression (minute, hour, day-of-month, month,
  day-of-week) and a timezone from the closed catalog `UTC`, `Etc/UTC`,
  `Europe/Berlin`, `Europe/Paris`, `America/New_York`, `Asia/Tokyo`.
  Supported zones implement their civil DST rules. Spring-forward nonexistent
  local times are skipped; fall-back repeated local wall times fire once
  (deduplicated by local wall-clock occurrence key).
- `event` matches a topic from the closed plugin event catalog plus optional
  dotted payload equality filters and `field_equals` conditions.

Actions:

- `plugin_command` and `plugin_action` invoke a registered plugin command or
  action id with a bounded JSON context.
- `prompt` submits text to a session with `queue`, `next_round` or
  `send_now` mode.
- `host_effect` validates one closed typed host effect (notify, style/theme,
  pane, palette command, dispatch command, session operations or goal action).

Policy bounds:

- `requires_approval` (default false) pauses every occurrence in
  `pending_approval` until an explicit approve or deny decision.
- `max_concurrency` is `1..=8`, `timeout_ms` is `100..=300000`.
- `max_retries` is `0..=5`; after exhaustion the occurrence is dead-lettered
  in the failed run history and `on_failure = "disable"` disables the
  automation while `"keep"` leaves it enabled.
- `max_runs_per_hour` (`0..=1000`, 0 unlimited) and
  `max_tokens_per_run` (`0..=1000000`, 0 no token reservation) are checked
  before execution; quota or budget refusal records a denied occurrence and
  never calls the action. A tick accepts an optional shared token budget and
  reserves/releases per attempt.

## Durability and guarantees

- Occurrence ids are derived from automation id plus schedule slot, local
  wall-clock time, event id or manual timestamp. Duplicate ticks, duplicate
  event ids and crash replay never create a second occurrence or run id.
- Before executing an action the engine persists the occurrence and run in
  `running` state. At-least-once execution is intentional: a crash after that
  write recovers on startup by retrying (within `max_retries`) or
  dead-lettering once; a settled run is never repeated.
- Catch-up policy controls missed schedule backlogs: `skip` discards a backlog
  larger than one occurrence, `run_once` keeps only the latest, and `all`
  enqueues up to 32 occurrences per tick (excess is reported as skipped).
  At most 32 pending occurrences execute per tick; 128 automations, 512
  occurrence records and 256 run history entries are retained.
- Pausing the engine or disabling an automation prevents firing. Paused ticks
  do not advance schedule cursors; resume catches up according to policy.
- Plugin actions go through the bounded plugin runtime timeout/restart
  isolation; executor panics are caught as failed attempts. Run history and
  snapshots contain bounded status/output/error text, not action payload
  secrets. Interceptor protected authority points remain non-interceptable.

## Management

Daemon actions (`/api/action`): `automation_list`, `automation_get`,
`automation_create`/`automation_upsert`, `automation_delete`,
`automation_enable`, `automation_disable`, `automation_run_now`,
`automation_tick`, `automation_fire_event`, `automation_approve`,
`automation_pause`, `automation_resume`, `automation_logs`. The Web, TUI
and GUI inspectors expose automation rows with run/disable/enable controls,
pause/resume and approval decisions; snapshots include `automations`.

CLI:

```sh
replen automations list --root . [--json]
replen automations create daily-review --root . --name "Daily review" \
  --trigger '{"type":"cron","expression":"0 9 * * 1-5","timezone":"Europe/Berlin"}' \
  --action '{"type":"prompt","text":"Review open work","mode":"queue"}'
replen automations enable|disable|delete <id> --root .
replen automations run-now <id> --root .
replen automations logs [id] --root .
```

The CLI `run-now` executes host effects and plugin command/action automations
directly against the workspace store; prompt automations are executed through
the daemon web action so session dispatch uses the daemon runtime. Sample
automations live in `examples/automations/`: `idle-summary.json`,
`ci-failure.json` and `daily-review.json`.
