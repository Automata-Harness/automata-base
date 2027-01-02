# Notification routing, channels and attention controls

Replen notifications are **opt-in**: the default settings file enables
nothing, defines no channels and sends no request. One shared schema and state
file is used by the web backend, TUI, GUI and CLI:

- settings: `<workspace>/.replen/state/notifications.toml` (mode `0600`)
- delivery audit: `<workspace>/.replen/state/notifications-audit.log` (mode `0600`)

The schema is `schema_version = 1` and rejects unknown fields so a typo is a
typed refusal rather than a silently ignored rule.

## Example settings

```toml
schema_version = 1
enabled = true

# Global quiet hours are UTC; start == end means all day.
[quiet_hours]
start_hour = 22
end_hour = 7

[channels.ops]
kind = "slack" # webhook | slack | teams | discord | ntfy
url = "https://hooks.example.com/services/team/channel"
# Credential broker reference, never the secret value:
credential = "slack_ops_webhook"
credential_header = "Authorization"
credential_prefix = "Bearer "
credential_env = "SLACK_OPS_WEBHOOK_TOKEN"
timeout_ms = 5000

# severity_min is "info", "warn" or "error".
[[rules]]
id = "attention"
events = ["permission_asked", "question_asked", "turn_done", "turn_error", "notify_raised"]
channel = "ops"
severity_min = "warn"
template = "{severity}: {event} on {session} - {title} {summary} {link}"
redaction = "strict" # strict (default) | summary
rate_limit_per_minute = 5
max_attempts = 3
# Optional rule-level window: quiet_hours = { start_hour = 22, end_hour = 7 }
```

Rules match `permission_asked`, `question_asked`, `turn_done`, `turn_error`,
`notify_raised` and the synthetic `test` event. Templates use only closed
placeholders: `{event}`, `{severity}`, `{session}`, `{title}`, `{summary}`,
`{link}` and `{time}`. `strict` redaction (the default) omits `{summary}` and
redacts identifiers; `summary` includes a bounded, secret-redacted summary.
Prompts, credential values and unredacted tool output are never included.

Channel `kind` selects the payload: `webhook` (JSON event envelope), `slack`
(`{"text": ...}`), `teams` (`MessageCard`), `discord` (`{"content": ...}`) and
`ntfy` (plain text body). Each request carries a stable `Idempotency-Key`
derived from the event id and rule id, bounded retries (1..=5 attempts) on
network errors, `429` and `5xx`, and a per-channel deadline/response cap. A
credential reference is resolved through the credential broker; the value is
sent only in the configured header and never enters logs, audit records or
rendered messages.

## CLI, web and client controls

```sh
replen notify show --root ~/project
replen notify validate --file notifications.toml
replen notify set --root ~/project --file notifications.toml --enabled true
replen notify enable --root ~/project
replen notify quiet --root ~/project --start 22 --end 7
replen notify quiet --root ~/project --clear
replen notify test --root ~/project --event permission_asked --session sess_demo
replen notify audit --root ~/project --limit 20
```

The web backend actions are:

- `notification_settings` (read current settings, or write `settings` /
  `enabled` / `quiet_hours`), `notification_quiet` (`start_hour`/`end_hour` or
  `clear`) and `notification_audit`;
- `notification_test` (`event`, `severity`, `session`, `title`, `summary`,
  `deep_link`) returns a `notification_report` and records the attempt;
- snapshots carry `notifications` with settings, recent audit entries and
  `last_error`; deep links use `/?session=<session-id>` and the web client
  selects that session on load.

The Web inspector has a Notifications tab (enable/disable, send test, clear
quiet hours, rule and audit list); the TUI exposes notification enable/disable,
test and clear-quiet commands in its palette; the native GUI inspector has the
same Notifications tab and controls.

## Audit and failure behavior

Every decision writes a JSON line with timestamp, event id/kind, rule id,
channel id, outcome (`delivered`, `retry`, `refused`, `rate_limited`,
`quiet_hours`), status when received, attempts and a stable reason. Audit lines
omit rendered messages, payload bodies, endpoints and credential values. Global
disable, rule/channel disable, quiet hours, per-rule rolling-minute rate limits
and non-matching events are evaluated before any socket is opened. Delivery
failures are bounded and terminal refusals are audited; a failed notification
never blocks or changes the session action that raised it.

Outbound requests use the workspace HTTP client's SSRF protections: HTTPS-only
channel URLs, a per-channel host allowlist, strict IP class refusal for private,
loopback, link-local and metadata addresses, redirect re-validation, response
caps and a deadline. The built-in tests use a scripted mock transport and cover
payload shapes, templates, redaction, credential headers, retry/idempotency,
rate limits, quiet hours, SSRF refusal and audit redaction; an operator can run
the opt-in live smoke with a real endpoint after setting `enabled = true`.
