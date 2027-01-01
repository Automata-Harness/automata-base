# Python REPL terminals contract

Status: **contract v1 (T-01)**. Date: 2026-12-25. This document is normative for
the Python terminal redesign. The tests and schema checker in
`scripts/ci/check_repl_terminal_contract.py` are the machine-checkable part of
this contract. If implementation and contract disagree, the implementation is
wrong until this contract is deliberately revised with evidence.

## Scope

Replen terminals are daemon-owned, persistent Python interpreter terminals
(and optional direct-argv program terminals) attached to one Chat Session. Every
capability call uses the canonical Python path `replen.<module>.<tool>(...)`
with the `replen` package pre-bound when a terminal is created. Chat Sessions
own terminals; there is no separate REPL Session layer. Model-visible output is
bounded text; full output and semantic UI events remain daemon-owned. Registry
and append-only action journal survive context compaction and daemon restart.
The Web, GUI and TUI rework consumes these records without injecting rendered UI
back into model context.

Non-goals: shell execution from Python, `subprocess` or `execve` capability in
Python terminals, legacy `rrepl`/REPL-cell UI, implicit terminal creation on an
unknown id, reusing terminated ids, cross-Chat-Session mutation, or bit-exact
Python heap snapshot/resume. Live replay detects divergence; review replay is
exact from stored outputs.

## Versioned schemas

The contract's machine-checkable schemas live under
`fixtures/repl-terminals/`:

| File                   | Schema id                          | Meaning                                                                      |
| ---------------------- | ---------------------------------- | ---------------------------------------------------------------------------- |
| `terminal.schema.json` | `replen.terminal.v1`               | Terminal summary, state, identity, ownership view, cursor and unread count   |
| `run.schema.json`      | `replen.terminal-run.v1`           | One run lifecycle, bounded output/value/exception, exit status and artifacts |
| `snapshot.schema.json` | `replen.terminal-snapshot.v1`      | Compaction/reconnect snapshot scoped to a Chat Session and caller            |
| `event.schema.json`    | `replen.terminal-event.v1`         | Wait, notification, delta, semantic-cell and run event envelope              |
| `journal.schema.json`  | `replen.terminal-journal.v1`       | Append-only action journal record, generation and replay metadata            |
| `batch.schema.json`    | `replen.terminal-batch-example.v1` | Canonical create+run and multiple-create batch examples                      |
| `tools.json`           | `replen.repl-terminal-tools.v1`    | Closed JSON tool to Python REPL-Tool mapping table                           |
| `commands.json`        | `replen.repl-terminal-commands.v1` | Exact test, gate, profile and benchmark command map                          |

Schema objects are closed (`additionalProperties: false`) except explicitly
free-form redacted payload objects. Unknown fields are refused. Canonical
examples live in `fixtures/repl-terminals/examples/` and validate against these
schemas through `python3 scripts/ci/check_repl_terminal_contract.py`.

## Terminal and run states

Terminal states are closed:

| State         | Meaning                                           | Allowed transitions                                                                |
| ------------- | ------------------------------------------------- | ---------------------------------------------------------------------------------- |
| `idle`        | Created Python/program terminal ready for a run   | `running`, `terminated`, `interrupted`                                             |
| `running`     | One active run                                    | `idle` (Python run complete), `exited` (program exit), `interrupted`, `terminated` |
| `exited`      | Program terminal exited naturally; state retained | `terminated`, `interrupted` (restart invalidates live state)                       |
| `interrupted` | Daemon restart invalidated a live terminal/run    | `idle` (Python resume), `terminated`                                               |
| `terminated`  | Final retired tombstone; id never reused          | none                                                                               |

Run states are closed: `running`, `ok`, `error`, `cancelled`, `killed`.
Timeout is a normal completed result/status, never an error code. Interrupting a
run marks it `cancelled`; terminating a running terminal marks its run
`killed`. At most one run is active per terminal; a concurrent run fails with
`terminal.busy` and does not queue silently.

## Identity, ownership and read-only matrix

Terminal ids match `^[a-z][a-z0-9_-]{0,31}$`. `main` is reserved for the
default Python terminal created before the first turn of a Chat Session.
Creation requires an explicit model-chosen id. Duplicate live ids return
`terminal.id_exists`; invalid slugs return `terminal.invalid_id`; retired ids
return `terminal.terminated` and are never reused; never-existing ids return
`terminal.not_found`. Tombstones retain reason, time and transcript/journal
reference. Per-chat terminal caps and resource quotas fail with
`terminal.limit_reached` without partial creation.

Ownership is derived from the authenticated caller, never an owner argument.
Owner identity is the Chat Session; every terminal records its owning
`chat_session_id`. Other Chat Sessions have read-only observer access. The
per-Chat-Session registry persists under schema
`replen.terminal-registry.v1` with bounded live records plus retired
tombstones.

| Operation                                                              | Owner                                                   | Observer (other Chat Session)                                 |
| ---------------------------------------------------------------------- | ------------------------------------------------------- | ------------------------------------------------------------- |
| `create`, `start`, `run`, `notify`, `interrupt`, `terminate`, `update` | allowed                                                 | refused (`terminal.read_only`)                                |
| `read`, `wait`, `list`, `status`                                       | allowed                                                 | allowed read-only (`read_only: true` projection; no mutation) |
| Snapshot/event subscription                                            | full owner projection                                   | redacted read-only projection                                 |
| Journal review/fork                                                    | allowed in own chat; fork creates new chat/terminal ids | read-only exact review only; no live re-execution             |

## Canonical JSON and Python tool mapping

JSON tools use flat snake-case names. The matching Python REPL-Tool is
`replen.terminal.<verb>`; caller identity and journaling are implicit for
both. `tools.*` is not a compatibility namespace and must not be exposed.

| JSON tool            | Python REPL-Tool            | Access            | State change                                                   | Error codes                                                                                                                                                                  | Implicit behavior                                                                                                                                                                                                                        |
| -------------------- | --------------------------- | ----------------- | -------------------------------------------------------------- | ---------------------------------------------------------------------------------------------------------------------------------------------------------------------------- | ---------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `terminal_create`    | `replen.terminal.create`    | owner             | creates `idle` terminal (or program terminal config)           | `terminal.invalid_id`, `terminal.id_exists`, `terminal.limit_reached`, `terminal.invalid_argument`, `terminal.unavailable`                                                   | id required; chat owner derived from caller; validates kind/caps; writes registry+journal                                                                                                                                                |
| `terminal_start`     | `replen.terminal.start`     | owner             | `idle`/`exited` -> `running` for program terminal              | `terminal.not_found`, `terminal.terminated`, `terminal.invalid_state`, `terminal.busy`, `replen.policy.shell_forbidden`, `terminal.invalid_argument`, `terminal.unavailable` | direct argv only; shell interpreters/scripts refused; no interactive stdin; cgroup; journaled                                                                                                                                            |
| `terminal_run`       | `replen.terminal.run`       | owner             | `idle` -> `running`; appends run                               | `terminal.not_found`, `terminal.terminated`, `terminal.busy`, `terminal.invalid_state`, `terminal.invalid_argument`, `terminal.unavailable`, `replen.policy.shell_forbidden` | id omitted defaults `main`; one active run; host call id idempotency; timeout is result status; journaled                                                                                                                                |
| `terminal_read`      | `replen.terminal.read`      | owner or observer | none                                                           | `terminal.not_found`, `terminal.terminated`, `terminal.invalid_argument`                                                                                                     | id omitted defaults `main`; opaque cursor; bounded snippet; full output stays daemon-side                                                                                                                                                |
| `terminal_wait`      | `replen.terminal.wait`      | owner or observer | none                                                           | `terminal.not_found`, `terminal.terminated`, `terminal.invalid_argument`, `terminal.invalid_state`                                                                           | id omitted defaults `main`; default bounded wait, timeout is normal status; observer sees read-only state                                                                                                                                |
| `terminal_notify`    | `replen.terminal.notify`    | owner or observer | registers bounded one-shot notification subscription           | `terminal.not_found`, `terminal.terminated`, `terminal.invalid_argument`, `terminal.invalid_state`, `terminal.no_active_run`                                                 | id required; optional run_id targets a known run or running program terminal; idle Python refuses `terminal.no_active_run`; one-shot read-only; payload carries status/exit code/cursor only; delivery at safe model boundary; journaled |
| `terminal_interrupt` | `replen.terminal.interrupt` | owner             | active run -> `cancelled`; terminal to `idle` where applicable | `terminal.not_found`, `terminal.terminated`, `terminal.invalid_state`, `terminal.read_only`, `terminal.forbidden`                                                            | id required; no queue; idempotent only by original host call id; journaled                                                                                                                                                               |
| `terminal_terminate` | `replen.terminal.terminate` | owner             | terminal -> `terminated`; active run -> `killed`               | `terminal.not_found`, `terminal.terminated`, `terminal.invalid_state`, `terminal.read_only`, `terminal.forbidden`                                                            | id required; tombstones id/reason/time/transcript ref; journaled                                                                                                                                                                         |
| `terminal_list`      | `replen.terminal.list`      | owner or observer | none                                                           | `terminal.invalid_argument`                                                                                                                                                  | lists caller's own and readable observer terminals with owner/read-only flags; bounded pagination                                                                                                                                        |
| `terminal_status`    | `replen.terminal.status`    | owner or observer | none                                                           | `terminal.not_found`, `terminal.terminated`, `terminal.invalid_argument`                                                                                                     | id required; returns state, runs, cursor, unread, purpose and ownership projection                                                                                                                                                       |
| `terminal_update`    | `replen.terminal.update`    | owner             | updates bounded purpose metadata only                          | `terminal.not_found`, `terminal.terminated`, `terminal.invalid_argument`, `terminal.read_only`, `terminal.forbidden`                                                         | id required; owner only; visible in status/snapshot/journal                                                                                                                                                                              |

Error codes are a closed taxonomy: `terminal.invalid_id`, `terminal.id_exists`,
`terminal.terminated`, `terminal.not_found`, `terminal.busy`,
`terminal.invalid_state`, `terminal.limit_reached`, `terminal.read_only`,
`terminal.forbidden`, `terminal.invalid_argument`, `terminal.unavailable`,
`replen.policy.shell_forbidden`. Generic protocol authorization refusals may
also return `permission.denied`, but terminal-specific tools must use this
taxonomy with actionable messages and recovery hints.

Domain REPL-Tools migrate to the same canonical pattern without compatibility
aliases: `replen.git.*` (repo_info, status, log, diff, show, branch_list,
worktree_list, stage, commit, branch_create, branch_delete, merge,
worktree_create, worktree_remove), `replen.knowledge.*` (status, search,
resolve_many, node, outline, refresh), `replen.todo.*` (list_items, show_item,
add_item, update_item, start_item, block_item, unblock_item, complete_item,
cancel_item), `replen.workspace.*` (info, validate, list_projects,
show_project, resolve_path, init, add_project, update_project, remove_project)
and `replen.fs.*` (list, read, write, edit, delete, move, stat mapped to the
existing broker capabilities). They keep their existing safe return shapes,
owner-scoped authorization, permission broker checks and typed errors; T-05
owns their parity evidence.

## Batch ordering and idempotency

Within one Chat Session, terminal mutations are processed in the order emitted
in one model output, including create+run and multiple creates+runs in the same
output. Reads may overlap with mutations. Each refusal is atomic: no partial
terminal, run or journal side effect is left behind. There is no hidden run
queue; a busy terminal refuses a second run with `terminal.busy`.

Host tool call ids are the idempotency key. Retrying the same host call returns
the original recorded result without repeating creation/run/termination. Models
do not supply a request_id. Unknown ids fail loudly; no call creates a terminal
implicitly. `main` is created exactly once when a Chat Session is created, before
the first turn.

## Cursors, output bounds and compaction snapshots

A cursor is an opaque printable token of 1..128 characters, monotonic within a
terminal. Every run/read/wait/notification result names the cursor of the last
delivered event. Reconnect and snapshot+delta reconstruction resume strictly
after the supplied cursor with no lost or duplicated bytes.

Model-visible output is bounded: stdout/text at most 16 KiB, last expression at
most 4 KiB, exception text at most 2 KiB, and the combined tool text payload at
most 32 KiB. Truncation sets `truncated: true` and leaves full output as a
daemon-side artifact referenced by digest/metadata. Terminal text never contains
ANSI control sequences when projected into model context; semantic cells (diff,
table, markdown) are UI metadata and are never injected as model text.

A snapshot is generated by the host from the durable registry, never from a
summarizer guess. It carries schema, chat session, caller scope, generated time
and a bounded ordered terminal list with state, runs/cursor/unread and program
argv metadata when relevant. T-09 snapshots additionally carry optional
`sequence`, `compacting`, bounded `tombstones`, caller `subscriptions`,
`pending_notifications` and a `budget` (`max_chars`, `used_chars`,
`truncated`) so compaction snapshots stay within a compact token budget. On
daemon restart any previously live terminal is `interrupted` with its run marked
`killed`; it is never reported `running` or `idle`. Observer snapshots omit
mutation-only metadata and always set `read_only: true`.

## Waits, notifications and subscriptions

`terminal_wait` is synchronous and host/LLM-boundary safe: `timeout_ms` is
0..600000 with default 30000. Deadlines return `met: false`, `timed_out: true`
and the current state/run/cursor as a normal result, not an error. Python code
calls `replen.terminal.wait`; waits block on the host condition and cancel on
`cancel_turn`, and self-wait on the caller's own active terminal/run is refused
with `terminal.invalid_state`. `terminal_notify` is a bounded one-shot
read-only subscription: it targets a known `run_id`, a running program
terminal, or a running Python terminal's active run; an idle Python terminal
refuses with `terminal.no_active_run`. A run that yields `running`
auto-subscribes the calling Chat Session unless opted out. The daemon queues
notifications durably and delivers them only at a safe model boundary;
payloads carry event id, terminal id, run id, status, exit code, cursor, origin
and untrusted flag, never full output. Pending sets are bounded and coalesce
storms with a counter; pending events and subscriptions survive compaction and
reload; observers receive read-only untrusted events. See
[security/terminal-notifications.md](security/terminal-notifications.md).

## Journal and replay

The action journal is append-only and authoritative. Each record is a closed
`replen.terminal-journal.v1` object validated against
`fixtures/repl-terminals/journal.schema.json` and stores schema, sequence,
timestamp, chat session, actor, canonical tool name (or JSON tool twin),
terminal/run ids, redacted args digest/payload, result/output digest,
generation, replay metadata, kind (`intent`/`outcome`/`artifact`), layer (1-4),
span id, causal `parent_seq`, policy decision and secret references. Every
action writes intent before execution and outcome after; child in-Python
`replen.*` calls link to their parent span; artifacts carry content hashes.
Original records are immutable; redaction happens before persistence and secret
values are never stored. On reload, in-flight intents become `interrupted` or
`unknown` recovery outcomes and are never auto-executed.

Replay modes are closed: `exact_recorded` reconstructs review output, errors,
transcript, diff summaries and artifact hashes from stored results without
re-running tools or mutating the original chat; `fork_replay` copies a chat
into new chat/terminal ids and replays against fixed recorded responses; and
`live_reexecution` restores the initial workspace snapshot in an isolated
fresh workspace, runs recorded top-level calls in fresh terminals and records a
structured divergence report referencing source action ids. Review never
mutates the original chat/terminal/workspace. If the recorded generation/hash
is missing, replay fails explicitly (for example `journal.missing_generation`)
instead of substituting the current implementation; changed generations are
reported as `generation_mismatch`. Live divergence records the first differing
action/output and is never silently retried. See
[security/journal-replay.md](security/journal-replay.md).

The canonical Python API reference is generated from the registry schema at
`components/base/docs/repl-terminal-api.md`; prompt text is generated from the
same table by `replen_runtime.replen_api.prompt_text` and contains only
canonical `replen.<module>.<tool>` names.
T-05 migration details and explicit contract changes are recorded in
`components/base/docs/repl-terminal-migration.md`.

## Migration from REPL cells and rrepl

The legacy `rrepl` tool, cell-card agent UI and `tools.*` namespace are
removed. Calls to `rrepl` return typed `tool.removed` (with a
`terminal_run`/`replen.terminal.run` hint); calls to `tools.*` return a
typed `tool.removed` refusal naming `replen.<module>.<tool>`. Old saved sessions with
cell transcript blocks are projected by the daemon terminal projection into the
continuous terminal transcript; Web/TUI/GUI skip legacy cell blocks whenever
terminal projection exists. Archived snapshots without terminal projection render
legacy fixture metadata read-only and are not an active entry point. Replace old
rerun flows with a new `terminal_run`, or use replay Review/Fork from here;
semantic cells carry diff/table/markdown display metadata and never enter model
context. Removal search and allowlist evidence is in
/tmp/opencode/evidence/T-14/.

## Terminal views and reconnection

The daemon snapshot projects per-terminal summaries, a closed
`replen.terminal-snapshot.v1` envelope and ordered
`replen.terminal-delta.v1` events; reconnect applies deltas by cursor/seq to
rebuild an identical transcript. TUI, Web and GUI render one continuous
transcript per terminal with subtle run boundaries, semantic diff/table/markdown
cells attached to runs, unknown-event text fallback, unread/state/purpose and
observer read-only badges; observers have no input/run/terminate controls and
observer actions return `terminal.read_only`. Terminal summaries carry
`tools_executed`: the bounded, deduplicated canonical REPL-Tool names executed
in that terminal (for example `replen.fs.edit`, `replen.knowledge.refresh`,
`replen.terminal.start`), so Web, TUI and GUI display the multi-terminal
switcher and each terminal's executed REPL-Tools. Direct bash/shell execution is
not an activated REPL-Tool; processes run only through direct-argv
`replen.terminal.start`. Markdown/HTML/links/images and ANSI/control text are
sanitized and capped before rendering. See
[security/terminal-ui.md](security/terminal-ui.md).

## Implicit ergonomics and explicit non-implicit rules

See [repl-terminal-implicit.md](repl-terminal-implicit.md) for the complete
implicit defaults contract (pre-bound root, default `main`, automatic result
capture, workspace/repository defaults, one-call edit with diff event and
derived refresh, host-call idempotency, auto-subscription, compaction restore,
purpose fallback and actionable shell refusals) and the explicit rules (unknown
ids never auto-created, no auto-restart/retry/test-run, irreversible actions
explicit, explicit arguments override defaults).

## Forbidden-shell policy and program-terminal decision

Python terminals cannot create processes: seccomp denies `fork`, `vfork`,
process-creating `clone`/`clone3`, `execve` and `execveat`; shell binaries and
workspace/network mounts are absent; only the runtime, private scratch and
scoped daemon RPC socket are available. CPython audit hooks and pre-execution AST
policy deny common process/shell calls with typed
`replen.policy.shell_forbidden` and an actionable hint before partial code
runs. Seccomp is authoritative; unavailable required sandbox primitives refuse
terminal creation (`terminal.unavailable`), never fall back unconfined. The
internal security review and residual risks are in
[security/terminal-sandbox.md](security/terminal-sandbox.md).

**Program-terminal decision (E-01.4): accepted as a separate terminal kind.**
Program terminals use explicit `argv` only, a workspace-relative virtual
`cwd`, allowlisted `env` and optional initial `stdin`; they reject shell
interpreters/scripts (including `sh`, `bash`, `dash`, `zsh`, `fish`,
`rbash`, PowerShell, cmd, busybox shell applets, nested multicall names,
shell symlinks and shell-shebang scripts) with
`replen.policy.shell_forbidden` before any process starts. There is no
command string, shell parsing, globbing, redirection or interactive stdin. The
harness never constructs or offers a shell command string; child build tools
may internally invoke a shell (documented caveat). Each program runs in its
own process group with whole-tree cleanup, bounded stdout/stderr, exit status,
duration, cursor and sha256 output artifacts. Restart cleanup marks live
terminals `interrupted`, never `idle`. Approved command profiles and the
security review are in [security/program-terminal.md](security/program-terminal.md).
`terminal_start` and `replen.terminal.start` implement this kind; Python
`terminal_run` accepts only Python source. Impact: T-10 includes program-exit
notifications; T-32..T-35 UI shows argv, exit status and process state without
exposing a shell input.

## Secret redaction policy

Secrets never appear in model-visible output, journal args/results, snapshots,
events, UI state, audit/telemetry logs or error hints. At capture/upsert time,
redact known token shapes (`sk-`, `ghp`/GitHub tokens, `pair`, `atm_`, Bearer
headers and configured provider secrets) and mark the record redacted. Never
capture process environment secrets or credential files; redact before digesting
persistable payloads while retaining stable digests for replay. State, journal and
credential files are mode 0600 within 0700 state directories. Tests use synthetic
canary secrets and assert absence across tool, journal, snapshot, event and UI
projection paths.

## Canonical examples

Validated example files are in `fixtures/repl-terminals/examples/`:

- **create+run in one output**: two JSON calls in one model output
  (`terminal_create` id `main` then `terminal_run`) execute in order and produce
  one idle->running->idle terminal with one `ok` run. See `create-run-batch.json`.
- **multiple creates**: one output containing `terminal_create` for `main`,
  `helper` and `worker` registers all three in emitted order before their runs.
  See `multiple-creates.json`.
- **observer reads**: another Chat Session calls `terminal_read`/`terminal_status`
  and receives a `read_only: true` projection; mutation attempts are refused
  with `terminal.read_only`. See `observer-snapshot.json`.
- **compaction snapshot**: host-generated snapshot lists terminals, states,
  cursor, unread and owner scope with schema
  `replen.terminal-snapshot.v1`. See `compaction-snapshot.json`.
- **replay fork**: journal records use `fork_replay`/`exact_recorded` modes with
  new fork chat/terminal ids and immutable original history. See
  `replay-fork-journal.json`.

## Test and command map (E-01.3)

The exact executable command map is also encoded in
`fixtures/repl-terminals/commands.json` and checked by the contract script.
Every row below names an existing path; discovery exits 0 or the row is a
blocker.

| Evidence category          | Path                                                                     | Command                                                                                          | Discovery                                                        |
| -------------------------- | ------------------------------------------------------------------------ | ------------------------------------------------------------------------------------------------ | ---------------------------------------------------------------- |
| Contract schemas/examples  | `fixtures/repl-terminals/`, `scripts/ci/check_repl_terminal_contract.py` | `python3 scripts/ci/check_repl_terminal_contract.py`                                             | `python3 scripts/ci/check_repl_terminal_contract.py --help`      |
| Contract self-test         | `scripts/ci/check_repl_terminal_contract_test.py`                        | `python3 scripts/ci/check_repl_terminal_contract_test.py`                                        | `python3 scripts/ci/check_repl_terminal_contract_test.py --help` |
| Unit/contract Rust         | `components/base/crates/replen-proto/tests/compat.rs`                    | `cd components/base && cargo test --locked --offline -p replen-proto --test compat`              | `cargo test --help`                                              |
| Terminal registry identity | `components/base/crates/replen-session/tests/terminal_registry.rs`       | `cd components/base && cargo test --locked --offline -p replen-session --test terminal_registry` | `cargo test --help`                                              |
| Python REPL-Tool           | `repl-tools/git/tests/test_contract.py`                                  | `cd repl-tools/git && python3 -m unittest discover -s tests -p 'test_*.py'`                      | `python3 -m unittest --help`                                     |
| MCP/daemon protocol        | `components/daemon/crates/replen-cli/tests/cli.rs`                       | `cd components/daemon && cargo test --locked --offline -p replen-cli --test cli`                 | `cargo test --help`                                              |
| TUI golden/state           | `components/tui/crates/replen-tui/src/render.rs`                         | `cd components/tui && cargo test --locked --offline -p replen-tui --lib`                         | `cargo test --help`                                              |
| Web e2e/Playwright         | `components/daemon/tests/web/run.mjs`                                    | `node components/daemon/tests/web/run.mjs`                                                       | `node --check components/daemon/tests/web/run.mjs`               |
| E2E terminal orchestration | `scripts/e2e/terminal_e2e.sh`                                            | `bash scripts/e2e/terminal_e2e.sh /tmp/opencode/evidence/T-23/run`                               | `bash -n scripts/e2e/terminal_e2e.sh`                            |
| Hot-reload doc check       | `scripts/ci/check_hot_reload_docs.py`                                    | `python3 scripts/ci/check_hot_reload_docs.py`                                                    | `python3 scripts/ci/check_hot_reload_docs.py --help`             |
| Prompt/tool snapshot       | `scripts/ci/check_terminal_prompt_snapshot.py`                           | `python3 scripts/ci/check_terminal_prompt_snapshot.py`                                           | `python3 scripts/ci/check_terminal_prompt_snapshot.py --help`    |
| GUI kittest                | `components/gui/crates/replen-gui/src/lib.rs`                            | `cd components/gui && cargo test --locked --offline -p replen-gui --lib`                         | `cargo test --help`                                              |
| Gate                       | `scripts/ci/gates.sh`                                                    | `bash scripts/ci/gates.sh`                                                                       | `bash -n scripts/ci/gates.sh`                                    |
| Profile                    | `scripts/perf/scale_bench.py`                                            | `python3 scripts/perf/scale_bench.py`                                                            | `python3 scripts/perf/scale_bench.py --help`                     |
| Benchmark                  | `scripts/bench/public_bench.py`                                          | `python3 scripts/bench/public_bench.py`                                                          | `python3 scripts/bench/public_bench.py --help`                   |
| Docs link check            | `scripts/ci/check_docs_links.py`                                         | `python3 scripts/ci/check_docs_links.py`                                                         | `python3 scripts/ci/check_docs_links.py`                         |

Later items add their focused tests under these same crate/test paths or new
files named in the item; discovery evidence is recorded under
`/tmp/opencode/evidence/T-01/` (or the plan artifacts directory).
