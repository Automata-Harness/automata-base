# Live-provider eval lane

The offline eval gate remains deterministic and network-free
(`scripts/gates/evals.sh`). The separate **live lane** is opt-in, manual or
nightly, and never runs on untrusted pull-request/fork events.

```sh
export OPENAI_API_KEY=... ANTHROPIC_API_KEY=... GEMINI_API_KEY=...
python3 evals/live_runner.py \
  --matrix evals/live_matrix.toml \
  --runner components/daemon/target/debug/replen \
  --out /tmp/opencode/live-evals
```

`evals/live_matrix.toml` defines the provider/model/effort cells, quirk labels,
token/time limits, per-cell and global USD budget caps and retention days.
Secrets are referenced only by environment variable name (`secret_env`), never
stored in the matrix, reports or fixtures.

The runner:

- runs each configured cell through `replen run --output json` with
  `--max-tokens`, `--max-time` and `--max-cost`-equivalent budget accounting;
- records pass/fail vector, exit code, latency, tokens, cost, tool actions and
  trace id in `report.json` plus per-cell logs and `summary.md`;
- redacts every resolved secret and known token pattern from stdout, stderr,
  reports and artifacts, scans all emitted files, and refuses to write a report
  if redaction fails;
- compares the live vector with `evals/mock_baseline.json`;
- writes `checksums.sha256` and `retention.json` (default 30 days); CI uploads
  the directory through the pinned artifact action under the `live-eval-report`
  name;
- fails closed on missing tool/secret or failed cell. A skipped cell is
  `skipped_missing_secret` and returns exit code 2, never green.

## Promotion to an offline fixture

Only a passing, redacted cell may be promoted, and promotion requires a named
approver:

```sh
python3 evals/live_runner.py \
  --promote-report /tmp/opencode/live-evals/report.json \
  --cell openai-compatible-fast --approver owner@example.com \
  --out-fixture evals/fixtures/openai-compatible-fast.json \
  --approval-record evals/fixtures/openai-compatible-fast.approval.json
python3 evals/live_runner.py --validate-fixture evals/fixtures/openai-compatible-fast.json
```

The fixture records schema `replen.live-eval.fixture.v1`, provider/model,
quirks, measured result fields, report SHA-256 and approver/timestamp. The
validator refuses missing approval, invalid schema, secret-shaped text or
missing result fields. Promoted fixtures feed the offline recorded quirk
suite; they never contain live endpoints, credentials or raw prompts.

## CI policy

`.github/workflows/ci.yml` has a `live-evals` job restricted with
`if: github.event_name == 'workflow_dispatch' || github.event_name ==
'schedule'`; it requires the private-submodule checkout token, pinned toolchain
and pinned artifact upload, and its step exit code propagates failure/skip so
a missing secret cannot appear green. The workflow remains disabled in
pre-production.

Unit tests: `python3 -m unittest evals/test_live_runner.py -v` prove redaction
of secret canaries, cost-cap refusal, missing-secret non-green exit, checksum
and retention output, approval-gated promotion and offline fixture validation.
