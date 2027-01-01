# Subagent delegation, cross-session messaging and workflows

Delegation management is available through `replen delegate ...`, the web
actions listed below and the shared `subagents`/`delegation` snapshot fields
consumed by the TUI, Web and GUI subagent panels. State lives under
`<workspace>/.replen/state/delegation/` (mode `0700`/`0600`) with isolated
per-run scratch/context directories.

## Orchestration contract

A child run is an isolated worker with:

- **Closed roles and permission narrowing.** Roles are `coordinator`,
  `implementer`, `reviewer` and `researcher`. Defaults: coordinator
  `read,write,network,delegate,message`; implementer `read,write,message`;
  reviewer `read,message`; researcher `read,network,message`. A child's
  permissions are `role_defaults ∩ parent_permissions` when it has a parent
  run; an explicit `permissions` list must be a subset of both the role and
  parent grants, otherwise start is refused with `permission.escalation`.
  A parent without `delegate` cannot spawn children.
- **Context isolation.** Each run gets `.../runs/<id>/context/` as cwd/HOME
  plus isolated brief, summary, token, exit, stdout/stderr and trace files.
  The worker receives only an explicit safe environment allowlist and task
  environment entries; credential-like names (`KEY`, `TOKEN`, `SECRET`,
  `PASSWORD`, `CREDENTIAL`, `AUTH`, `COOKIE`) are refused. Parent context and
  secrets are never copied into the child.
- **Bounded summaries and traces.** The worker writes its result to
  `$REPLEN_SUBAGENT_SUMMARY`; the daemon bounds and redacts it (4000 chars,
  pattern-redacted) before exposing `finding`/`summary`. A deterministic JSONL
  trace records `spawned`, `started`, `completed`/`failed`/`cancelled` with
  monotonically increasing sequence numbers.
- **Budget/time/depth/child caps.** Persisted limits bound concurrent workers,
  max depth, max children per parent, total active token reservations,
  per-run tokens and wall time. A worker writes usage to
  `$REPLEN_SUBAGENT_TOKENS`; exceeding the token cap or time cap kills the
  process group and fails the run (`budget_exceeded`/`time_cap_exceeded`).
  Exceeding total active reservation is refused with `budget_exceeded`.
- **Cancellation and failure propagation.** `cancel` signals the process
  group and recursively cancels active descendants (`parent_cancelled`).
  Failed/cancelled parents cannot spawn more children.

## Cross-session messaging

`message_policy` defaults to cross-session disabled. A policy can opt in with
`allow_cross_session`, optional `allowed_sessions`, `max_messages_per_minute`
and `max_body_chars`. Sending validates sender/recipient identity, policy,
allowlist, body bounds and rolling-minute rate; bodies are control-sanitized
and secret-redacted before storage in `messages.json`. Refusals are typed
(`cross_session_disabled`, `session_not_allowed`, `rate_limited`,
`body_too_long`, etc.). Audit lines in `message-audit.log` contain timestamp,
action, from/to session ids, outcome and reason only - never the message body.
`message_inbox` returns queued messages and records a read audit entry without
echoing bodies.

## Declarative workflows

A workflow template is TOML or JSON schema version 1 with ordered phases and
at least one `review` phase and one `verify` phase. Phases run in an isolated
work directory with sanitized environment; logs and a deterministic JSONL
trace (`workflow_started`, `phase_started`, `phase_passed`/`phase_failed`,
`workflow_completed`/`workflow_failed`, `artifact_recorded`) are stored.
Declared artifacts must exist and be non-empty; all work files are collected
with byte sizes and BLAKE3 digests. A run is `verified` only when no phase
failed, review and verification gates passed, and at least one artifact was
produced. Example:

```toml
schema_version = 1
name = "artifact-check"
description = "build, review and verify"

[[phases]]
id = "build"
title = "Build artifact"
program = "/bin/sh"
args = ["-c", "printf 'verified output\\n' > artifact.txt"]
artifact = "artifact.txt"

[[phases]]
id = "review"
title = "Review"
program = "/bin/sh"
args = ["-c", "test -s artifact.txt"]
review = true

[[phases]]
id = "verify"
title = "Verify"
program = "/bin/sh"
args = ["-c", "grep -q 'verified output' artifact.txt"]
verify = true
artifact = "artifact.txt"
```

## CLI, web actions and UI

```sh
replen delegate limits --max-concurrent 2 --max-depth 2 --budget-total 20000
replen delegate start --task "review parser" --role reviewer \
  --parent-session sess_demo -- /bin/sh -c 'printf "ok" > "$REPLEN_SUBAGENT_SUMMARY"'
replen delegate list
replen delegate status --id <run-id>
replen delegate trace --id <run-id>
replen delegate cancel --id <run-id>
replen delegate message-policy --allow-cross-session true \
  --allowed-sessions sess_a,sess_b --max-messages 5 --max-body 200
replen delegate message-send --from sess_a --to sess_b --body "review this"
replen delegate message-inbox --session sess_b
replen delegate message-audit --limit 20
replen delegate workflow-run --file workflow.toml
replen delegate workflow-status --id <workflow-run-id>
```

Web actions: `delegation_limits`, `delegation_start`, `delegation_list`,
`delegation_status`, `delegation_trace`, `delegation_cancel`/`stop_subagent`;
`message_policy`, `message_send`, `message_inbox`, `message_audit`;
`workflow_run`, `workflow_list`, `workflow_status`. Snapshots carry
`delegation: {limits, runs, workflows, message_policy, message_audit}` and merge
runtime runs into `subagents` with `task`, `status`, `role`, `model`, `effort`,
`tokens`, `tools`, `finding`, `state`, `trace` and `elapsed` so existing TUI,
Web and GUI subagent panels show live status/trace without modifying the
canonical session list/order. Cancelling a child never reorders or removes
parent session tabs.

## In-session agent capabilities

Cells can also delegate inside a session through the `ai.agents` capability
namespace. `agents.spawn(task, role='implementer', model=None)` starts a headless
`replen run` child with its own child session id, defaults to the parent
provider/model, grants the implementer workspace-write execution and the
reviewer, researcher and plan roles read-only execution, and returns
`{id, session, role, model, state}` immediately. `agents.wait(id, timeout_ms)`
blocks for the bounded summary, `agents.status(id)` and `agents.list()` inspect
children, and `agents.cancel(id)` terminates a running child process. The daemon
tracks one table row per child, publishes `delegate` display facts and projects
`subagents` snapshot rows with `task`, `role`, `state`, `model`, `tokens`, bounded
`summary` or `error` and `trace` to the TUI, Web and GUI Subagents views.
Completed rows remain inspectable for replay, and `agent.spawn` is authorized
through the workspace permission policy like other mutating capabilities.

## Evaluation and limits

Tests cover permission narrowing/role escalation, max-depth/child and budget
limits, isolated context/environment and redacted summaries, parent cancel
propagation, cross-session opt-in/allowlist/rate/body bounds, secret-free audit
and workflow review/verify/artifact digests with fail-closed gates. The CLI
smoke and Playwright E2E run a live child trace, redacted message flow and a
verified workflow artifact end-to-end.
