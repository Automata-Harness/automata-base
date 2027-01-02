# Five-minute tutorial: first workspace to a durable automation

This tutorial uses the mock provider so no API key or network access is needed.
The flow is automated by scripts/docs/quickstart_smoke.sh against a built
binary.

![Quickstart flow: initialize, verify config, run mock prompt, create automation and support bundle](assets/quickstart-flow.svg)

## 1. Install and initialize

Install into a prefix and put it on PATH as described in [install.md](install.md):

```sh
./install.sh --prefix "$HOME/.local"
export PATH="$HOME/.local/bin:$PATH"
git init -q ~/project
replen init --root ~/project
```

init creates the workspace layer, permissions files and vault folders under
`.replen`/. It does not invent provider credentials or edit
your shell profile.

## 2. Verify configuration

```sh
replen config check --root ~/project
replen config explain git.history --root ~/project
```

config check lists the layered files in force and exits nonzero when a value is
invalid. config explain shows the winning value and which layer supplied it.

## 3. Run a task

```sh
replen run "say hi" --provider mock --root ~/project
```

The run executes one headless turn through the real Python kernel and records
facts in the session event log. To use a real provider later, add a credential
with replen auth set (value from stdin or an environment variable, never
argv) and see [providers.md](providers.md).

## 4. Add a durable automation

```sh
replen automations create daily-review --root ~/project \
  --name "Daily review" \
  --trigger '{"type":"cron","expression":"0 9 * * 1-5","timezone":"Europe/Berlin"}' \
  --action '{"type":"prompt","text":"Review open work","mode":"queue"}'
replen automations list --root ~/project --json
```

The example mirrors [examples/automations/daily-review.json](../examples/automations/daily-review.json).
Schedules, event triggers, retries, quotas and approvals are documented in
[automations.md](automations.md).

## 5. Collect diagnostics safely

```sh
replen support --root ~/project --out /tmp/replen-support --json
```

The new mode-0700 directory contains manifest.json, version.txt, doctor.jsonl,
environment names/presence and log paths. Credential values and secret-shaped
tokens are redacted; inspect locally before sharing. More troubleshooting steps
are in [troubleshooting.md](troubleshooting.md).
