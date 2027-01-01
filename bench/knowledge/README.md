# Knowledge benchmark

Reproducible local benchmark comparing pointer-only `tools.knowledge` usage
against naive usage on 23 repository tasks (`tasks.json`).

## Arms

- **knowledge**: `knowledge.search` returns compact pointer targets (id, kind,
  path, range, brief, labels, score, short hash), then the simulated caller
  reads the exact target range for symbol/identifier tasks. Path-only locate
  tasks succeed on the top returned target without reading source. No file
  bodies are ever returned by search.
- **naive_db**: SQLite FTS5 over fixed 40-line file windows; top hits return
  path, line range and a short snippet, then the simulated caller reads an
  80-line window around each top hit (up to 3 reads).
- **naive_grep**: grep-style line search over the same corpus; top matched
  lines are returned and the caller reads 80-line windows around top files (up
  to 3 reads).

## Metrics

Every tool response is serialized compactly and charged `ceil(chars/4)` tokens
(no model inference cost included). Tool calls count each search/grep and each
read. Success requires the expected target: path + symbol name within a read
range for symbol/identifier tasks, path/path prefix or exact external target for
locate/orientation/codename/external tasks, or abstention (0 matches) for
no-gold tasks. Reports include overall, per-category and per-task metrics,
tokens per success, and per-iteration history.

## Running

```sh
python3 bench/knowledge/run_benchmark.py --label iterationN
python3 bench/knowledge/compare_reports.py
```

The benchmark config excludes its own pytest file via `[index] exclude` in
`knowledge.example.toml` so test fixture queries cannot contaminate the index.

## Linux kernel hard benchmark

`prepare_kernel_workspace.py` downloads Linux 6.12 from kernel.org if needed
and copies a curated core-kernel slice (include, fs, kernel, mm, net, security,
lib, crypto, ipc, init, arch/x86) to `/tmp/opencode/linux-kernel-bench`.
`make_kernel_tasks.py` resolves 10 hard tasks (46 steps) with expected
definition lines into `tasks_kernel.json`. `run_kernel_benchmark.py` runs
knowledge, naive_db and naive_grep through every step with a 24-call budget,
3 reads per step, and writes `bench/reports/kernel-<label>.{json,md}`.

```sh
python3 bench/knowledge/run_kernel_benchmark.py --label iteration-kernel1 --rebuild-index --rebuild-naive
```

## Limitations

The caller is a deterministic simulator, not an LLM; token accounting measures
tool-output context cost rather than total model prompt + reasoning cost.
Tasks are generated from this repository and are small (23 tasks); public
benchmarks (Agent Retrieval Bench, SWE-Explore, CoIR/CoREB, LitSearch) remain
useful external checks. Reports record negative tasks where naive usage wins.
