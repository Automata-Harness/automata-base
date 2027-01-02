# Benchmarks and reproducibility

Replen publishes reproducible benchmark results from two layers:

1. **Recorded local suite (offline, deterministic).** `fixtures/bench/corpus.toml`
   defines six tasks; `scripts/bench/run.sh --subset N --report` plays the
   committed reference executor and prints pass/fail, cost, wall time and token
   counts per task plus aggregate pass rate, mean/median and cost-per-point.
   `fixtures/bench/baseline.txt` is the committed baseline and
   `cargo test -p replen-bench --locked` regenerates and compares it byte for
   byte. No model or network is used in `--report`/`--baseline`; `--live` is
   opt-in and names provider/model explicitly.
2. **Public benchmark adapters (Terminal-Bench / SWE-bench-compatible).**
   `scripts/bench/public_bench.py` validates a pinned manifest before any run.
   Every manifest records `suite`, `version`, `commit`, `image_digest`
   (`sha256:...`), `environment` (runner/OS/toolchain), `model`
   (`provider/model/effort/temperature`), `limits` (tokens/time/usd), `subset`
   and task ids. A misspelled or missing digest/model/settings field is a
   refusal; the adapter never downloads or silently rewrites a benchmark.

## Running

```sh
bash scripts/bench/run.sh --subset 3 --dry-run
bash scripts/bench/run.sh --subset 3 --report
bash scripts/bench/run.sh --report > /tmp/bench-report.txt
python3 scripts/bench/spot_check.py /tmp/bench-report.txt
python3 scripts/bench/public_bench.py bench/public/terminal-bench-smoke.toml --dry-run
cargo test --locked -p replen-bench
bash scripts/bench/smoke.sh
```

The live runner (`--live --provider ... --model ...`) is opt-in for operators
with credentials and an admitted provider; it is not part of the offline gate.
Raw per-task reports and the aggregate recomputation are saved by
`spot_check.py`; CI's `bench-smoke` job runs the release-candidate smoke against
the committed baseline and fails on regression.

## Results and caveats

The committed reference baseline reports 6/6 accepted tasks with recorded
reference cost/wall/token numbers; these are **reference-executor fixture
numbers**, not a claim about a live model or a leaderboard score. Live provider
runs must publish the manifest (commit, image digest, model settings, subset,
repetitions) alongside raw task logs. Report mean/median/variance per repeated
run; never mix models or cherry-pick a passing task subset. External leaderboard
submission is owner-gated. Public benchmark execution requires an isolated
pinned container/workspace with network/credentials restricted to the harness;
this repository does not claim a full external Terminal-Bench/SWE-bench run in
pre-production.
