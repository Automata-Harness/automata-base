# Usage budgets, quotas, rate limits and alerts

`scripts/budget/usage_budget.py` provides a persistent pre-call reservation
ledger (`replen.usage-budget.v1`) for workspace/org/session scopes:

- budgets have a limit, window (`day`, `week`, `month` UTC) and soft threshold;
- `reserve` refuses a call when `spent + reserved + amount` exceeds the scope
  limit, preventing concurrent overspend; it records a soft-threshold alert;
- `settle` moves a reservation into usage (provider/model breakdown); `refund`
  releases a cancelled reservation; `--unknown-cost` records that cost was
  unknown rather than inventing zero/price;
- `rate-check` enforces rolling window limits per provider/model key;
- `summary` reports limits, spent, reserved, remaining, alerts and unknown-cost
  calls for dashboards/audit export (JSON, suitable for OTel/SIEM forwarding).

This complements the existing per-run goal token/turn budgets, scheduler
budget ledger/reservations, web action rate limits, notification rate limits
and telemetry audit export. Run:

```sh
python3 scripts/budget/usage_budget.py --state /tmp/usage.json set-budget workspace 100 --soft 0.8
python3 scripts/budget/usage_budget.py --state /tmp/usage.json reserve r1 workspace 30 --provider openai --model gpt
python3 scripts/budget/usage_budget.py --state /tmp/usage.json settle r1 --actual 20
python3 scripts/budget/usage_budget.py --state /tmp/usage.json summary
python3 -m unittest scripts/budget/test_usage_budget.py -v
```

Threshold tests prove six concurrent reservation attempts against a 100-unit
budget allow exactly three 30-unit reservations, refund/settle totals remain
exact, soft alerts fire, unknown cost is tracked separately and rate limits
refuse after the window quota.
