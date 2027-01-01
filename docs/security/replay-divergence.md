# Replay divergence diagnostics and generation-aware replay (T-17)

Date: 2026-12-25. Status: implemented and verified by T-17.

## Diagnostic tooling

`replen_runtime.replay_diagnostics` compares recorded journal outcomes with
a live re-execution or fork report:

- `diff_values` produces deterministic recursive JSON differences.
- `diagnose_action` records the action id, source sequence, run id, tool call,
  recorded/replayed status, output and result hash comparison, output diff,
  result diff, transcript diff and artifact comparison.
- `diagnose_report` maps report actions back to recorded journal outcomes and
  reports missing actions, tool/sequence/run-id mismatches and hash/value
  differences under `replen.terminal-replay-diagnostics.v1`.
- CLI:
  `python -m replen_runtime.replay_diagnostics --journal <journal.json>
--replay <report.json> [--fail-on-divergence]`.

Live re-execution divergence entries include the same structured diagnostics
object, so every reported `action_id`/`run_id` carries its output, result,
transcript, hash and tool-call comparison.

## Seeded and injected runtime services

`TerminalHost(..., random_seed=<int>, fixed_time_ms=<ms>)` seeds Python's
`random` module and patches Python clock services (`time.time`,
`time.time_ns`, `time.monotonic`, `time.monotonic_ns`,
`time.perf_counter`, `time.perf_counter_ns`) for the duration of each run.
The host's own deadlines use a captured real monotonic clock, so fixed time
never disables terminal timeouts. Journal actions record `runtime_controls`
and `generations`; live re-execution restores recorded controls in the fresh
host even after a daemon reload.

## Generation-aware replay

Every intent, outcome and artifact records a `generations` map with five
components: `config`, `provider`, `plugin`, `tool` and `environment`,
each with an `id` and SHA-256 `hash`. Config/provider hashes come from the
workspace `.replen` files, plugin/tool hashes from package descriptors and
canonical tool names, and the environment hash from the process environment.

- Live re-execution restores the recorded workspace snapshot first, so
  recorded config/provider generations are restored when available.
- A missing component produces a structured `generation_missing` divergence;
  a changed component produces `generation_mismatch` with component diffs.
  The affected action is not executed against current-generation tools.
- Exact review replay remains exact after a generation change and invokes no
  current-generation tools; it never resolves secrets.
- Secret resolution happens only in `live_reexecution(..., authorize_secrets=True)`;
  the default reports `secret_ref_unauthorized`. Authorized replay restores
  configured secret refs only for dispatch, keeps journal/report values
  redacted, and reports `secret_ref_unresolved` when a ref cannot be resolved.

## Fixed defects and regressions

- Live re-execution audit records omitted layer-4 artifact records; the audit
  now appends artifact records with parent links, replay mode and generation
  metadata. Regression:
  `test_live_reexecution_audit_appends_artifact_records`.
- Journal outcome/recovery/fork timestamps bypassed the injected clock and
  `JournalRecord.from_dict` dropped persisted generation metadata; both are
  fixed and covered by seeded replay and fork tests.
- The live audit now records the fresh host's generation/component metadata and
  runtime controls instead of the source host's current values.

## Remaining nondeterminism sources and limitations

- Python hash randomization (`PYTHONHASHSEED`) cannot be changed safely
  in-process; set it in the launching environment if hash-order output matters.
- `datetime.now()`, `os.urandom()`, `secrets`, thread scheduling, memory
  addresses and external process/filesystem races are not frozen by the fixed
  clock/seeded random controls and surface as explicit divergence entries.
- Fixed-time patching is process-global while a run executes and is serialized
  by a lock; concurrent hosts with different fixed clocks should not share one
  Python process.
- Exact Python heap snapshots are out of scope; live re-execution restores the
  workspace snapshot and recorded runtime controls, not interpreter memory.

## Reviewer check

Evidence is archived under `/tmp/opencode/evidence/T-17/`: diagnostics unit
and CLI tests, seeded reload replay, random/time divergence report with action
and run ids, artifact audit regression, repeated fork byte-identity, zero-tool
review proof, explicit secret authorization, generation missing/changed/restored
tests, ruff/ty/pytest results and baseline failing-before log.
