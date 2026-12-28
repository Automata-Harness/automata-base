# Canonical REPL-Tool migration (T-05)

Date: 2026-12-25. Status: implemented and verified by T-05.

The pre-bound `automata` package now exposes the migrated domain modules
through daemon-side host dispatch: `automata.fs`, `automata.git`,
`automata.knowledge`, `automata.todo`, `automata.workspace` and the new
`automata.terminal` module. Generated stubs in `python/automata/` are thin:
they validate the caller through `automata_runtime.automata_api.invoke` and send
one canonical method to `automata_runtime.terminal_host.TerminalHost` over the
in-process transport or the scoped Unix socket in
`automata_runtime.terminal_rpc`. The host owns caller identity, authorization,
terminal identity/state, journaling and domain-worker execution.

## Module and tool registry

The source of truth is `python/automata_runtime/automata_api_spec.py`. Each
canonical name appears once in the registry, once in the generated reference
`docs/repl-terminal-api.md`, once in `automata_api.prompt_text()`, and once
in the matching generated stub `__all__`.

| Module               | Tools                                                                                                                                                |
| -------------------- | ---------------------------------------------------------------------------------------------------------------------------------------------------- |
| `automata.fs`        | list, read, write, edit, delete, move, stat                                                                                                          |
| `automata.git`       | repo_info, status, log, diff, show, branch_list, worktree_list, stage, commit, branch_create, branch_delete, merge, worktree_create, worktree_remove |
| `automata.knowledge` | status, search, resolve_many, node, outline, refresh                                                                                                 |
| `automata.todo`      | list_items, show_item, add_item, update_item, start_item, block_item, unblock_item, complete_item, cancel_item                                       |
| `automata.workspace` | info, validate, list_projects, show_project, resolve_path, init, add_project, update_project, remove_project                                         |
| `automata.terminal`  | create, start, run, read, wait, notify, status, list, interrupt, terminate, update                                                                   |

The JSON terminal tool twins are flat snake-case names (`terminal_create`,
`terminal_run`, ...). `TerminalHost.call_json_tool` translates them to the
same canonical dispatcher, so state transitions, closed error codes and journal
action names match the Python calls; only the journal `origin` field records
`json` versus `automata`.

## Domain contract parity and explicit changes

The bundled packages in `extensions/repl-tools/` remain the implementation of
`git`, `knowledge`, `todo` and `workspace`. The host invokes them through the
existing isolated package worker with the same declared filesystem, network and
subprocess scope, so results, bounds and validation errors are unchanged. T-05
contract tests run the same workflow through the legacy `tools.*` binding and
the canonical `automata.*` host and compare normalized results and error
messages for every documented tool.

Explicit changes recorded by T-05:

- **Canonical names**: package prompts in the bundled and source REPL-Tool
  manifests now use `automata.<module>` and canonical examples. Legacy
  `tools.*` code paths stay until T-14 removes them.
- **Spec signatures corrected**: T-04's registry schema had placeholder
  parameter names for several domain tools. T-05 aligned every domain signature
  and default with the implemented tool function, including keyword-only
  optional update fields using the shared `UNSET` sentinel. Generated stubs
  omit `UNSET` fields instead of sending a non-JSON sentinel.
- **Error wrapping**: the legacy binding raised `ReplToolError`; the canonical
  host raises `AutomataToolError` with code `tool.failed` and the same detail
  message. Terminal tools use the closed `terminal.*` taxonomy from T-01.
- **fs mapping**: there was no legacy fs REPL-Tool package. `automata.fs`
  implements the workspace-confined operations corresponding to the broker
  capabilities: `list` returns the sorted entry objects, `read` returns the
  bounded text slice, `delete` maps to `fs.remove`, `move` is a host
  containment-checked rename/move, and `write`/`edit` report sha256 hashes.
  Path escapes return `path.outside_workspace`; invalid, missing and failed
  operations use `path.invalid`, `path.not_found` and `tool.failed`. The
  host accepts an authorization hook so the daemon permission broker can be
  attached without changing the Python wrappers.
- **Terminal host scope**: T-05 implements create/run/read/wait/notify/status/
  list/interrupt/terminate/update with sibling isolated namespaces, transcript
  archive on termination, registry snapshots and journal records. Program
  terminal direct-argv execution (`automata.terminal.start`) returns
  `terminal.unavailable` until T-07 implements the runner; ordered batches,
  idempotency and the full run state machine are T-06.

T-06 extends the host with the closed terminal/run state machine, ordered
batches, host-call idempotency, timeout handling, cursor paging and output
artifacts; see `docs/terminal-state-machine.md` and
`docs/terminal-tools.schema.json`.

T-07 implements the program terminal kind (`automata.terminal.start` / JSON
`terminal_start`) with direct argv, workspace-relative cwd, allowlisted env,
optional initial stdin, shell/symlink/applet/shebang refusal and process-group
cleanup. Security review notes are in `docs/security/program-terminal.md` in
the umbrella docs tree; the policy is in
`python/automata_runtime/program_policy.py`.

T-08 adds cross-Chat-Session read-only visibility, workspace scope, observer
notification registration and secret redaction at the tool boundary, journal,
snapshot, error and artifact layers; see the umbrella security review at
\`docs/security/terminal-acl.md\`.

T-09 persists the terminal registry/transcripts/subscriptions/notifications in
`state_dir/terminal-registry.json`, marks live terminals interrupted on reload,
adds registry deltas, compaction-window snapshots and exactly-once pending
notification delivery; see `docs/terminal-snapshots.md` and
`docs/golden/terminal-snapshots/`.

T-10 adds wait `met`/`timed_out`/cancel semantics, self-wait refusal,
one-shot run/terminal notify subscriptions, auto-subscribe on yielding runs,
durable safe-boundary notification delivery with bounded coalescing and
untrusted observer payloads; see the umbrella security review at
`docs/security/terminal-notifications.md`.

T-11 adds the closed append-only journal schema with intent/outcome pairs,
layered causal spans, artifact hashes, secret references, crash recovery of
pending intents, exact recorded review, fixed-response forked replay and
snapshot-based live re-execution with divergence reports; see the umbrella
security review at docs/security/journal-replay.md. The golden terminal
snapshots were intentionally regenerated because sequence now counts the
append-only journal records (intent + outcome + artifact).

T-12 adds implicit ergonomics: default main/workspace/repo resolution,
automatic last-expression/stdout/exception capture, atomic fs.edit with
formatter/lint/diff semantic event, automatic derived knowledge refresh after
mutations, compaction tool-catalog restoration, purpose fallback labels and
actionable shell-refusal hints; the full implicit/explicit contract is in
docs/repl-terminal-implicit.md.
