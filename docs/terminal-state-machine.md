# Terminal state machine, batches and idempotency (T-06)

Date: 2026-12-25. Status: implemented and verified by T-06.

The closed state tables live in
`python/automata_runtime/terminal_state.py` and are exercised against every
state pair by `python/tests/test_terminal_state_machine.py`.

## Terminal states

| State         | Allowed targets                                          |
| ------------- | -------------------------------------------------------- |
| `idle`        | `running`, `terminated`, `interrupted`                   |
| `running`     | `idle`, `exited`, `interrupted`, `terminated`            |
| `exited`      | `running` (program restart), `terminated`, `interrupted` |
| `interrupted` | `idle`, `terminated`                                     |
| `terminated`  | none                                                     |

## Run states

A run starts `running` and ends in exactly one of `ok`, `error`,
`cancelled` or `killed`. Terminal and run state refusals use the T-01 closed
error taxonomy: `terminal.invalid_state`, `terminal.busy`,
`terminal.terminated`, `terminal.not_found`, `terminal.invalid_id`,
`terminal.id_exists`, `terminal.invalid_argument`, `terminal.read_only`,
`terminal.forbidden`, `terminal.unavailable` and
`automata.policy.shell_forbidden`.

## One active run and termination

A Python terminal has at most one active run. A nested or concurrent run while
`running` is refused with `terminal.busy`; no hidden queue exists.
`terminal_interrupt` cancels the active run (`cancelled`) and returns the
terminal to `idle`; `terminal_terminate` during a run marks the run `killed`,
retires the terminal into a tombstone and preserves the transcript under the
tombstone's `transcript_ref`. Timeout returns a normal run result with state
`cancelled`, `exception: null`, `exit_status: null` and
`semantic_events: ["timeout"]`; it is never a tool error code. Wait timeout
returns `timed_out: true` as a normal result.

## Ordered batches and host-call idempotency

`TerminalHost.process_batch(chat_session_id, calls)` processes one model
output's terminal calls in emitted order under a per-Chat-Session batch lock.
Create+run and multiple creates+runs execute in listed order; reads do not take
the batch lock and may overlap. Each call is atomic: a refusal reports its own
error slot and never leaves a partial terminal, run or transcript event behind.

`TerminalHost.call_json_tool(..., host_call_id=...)` uses the host tool call
id as the only idempotency key (models never pass a request_id). Retrying the
same chat and host call id returns the recorded result or refusal without
repeating creation, execution or termination.

## Cursors, bounds and artifacts

Cursors are opaque `c0`, `c0:<seq>` or partial `c0:<seq>:<offset>` tokens.
Paging `terminal_read` with a small `limit` returns a partial-event cursor so
successive reads concatenate with no lost or duplicated bytes. Model-visible
stdout is capped at 16 KiB, last expression at 4 KiB and exception text at
2 KiB; when stdout is clipped the run sets `truncated: true` and carries a
daemon-side artifact entry `{sha256, bytes, name}` retrievable through
`TerminalHost.artifact(sha256)`.

## JSON/MCP schema snapshot

`docs/terminal-tools.schema.json` records the flat snake-case JSON terminal
tool names, their canonical `automata.terminal.*` targets and parameter
metadata. `test_json_schema_snapshot_matches_registry` fails if the snapshot
drifts from `automata_api_spec.py`; the full MCP protocol suite remains T-22.
