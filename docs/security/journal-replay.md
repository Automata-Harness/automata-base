# Append-only journal and replay review (T-11)

Date: 2026-12-25. Status: implemented and verified by T-11.

## Journal model

The Chat Session action journal is append-only. Every record is a closed
`replen.terminal-journal.v1` object validated against
`fixtures/repl-terminals/journal.schema.json` (unknown fields, missing required
fields, invalid enum values, bad digests and invalid patterns are rejected with
`journal.invalid_schema`). Records are immutable once appended; every action
writes an `intent` record before execution and an `outcome` record after
execution. A stable `span_id` links the pair, `parent_seq` links child spans to
their parent and outcome records to their own intent, and sequence numbers are
strictly increasing.

Layers:

1. Top-level LLM JSON/batch/Python tool actions with redacted arguments, caller
   actor, derived request id (host call id when present), policy decision and
   result summary.
2. Terminal runs and program starts with exact code/argv (redacted where
   secret-bearing), terminal/environment/image/package digests and the initial
   workspace snapshot reference.
3. Every in-Python `replen.<module>.<tool>` call as a child span with
   canonical name, arguments, result/artifact/diff hashes and policy decision.
4. Artifact records with content SHA-256, byte count, name, secret references
   and parent outcome link.

Secrets are redacted before persistence and before digesting. Journal records,
state files, snapshots and artifacts store only redacted values plus opaque
secret references (`secret-1`, `pattern-1`), never secret values. Workspace
snapshots redact text/secret bytes and store only content hashes in the
manifest.

## Crash recovery

A daemon crash between intent and outcome leaves a pending intent in the
durable registry store. Reload validates the journal and appends a recovery
outcome with status `interrupted` (terminal actions) or `unknown` (other
actions), `recovered: true` and a `journal.interrupted` error. Recovery never
executes the pending action; transcripts, tombstones and terminal state remain,
and new work can start in a new terminal id.

## Replay modes

- `exact_recorded` (`review_replay`): reconstructs stored model-visible
  results, errors, transcript events, diff summaries and artifact hashes from
  journal outcomes only. It invokes no tools and never mutates the original
  journal or workspace.
- `fork_replay` (`fork_recorded_replay`): copies a chat into new chat and
  terminal ids, writes new intent/outcome/artifact records with
  `replay_mode: fork_replay` and `fork_of_chat_session_id`, and stores fixed
  recorded responses. `replay_recorded_tool` returns a recorded response
  without executing the tool and rejects mismatched arguments with
  `journal.replay_mismatch`. The original journal records and workspace are
  unchanged.
- `live_reexecution` (`live_reexecution`): restores the initial workspace
  snapshot into an isolated fresh workspace, creates fresh terminals in a
  separate host, replays top-level actions and compares output/result hashes.
  Nondeterministic output yields a structured divergence report naming the
  source `action_id`, reason (`output_hash_mismatch`, `result_hash_mismatch`,
  `generation_mismatch`, `secret_ref_unresolved`), recorded/replayed digests
  and results. Missing generation raises `journal.missing_generation`; changed
  generation is reported explicitly. The original workspace and source journal
  records remain unchanged.

## Reviewer check

Internal reviewer check recorded: opencode, 2026-12-25. Evidence is archived
under `/tmp/opencode/evidence/T-11/`: contract/schema tests including secret
absence and invalid schema, subprocess SIGKILL crash recovery between intent and
outcome, tool-free exact review and fixed recorded fork, controlled match and
time-based divergence report with action ids, and full Python/Rust/docs gates.

## T-17 follow-up

Every journal record now carries per-component `generations` (config,
provider, plugin, tool, environment) and `runtime_controls`; live
re-execution restores recorded controls and reports missing/changed component
generations as structured divergences without executing current-generation
tools. Secret resolution is explicit via `authorize_secrets=True`; default
live replay reports `secret_ref_unauthorized`. Structured replay diagnostics
and the full nondeterminism limitations are documented in
[replay-divergence.md](replay-divergence.md).

## Residual risks

- Secret resolution requires explicit live re-execution authorization; review
  and fork replay never resolve secret refs.
- Remaining Python nondeterminism sources and seeded-control limits are listed
  in [replay-divergence.md](replay-divergence.md).
- The production daemon turn loop must bind the authenticated Chat Session
  identity to journal calls; UI journal browsing is out of scope for T-11.
