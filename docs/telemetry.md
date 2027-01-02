# Telemetry, audit export and support bundles

Telemetry is **off by default**. The schema is `replen.telemetry.audit.v1` with
allowlisted event kinds (`turn`, `model_call`, `tool_decision`, `tool_result`,
`permission`, `plugin`, `automation`, `error`) and no prompt, model text, tool
arguments, credentials or secret-shaped strings.

## Local audit export

```sh
replen telemetry status
replen telemetry audit-export --root ~/project --session <id> \
  --out /tmp/audit.jsonl --format jsonl --retention-days 30
replen telemetry audit-export --root ~/project --session <id> \
  --out /tmp/audit-siem.jsonl --format siem
```

Each line carries seq, timestamp, actor, event kind and only allowlisted safe
fields (session/run/model/provider/tool/decision/code/status/token counts),
redacted and bounded. A BLAKE3 `prev_hash`/`hash` chain makes tampering
detectable; sidecars store the checksum and retention metadata. Output files are
mode 0600.

## Opt-in OTLP/HTTP export

```sh
export REPLEN_TELEMETRY=otlp-http
export REPLEN_TELEMETRY_ENDPOINT=http://127.0.0.1:4318
python3 scripts/telemetry/otel_bridge.py --audit /tmp/audit.jsonl \
  --endpoint "$REPLEN_TELEMETRY_ENDPOINT" --batch-size 50
```

The bridge batches audit records and posts OTLP/HTTP JSON to `/v1/traces`,
`/v1/metrics` and `/v1/logs` with `service.name=replen`; prompts/secrets are
absent and input containing any secret-shaped text is refused. Exporter
failures drop the batch with a stderr notice and nonzero exit without blocking
agent/UI paths. Without `REPLEN_TELEMETRY=otlp-http` (or explicit `--enable`)
the bridge refuses with exit 2. Manager policy `allow_telemetry` remains the
org-level gate in `docs/runbooks/managed-enterprise-policy.md`.

## Crash/support bundles

`replen support --root <dir> --out <new-dir> --json` writes a new mode-0700
bundle with version, environment names/presence (never values), redacted doctor
findings and session log paths; files are mode 0600 and existing directories
are refused. Users inspect the bundle locally before any upload; upload is
explicit/opt-in only. Secrets and prompt text are redacted by the existing
support tests and the `faults`/`security` secret scan gates.

## Deployment example

Point `REPLEN_TELEMETRY_ENDPOINT` at a local OpenTelemetry Collector OTLP/HTTP
receiver (`4318`) and forward to your SIEM/backend; an environment without a
collector leaves telemetry off and exits 2 from the bridge rather than silently
succeeding. Tests: `python3 -m unittest scripts/telemetry/test_otel_bridge.py -v`.
