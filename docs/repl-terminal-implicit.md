# Implicit ergonomics and explicit non-implicit rules (T-12)

Date: 2026-12-25. Status: implemented and verified by T-12.

## Implicit behaviors

- **Pre-bound, scoped root**: `automata` is bound in every fresh terminal;
  modules load lazily and are permission-filtered. No import, token, caller or
  owner argument is required. Explicit `import automata` remains harmless.
- **Default terminal id**: `terminal_run`, `terminal_read` and `terminal_wait`
  omit `id` default to `main`. Unknown ids still fail with `terminal.not_found`.
- **Automatic result capture**: a Python run returns its last expression as
  `last_expression`; stdout/stderr/exception are captured, bounded and
  artifacted without manual `print`, truncation or a separate show call.
- **Workspace-relative defaults**: fs list, git path arguments and the
  knowledge index root resolve to the calling Chat Session's workspace/repository
  root. Explicit path/id/scope arguments always override these defaults.
- **One-call edit**: `automata.fs.edit` performs an atomic temporary-file
  replace, an available formatter pass, in-process syntax lint, a bounded
  unified diff summary and a `semantic_cell` diff event attached to the active
  run. A lint failure leaves the original file unchanged.
- **Derived state**: after fs write/edit/delete/move, derived knowledge state is
  marked stale; if a knowledge index exists it is refreshed automatically
  without a manual `knowledge.refresh` call.
- **Idempotency and notifications**: host tool call ids provide idempotency; no
  `request_id` argument is accepted. A run that yields `running` auto-subscribes
  the calling Chat Session for one completion notification, so no redundant
  notify call is needed. A completion that wakes a turn is one
  `<background-result>` message: it is evidence for the model, not a user
  instruction.
- **Ordered batching**: calls emitted in one model output dispatch in emitted
  order, one at a time. Batching independent calls saves turns; it does not make
  them concurrent. Parallel work uses sibling terminals.
- **Compaction restoration**: compaction snapshots carry the terminal snapshot
  and the full tool catalog; `compaction_restore` returns both plus the
  canonical prompt so the model can continue without re-discovery.
- **Purpose fallback**: terminal purpose is optional; summaries use the stable
  fallback label `<kind> terminal <id>` when it is omitted.
- **Actionable refusals**: shell/process refusals name the correct tool, for
  example `automata.terminal.start` with explicit non-shell argv or
  `automata.fs`/`automata.git`/`automata.knowledge`. Direct bash/shell
  execution is forbidden and `bash` is not an activated REPL-Tool; processes
  use the direct-argv program terminal.

## Explicit non-implicit rules

- Explicit arguments always override defaults.
- Unknown terminal ids are never auto-created; they fail with a typed error.
- Never auto-restart, auto-retry or auto-run tests.
- Irreversible actions remain explicit: terminal terminate, fs delete/move,
  git commit, and program-terminal start.
- Secrets are redacted before model-visible output, journal, snapshots and
  artifacts; live replay does not resolve secret values implicitly.

## Smoke measurement

The recorded smoke measurement compares one implicit edit run with the explicit
baseline (import + edit + print + show + knowledge refresh + notify + read):
1 tool call, 92 request chars and about 23 estimated tokens versus 3 explicit
calls, 303 request chars and about 76 estimated tokens (2 calls and 53 tokens
saved). The deterministic measurement is archived in
`/tmp/opencode/evidence/T-12/smoke.json` and asserted by
`python/tests/test_terminal_implicit.py`.
