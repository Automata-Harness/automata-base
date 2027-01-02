# Runbook: respond to a red gate

1. Read the failing step log under `target/gates/` locally or the job log in
   CI; exit 1 is a violation, exit 2 is cannot-run (missing tool/cache).
2. Reproduce with the same local script (`scripts/gates/config.sh`,
   `scripts/ci/gates.sh`, `scripts/ci/integration_gate.sh`). Never bypass with
   `--no-verify`, `continue-on-error`, or by weakening a required check.
3. For a flaky infrastructure failure, record the retry and link an issue; logic
   failures never retry-until-green. Quarantine requires a linked issue and
   visible label; `ci-required` treats flaky failures as failures.
