# Terminal ACL and content visibility security review (T-08)

Date: 2026-12-25. Status: implemented and verified by T-08.

## Ownership and workspace scope

The owning Chat Session is the security principal. Caller identity is bound by
the host/RPC boundary and never passed as an argument. Ownership is derived from
the terminal record's `chat_session_id`; another Chat Session is an observer
only when it has visibility under the same workspace scope. A Chat Session in a
different workspace is refused with `permission.denied` and its
`terminal_list` projection omits terminals outside its workspace.

| Tool class                                                                                      | Owner                         | Same-workspace observer                                  | Other-workspace caller                  | Terminated target                                                              |
| ----------------------------------------------------------------------------------------------- | ----------------------------- | -------------------------------------------------------- | --------------------------------------- | ------------------------------------------------------------------------------ |
| `terminal_list`                                                                                 | own live terminals            | own plus readable observer terminals (`read_only: true`) | own workspace only                      | terminated entries omitted                                                     |
| `terminal_status`, `terminal_read`, `terminal_wait`                                             | allowed                       | allowed, read-only projection                            | `permission.denied`                     | `terminal.terminated` (same workspace) / `permission.denied` (other workspace) |
| `terminal_notify`                                                                               | allowed                       | allowed, read-only subscription                          | `permission.denied`                     | `terminal.terminated` (same workspace) / `permission.denied` (other workspace) |
| `terminal_run`, `terminal_start`, `terminal_interrupt`, `terminal_terminate`, `terminal_update` | allowed subject to state/kind | `permission.denied` before side effects                  | `permission.denied` before side effects | `terminal.terminated` for owner; `permission.denied` for observer              |
| `terminal_create`                                                                               | creates in caller's own chat  | creates in observer's own chat, never owner chat         | creates in caller's own workspace       | reusing a retired id is `terminal.terminated`                                  |

T-08 clarifies that observer notification registration is read-only
(`terminal_notify` access includes `observer_read_only` in
`fixtures/repl-terminals/tools.json`); the subscription carries status and
cursor only and never exposes owner code state. All refusals are typed and
recorded in the action journal as policy refusals.

## Reading semantics

Observer reads return stored/streaming transcript text, state, cursor, unread
count, ownership projection and read-only notifications only. There is no remote
evaluation, live namespace/variable inspection, object `repr` on demand or
ability to invoke anything in the owner kernel. Python terminal output streams
into the running event with redacted text and cursor continuity; completed
runs keep their bounded output and daemon-side artifacts.

## Secret redaction

`components/base/python/replen_runtime/redaction.py` redacts configured
secret values and known token shapes (`sk-`, GitHub tokens, `atm_`, `pair_`,
Bearer headers) before storage and before digesting persistable payloads.
Redaction applies at the tool boundary, streaming events, run results, program
argv/metadata, transcript archive, snapshots, journal arguments/details, error
messages, notifications and artifacts. Observer and owner views both follow the
redaction policy; secret values never appear in model-visible output or stored
terminal state. A record that needed redaction carries a `redacted: true`
marker on its event/journal entry where the schema permits free-form payload or
journal detail.

## Reviewer sign-off

Internal security review sign-off: opencode, 2026-12-25. Evidence is archived
under `/tmp/opencode/evidence/T-08/`; tests cover the exhaustive tool/actor
matrix, observer streaming/wait/notification behavior, live-object isolation,
redaction across read/snapshot/journal/errors/artifacts and journaled refusals.

## Residual risks

- Workspace scope is a host-level mapping; the production daemon must populate
  it from authenticated Chat Session workspace binding.
- Secret redaction uses configured values plus known token shapes; unknown
  arbitrary secret formats rely on the owner/observer policy and future broker
  integration. Durable journal/notification delivery are T-11/T-10.
