# Client protocol

Status: **implemented.** `F0.6` designed it, wrote it and owns it. The protocol
lives in `crates/replen-proto`; the daemon serves it from
`crates/replen-daemon/src/serve.rs` behind `replend serve`. This document describes
what the code does. If the two disagree, the code is the bug and this file is
the contract - the tests in both crates are named after the rules below.

What this is: the one protocol between the daemon and its clients, so a client
author can see the surface and so a change to it is a change to a document.

What it is not: an implementation guide, a stability promise beyond the version
number, or a second protocol. There is exactly one; a second one is forbidden by
the repo profile. `replen_proto::client::Client` is the reference client.

## Which binary owns the socket

**`replend` does.** It is the only program that binds, modes and accepts on the
workspace socket, and the rules below are its. `replen serve` is a front door, not a
second daemon: the verb resolves the daemon program the way the terminal client
does (`replen_client::launch::daemon_program`, which honours `REPLEN_DAEMON`) and
**execs** `replend serve` with its own `--root` and `--socket`, so there is one
process, one socket and one exit code. A daemon started by `replen serve` keeps the
terminal's session: `Ctrl-C` is how the person who started it stops it. Only a
daemon started by a client (`replen-tui`, through `replen_client::launch::spawn`)
carries `REPLEN_DAEMON_DETACH` and calls `setsid`.

`replen serve --protocol jsonrpc --socket <path>` is the entry point `SPEC.md`
section 9 documents for another harness, so the verb accepts `--protocol`. It
checks the value against the one protocol this build speaks and forwards
nothing about it: `replend serve` has no `--protocol` option, and the daemon it
execs speaks `jsonrpc` and only `jsonrpc`. Any other value is a usage error
(exit 2) that names the value and `jsonrpc`, never a silent fallback.

`replen-tui` is a client of the same socket, and it starts the daemon when nothing
is listening. Nothing else may bind it.

## Transport and framing

- A Unix domain socket per workspace, path from config, default
  `<workspace.state_dir>/run/replen.sock`. `state_dir` is the key `SPEC.md` section
  3 puts derived state under, so the socket is a configured path rather than a
  constant; `replend serve --socket <path>` overrides it. The built-in default for
  `state_dir` is installation-wide, so a machine hosting several workspaces sets
  it per workspace or passes `--socket`. One `replend` process may host several
  workspace hubs; the initial workspace keeps the requested socket, additional
  workspaces use derived sockets under the machine state directory. The embedded
  HTTP surface aggregates their sessions. Loopback only; no TCP listener in v1.
  The daemon refuses to bind over an existing file rather than unlinking it,
  because unlinking a live socket steals its clients.
- **The socket is `0600` inside a `0700` run directory.** `bind` gives a socket
  the process umask, which is `0755` under the usual `0022`; the daemon sets the
  mode itself, so the answer does not depend on the operator's umask. The
  directory is tightened first and the socket second, so the socket is never
  reachable by another user even for the instant between the two calls. A
  directory that already exists is tightened; a world-writable one (`/tmp`) is
  refused by name rather than re-moded, and a symbolic link where the directory
  belongs is refused too, because `chmod` follows links.
- JSON-RPC 2.0, one JSON object per line, `\n` terminated, UTF-8. No
  `Content-Length`: a shell client and a terminal client both read a line
  without a parser dependency.
- **A frame never contains a literal newline.** The writer refuses a frame that
  does, so a JSON string with a newline in it travels escaped (`\n`, two bytes)
  and arrives intact.
- A frame is bounded (default 1 MiB). The read is capped before the allocation
  grows: a peer that never sends a newline costs one frame and then a refusal.
- A malformed line is answered with a refusal and does not close the socket. A
  line over the limit is a refusal **and** closes it, because the rest of the
  oversized line is still unread and every later frame would be a fragment.
- Requests carry an `id` (a number or a string, echoed untouched). Responses
  carry the same `id` and exactly one of `result` or `error`. Notifications
  carry no `id`. Positional `params` are refused: a protocol with named
  parameters can grow a field, a protocol with positional ones cannot.
- The envelope accepts six members - `jsonrpc`, `id`, `method`, `params`,
  `result`, `error` - and refuses any other by name.

## Handshake

The first request on a connection is `hello`. Any other method before it is
refused with `protocol.handshake_required`.

```json
{
  "jsonrpc": "2.0",
  "id": 1,
  "method": "hello",
  "params": {
    "protocol": "1.1",
    "client": { "name": "replen-tui", "version": "0.1.0" },
    "features": ["event.cursor", "event.filter", "session.multiplex"]
  }
}
```

The answer is `welcome`:

```json
{
  "jsonrpc": "2.0",
  "id": 1,
  "result": {
    "protocol": "1.1",
    "server": { "name": "replend", "version": "0.1.0" },
    "features": ["event.cursor", "event.filter", "session.multiplex"]
  }
}
```

- **A version other than this build's is refused, naming both versions, in
  both directions**, and the connection is closed: a client that decodes these
  bytes under rules the daemon does not share will fail later, somewhere that
  says nothing about the version. The handshake is lockstep: the rule is
  `replen_core::Version::check_peer`, which accepts the same major and the same
  minor and refuses a minor on either side. `replen_core::Version::check` (which
  accepts an older minor) is the rule for reading data, not for a peer that
  writes back. The check runs before `params` is decoded, so a hello from
  another minor is `protocol.version_mismatch` even when it also carries a
  member this build does not know; a second strict decode would have reported
  `protocol.unknown_field` and named the member instead of the version. The
  client applies the same rule to the `welcome` it reads, before decoding the
  rest of the result.
- **Features are negotiated, not assumed.** The effective set is the
  intersection of what the client understands and what the daemon implements. A
  flag a newer peer invented is ignored, because that is the only way a flag can
  ever be added. A daemon never advertises a flag it does not implement.

## Methods

Every method takes a named `params` object and returns a result object. An
unknown member of either is refused with `protocol.unknown_field`, naming the
field and whether it was in the envelope or in `params`.

| Method                    | Params                                                                                | Result                                                                                                                                                                                                                                                                                                              |
| ------------------------- | ------------------------------------------------------------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `hello`                   | `protocol`, `client`, `features`                                                      | `protocol`, `server`, `features`                                                                                                                                                                                                                                                                                    |
| `session.create`          | `title?`, `agent?`                                                                    | `session`                                                                                                                                                                                                                                                                                                           |
| `session.ensure`          | none                                                                                  | `session`, `title?`, `last_seq`                                                                                                                                                                                                                                                                                     |
| `session.prompt`          | `session`, `text`                                                                     | `session`, `run`                                                                                                                                                                                                                                                                                                    |
| `session.repl`            | `session`, `code`, `rerun_of?`                                                        | `session`, `run`                                                                                                                                                                                                                                                                                                    |
| `session.queue`           | `session`, `action`, `text?`, `id?`, `reason?`, `finished?`, `mode?`                  | `session`, `items[]`, `paused?`, `taken?`                                                                                                                                                                                                                                                                           |
| `session.rewind`          | `session`, `action`, `kept_id?`, `hidden?`, `expected_revision?`                      | `session`, `kept_id?`, `hidden`, `rewound_at_ms?`, `revision`                                                                                                                                                                                                                                                       |
| `session.attachment`      | `session`, `action`, `name?`, `data?`, `id?`, `upload_id?`, `offset?`, `expected_id?` | `session`, `items[]`, `attachment?`, `data?`                                                                                                                                                                                                                                                                        |
| `kernel.status`           | `session`                                                                             | `session`, `state`, `pid?`, `error?`, `restarts`, `crashed`, `generation`                                                                                                                                                                                                                                           |
| `session.cancel`          | `session`, `run?`, `job?`                                                             | `cancelled`                                                                                                                                                                                                                                                                                                         |
| `effort`                  | `session`, `level?`                                                                   | `session`, `level?`, `model`, `offered[]`, `note?`                                                                                                                                                                                                                                                                  |
| `session.model`           | `session`, `model?`                                                                   | `session`, `model`, `provider?`, `offered[]`: `id`, `provider`, `context?`, `efforts[]`, `vision`                                                                                                                                                                                                                   |
| `session.agent`           | `session`, `agent?`                                                                   | `session`, `agent`, `label`, `offered[]`: `id`, `label`, `description`                                                                                                                                                                                                                                              |
| `session.goal`            | `session`, `action?`, `objective?`, `tokens?`, `turns?`, `evidence?`                  | `session`, `goal?`: `objective`, `status`, `tokens_used`, `token_budget`, `turns_used`, `turn_budget`, `evidence?`                                                                                                                                                                                                  |
| `session.pause`           | `session`, `paused?`                                                                  | `session`, `paused`                                                                                                                                                                                                                                                                                                 |
| `session.list`            | none                                                                                  | `sessions[]`: `session`, `title?`, `last_seq`                                                                                                                                                                                                                                                                       |
| `session.resume`          | `session`                                                                             | `session`, `title?`, `last_seq`                                                                                                                                                                                                                                                                                     |
| `plan.get`                | `session`                                                                             | `session`, `plan?` (owned by `replen-plan`)                                                                                                                                                                                                                                                                         |
| `board.status`            | none                                                                                  | `running`, `ready`, `held_by_cap`, `weight`, `cap`, `available`, `reason?`, `cores`, `load`, `memory_gib`, `free_memory_gib`, `age_seconds`                                                                                                                                                                         |
| `run.list`                | `session`                                                                             | `runs[]`: `run`, `session`, `state`                                                                                                                                                                                                                                                                                 |
| `run.get`                 | `run`                                                                                 | `run`, `session`, `state`                                                                                                                                                                                                                                                                                           |
| `budget.get`              | `session`                                                                             | `session`, `pool`, `totals`, `models[]`, `agents[]`, `turns[]`, `turns_total`, `turns_dropped`, `routes[]`, `context?`, `providers[]`, `money?`, `notes[]`                                                                                                                                                          |
| `agent.card`              | `session`, `role?`                                                                    | `role`, `mode`, `description`, `prompt_file`, `prompt_version`, `prompt_hash`, `instructions`, `model?`, `tools[]`, `permissions[]`, `task?`, `brief?`                                                                                                                                                              |
| `workflow.graph`          | `session`                                                                             | `workflow`, `hash`, `sealed`, `layer`, `entry`, `run?`, `nodes[]`, `edges[]`, `total_nodes`, `total_edges`, `cut`                                                                                                                                                                                                   |
| `graph.overview`          | `filters?`, `limit?`                                                                  | the map's `Overview` document                                                                                                                                                                                                                                                                                       |
| `graph.view`              | `cluster`, `filters?`, `limit?`                                                       | the map's `ClusterView` document                                                                                                                                                                                                                                                                                    |
| `graph.node`              | `node`, `filters?`, `path_to?`, `impact?`                                             | the map's `NodeDetail` document, with `dossier`, `path?` and `impact?`                                                                                                                                                                                                                                              |
| `graph.rebuild`           | none                                                                                  | `discovered`, `parsed`, `skipped`, `failed[]`: `file`, `reason`; `symbols`, `edges`, `labels`, `unresolved`, `commit?`                                                                                                                                                                                              |
| `tests`                   | `paths[]`                                                                             | `changed[]`, `direct[]`, `transitive[]`, `unattributed[]`, `unknown[]`, `graph_commit?`, `depth`, `clamped`, `suite`, `cut?`, `warn?`, `claim`                                                                                                                                                                      |
| `symbols`                 | `test`, `depth?`                                                                      | `test`, `reached[]`, `unattributed`, `unknown[]`, `graph_commit?`, `depth`, `claim`                                                                                                                                                                                                                                 |
| `replay`                  | `session`                                                                             | `session`, `events`, `head`, `first`, `second`, `identical`, `divergence?`: `line`, `first`, `second`                                                                                                                                                                                                               |
| `improve`                 | none                                                                                  | `path`, `entries`, `ledger`                                                                                                                                                                                                                                                                                         |
| `finish`                  | `session`, `promote?`                                                                 | `session`, `report_path`, `prompt_path`, `requests`, `commands[]`: `name`, `calls`; `failures[]`: `command`, `code`, `seq`; `verdicts[]`/`disagreements[]`: `label`, `claim`, `check`, `evidence`; `preference?`: `left`, `right`, `chosen`; `proposal?`: `kind`, `name`, `target`, `version?`, `directory`, `body` |
| `vault.report`            | none                                                                                  | `out`, `cards`, `files`, `manifest`, `commit?`                                                                                                                                                                                                                                                                      |
| `plan.edit`               | `item`, `content`                                                                     | `item`, `written`                                                                                                                                                                                                                                                                                                   |
| `config.explain`          | `key`                                                                                 | `key`, `value`, `layer`, `overrides_workspace`, `overrode[]`, `hash?`                                                                                                                                                                                                                                               |
| `config.set`              | `key`, `value`, `layer`, `hash?`                                                      | `key`, `path`, `hash`, `value`, `layer`, `overrides_workspace`, `overrode[]`                                                                                                                                                                                                                                        |
| `config.check`            | none                                                                                  | `origins[]`, `keys`, `valid`, `detail`                                                                                                                                                                                                                                                                              |
| `diagnostics.doctor`      | none                                                                                  | `checks[]`: `check`, `status`, `detail`; `summary`, `failed`                                                                                                                                                                                                                                                        |
| `diagnostics.records`     | none                                                                                  | `rows[]`: `id`, `name`, `status`, `verdict`, `detail`; `summary`, `malformed`, `total`                                                                                                                                                                                                                              |
| `models.explain`          | `role?`, `size?`, `entry?`                                                            | `mode`, `size?`, `chosen`, `report`, `rejected[]`: `name`, `reason`                                                                                                                                                                                                                                                 |
| `credential.list`         | none                                                                                  | `credentials[]`: `provider`, `last_four`, `source`; `file`                                                                                                                                                                                                                                                          |
| `credential.set`          | `provider`, `value`                                                                   | `provider`, `last_four`                                                                                                                                                                                                                                                                                             |
| `credential.remove`       | `provider`                                                                            | `provider`, `removed`, `file`                                                                                                                                                                                                                                                                                       |
| `skills.validate`         | none                                                                                  | `clean`, `text`, `refusals[]`                                                                                                                                                                                                                                                                                       |
| `skills.install`          | `path`                                                                                | `name`, `destination`                                                                                                                                                                                                                                                                                               |
| `skills.remove`           | `name`                                                                                | `name`, `package`, `history_kept`                                                                                                                                                                                                                                                                                   |
| `addons.list`             | none                                                                                  | `addons[]`: `id`, `version`, `kind`, `state`, `order?`, `digest`, `capabilities[]`, `requires[]`                                                                                                                                                                                                                    |
| `addons.install`          | `path`                                                                                | `id`, `version`, `state`, `digest`                                                                                                                                                                                                                                                                                  |
| `addons.remove`           | `id`                                                                                  | `id`, `remaining`                                                                                                                                                                                                                                                                                                   |
| `addons.doctor`           | none                                                                                  | `findings[]`: `id`, `status`, `detail`, `version`, `state`, `digest`; `failed`                                                                                                                                                                                                                                      |
| `permissions.explain`     | `action`, `resource`                                                                  | `decision`, `rule?`, `scope?`, `action`, `resource`, `refusal?`, `authority?`                                                                                                                                                                                                                                       |
| `workspace.trust.request` | `answers[]?`                                                                          | `workspace`, `delta[]`, `refused[]?`, `restricted` (`workflows`, `skills`, `prompts`, `servers`), `pending`, `expired`, `timeout_ms`, `expires_in_ms?`                                                                                                                                                              |
| `session.workflow`        | `session`, `item`, `workflow?`                                                        | `session`, `run`, `workflow`, `hash`, `sealed`                                                                                                                                                                                                                                                                      |
| `session.question`        | `session`, `question?`, `answer?`                                                     | `question?`, `accepted`                                                                                                                                                                                                                                                                                             |
| `ask.answer`              | `session`, `question`, `answer`                                                       | `accepted`, `state`, `answer?`                                                                                                                                                                                                                                                                                      |
| `app.list`                | none                                                                                  | `targets[]`: `target`, `kind`, `step_mode`, `capabilities[]`                                                                                                                                                                                                                                                        |
| `app.describe`            | `target`                                                                              | `target`, `hello`, `actions[]`, `observations[]`, `permissions[]`                                                                                                                                                                                                                                                   |
| `app.inspect`             | `target`, `path?`, `filter?`, `depth?`                                                | `target`, `level`, `nodes[]`, `truncated`, `absent?`                                                                                                                                                                                                                                                                |
| `app.act`                 | `target`, `action`, `args?`                                                           | `target`, `action`, `ok`, `via`, `post`                                                                                                                                                                                                                                                                             |
| `app.observe`             | `target`, `what`                                                                      | `target`, `what`, `level`, `artifact?`, `value?`                                                                                                                                                                                                                                                                    |
| `app.step`                | `target`, `ticks`                                                                     | `target`, `tick`, `digest`                                                                                                                                                                                                                                                                                          |
| `app.snapshot`            | `target`                                                                              | `target`, `artifact`                                                                                                                                                                                                                                                                                                |
| `app.wait_for`            | `target`, `predicate`, `deadline_ms`                                                  | `target`, `satisfied`, `waited_ms`, `level`                                                                                                                                                                                                                                                                         |
| `subscribe`               | `from?`, `sessions?`                                                                  | `cursor`, `more`                                                                                                                                                                                                                                                                                                    |

### Conversation state methods

- **`session.queue`** owns a durable per-session queue with stable item IDs,
  FIFO order, explicit `mode` (`queue` for the next run, `next_round` for the
  next safe model boundary), and immutable attachment refs extracted from
  `@attachment:<64-hex>` mentions. Actions are `list`, `enqueue`, `take`,
  `cancel`, `update`, `clear`, `pause`, `resume` and `dispatch`. `cancel`
  removes a pending item by id (or the head when no id is given); `update`
  rewrites the text and optional mode of an unclaimed item and refuses a
  claimed one. A dispatch claim is written before
  a run starts; a failed or cancelled run pauses remaining items, and restart
  recovery pauses ambiguous claims instead of redispatching them. `next_round`
  prompts are delivered as user turns after the current tool batch and are
  preserved paused if the run ends before delivery. A claimed item carries the
  dispatch-time model, effort, agent and permission-policy evaluation fact so
  clients display the settings actually used at dispatch rather than enqueue.
- **`session.pause`** reads or sets the per-session harness pause flag
  (`paused?: bool`). While paused, the run loop waits at its next model or tool
  boundary without discarding the run, and new prompts enqueue instead of
  dispatching. `paused: false` wakes the waiting thread and resumes queue
  dispatch. Cancelling a paused run breaks the wait.
- **`session.rewind`** owns the durable conversation marker. `to` requires
  `kept_id`, `hidden` and `expected_revision`; the expected revision is the
  deterministic hash returned by `get`/`to`, and a mismatch refuses a stale
  confirmation. The append-only event log records a `session.rewound` fact
  with the kept target and expected revision. `undo` restores the pre-rewind
  snapshot only while the conversation revision still matches; `fork` creates
  a new session from the retained prefix; `clear` removes the marker. Hidden
  events remain in the audit log and Debug Raw archive.
- **Chunked uploads**: attachment actions `upload_begin` (returns the
  upload id), `upload_chunk` (`upload_id`, sequential `offset`, base64
  `data`), `upload_commit` (`upload_id` and optional `expected_id`;
  verifies the Blake3 digest and stores the blob) and `upload_abort` let a
  client resume or cancel an upload without putting base64 in prompt text.
  Upload parts are bounded by the per-attachment byte limit and quota checks
  apply at commit.
- **Garbage collection**: `session.attachment` action `gc` removes blobs not referenced by the conversation, queued prompts or an optional `keep` list, and cleans stale upload staging files.
- **`session.attachment`** stores content-addressed Blake3 blobs per session
  with sniffed MIME, sanitized display names and size limits; events and
  snapshots carry refs, not base64 payloads. `put` accepts base64 transport,
  `get` returns bytes for the provider edge, and `list` returns metadata.
  Blobs are materialised read-only (0444) under
  `.replen/sessions/<session>/attachments/<digest>.blob`, and non-image
  prompt mentions name that read-only path with an explicit not-watched label.
- **Streaming and reasoning events**: `turn.delta` carries coalesced answer
  batches, `reasoning.delta` carries displayable provider reasoning fragments
  (never answer text or raw hidden chain-of-thought), and `display` carries
  typed show/context blocks.

`budget.get`'s `money` is present only when every contributing turn was priced.
It carries `currency` (always `USD`), `micros` (millionths of a dollar) and the
`priced_turns`/`unpriced_turns` counts; `totals` carries the same two counts for
a reader that has no money line. An unpriced turn makes the field absent, never
a partial sum, and `notes` says how many turns carry no price. A price is a
`[routing.models.<model>.price]` record, four rates per million tokens, so the
amount is the ledger's own and a price change is config, not code.

`providers[]` answers **whether** each catalogue provider has a key, and where
it came from, never the value: `key` is `present` with a `source` (`keyring`,
`credentials_file` or `environment` with the variable's name), `absent` when the
daemon proved every source lacks it, `unknown` with a `reason` when a source
could not be asked (a loose file mode, a foreign owner, an unreadable or
malformed file), or `not_reported` from a daemon that has no presence query. A
value does not travel on this method, but that is a rule the daemon keeps, not a
shape the type forbids: `unknown`'s `reason` is a `String`, and a daemon that put
a value in it would compile. The daemon fills it from `SecretError`'s `Display`,
which renders the provider, the path, the mode, the owner and the line number and
never the value. The line is held by
tests, not by the type: `a_locked_store_is_unknown_with_a_reason_not_absent` in
`crates/replen-daemon/src/key_presence.rs` plants a canary in a refused credentials
file and asserts it reaches neither the answer's JSON nor its `Debug`, and
`redaction_covers_all_paths` in `crates/replen-secrets/tests/canary.rs` proves the
`Display` half. The daemon resolves presence through the tree's one credential
resolver and never exposes the value. A refusal is not absence: `unknown` is the
honest answer when presence was not proved, and the client must not tell an
operator to add a key that may already exist.

One gap is recorded rather than fixed. An unavailable keyring, a locked store
say, is folded into the resolver's `tried` list and a later miss answers
`secret.missing`, which the daemon maps to `absent`. A locked store would then
be reported as no key, and the operator told to add a key that exists. No
production path wires a keyring backend, because `Broker::new` installs
`UnavailableKeyring` and `ProviderEntry::new` declares no environment variable,
so the credentials file is the only real source; a test can reach the state
through the public `with_keyring` seam, which is why the fold is recorded rather
than guarded. It becomes reachable in production the day a keyring backend is
wired, and that change owes the `unknown` answer instead of the fold.

`state` is `queued`, `running`, `done`, `cancelled` or `failed`. `decision` is
`allow` or `deny`.

When the first `session.prompt` reaches a session whose title still carries the
`New session` placeholder, the daemon asks the active provider/model for a
short topic and publishes `session.renamed` with `session`, `title`, `topic`
and `source` (`model` or `fallback`); `session.list` and `session.resume`
report the updated title. A failed or empty model reply falls back to a
deterministic topic from the prompt.

`session.ensure` is the unnamed attach's one call: it answers with the
workspace's **first** session and creates it when the workspace has none. The
daemon performs the list, the create and the read of the session's cursor in one
critical section, so two clients that attach at the same moment receive the same
session id instead of each creating a "first" one; the workspace's log holds one
`session.created` for them. It takes no parameters because it names no session: a
client that named one uses `session.resume`, which is strict and never creates,
so an unknown name stays `protocol.unknown_session`. Creating a session
explicitly is still `session.create`, and two of those are two sessions, because
that is what the caller asked for.

The protocol carries **no model, no provider, no temperature and no token
limit**. Routing is the daemon's, configured in `workspace.toml`: a client that
could name a provider could route around the budget and the cache policy. A
provider detail belongs in an event payload, which the protocol treats as
opaque. A test walks the whole method table so a field cannot be added later
without failing. The one exception is `credential.set`'s `provider`, which is
the key a credential is filed under in the store, not a route a request takes:
it cannot change which provider a model call uses.

`credential.list`, `credential.set` and `credential.remove` are the one path to
the credential store. The daemon answers all three through
`replen_secrets::auth`, the same functions `replen auth list`, `replen auth set` and
`replen auth remove` call, so the TUI and the CLI cannot drift into two stores.
`credential.list` takes no parameters: a client cannot name a path or a store,
because the store's path is the global layer's and a checkout must not be able
to redirect it. Each row carries `provider`, `last_four` (the `****last4` tail
`replen auth list` prints) and `source` (`keyring`, `credentials_file` or
`environment` with the variable's name), and the result names the `file` the
list read so a client can show the store a removal would edit without resolving
a second path. `credential.set` takes a `provider` and the `value`; the value is
the only secret on the wire and it travels one way. The result carries the
`provider` and `last_four` and has no member that could echo the value, and the
daemon publishes no event for the call. `credential.remove` takes only a
`provider` - the store's key, never a value - and answers whether there was an
entry (`removed`) and the `file` it edited. The setter and remover refuse from
the broker's own typed error - an invalid provider name, a store whose mode
grants more than `0600`, a foreign owner, an unreadable or malformed file - and
the message is `SecretError`'s `Display`, never a sentence the client invented.
A store with no absolute path is refused rather than written in the working
directory.

`skills.validate`, `skills.install` and `skills.remove` are the three catalog
verbs the config sheet's SKILLS section cannot answer with a read. The daemon
answers all three through `replen_cli::skills`, the functions `replen skills
validate`, `replen skills install` and `replen skills remove` run, so the TUI and the
CLI cannot drift into two copy rules or two lifecycle journals. `skills.validate`
takes no parameters: it reads the workspace's layers and returns the CLI's
report plus one `refusals` row per sentence, each naming its file and key.
`skills.install` takes a source `path` and returns the manifest's `name` and the
`destination` the package landed in; the client names no destination, so an
install always lands under the workspace's `.replen/skills/<name>`, and a copy whose
promotion refuses is removed before the refusal is returned. `skills.remove`
takes a `name` and returns the `package` that left the layer and
`history_kept: true`; the lifecycle journal keeps every earlier line. A
destructive verb asks in the client before it sends the request, and the client
never copies or deletes a file itself.

`addons.list`, `addons.install`, `addons.remove` and `addons.doctor` are the
four registry verbs, answered through `replen_cli::addons`, the functions `replen
addons list`, `replen addons install`, `replen addons remove` and `replen addons
doctor` run, so the TUI and the CLI cannot drift into two copy rules or two
pin journals. `addons.list` takes no parameters and returns one `addons` row
per installed addon in id order: its `state`, its `digest` and the `order`
it loads in, plus the `version`, `kind`, `capabilities` and `requires` the
surface shows in detail. `addons.install` takes a source `path` and returns
the `id`, `version`, `state` and `digest` the pin recorded; the client names
no destination, so an install always lands under the workspace's
`.replen/addons/<id>`. `addons.remove` takes an `id` and returns the `id` and the
number of addons that `remaining`; when another active addon requires it, the
refusal names the requiring addon. `addons.doctor` takes no parameters and
returns one `findings` row per addon with the CLI's `status`, `detail`,
`version`, `state` and `digest`, plus `failed`. A destructive verb asks in the
client before it sends the request, and the client never copies or deletes a
file itself.

`config.set` writes one key in one layer, and the layer has one value:
`workspace`. ADR-0012 decision 4 says a client writes the workspace layer and
only the workspace layer; a type with no other variant cannot be made to write
the global layer, a project layer or `~/.config/replen/credentials.toml` by a
caller. `value` is a TOML-shaped scalar or a list of strings (`{"kind":"bool",
"value":true}`, `{"kind":"text","value":"rebase"}`, `{"kind":"list",
"value":["a"]}`); a constant and a table are not shapes the settings surface
writes. `hash` is the content hash `config.explain` reported for the file the
write targets: a file that has changed since is refused with its path and both
hashes, so two clients cannot clobber each other and the second learns why. A
key path that names the credentials store is refused by name - a secret is not a
setting, and adding one stays `replen auth set`. The **value** is not inspected: a
`Text` or `List` may hold any string, including one shaped like a key, because
the daemon cannot tell a secret from a policy string. The guarantee is about
naming, not content: no member can name a destination, and a credential-shaped
key path is refused by name at the daemon. `path` in the result is the one file
that changed.
`overrides_workspace` says whether the layer that sets the effective value is
above the workspace layer - a project layer or a session flag - so a save would
not change what the daemon uses; it is computed from the layer set the daemon
resolved, not from the displayed path, because a workspace under a directory
called `projects` is still the workspace layer. The daemon resolves the layers
itself; a client never reads the file, and every `explain` is a fresh resolve
rather than a cache. Keys that are read once when the daemon starts
(`workspace.name`, `workspace.state_dir`, `workspace.cache_dir`) are refused with
a sentence naming the CLI verb and the restart they need.

`workspace.trust.request` is the checkout's question, and it is client-only:
the method table is the only surface that answers it, and no capability is
declared for it, so a cell cannot call it. The params carry no workspace path:
the daemon answers for the workspace it owns, and the result names the canonical
path. An empty `answers` list asks; a non-empty one is a set of decisions, each
naming the `hash` the request reported, applied atomically - one stale pin or a
closed window refuses the whole set with `trust.not_accepted`, and the next
request shows the new bytes. Each artifact is named by
`kind:name@<workspace-relative path>`, so two documents called `board` in two
layers are two rows and two pins. `delta` lists the answerable artifacts that
are not accepted, each with the risk on the same line (`carries 11 commands`,
`directs tool use`), and the states are `pending`, `accepted` and `declined`; a
decline is remembered against the bytes that were declined. A checkout skill
with a Python `tools` section is **not** in `delta`: `replen-skills`' overlay has no
branch for this record, so accepting it here cannot unlock it, and S5.6 owns that
load. It is listed in `refused` with the reason, never offered as a checkbox. `restricted`
says what runs meanwhile, and a timeout does not narrow it: an unanswered
request is restricted for `timeout_ms`, and only an acceptance changes the
answer. A workspace or project workflow and a prompt are not loaded until their
pin matches; the settings layers are read regardless.

`session.workflow` is the workflow's entry point, and it is client-only like
`workspace.trust.request`: a client names a session, one board item and an
optional document, and the daemon resolves the layer, checks the trust record,
builds the production vocabulary and runs the executor. It is not a
capability, so a cell cannot start a graph. The built-in board and audit are
not gated; a workspace or project document is refused until its artifact is
accepted, and the refusal names `workflow:name@path` with no run id created.

`session.question` is the workflow's human action, and it is client-only like
`workspace.trust.request`: the daemon runs a `board` or `audit` workflow for a
session, and a `human` action on the graph (the board's `open` answer, or the
`close` answer) stops the run on a question until a person answers. An empty
answer reads the open question: `id`, `prompt`, `options` in the action's
order and `state`. A `question` and an `answer` record the decision. The answer
is `{"index": N}` or `{"decline": true}`, exactly one; `N` is the option's
position in `options`, and an index outside the set is refused as
`protocol.invalid_params`, never clamped. The chosen index maps back to the
action's answer string. A decline is not an option: the action refuses, taking
its `on_refusal` edge when the graph declares one; a graph that does not (the
shipped board's `open`, for example) stops with the refusal instead of
defaulting. The question's facts are `replen-questions`': `asked`, `answered`
and `cancelled`, and the daemon folds them into the inbox it already serves.
A question never expires; it waits until a person answers it or the run is
cancelled.

`ask.answer` is the operator's answer to the question the **agent** put to them,
and it is client-only like `session.question`: the `operator.ask` capability
opens an ask and waits, and no capability answers one. The ask is published as
`ask.asked` with `question`, `prompt` and `options` (empty for a free-text
question), and its answer as `ask.answered` with `question`, `state`
(`answered`, `declined` or `cancelled`), `answer?` and `source`. The answer is
exactly one of
`{"index": N}`, `{"decline": true}` or `{"text": "..."}`; an index outside the
set is `protocol.invalid_params`, never clamped. An unanswered ask waits until
a client answers it or the run is cancelled, never an implicit yes; a headless
run refuses the ask by name, and `--answer` answers as an operator policy
(`source: policy`), never as the agent: a policy that names one of a closed
set's options picks it by index, and one that names none declines, so a policy
never hangs on a closed set. The question is bounded display text:
control bytes are replaced and the existing redaction filter runs, so a
question cannot carry an escape sequence to a terminal or a credential to a
log. **The answer is a human turn**: the capability's result says only that the
ask was answered, and the answer itself is appended to the run's conversation
as a user-role message at the next turn boundary, before the model is called
again - never as tool output. `operator.notify` is one-way and publishes
`notify.raised` with `message` and `severity` (`info`, `warn`, `error`); it is
a message, not a status. `operator.stop` records the explicit stop signal for
the current run (with an optional `reason`) and ends the run normally after
the current turn; the keep-running loop treats it as the model's termination
signal.

`app.*` is the application adapter surface, and it is eight methods rather than
one per application: `app.list`, `app.describe`, `app.inspect`, `app.act`,
`app.observe`, `app.step`, `app.snapshot` and `app.wait_for`. A desktop window, a
browser page and a game engine's scene graph are all **targets**, and what an
adapter can do with one is data it declares: `app.describe` answers the target's
`actions`, its `observations` and the `permissions` driving it needs, so a client
pays for a vocabulary only when it connects. A new application is a new adapter,
never a new method, a new MCP server or a new prompt section. The page is
`docs/app-adapter.md`.

The four words that decide what an answer means are all in the result rather than
implied. `step_mode` (`pause`, `step`, `realtime`) is a property of the target, so
`app.step` on a real-time window is refused with the mode it declared instead of
silently doing nothing. `level` (`tree`, `coordinates`, `pixels`) says which
coupling level produced the answer, cheapest first. An `app.inspect` whose target
publishes no tree sets `absent` with the reason rather than returning an empty
tree, because "a screen with nothing on it" and "this target has no tree to read"
are different facts and only the second one tells the caller to fall back to
pixels. And `app.act` answers `ok` **and** `post`, a typed postcondition
(`check`, `expect`, `observed`, `satisfied`, `waited_ms`): `ok` is defined as
`post.satisfied`, so an acknowledgement cannot be mistaken for a result. `via`
(`element`, `coordinates`) records which route the action took, because an
element action and a synthesised point are not equally good and the caller is
owed the difference.

`app.wait_for` is the only wait in the protocol, and `deadline_ms` is the only
bound. A `sleep` is not a synchronisation primitive anywhere in this tree, in code
or in a command: an adapter that has an event source waits on it, and one that
does not refuses with the reason rather than polling until something happens.

Nothing here carries bytes. `app.observe` and `app.snapshot` answer an
**artifact**: `kind`, `path` (workspace-relative), a blake3 `digest`, `bytes` and
`media`. A screenshot is a file the model reads a slice of, exactly as a cell's
`out/<n>/` output is, and there is no member a base64 payload could travel in.
Password fields are redacted by role before any answer leaves the adapter, and
`app.describe` always lists `app.control` among the target's permissions: driving
an application is a capability the broker decides like any other, per target and
denied until a rule allows it.

An absent child of an open map - `providers.catalog.<name>.<field>`,
`routing.models.<name>.<field>`, `tools.backends.<tool>` or
`routing.roles.<role>` - is a key no layer sets and a write can create.
`config.explain` answers it instead of refusing it: the value is `unset`, the
layer is the workspace file a write would target, and `hash` is that file's
current hash (absent when the file does not exist yet). The settings overlay's
add-a-key row needs exactly that answer, and `config.set` accepts the same key
with the same hash; refusing it here made the row a dead end while the CLI
reached the key. A key that is not under an open map is still refused as
unknown, with suggestions, so the answer does not turn a typo into a setting.

A client cannot mutate state except through a method. A client-sent response is
refused (`protocol.invalid_request`), and a client-sent notification is not part
of the protocol: it gets no reply - JSON-RPC forbids replying to a notification -
and it changes nothing.

## Event stream

Events arrive as notifications named `event`:

```json
{
  "jsonrpc": "2.0",
  "method": "event",
  "params": { "seq": 42, "session": "sess_01h...", "kind": "turn.delta", "data": {} }
}
```

- `seq` is the cursor: strictly increasing, assigned by the daemon, never reused.
  It is workspace-wide, so it orders across sessions; within one session it is
  still strictly increasing.
- `session` is absent for a workspace-level event.
- `kind` is an **open set** owned by the daemon (`replen-events`), not an enum: a
  client that meets a kind it does not know ignores it, which is the only way a
  kind can ever be added.
- `data` is opaque to the protocol. That is also why no provider detail can leak
  in: a provider detail is a `data` member, and `data` is the daemon's.
- The stream is derived from the event log, not from in-memory state, so a
  replayed session and a live one look the same to a client (ADR-0002).
- No event payload ever carries a secret. Redaction runs before the event is
  written, not before it is sent. The one payload about a credential is
  `credential.used`, and it carries the provider, the source and the outcome
  (`used`, `refused` or `empty`) - never the value, a prefix of it or its
  length.

`subscribe` registers one subscription per connection:

- `from` is the last `seq` the client saw; the client receives every event with
  a strictly greater `seq`. Absent means from the beginning of the log.
- `sessions` limits the stream to those sessions. Absent means every session. An
  empty list is refused, because a subscription that can never deliver is a
  client bug, not a silent stream.
- The result carries `cursor`, the sequence of the last event the page
  delivered (or `from` when the page was empty), and `more`, whether the log
  holds further events matching this filter past it. The page's events follow
  the result, in order, exactly once. See Backpressure for the paging loop and
  the invariant it guarantees.
- A second `subscribe` on one connection is refused: two subscriptions would
  deliver every event twice.

**Exactly once, in order.** Registration and replay happen in one critical
section on the same lock the publisher takes, so an event is either in the
replay (assigned before the registration) or in the live fan-out (assigned after
it), never both and never neither. A client that reconnects with its cursor
receives the gap and nothing else.

### The closing display fact

When an implementer run ends with `stop.answer` and the final assistant message
is the closing object the role prompt asks for (`summary`, `suggestions`,
`questions`), the daemon emits a `display` fact with `kind: closing` before
`run.finished`. `data` carries `summary`, `suggestions` and `questions` (lists
of strings, with `"none"` normalised to empty), `prose` (the answer before a
trailing fenced `json` closing block, empty when the answer was the closing
alone) and `raw`, the final answer text. A client replaces the say block that
streamed the raw JSON with a `closing` transcript block that renders `prose`
before the Closing heading; an answer that is not a closing stays plain text.

### Session goals and stop/continuation policy

`session.goal` reads or controls one session's durable goal. `action` is
`get` (the default), `set`, `pause`, `resume`, `complete` or `clear`;
`set` needs a non-empty `objective` and accepts weighted-token (`tokens`) and
turn (`turns`) budgets, and `complete` needs non-empty `evidence`. The result's
`goal` is `objective`, `status` (`active`, `paused`, `complete` or
`budget_limited`), `tokens_used`, `token_budget`, `turns_used`, `turn_budget`
and optional `evidence`. Every change publishes a `goal.updated` event with the
session and the goal (or null after `clear`) and is recorded in the session's
event log so a restarted daemon restores it.

Continuation is stop-reason scoped, with one keep-running rule for served
sessions. A served session's run keeps working after a plain answer until the
model signals an explicit stop, bounded to 24 automatic continuation turns and
by the run's normal turn, token, wall-clock and tool-call limits. The stop
signal is either the `operator.stop` capability (which ends the run after the
current turn) or a standalone stop command line in the answer (`STOP`,
`EXIT`, `QUIT`, `DONE`, `END`, `TERMINATE`, their slash forms, bracketed or
backticked forms, or a JSON object with `"stop": true`). Pausing the harness
holds the loop at the next model or tool boundary; cancelling breaks the wait.
A unit registry keeps one answer per run unless it opts into keep-running.

`stop.length` may be continued inside the same run at most twice with a user
turn asking the model to resume more briefly, counting toward the run's limits.
`stop.limit.turns`, `stop.limit.tokens`, `stop.limit.wall_clock`,
`stop.limit.tool_calls` and `stop.budget` are ceilings and budgets: they stop and
never auto-continue. A malformed closing-looking answer may be repaired at most
twice with the exact validation error; plain prose is not a closing attempt. A
session with an `active` goal continues on the same run thread only when the
session is idle, no user prompt owns it, and the goal's token and turn budgets
remain; reaching a budget transitions the goal to `budget_limited`, a
continuation turn that makes no tool call pauses it, and an interrupted run
pauses it rather than spinning. The model never marks a goal complete: only a
client's `session.goal complete` with evidence does.

### The knowledge map

Three read-only methods answer the map at its three levels. They are bounded at
every level and return the graph crate's own documents, so a client draws what
the daemon selected and never loads the whole graph.

- **`graph.overview`** is the L0 cluster summary: the nodes grouped by the
  semantic cluster key (`category/<slug>` when a node carries one, otherwise
  `crates/<name>` or the path's first segment), with node and edge counts, the
  coverage distribution, the labels the cluster's nodes share, the top nodes by
  degree, and the edges between clusters with their counts and heuristic share.
  A category is a SQL group-by over the same columns `GraphQuery` filters; the
  result is capped at 200 named clusters and the rest fold into one
  `+N clusters` frame, whose node and edge counts are reported. The top-level
  `matched` is the node count before the cap and `truncated`, `clamped` and
  `scan_capped` say what was cut. The answer also carries `vocabulary`: the four
  closed sets (`kinds`, `symbol_kinds`, `coverage`, `visibility`) as the graph's
  own tags, so a client offers no word the daemon would refuse. The overview's
  `depth` is `0`: it is the workspace summary and does not walk.
- **`graph.view`** is one cluster: `cluster` names the key the overview
  returned, and the daemon runs `GraphQuery::cluster` through the same
  `subgraph` every other surface uses. The result carries the bounded `Subgraph`
  (its `Summary` names the cut), the subclusters (the first directory after the
  cluster prefix, or `(root)`), the top nodes in each, and every returned
  symbol's graph degree. `depth` is the walk depth: `1` is the cluster itself,
  `2` adds one hop, `3` two. When it expands, the subclusters are grouped from
  the returned page, so the frames and the `Subgraph` cannot disagree; the
  footer names the page and the matched count.
- **`graph.node`** is one node's full page: `node` is the stable identity the
  overview or the view returned. The result carries the node row, its in/out
  degree, the incident edges that touch it, the claims that reach it and the
  notes attached to it, plus the one-hop `Subgraph`. Since P1.8j the same answer
  carries one `dossier` member - the facts the map's basic panel did not need
  but the tabbed page draws - so the dossier is never a second query:
  - `signature`, `line` and `end_line`: the symbol's signature and its range,
    with the dossier's `line` one-based for a reader and an editor. A file's
    line is 1; a note has none. The node row's own `line` is the graph's
    zero-based range start, the value `graph.view` and `graph.overview` also
    carry; the client converts that value once at its parse boundary, so the
    map panel, the tooltip and the dossier all print the file's numbering.
  - `projected` and `judged`: the node's labels split by `node_labels.origin`;
    `provenance` and `extractor` are the `origin/` and `language/` facet values.
  - `index`: `built_at_ms`, `age_ms` and `commit`, read from the graph's own
    `meta`, so the page answers how old the document is.
  - `source`: `kind` (`symbol`, `file` or `note`), `path`, `language`, `first`,
    `last`, `total`, `lines` and, when there is no excerpt, `reason`. `path` is
    workspace-relative - the project root joined with the file path, or
    `.replen/vault/<note>` for a note - so the client can open or copy it without a
    second lookup. A symbol's window starts at its doc comment and is capped at
    60 lines; a file shows its top; a note shows its raw first section (the
    client renders it). `total` and `first`/`last` are how a client says how
    many lines are not shown.
  - `claims`: the same claim page with `title`, `path`, `anchor`, `computed`
    and `locked`, plus `quote` or `quote_missing`. The quote is a verbatim line
    of the note's body that names the target; when no such line exists (or it
    is past the 400-character bound) `quote_missing` says why. A paraphrase is
    never sent.
  - `notes` and `notes_total`: for a symbol or a file, the attached notes with
    the note's own worst coverage status; for a note, the notes that link to it,
    never the note itself.
  - `containment`, `containment_total`, `containment_capped`: a file's symbols,
    a symbol's nested definitions, or a note's headings, links and claims, each
    with its line range and, for a node, the identity the client can ask for.
  - `encapsulates`: one sentence saying what the node holds (symbols for a
    file, calls and callers for a symbol, its own link and claim rows for a
    note).
    The dossier adds reads to the same reader the detail opened: one connection,
    one method, one graph. A source path is resolved under its project root and
    refused when it leaves the workspace; a missing or oversized file is the
    `source.reason` the client draws, not a refusal of the node page.
    The same answer carries the map's two lenses, when the request asks for
    them. They are optional members of `graph.node`, not two more methods:
  - `path_to` names the route's target. The daemon parses both endpoints as
    `SymbolRef`s and runs `replen_graph::queries::path` once, from `node` to
    `path_to`, with `filters.depth` as the bound; a file or a note endpoint is
    `protocol.invalid_params` naming it, because a route is a walk over
    `edges` and only symbols have edges. The answer's `path` member carries
    `from`, `to`, `steps[]` and `envelope`. A step is `id`, `label`, `path`,
    `line` (zero-based, as every line the map sends), `via` (`null` for the
    origin, otherwise the edge kind), `confidence` and `provenance`. The
    origin's confidence is its own definition evidence; every other step's is
    the edge that reached it. A route's trust is its weakest edge, never an
    average.
  - `impact` asks for the reverse closure. The daemon runs
    `replen_graph::queries::impact` once, with `filters.depth` as the depth and
    the node page as the row cap, and the answer's `impact` member carries
    `seed`, `rows[]` (the same fields as a step, with `depth`) and `envelope`.
  - Both envelopes spell `depth`, `limit`, `returned`, `total`, `frontier`,
    `truncated` and `clamped`. The frontier is the number of edges the depth
    bound refused to follow: a missing route with a frontier is "no route
    within depth N", one with a zero frontier is "the walk ran out of graph".
    A route is one answer and its steps are never paged; the cap bounds how
    many routes come back, which is one. `truncated` is true when rows were
    cut or the frontier is non-zero.
  - The lens and the ego are read through one connection, in one call: the
    `Subgraph` the client dims is the graph the query walked, and a lens never
    adds a second traversal. The counts in the answer are the query's.

`filters` is the one query language: `kinds`, `symbol_kinds`, `labels`,
`visibility`, `coverage` and `categories`, all arrays of the graph's own
vocabulary tags, and `depth` (1 to 3; zero is one hop). An unknown tag is
`protocol.invalid_params` naming the word, not a silently empty selection. The
daemon parses every word into `replen_graph`'s closed sets, so the protocol adds no
second vocabulary. `depth` is read differently by the two walking methods:
`graph.view` counts the cluster as depth 1 and adds one hop per step;
`graph.node` uses it as the ego radius (depth 1 is the one-hop ego, 2 two hops,
3 three). Every filter applies to the ego too, so a filtered node is not in the
neighbourhood the map draws. `graph.overview` does not walk and reports depth 0.
`limit` caps the cluster or node page; the daemon clamps it to the query budget
and the document's `Summary` reports the clamp.

A workspace with no graph index gets an `Overview` with `available: false` and
its reason from `graph.overview`; a cluster or node call in that workspace is
`protocol.invalid_params`, because there is no cluster to name. A graph that
exists but cannot be read is a reason on the overview and a refusal on the
deeper reads. No method writes: they open the derived index through
`replen_graph::queries::reader`, which reads the schema version and refuses a
mismatch instead of creating the directory, migrating the file or changing its
journal mode. An old or unreadable graph is the reason the client shows, not a
write the daemon performed, and the graph is never loaded into the client.

### The workspace graph fact

A session's stream also carries one **workspace graph fact**: a `display` event
with `kind: graph_view`, `data` set to the `Subgraph` document
`replen_graph::api::Subgraph` serializes - `nodes`, `edges`, `summary` - and
`origin: daemon` on the display wrapper. The daemon publishes it immediately
after `session.created`, in the same session, so a TUI that attaches replays it
and the graph pane draws the newest daemon-marked one.

- **It is the workspace lens, not a walk.** The query is
  `replen_graph::api::workspace_subgraph`, which is
  `GraphQuery::workspace(replen_graph::api::WORKSPACE_LIMIT)` over the workspace's
  graph: every file, symbol and note the index holds, and the edges among them.
  `summary.depth` is `0` because expanding a selection that already contains
  every node adds nothing; `summary.limit` is the row cap, `summary.matched` is
  the count before the cap, and `summary.truncated` says the cap cut it. The
  client aggregates above its own smaller drawing cap, so a fact larger than
  one pane draws still arrives as one bounded fact rather than a whole graph.
- **The same shape the canvas exporter draws.** The canvas is a lens over the
  same `Subgraph`; there is no second serialization and no second query.
- **No graph, no fact.** A workspace that has never been indexed has no
  `.replen/index/graph.db`, and the session carries only `session.created`; the
  client draws its empty state ("the daemon sends one when the workspace has a
  readable graph"). A graph that exists but cannot be read is a `display` fact
  with `kind: note`, `topic: graph` and a `text` stating the failure: the
  session still exists because the index is derived and disposable (ADR-0006),
  and the graph pane draws the note's reason instead of claiming no fact
  arrived. A fact past the frame budget is the same shape with
  `topic: graph_too_large`; the graph is readable and the drawing is not
  sendable. Both notes carry `origin: daemon` on the display wrapper.
- **Provenance is the wrapper's.** Every daemon display fact carries
  `origin: daemon` beside `kind` and `data`. The turn relay stamps a cell's
  fact `origin: cell` and removes any `origin` from the inner fact, so a cell
  cannot claim the daemon's provenance; the client reads the wrapper's value
  and discards an inner one. The graph pane requires `daemon` for both the
  `graph_view` fact and the note, and a cell's fact stays in the transcript.
- **`graph_view` is a client-rendered display kind.** It is in the TUI's
  `RENDERED_KINDS`, and deliberately not in the kernel's `DISPLAY_KINDS`, which
  is the closed set a cell may emit through `ui`. The producer is the daemon,
  not a cell, so the three copies of `DISPLAY_KINDS` stay equal and the client's
  union accepts the new sender.

## The rail's two facts

Two `display` facts were readers with no producer until `A6.27`. Both are the
**daemon's** - `origin: daemon` on the wrapper, like every daemon fact, so a
cell cannot forge one - and both are recorded in the session's log, so a client
that attaches replays the rail instead of asking the daemon for it. Neither is
in the kernel's `DISPLAY_KINDS`: that is the closed set a cell may emit through
`ui`, and a delegate run is not a cell's to describe.

### `delegate`

The child runs a session has, one row each, in spawn order.

| member     | meaning                                                                                                                                                                |
| ---------- | ---------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `agents[]` | one entry per child: `id`, `role`, `state`, and - when the runtime knows them - `task`, `model`, `elapsed`, `tokens`, `cost`, `lane`, `transcript`, `summary`, `error` |
| `hidden`   | how many rows the bound left out; absent when nothing was cut                                                                                                          |

`state` is the closed set `queued`, `planning`, `acting`, `reviewing`, `done`,
`idle`, `waiting`, `failed`. The first five are the run machine a client draws
under a selected row; the other three are states a run can be in without being
on that path, and a client draws them as themselves rather than forcing them
onto a step the run never took.

An absent member is absent. The client draws `-`, and the producer never writes
`unknown` for a fact it does not have - except `cost`, where `unknown` is the
ledger's own word for "no price", which is not zero.

The fact is bounded twice: at sixteen rows, and at the frame's own size. Past
either bound the rows are **dropped whole** and counted in `hidden`, because a
row cut in half is a row about a run that is not the one it names. The client
adds `hidden` to the rows it did not draw, so `+N more` is how many children
exist and are not on screen, not how many the pane paged past.

The table is the session's, and the daemon is the fact's writer: it holds a
`SubagentTable` per session and publishes what the table states at the same
seam as the REPL inventory - after a cell, and only when the table changed - so
the fact is in the session's log and a replay draws the rail without a query.

The rows are written by the daemon's `agents.spawn` capability. It creates a
`SubagentTable` row, records the task, role and model, transitions it through
`acting` to `done` (or `failed`), settles the child's bounded summary
or typed error, and retains completed rows for live inspection and replay.
`agents.wait`, `agents.status`, `agents.list` and `agents.cancel` read and
update the same child state; cancel signals the recorded child process. Only a
change is published: a child that reports the state it is already in adds
nothing, and the web projection mirrors the rows into the snapshot's
`subagents` array with `task`, `status`/`state`, `summary`, `error` and `trace`
for the TUI Subagents view.

### `repl`

The names the session's kernel holds, split by what they are bound to.

| member        | meaning                                                        |
| ------------- | -------------------------------------------------------------- |
| `variables[]` | one entry per binding that is not callable: `name`, `kind`     |
| `functions[]` | the same for a callable binding                                |
| `hidden`      | how many names the bound left out; absent when nothing was cut |

`kind` is `constant`, `function` or `unknown`. The last is a name the cell read
that the inventory has never been told about, which is the ordinary case after
a namespace restore: the name is bound in the kernel and no frame has said what
it is.

**There is no `value` member and no `repr`.** A variable's name is the model's
own identifier and its content can be a credential, so the fact carries the
name and the class and nothing else. A client that read a `value` member it
should never receive would be the last place a secret left the daemon; this
build's client does not read one, and a frame carrying one is ignored.

The inventory is folded from each cell's `done` report, which carries the
`NamespaceDelta` and is the only place the interpreter states a kind. It is
published **on change**: a new name, or a name the frame restates with another
kind. A cell that binds nothing publishes nothing. A run's kernel starts empty
and states that empty table once, so a client that keeps the newest fact clears
the previous run's names rather than drawing names after the process that held
them ended.

A _redefinition_ the frame does not restate - a `def` over an existing name -
keeps one row and the kind the frame last stated. The frame reports what a cell
**added**, not what it overwrote, and this daemon does not read Python to learn
more: the interpreter is the only authority on a namespace, and a second reader
would be a second interpreter.

### `symbols`

Per-cell symbol metadata emitted by the runtime and projected per terminal.

| member      | meaning                                                     |
| ----------- | ----------------------------------------------------------- |
| `terminal`  | terminal id the cell ran in (`main` for the session kernel) |
| `symbols[]` | changed definitions: `name`, `kind`, `size`, `date`, `cell` |
| `removed[]` | names that left the namespace or terminal                   |
| `hidden`    | rows beyond the 128-row bound                               |

`kind` is `function`, `class`, `constant`, `variable` or `module`; `size` is
the UTF-8 byte length of the definition source, `date` is epoch milliseconds,
and `cell` is the emitter's owning-cell token. Values and reprs are never
included. The web projection keeps one registry per terminal, adds
`terminal_id` and `cell_n`, and exposes it in the snapshot `symbols` array for
the TUI Symbols view.

## Session statistics

A session measures itself from its own log: the per-command facts are a
projection over the events already written, not a second store and not a
metrics sidecar. `crates/replen-telemetry` holds the fold
(`SessionTelemetry::project`), and it reads no clock, so a recorded log
projects to the same numbers however long after the run it is read.

Four command kinds are counted **apart**, because their costs are not
comparable: `cell_statement` (one `repl` call, the unit the model issues),
`skill_invocation` (a `skill.call`, a separate clean room with its own
interpreter - `S5.5b`), `tool_call` (any other tool name) and `mcp_call` (an
`mcp.call`).

**There is no total across the four, and no surface may print one.** The
projection has no `total()`, and that absence is the contract: a renderer that
adds a `commands` line is adding a number the crate refused to compute, and a
command that starts a process and one that does not are not the same
measurement.

### Only one kind has a producer today

The four kinds are the mapping a report reads, not four rows today's log
contains:

- **`cell_statement` is the only kind this tree writes.** Both tool
  dispatchers refuse every name but `repl` before they emit anything
  (`crates/replen-daemon/src/turn.rs`, `crates/replen-cli/src/run.rs`), so every
  `tool_call` row in a log is a `repl` call.
- **`skill_invocation`.** `skill.call` is a capability reached _inside_ a cell
  (`ai.skill.call(..)`, `crates/replen-cli/src/capability.rs`), so **a skill
  invocation today is one `cell_statement`** that happens to call one. The
  `skill.call` name is reserved for the producer that will write its own row.
- **`mcp_call`.** `crates/replen-mcp` is a client now, but nothing writes an
  `mcp.call` _event_: `ai.mcp.call` records an audit line
  (`crates/replen-tools/src/mcp.rs`), not a `tool_call` row, and both dispatchers
  still refuse every tool name but `repl`. The name is reserved for the
  producer whose fold `H9.2d` wrote, and no log this build writes carries one.
- **`tool_call`** becomes reachable when a second tool is registered; the
  dispatchers' refusal of any name but `repl` is what keeps it empty now.

Giving a skill invocation or an MCP call its own row is a **producer** change -
an event that carries it - and belongs to the event work beside this
projection, not to the fold. The projection does not invent rows.

| Field             | Derived from                                                                                                    |
| ----------------- | --------------------------------------------------------------------------------------------------------------- |
| `calls`           | the `tool_call.started` rows of that kind                                                                       |
| `finished`        | the `tool_call.finished` rows of that kind                                                                      |
| `elapsed`         | the `ts` delta between a `tool_call.started` row and the `tool_call.finished` row that closes it                |
| `failures[].code` | the `error.recorded` row's `code`, verbatim: a `String` that may hold an operator spelling or a closed-set code |
| `failures[].seq`  | the position of that `error.recorded` row                                                                       |
| `failures[].run`  | the `run` of the command that caused it, not the error row's own                                                |

A command is paired with its finish in log order, by run and tool name: the
run loop writes the two rows adjacent, one pair per call. `elapsed` is
`known`, with the sum, only when every call of that kind was paired. A
`tool_call.started` with no finish, a finish with no start, and a pair whose
finish precedes its start are each `unknown`: a missing measurement is never
reported as `0`. A kind the log never mentions is `0` calls and `0` elapsed,
which is a real zero.

A failure is attributed to the kind of the `tool_call` row its `causation`
names, and its `run` is taken from that row: an error row that names another
run (or none) is a log defect, and the command's run is the one a caller looks
up. An `error.recorded` whose cause is not a command - a provider timeout, say

- is reported as **unattributed** rather than assigned to a kind the log never
  named.

**Attribution is only as good as the cause.** Both writers in this tree chain
`causation` to the _previous row_ (`crates/replen-cli/src/run.rs`,
`crates/replen-session/src/session.rs`), so for their logs `causation` is
adjacency spelled differently. A **non-chained** cause - an `error.recorded`
whose cause is a command several rows back, with unrelated events between -
is what the fold is written for, and the store accepts any position as a
cause. The daemon's `EventEnvelope` carries **no** `causation` field, so an
error recorded through the daemon is always unattributed.

**`failures[].code` is a `String` that may hold either vocabulary, and a client
branches on the string.** The projection copies the row's `code` verbatim, and
the daemon's three producers fill `error.recorded` with two kinds of answer:

- **An operator spelling** that `error.recorded` may carry, which
  `ErrorCode::parse` answers `None` for the operator vocabulary, because none
  of these names is a row of the closed set: `TurnError::code`'s own
  (`agent.retries_exhausted`, `agent.invalid_run`), the ledger's spellings
  (`zero-reservation` and its siblings), and the context and compaction family
  (`context.zero_budget`, `context.does_not_fit`, `context.cannot_make_room` and
  the rest).
- **A closed-set code** that `error.recorded` may carry, which
  `ErrorCode::parse` answers `Some` for - `provider.*`, `kernel.*`, `sandbox.*`,
  `internal.*` and `protocol.*` - because every one of them is a row of
  `docs/errors.md`: the `provider.*` family a provider or transcript failure
  answers, `internal.unexpected` and a launch refusal's `kernel.*` or
  `sandbox.*` from the daemon's `fail_run`, and the `protocol.*` spellings
  `refuse_wake` answers.

Nothing parses `failures[].code` on its way in or out, so neither the operator
spelling nor the closed-set code a run may emit is the contract: a client
branches on the string, or on the spellings this document names, and treats an
unknown one as unknown. `ErrorCode::parse(failure.code)` asks about one of the
two kinds only, so `ErrorCode::parse(failure.code).unwrap()` panics on the first
exhausted retry, and `is_none()` does not mean "this is not a code".

**The decision is doc-only: the field stays a string.** The other answer is a
wire change - a field carrying an `ErrorCode` plus a second member for the
operator spelling, so a client could branch on the closed-set half. It moves
`ErrorRecorded.code` in `replen-events`, `Failure.code` in `replen-telemetry` and the
conformance fixture in `integration/ai-manager/`, and it is a producer change
with its own item. Until that lands, this document records what the wire
carries rather than leaving a reader to infer a type the field does not have.
`docs/errors.md`, "Surfaces that are not the model's", owns the closed set's
membership and the spellings it does not hold.

### The namespace delta

Only the interpreter knows what a cell defined and what it reused, so the kernel
reports it. Every `done` frame carries a bounded `namespace` member
(`crates/replen-kernel/PROTOCOL.md`), and the row the session's log holds for it is
`namespace.delta` - one event per cell, in the existing log, not a second store.
**`H9.2i` owns that append**; this section is the row's shape and what it may
carry, and the last paragraph says what is not wired yet.

| Field     | Meaning                                                                                                                |
| --------- | ---------------------------------------------------------------------------------------------------------------------- |
| `session` | the session whose log holds the row                                                                                    |
| `run`     | the run the cell belongs to                                                                                            |
| `cell`    | the kernel's cell id, as the `done` frame named it                                                                     |
| `added`   | the names bound after the cell that were not bound before it, each `{name, kind}` with `kind` `constant` or `function` |
| `read`    | the names bound before the cell that the cell's own statements load                                                    |
| `hidden`  | how many names the report dropped                                                                                      |

It is a vector of facts, never a score, and each member is one the runtime
observed:

- `added` is a diff of the live namespace before and after the cell, so a cell
  that raised still reports what it bound, a name bound twice in one cell is one
  entry with the binding that survived, and a name that already existed and was
  rebound is not new.
- `read` is the `Name` loads of the cell's own statements, taken from its
  compiled AST. It is not a call graph: "the cell read `helper`" is a fact, "the
  cell called `helper` twice" is not, and the row carries the fact. It is
  **syntactic rather than a record of what ran**: a name on a branch that never
  executed is still listed, and an augmented assignment is not a load - `x += 1`
  compiles to a `Store` target, so an earlier `x` is not reported. A name that
  appears only inside a `def`, a `lambda` or a generator expression's body is not
  read, because defining a function does not run it; what the definition itself
  runs - a decorator, a default value, an annotation - is.
- **`read` under-approximates, and the row says so by never claiming more.**
  `crates/replen-kernel/PROTOCOL.md` carries the paragraph: a deferred body the
  same cell calls or iterates - a generator expression passed to `sum`, a `def`
  or a lambda called in its own cell, `next(gen)` on a generator just built - is
  not reported, though the cell loaded it while it ran. Deciding that needs a
  call graph, which this row does not promise, so `read` is a lower bound on
  what the cell read, never a complete list.
- **A name and a kind, never a value.** The names are the model's own
  identifiers and a constant can hold a credential, so the row has no member for
  a value, a repr or a source line.
- Both lists are capped at `MAX_DELTA_NAMES`, and a name the frame cannot carry
  at all - past `MAX_DELTA_NAME_CHARS`, or not a Python identifier - is dropped
  rather than emitted, because a `done` the host refuses costs the session its
  kernel. `hidden` is the count of both, so a bounded row never reads as a
  complete one.

`replen_events::Payload::NamespaceDelta` is the vocabulary, and
`CellOutcome::namespace` is where the kernel hands it to a run. **The append is
not wired yet**: the two run dispatchers (`crates/replen-cli/src/run.rs`,
`crates/replen-daemon/src/turn.rs`) still write `tool_call.finished` and no
`namespace.delta` row, which is why this section names the row rather than
pointing at one in a log this build writes. That is `H9.2i`, filed: the row, the
`RunFacts`/`CellDigest` plumbing for `CellOutcome::namespace`, and a log-level
assertion that one row per cell lands.

### Produced against delivered

A session's cells write to disk and the model reads a digest, so the bytes a
cell produced and the bytes that reached the model are different numbers. Three
definitions, and none of them is a total across cells until the session sums
them:

- **Produced** is what a cell emitted: `stdout.txt`, `stderr.txt` and the
  result value, in bytes.
- **Delivered** is what travelled to the model inline: the bounded tail of each
  output stream, the stderr notices and the value when it fit. It is the tail,
  not the file.
- **Saved** is produced less delivered, per cell and summed over the session. It
  is the number that justifies batching and artifacts: bytes the session wrote
  and the model did not pay for.

`replen_telemetry::context::CellOutput` is one cell's record and
`OutputReport::project` is the session's fold. `replen_kernel::artifact::Tail`
already carries the two facts the arithmetic reads - `bytes` is the whole file
and `text` is the inline tail - and `Tail::delivered` and `Tail::saved` are that
arithmetic, so a report does not read a file a second time to ask its length.

A cell whose output was delivered whole reports `saved == 0`: a measured zero.
A cell whose artifact tail is **missing** reports an unknown, and
`OutputReport::saved` is unknown the moment one cell is - a sum that skipped the
cell would be smaller than the session's real saving. `OutputReport::unmeasured`
counts the cells on the unknown side, so a reader can tell the two apart.

### MCP use, and whether the answer was used downstream

The request asked how good the MCP answers were, and a model's verdict on its
own answer is a self-rating, not a measurement. Two substitutes are observable,
and each is worth more than the rating it replaces:

- **Used downstream.** Did an identifier the server returned appear later in
  the session - in a later cell's code, in a later answer digest, or in a later
  prompt? A research hit returns a DOI or an `arXiv` id; a knowledge hit returns
  a note path. The fold searches the later text for that string. It is a
  containment test over events, so it is traceable and reproducible.
- **Re-queried.** Was the same server asked the same or a near-identical
  question again in the same session? A repeat is evidence the first answer did
  not settle the question, and it needs no judgment at all.

`replen_telemetry::McpUseReport::project` is the fold, and it reports **four
separate counts per server** - never a merged one:

| Field             | Meaning                                                                  |
| ----------------- | ------------------------------------------------------------------------ |
| `calls`           | `mcp.call` rows naming the server                                        |
| `tools`           | the tool names called, each with its own count                           |
| `returned_bytes`  | the bytes of the answer digests that succeeded                           |
| `elapsed`         | the `ts` delta between each call's two rows                              |
| `used_downstream` | answers carrying an identifier found in later text                       |
| `unused`          | answers carrying an identifier found nowhere later                       |
| `no_identifier`   | answers carrying no identifier this fold knows, so use is not observable |
| `requeried`       | calls followed by a near-identical query to the same server              |
| `failed`          | `ok: false`, or an `error.recorded` whose `causation` names the call     |
| `empty`           | a successful call whose answer was empty                                 |
| `unmeasured`      | a call with no `tool_call.finished` row                                  |

A call that **failed**, a call that returned **nothing**, and a call that
returned something **unused** mean three different things and are counted
apart. `used_downstream` says the session carried the identifier forward; it
says nothing about whether the source is correct, and this fold has no field for
a source's truth.

The identifiers are a DOI (`10.<digits>/<suffix>`, with or without a `doi:` or
`https://doi.org/` prefix), an `arXiv` id (`2405.13364`, version suffix
dropped), and a vault-relative note path (`notes/design.md`). A graph node id is
not one of them: it is a row number, not a name a model repeats, so the note
path is the knowledge identifier the fold searches for. "Near-identical" is a
token-set comparison after lowercasing and punctuation folding: equal sets, or
three quarters of the union in common.

**What the log does not carry, stated rather than guessed.** No event holds the
model's assistant text, so an identifier that appeared only in the final message
is not observable and reads as unused; the later text searched is the text the
events do carry (a prompt, a cell's arguments and code, a cell's answer digest).
The finished row's `summary` is bounded, so `returned_bytes` is the size of the
answer the log kept, not the bytes on the wire. And as the section above says,
no producer writes an `mcp.call` row yet: this is the shape the fold reads, and
a test that folds a recording is the proof of the arithmetic, not a claim that
this build's logs contain it.

### The session's context, section by section

`replen_context::ContextUsage::project` folds a session's compile reports into the
session's total: the request budgets and spend summed, and one `SectionUsage`
per `SectionKind`, in `SectionKind::ALL` order. `used` and `share` are both sums
over the requests that carried the section, so the largest `used` names the
section that ate the window and `used / share` says whether it saturated its
ceiling. A session with no request is `0` calls and zeroes, not an empty vector;
a section the compiler cut still reports the bytes it kept, not the bytes it
wanted.

Prompt-cache read and write tokens are the provider's counts, kept per call in
`replen_telemetry::context::CacheUsage` and summed by `CacheReport::project`. The
ratio is `read / input` in whole percent, and it is **unknown** when no prompt
was reported: the denominator is missing, so `0%` would be a measurement nobody
took.

### These fields are not in the log yet

The report types are the session's shape, not a second log. The run dispatchers
hold the facts they read - `CellOutcome`'s artifact tails and result,
`replen_agent::Run`'s compile reports and the ledger's usage - but
`crates/replen-cli/src/run.rs` and `crates/replen-daemon/src/turn.rs` do not assemble
the report yet, and no event kind carries a cell's produced and delivered
bytes. The command projection (H9.2a), this context report and the namespace
delta are composed into one document, which `/statistics` draws. The daemon
publisher that emits the document is a separate item; until it lands a session
has no `statistics` fact and the view answers `client.unreported`. A
producer that writes the bytes into the session's own store would be a later
slice too. This section says so rather than pointing at a log that does not
hold it.

### What a client can compute

A client cannot run this projection: `EventEnvelope` carries `seq`, `session`,
`kind` and `data` - no `ts`, no `causation` - and neither `elapsed` nor
attribution is derivable from it. `H9.2f` therefore reads a **daemon-side
projection over the store log**, published as a `statistics` display fact, or
a wire change first adds `ts` and `causation` to the envelope. Until one of
the two lands, a client-side fold would be an approximation presented as a
measurement.

The context report is in the same position for a second reason: the envelope
carries no artifact bytes, no compile report and no ledger usage, so a client
cannot fold produced against delivered even with `ts`. The daemon is the one
reader that holds all three facts.

Because the projection runs where the log does and the result is a rendered
view, the statistics never enter the model's context.

### The statistics display fact

The view reads the projection from a `display` fact whose `kind` is
`statistics`; the daemon publisher that emits it is a separate item, and until
it lands the view answers `client.unreported`. The fact's `data` is the whole
document, and every member is required:

| Member                                                                 | Meaning                                                                                                                                                                    |
| ---------------------------------------------------------------------- | -------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `session`                                                              | the session the projection folds                                                                                                                                           |
| `commands[]`                                                           | the four kinds, each exactly once, in projection order                                                                                                                     |
| `commands[].kind`                                                      | `cell_statement`, `skill_invocation`, `tool_call` or `mcp_call`                                                                                                            |
| `commands[].calls` / `.finished`                                       | the started and finished rows of that kind                                                                                                                                 |
| `commands[].elapsed_ms`                                                | the summed `ts` delta, or `null` when a call did not pair                                                                                                                  |
| `commands[].failures[]`                                                | `seq`, `code` and `run` (or `null`), as the projection reports them                                                                                                        |
| `unattributed[]`                                                       | failures whose cause is not a command, in the same shape                                                                                                                   |
| `namespace[]`                                                          | one cell's `cell`, `run`, `added[]` (`name`, `kind`), `read[]` and `hidden`                                                                                                |
| `output.cells[]`                                                       | one cell's `produced`, and `delivered`/`saved` (or `null`)                                                                                                                 |
| `output.produced` / `.delivered` / `.saved` / `.unmeasured` / `.whole` | the session's totals                                                                                                                                                       |
| `cache.calls` / `.input` / `.read` / `.write`                          | the provider's prompt and cache counts                                                                                                                                     |
| `cache.read_percent`                                                   | `read / input` in whole percent, or `null` with no prompt                                                                                                                  |
| `mcp.servers[]`                                                        | `server`, `calls`, `tools[]` (`tool`, `calls`), `returned_bytes`, `elapsed_ms`, `used_downstream`, `unused`, `no_identifier`, `requeried`, `failed`, `empty`, `unmeasured` |
| `mcp.unparsed` / `.orphans`                                            | rows whose server could not be read, and finishes with no start                                                                                                            |

**`null` is the projection's `unknown`, and an absent member is malformed.** A
parser that read them the same way would report a missing measurement as a
zero, which is the one error the projection's own documentation exists to
prevent. The view that reads the fact is `crates/replen-tui/src/statistics.rs`;
it prints `unknown` for a null and refuses a malformed document with
`client.malformed`, naming the member.

The view prints four command sections and **no total across them**, because the
projection has no `total()` and a renderer that added one would be inventing
the number. `/statistics` takes no argument; asking the model to summarize the
numbers would be a different command and a prompt, and this one is neither.

## Session finish

`replen finish --session <id>` ends a recorded session the way `/statistics` reads
one: as a fold over the log, not a second store. It writes
`<root>/.replen/sessions/<id>/finish.toml` - the report document, with the schema
`replen.finish-report/1` - and `<root>/.replen/sessions/<id>/finish-prompt.md`, the
prompt the session's model is sent. `replend finish --report <file>` is the
headless sibling that reads such a document and writes the proposed diff.

The report is the H9.2 projection and the H9.2e judgments: `requests` counts
`model_call.started` rows; `commands` is the raw `tool_call.started`
distribution by tool name; `failures` is the projection's per-kind failures with
their typed codes; `verdicts` and `preference` are `JudgmentReport`'s. The
**context section share is absent** for a recorded log: the compiler holds the
compile reports and no event carries them yet (`H9.2c` measures the bytes;
`H9.2f` is the daemon-side reader), so the report carries no section row
rather than a fabricated share, and the observation engine derives one only
when a caller supplies the rows.

The prompt names only observations a named datum supports: a command called
three times where the **registry declares** an equivalent capability that was
not called; a typed failure code seen three times; a context section saturated in
every request; and every verdict whose claim and check disagree. When the
registry declares no equivalence the report prints the raw distribution and says
so. It never infers an equivalence from a name.

A clean session produces a report and no draft. A draft offered with no
observation is refused (`a proposal with no observation behind it is refused`)
before a file is written, and an unknown proposal kind is refused by name.
Promotion is not this document's step. A skill proposal is a real draft at
`.replen/skill-drafts/<name>/` that `reject`, `validate` and `promote` resolve; a
prompt or workflow proposal waits under
`.replen/skill-drafts/proposed/<kind>/<name>/` with its `before` digest and the
prompt's `before_version`; no code reads that layout yet, and a bridge that
applies it is a separate change. A proposal that fails keeps
`state = "draft"`; its numbers live in the verifier's report at
`.replen/improve/verdicts/round-<n>.json`.

The `finish` method is the same fold over the wire. It takes `session` and
`promote`, answered by `replen_cli::finish::finish_session` - the function
`replen finish` runs - and writes `finish.toml` and `finish-prompt.md` in the
session's directory under the daemon's own root. The answer carries the report
it wrote (`requests`, `commands`, `failures`, `verdicts`, the
`disagreements` the engine derived, and `preference` when one was recorded),
the two paths, and `proposal` when one was written: its `kind`, `name`,
`target`, the target's declared `version` for a prompt revision, the
`directory` it waits in, and the `body` that was written. A session that
proposes nothing answers no `proposal`, and a client says so rather than
drawing an empty diff.

**`promote` must be false.** It is the one step finish does not take, and the
field exists so a client that asks for it is answered rather than ignored: the
daemon refuses `promote: true` under `protocol.invalid_params` with the same
sentence `replen finish --promote` prints, and writes nothing. The TUI's surface
offers no promote action at all; it refuses the word before a request is sent.
The session's model leaves its draft at
`.replen/sessions/<id>/finish-draft.toml` (a `DraftInput` document), which is
where the method looks for a proposal, so a client never names a file.

## What a session cost

`replen cost --session <id>` is the money half of the same projection:
`replen_telemetry::CostReport::project` folds `model_call.started`,
`model_call.finished` and `budget.settled` rows into per-model and per-run
totals, and the verb prints them. It reads no clock - a call's latency is the
`ts` delta between its two rows - so the same log reports the same numbers
however long after the run it is read.

| Field                             | Derived from                                                                                  |
| --------------------------------- | --------------------------------------------------------------------------------------------- |
| `models[].calls` / `finished`     | the `model_call.started` and `.finished` rows naming that provider and model                  |
| `models[].input` / `output`       | the `input_tokens` and `output_tokens` of its finished rows, summed                           |
| `models[].latency`                | the `ts` delta between a call's two rows, summed; `unknown` when one call did not pair        |
| `models[].cache_hit_rate`         | **nothing**: `model_call.finished` records no cached tokens, so the rate is `null`, never `0` |
| `runs[].reserved` / `settled`     | the `reserved` and `actual` of the `budget.settled` rows naming that run, summed              |
| `runs[].interventions` / `denied` | the `permission.answered` rows naming that run, and how many of them said `allowed: false`    |
| `runs[].failures`                 | the `error.recorded` rows naming that run                                                     |
| `totals`                          | the sums of the rows above, plus `failures_without_run`                                       |

### Attribution stops at the run

The Work for this surface asks for cost **per item**. The log cannot answer it:
`budget.reserved` and `budget.settled` record the session and the run and no
item, so a fold groups by run and the report says `runs`, not `items`. The
ledger holds the item (`replen_budget::Attribution::item`); it is dropped at the
writer.

Naming the run a settlement came from is not attribution to an item, and
publishing a per-run, per-model table as per-item cost would be a number whose
inputs were chosen to make it come out. Making the row carry the item is a
producer change: a field on both budget rows, plus every constructor of them -
**16 sites** across `crates/replen-store/src/projection/budget.rs` (10),
`crates/replen-store/tests/common/mod.rs` (2), `crates/replen-store/src/projection/run.rs`
(2, both match arms), `crates/replen-store/src/projection/mod.rs` (1) and
`crates/replen-session/tests/resume.rs` (1) - none of which this item's scope
names. The field would also have to be `null` for every row already written,
because a settlement from before it existed cannot be re-attributed.

So the checklist row is **narrowed, not dropped**: what the log supports is
cost per run, per model and per session, and that is what the verb prints and
what it says it prints. The item-level row belongs to the change that adds the
field to the rows and updates those 16 sites.

### What a run took, not only what it cost

The Work's per-item list is four facts: total cost, retries, reviews and human
interventions. Two of them the log already carries, and the fold **counts**
them rather than declaring them away.

**Interventions** are human answers recorded in the event log; the old
`permission.answered` rows are decoded for replay but no new row is produced.
**Failures** are `error.recorded` rows, counted per run; the row's `run` is
optional, so one that names no run is counted in
`totals.failures_without_run` rather than dropped, because a failure that
vanished from a report would be an absence printed as a zero.

Two are **not** counted, and the report says so in its own output:
a **retry** is the second attempt after a recorded failure, and the log records
the failure and not the attempt that followed it, so the report prints failures
and never calls them retries; a **review** has no event kind at all, so a review
count is unknown until a producer writes one.

### The same six absences, stated once

`NOT_RECORDED` in `crates/replen-telemetry/src/cost.rs` is the list a report prints
beside its numbers, and it is the contract rather than a footnote: cached input
(so no cache hit rate), reasoning tokens (counted inside `output_tokens`),
money (the pool charges weighted tokens and credits, and the log records no
currency), the item above, a retry count (the log records the failure, not the
attempt after it) and a review count (no event kind records one). A surface that
drops the list is presenting an absence as a zero.

The **TUI is not this fold**. The F4 MONEY page
(`crates/replen-tui/src/spend.rs`) draws the ledger's own report from `budget.get`,
which does carry per-model `cache_read`/`cache_write` and a currency when the
ledger has one; the log fold and the ledger report answer different questions
from different inputs, and the page is the ledger's. There is one cost view, not
two: a second page beside `spend.rs` would be the same question asked twice.

### The exported document

`replen cost --json` prints one JSON document, rendered by hand in
`crates/replen-telemetry/src/export.rs` over the canonical `replen_events::Json` the
event crate already owns. It carries a `schema` member that a reader looks up
**by name**; `Json::object` is a `BTreeMap`, so the members emit sorted and the
version is not the first one:

```
{"models":[…],"not_recorded":[…],"runs":[…],"schema":"replen.cost/1",
 "session":"…","totals":{…}}
```

The version rule is `EVENT_SCHEMA`'s: a member may be **added** without a new
version, because a reader looks members up by name and ignores what it does not
know; a member may not be renamed, retyped or removed without one. An unknown is
`null`, never `0`. No prompt body, tool argument, tool summary, file content,
permission reason, failure message or credential is in the document: every
member is a count, a name, an identifier, an elapsed time or `null`.

`serde` is deliberately not a dependency of `replen-telemetry`: the document has one
encoder, and a derive would be a second.

### The fixture

`.replen/sessions/` is gitignored, so a clean checkout has no log and an evidence
command would report an empty session. `replen cost --session fixture` therefore
reads a fixture log built into the command
(`crates/replen-cli/src/cost.rs`, the `FIXTURE` constant): one canonical JSON row
per line - `seq`, `ts`, `actor`, `kind`, `body` - with each body handed to
`Payload::decode`, so the fixture is a log and not a second format. Every other
session name reads
`<root>/.replen/sessions/<id>/events.sqlite` through the store's verified read-only
open, which is `replen replay`'s path.

## Turns

`session.prompt` accepts the input and answers with the run that now carries
it; the turn itself arrives on the event stream. The daemon drives
`replen_agent::Agent` on its own thread, so the prompt call returns before the
turn ends and `session.cancel` can arrive while it is still running.

The daemon publishes these kinds for one run. `data` is the daemon's, so a
member may be added; a client that does not know a kind ignores it.

| Kind                 | `data`                                                                                                                                                                                                                                                                                            |
| -------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `prompt.submitted`   | `run`, `text`, `origin` - `user` for the owner, `job` for the harness's wake turn; `system_kind` - `wake` or `goal` for a job turn                                                                                                                                                                |
| `prompt.injected`    | `run`, `text`, `origin` - a queued steer prompt appended as a user turn at a model boundary                                                                                                                                                                                                       |
| `run.started`        | `run`                                                                                                                                                                                                                                                                                             |
| `tool_call.started`  | `run`, `call`, `tool`, `arguments`                                                                                                                                                                                                                                                                |
| `display`            | `run`, `kind`, `data`, `origin` - one typed display fact (`ADR-0009`)                                                                                                                                                                                                                             |
| `tool_call.finished` | `run`, `call`, `tool`, `ok`, `summary`                                                                                                                                                                                                                                                            |
| `context.round`      | `run`, `call`, `attempt`, `model`, `messages[]` - the exact messages one attempt sends, each with `role`, `text`, `tokens_est` and optional `meta`; `outline[]` - labeled client jump targets with `id`, `label`, `kind`, `role`, `message`, `start_line`, `end_line`, `tokens_est` and `preview` |
| `turn.delta`         | `run`, `call`, `attempt`, `text` - one coalesced batch of one attempt's answer, published while the turn runs                                                                                                                                                                                     |
| `reasoning.delta`    | `run`, `call`, `attempt`, `text`, `elapsed_ms` - one displayable provider reasoning summary fragment for one model call, kept separate from answer deltas; `elapsed_ms` is measured from the request that opened the attempt                                                                      |
| `reasoning.block`    | `run`, `call`, `attempt`, `kind`, `displayable`, `elapsed_ms`, `seconds` - one completed provider reasoning block; opaque/unavailable blocks are labelled rather than invented                                                                                                                    |
| `reasoning.finished` | `run`, `call`, `attempt`, `elapsed_ms`, `seconds` - the final duration of one displayable reasoning span, published once when the model moves on to text, a tool call, a completed block or the run end                                                                                           |
| `error.recorded`     | `run`, `code`, `message` - a run that failed                                                                                                                                                                                                                                                      |
| `run.finished`       | `run`, `stop`, `turns`, `tool_calls`, `weighted`                                                                                                                                                                                                                                                  |
| `spend.checked`      | `action`, `resource`, `decision`, `code` - pre-spend gate audit (no prompt or credential)                                                                                                                                                                                                         |

A reasoning span opens when the attempt's request is sent, after
`context.round`, and not at the first displayed fragment: the wait for the
provider's first token is part of the thought's duration. A span that never
produced a displayable fragment publishes no `reasoning.finished`.

`stop` is the closed set's **spelling**: the wire member is one of the ten
strings `replen_proto::Stop` names, and `integration/ai-manager/contract.json`
records them in that order. A string is all the wire carries, so what a client
gets depends on how it reads it. A client that links `replen_proto` gets the type
and matches the variant, and a variant added to the enum reddens that `match`
until the client decides what the new stop means. A client that speaks only the
wire gets the string, and can branch on a spelling this document does not
define - a newer minor's. This build reads such a spelling as `Stop::Unknown`,
keeps its text, and still ends the turn. Its members are `stop.answer`,
`stop.length`, `stop.filtered`, `stop.cancelled`, `stop.limit.turns`,
`stop.limit.wall_clock`, `stop.limit.tokens`, `stop.limit.tool_calls`,
`stop.budget` and `failed`.

`failed` is the one member outside the `stop.` prefix: the run could not be
carried out, and the `error.recorded` before it carries the cause. This daemon
publishes only the ten. **A failed run is not a refused prompt**: the prompt
was accepted, the failure is an event, and a client tells the two apart by
where it reads them.

A session turn carries the reasoning effort the reader chose for that
session through the `effort` method: the daemon stores the validated
level per session and applies it to every model call of the session
turns, including after a provider fallback. The level is validated
against the catalogue of the model the daemon will actually call: a
level outside its `efforts` list, a level the wire vocabulary cannot
spell, and any choice for a model offering none are refused naming
the level and the model, never silently mapped to another level. When
a provider refuses a carried level at request time, the
`error.recorded` message names the level and the model beside the
provider sentence. Workflow-host turns do not carry the session
effort today; the claim covers session turns.

### Jobs

A capability call the model defers (`call(background=True)`) is a **job**. The
daemon registers it before the bridge starts it, the cell may end, and the job
outlives the turn that started it. The daemon publishes four kinds beside the
run's own, and one flush record for the turn a job wakes:

| Kind            | `data`                                                                                      |
| --------------- | ------------------------------------------------------------------------------------------- |
| `job.started`   | `run`, `id`, `capability` - the deferred call was registered                                |
| `job.progress`  | `run`, `id`, `capability`, `line`, `elapsed` - one line, in milliseconds                    |
| `job.milestone` | `run`, `id`, `line`, `index` - a matching `wake_on` line that may start a turn              |
| `job.finished`  | `run`, `id`, `capability`, `exit`, `digest`, `artifact`, `elapsed` - the one terminal frame |
| `jobs.flush`    | `run`, `reason`, `ids`, `order` - the record of one turn boundary                           |

`id` is the kernel's call id (`call-<n>`); `run` is the run whose kernel
registered it, because call ids restart with every kernel. `exit` is one word -
the process exit code as text, `timeout`, `ok`, or the typed refusal code -
`digest` is a bounded one-line rendering of the value or the refusal, and
`artifact` names a file when the capability returned one. A terminal state is
idempotent: a kill racing an exit, or a process reaped twice, is one
`job.finished` and one flush.

**Progress is for the operator, not the model.** A `job.progress` line updates
the TUI and never starts a turn. Only a declared `wake_on` milestone, under the
job's `wake_mode = milestones` and its `wake_cap` (default 3), publishes
`job.milestone` and queues a wake. A line that arrives after the terminal frame
is late and is dropped.

**The flush is recorded, not recomputed.** The log carries **one** `jobs.flush`
for a turn boundary, never one per flush - an `ignore` policy contributes none,
because it wakes no turn - so a replay makes the same turns and never
re-coalesces by a live clock. Every record a boundary produces folds into that
one message: an instant result that finishes with others before the boundary, a
group the sweep closes on its window, and a flush that finished while the turn
was running are one record for the batch, not one per job. `reason` is the
strongest of the folded records, in the order `error` > `timeout` > `all_done`
(a cancellation that interrupts is the `error` class). `ids` lists every job
the record covers in **completion order** - the order `job.finished` wrote
them, whatever order the records reached the boundary - including the tail a
batch cap leaves for a later turn. `order` is the turns the batch is delivered
as: one inner array per wake turn, each in delivery order. An `interrupt` flush
moves the report that caused it to the front of `order` but leaves `ids` in
completion order. A flush that the `batch_cap` splits is still **one message**:
`order` carries the chunks, and the boundaries that take the next chunk do not
write a second record. A replay follows `order` and delivers each inner array
as one turn.

**Delivery waits for the turn boundary.** A job that finishes while a turn is
running is held in the session's completion book and delivered after
`run.finished`, coalesced with the reports that reached the same boundary. A job
that finishes after its turn's window has closed - or after the session ended -
is **not delivered**: the daemon publishes no `job.finished`, writes no
`jobs.flush`, and starts no wake turn for it. The turn boundary is the delivery
clock; it is not a live timeout that can be re-evaluated on replay.

**The budget is wall clock.** A job is given what remains of the run's wall
clock at the job's own start, and the agent's limit and the job's deadline are
the same meter. No crate owns a CPU meter today, so a CPU-bound job is bounded
by that wall clock exactly as a waiting one is; a job past its budget is killed
with `tool.cancelled` and the budget reason in its digest. A separate CPU
allowance would be a second budget: it needs an item naming the CPU meter and
its evidence, not a silent second clock here.

**A cancel reaches one job.** `session.cancel` with `job` names one deferred
call by the id `job.started` carried and stops that job alone: the daemon finds
the run's registered handle for it, records the one typed terminal state with
the `requested` reason, and the cell's `wait` wakes with `tool.cancelled`
before `cell_timeout`. The run's own cancel token is not set, so the next model
frame still runs, and the terminal `job.finished` (and any `jobs.flush` the
finish contributes) is the same event every other finish carries. `job` and
`run` may be sent together: call ids restart with every kernel, so the job table
is keyed by the pair and `run` selects whose `call-1` is meant. The table lives
with the run thread and is shared by its wake turns; a job registered by a run
whose row has ended is no longer addressable and answers `details.state =
unknown`. Without `job` the frame keeps its meaning: it stops the run, and the
teardown then stops the jobs within `cell_timeout`.

One frame, not a second verb: the job's locator is the session, the optional run
and the call id, two of which `session.cancel` already carries; a new method
would duplicate that locator and make every client learn a second cancel for the
same control. The capability's declaration is honoured: `cancellable: false`
means a stop of that job is refused with `protocol.invalid_request` and
`details.state = not_cancellable`. An unknown job id is the same code with
`details.state = unknown`; a job that already settled is
`details.state = finished`, because the first terminal state wins and there is
nothing left to stop. The run's own cancel still answers `cancelled: false`
when no run is in flight; a named job is never reported as a quiet `false`.

### Workflow runs

`session.workflow` starts one workflow for a session and one board item. The
params are `session`, `item` and an optional `workflow` name (`board` when
absent); the result is the run, the document's name, its `content_hash` and
whether the loaded graph is sealed. The daemon resolves the document through
the workflow layer and the trust record **before** it mints a run id: the
built-in board and audit are not gated, and a workspace or project document
whose `workflow:name@path` artifact is not accepted is refused with
`trust.not_accepted`, naming the artifact, with no run and no model call.

A workflow run publishes its own kinds beside the ordinary `run.started`:

| Kind                | `data`                                                                           |
| ------------------- | -------------------------------------------------------------------------------- |
| `run.started`       | `run`                                                                            |
| `workflow.started`  | `run`, `workflow`, `hash`, `sealed`, `item`                                      |
| `workflow.step`     | `run`, `node`, `outcome`, `edge?`, `next?`, `finished?`                          |
| `workflow.finished` | `run`, `state`, `steps`, `item`, `detached`                                      |
| `question.asked`    | `question`, `prompt`, `options`                                                  |
| `question.answered` | `question`, `state` (`answered`, `declined` or `cancelled`), `index?`, `source?` |

`workflow.step` is one node entry: `outcome` is `succeeded`, `failed`,
`refused`, `timed_out` or `completed`; `edge` is the transition taken, `next`
the node it moved to, and `stop` the typed code that stopped the node when none
was. `workflow.finished` is the terminal event; `state` is `completed` or the
executor's typed code (`workflow-gate-red`, `workflow-unsealed-done`,
`workflow-bound-reached`, ...). `detached` is true when a deadline stopped an
effect and a process outside the effect's process group was still alive after
the group kill (ADR-0015). It is a measurement at the deadline: false means
"none observed", not "none exists". The daemon stores the executor's `RunReport`
and its `RunTrace` for the session before the terminal event, so `workflow.graph`
answers with the run a client just watched; the item's state, commit, verdict
and outcome remain the
board's commands, and the item's `workflow:` line is written by the host.

### The answer's cadence

`replen_agent::Agent::run` takes a sink (`replen_agent::Sink`) and calls it once per
text frame, at the moment the frame is pulled from the provider's stream. The
daemon's sink publishes those fragments as `turn.delta`, so the answer reaches a
subscriber while the provider is still talking, not after the turn settles.

The daemon batches the fragments rather than publishing one event per token. The
batch is the unit `turn.delta` carries, and the rule is:

- **A fragment that follows a pause closes the batch that was waiting and is
  published at once, alone.** A pause is `100 ms` since the previous fragment,
  and the run's first fragment counts as one. A slow provider therefore costs
  one event per frame, which is the least a streaming answer can cost.
- **A burst is collected until the next fragment arrives with the batch already
  `100 ms` old, or until adding it would pass `512 bytes`.** Five hundred and
  twelve bytes is roughly a hundred ordinary tokens, which is more text than a
  reader gets through in a hundred milliseconds; the age is what keeps a
  continuing burst from growing into one event per second. The age is checked
  **when a fragment arrives**, not by a timer: a provider that goes silent keeps
  its last batch until it speaks again, a new attempt starts, or the run ends,
  so the daemon promises a bound on how much one delta carries and not that a
  delta arrives during silence. A batch is never split: a single fragment larger
  than the cap is one delta of its own.
- **An attempt boundary closes the batch.** A retry starts the answer again, and
  the abandoned attempt's waiting text is published under its own attempt before
  the retry's first fragment is appended.
- **Every other event of the run flushes the batch first.** A delta published
  after `tool_call.started` would draw the model's narration under the call it
  introduced, so `tool_call.started`, `display`, `tool_call.finished`,
  `error.recorded` and `run.finished` all close the batch before they are
  published. That is also why `turn.delta` never arrives after `run.finished`:
  the terminal event is emitted by the same path that flushes the batch.

`seq` is the hub's, exactly as for every other event: a delta is an ordinary
event of the run, not a side channel.

**A retry is a new attempt, and the deltas say so.** `call` counts the run's
model calls from one and `attempt` counts the tries at that call. The text a
failed attempt produced is still published, because the model did say it and a
client may already have drawn it; it is not part of the answer. The answer is
the deltas of the **last attempt** received for a call, concatenated in `seq`
order - not every delta of the run. A client that draws text keeps the attempt
number and starts a new reply (or replaces the open one) when it changes. The
same rule covers a **failed** run: its partial text is published under the
failing attempt, and the `error.recorded` that follows it is the reason it
stopped.

`run.finished` carries `turns`, `tool_calls` and `weighted` on **every** stop
reason, including `failed`. The counts are the run's own record, which the agent
loop hands to the daemon on the failure path too: a run whose stream failed after
a billed model call reports that call, not zeros.

`tool_call.started` is published before the cell runs, but the `display` facts
and the `tool_call.finished` for that cell are published when `kernel.execute`
returns, so a cell's facts arrive together at its end rather than while it runs.

A prompt is refused, before a run id is minted, with one of these codes:

| Code                       | Class       | When                                                                              |
| -------------------------- | ----------- | --------------------------------------------------------------------------------- |
| `protocol.unknown_session` | terminal    | the session does not exist                                                        |
| `protocol.unknown_agent`   | terminal    | the session's `agent` is not a role this build knows                              |
| `provider.not_admitted`    | needs-human | the daemon has no provider configured                                             |
| `budget.exhausted`         | needs-human | the pool cannot promise one ordinary turn                                         |
| `protocol.invalid_request` | terminal    | a run is already in flight for the session, or another process holds its run lock |

`session.cancel` carries the session and, optionally, the run. Absent means
the session's in-flight run. With `job` it names one deferred capability call
and stops that job instead; the "Jobs" section states that path, its refusal
codes and why it is a member rather than a second verb. Without `job` it answers
`{cancelled}` - `false` when nothing was running - and a true answer reaches the
agent's own cancel token and the kernel's interrupt frame, so the provider's
stream and the running cell both stop. The stream then settles with
`stop.cancelled`. A background job is not reached by that frame directly: the
teardown stops it within `cell_timeout`; the per-job member is what reaches one
job immediately and leaves the run alone.

Once `run.finished` is on the stream, `session.cancel` answers `false` for that
run: the daemon marks the run settled before it publishes the terminal event, so
a client that reads the end of a turn and immediately cancels is never told it
cancelled a run that already finished. The run stays on the session until that
event is queued, which is what keeps a second prompt from interleaving with the
first turn's last events.

## One writer per session

A session's directory and its artifact tree have one writer at a time, and the
rule covers **both entry points**: a daemon run and a headless `replen run`
against the same session are not two writers. The two entries do not share one
log: the daemon's event log is the in-memory `Hub` log (`HubState.log` in
`crates/replen-proto/src/server.rs`), while a headless run keeps
`<session>/events.sqlite` on disk. What they share is the session directory,
which both write into - the cell artifacts under `out/` and the stderr logs are
names in it - and the lock keeps that tree to one writer.

- The writer holds `<session>/run.lock` with an exclusive `flock`, opened
  through the session directory's pinned descriptor. The file is created on the
  first run and reopened by every later one; its existence is not the lock.
- The daemon takes it in `session.prompt`, **before the run id is minted**, and
  holds it until the run's terminal event has been published. A refused prompt
  therefore never names a run that did not exist. `replen run` takes the same file
  before its body directory exists and holds it until the run's facts are
  appended.
- Contention is `protocol.invalid_request`, the row the prompt refusal table
  already carries: a second prompt is refused before a run starts. The headless
  verb exits 2 with the same rule. Either refusal **names the writer that holds
  the lock**, from the record below, so "the daemon" and "a headless run" are
  distinguishable to the person reading it.
- The holder record is one ASCII line, `<writer> <pid>`, where `writer` is
  `daemon` or `replen-run`. It is advisory: the `flock` is the rule, and a record
  that cannot be read or parsed is an unnamed writer, not a free lock. A writer
  that dies between taking the lock and writing its name still held it while it
  lived.
- The kernel releases the lock when the process holding it exits, including a
  crash. There is no pid to trust and no stale lock to reap, and no second lock
  or marker file over the same state.

A headless run names a session the daemon created by its **identifier**
(`replen run --session sess_...`). The identifier is a safe path component, and
both entries spell the directory `.replen/sessions/<identifier>/`. A short name
still derives an identifier, and then the directory is the **name** rather than
the identifier, because a directory called `headless` is what a person can find;
the log's `session` member is the derived identifier, and
`replen replay --session <name>` reads that directory. The daemon always spells the
identifier, so a session it created is addressable by a headless run without
decoding anything.

## Refusals

Every refusal carries a JSON-RPC integer in `error.code` and the envelope from
`docs/errors.md` in `error.data`: a stable string `code`, one sentence, structured
`details`, a derived `retryable` and an optional `correlation_id`. A client
branches on the string, never on the message. The `protocol.*` rows are listed in
`docs/errors.md`.

The same envelope crosses the kernel wire in a `return` frame, and its `call`
field and its `error.correlation_id` are both written from the `call` event
being answered, never from a handler. A capability handler is given the cell
and the deadline, not the call id, so it cannot supply one; the supervisor
fills it before the frame is validated. The MCP projection obeys the same
rule: it has no supervisor, but `tools/call` reaches the same `Bridge::call`,
which overwrites a handler-supplied id with the call's before the adapter
projects the envelope. The adapter neither fills an empty id nor keeps a
supplied one, so a refusal on either surface names the request it answers.

## Backpressure

The per-client queue is bounded, and a subscription's replay is one **page** of
it rather than the whole backlog: a page holds at most `queue - 1` events,
because one slot of the queue is the subscription result itself. The result
answers both questions a paging client has, directly:

- `cursor` is the sequence of the **last event this page delivered**, or `from`
  when the page was empty. It is filter-relative, not the head of the log: the
  head may be an event this subscriber can never receive, and a client comparing
  its last event against the head would then page forever without catching up.
- `more` is whether the log holds further events **matching this filter** past
  `cursor`. `false` means the client has every event matching its filter as of
  registration; live events still follow on the subscription.

So the paging loop is: subscribe from `cursor`, drain the page, and stop when
`more` is false. Nothing is refused and nothing is skipped, which is why there is
no "your cursor is too old" refusal in the code set: refusing would have forced
the client to invent a cursor, and any cursor it invented would have lost events.

**The invariant, which is tested:** a client that repeatedly subscribes from
`cursor` with the same filter reaches a fixed point - eventually `more` is false
and `cursor` equals the last sequence it received. That must hold with a filter
set, including when the log's tail belongs to a session the filter hides, and
including when nothing matches at all.

A subscriber that stops _reading_ is a different case, and it is disconnected
rather than buffered: its cursor is still in the log, so reconnecting from it
fills the gap. The daemon shuts the socket down rather than leaving a reader
waiting, so an overflowing client costs its queue and then nothing. That
shutdown is proven at the trait level - a recording `Disconnect` in the tests
asserts it is called once when the queue overflows - rather than end to end: an
end-to-end version needs a socket small enough to block the writer, and `std`
does not expose `SO_SNDBUF`.

What a connection costs while it is healthy and quiet is stated rather than
promised away: one reader thread, one writer thread and one bounded queue. A
client that connects and sends nothing parks two threads, which is the ordinary
price of a blocking accept loop. There is no idle timeout, deliberately: a
client that waits between prompts is behaving correctly, and reaping it for
being quiet would break the case the protocol exists to serve. The disconnect
above is for a client that has stopped _reading_, which is a different thing.

## The test selection

Three capabilities answer one question - which tests can see a change - and one
command line mirrors them. The capabilities cross the kernel wire as
`knowledge.*` capabilities, on the REPL bridge and on the MCP projection,
through the same handler, so the two surfaces cannot disagree. The same
selection also answers the client methods `tests` and `symbols`, described after
this section, from the graph's own walk: the capability and the method cannot
answer differently.

- `knowledge.tests_of` takes a symbol (`project`, `key`), an optional `depth`
  (default two, at most eight), `no_limit` and `head`, and answers
  `direct` and `transitive` rows (the edge kind that starts the path and the
  hop count), `unattributed` tests (no symbol owns them; they always run), and
  `unknown` blind spots. The seven a static graph cannot close - a dispatch
  table, a fixture, a data file, an environment variable, a CLI entry point, a
  generating macro, test order - are named in every answer, even when nothing
  was observed, because an empty `unknown` would be a claim of completeness.
- `knowledge.tests_for_diff` takes the changed `paths`, maps them to the files'
  symbols, unions their selections, always adds the unattributed tests and
  caps the attributed rows with a named `diff_cap` cut. A path the graph does
  not index is a named blind spot, never a skip. The revision form is the
  command line's, because the graph crate does not run git.
- `knowledge.symbols_of` is the inverse: a test's reach, for explaining a
  failure. Only a symbol of kind `test` is accepted. It takes the same optional
  `head`, and refuses a graph built from another commit exactly as
  `knowledge.tests_of` does.

The producer of those rows is extraction, and it marks the tests the three
runners collect: a Rust function carrying `#[test]` or `#[cfg(test)]`, a pytest
`test*` function in a file pytest collects, and a Node `describe`/`it` block in
a test module. A `describe` block is a scope, not a case: it qualifies the names
inside it and is not counted in `suite`, because there is no body the runner
executes for it. The runner is not stored - it is the file's language, derived
the same way on both sides - and the edges are the ones a single file can see: a
call, a macro invocation, a re-export, a pytest fixture named in a signature,
and a name bound as a value. The indexer's extractor is the real tree-sitter
adapter, not a test double, so a production index produces these rows. A name
with no match or with more than one candidate is not an edge, and a dynamic path
is not an edge either: the blind spots are the answer for those, and a test with
no attribution edge is `unattributed`, which always runs. A call into another
file is the case in between: the extractor records the name it could not place,
and an answer about a symbol of that name carries a `cross_file` blind spot
naming it rather than returning an empty set that looks complete. The recorded
set is bounded: a file keeps at most its first 64 unplaceable names and a capped
file says so, so an answer about a project with a capped file carries an
`unresolved_truncated` blind spot naming how many files were capped - a dropped
name is reported rather than silently missing. Only the queried project's rows
are read, and the match is on the name's last segment, so a common name such as
`get` can produce many `cross_file` rows; ranking them is a later item, and the
rows are honest rather than deduplicated by guess. The tier
writes only the edges a test or a fixture can reach in that file; code no test
can see gets no attribution edge, which leaves every other reader's answer
unchanged and the rest of the call graph to the resolver. A full index pass
stamps the commit it walked and the clock in the graph's `meta` rows; a pass
that did not walk the whole workspace stamps nothing, and neither does a pass
that lost a file to the extractor, because it cannot claim the rows it did not
read. The stamp is what `head` is compared with: a disagreement is refused, and
a graph with no stamp answers with `no_commit` rather than pretending to be
fresh.

The command line is `replen tests for <project:key>`, `replen tests since <rev>` and
`replen symbols of <project:key>`, with `--root`, `--depth`, `--no-limit` and
`--head`. The three forms are answered in process by `replen_cli::selection`, the
same shared functions the daemon's `tests` and `symbols` methods call, so the
command line and the TUI cannot drift into two selections. Each option belongs
to a command and an option outside its list is refused, never dropped: `--depth`
belongs to `tests for` and `symbols of`, `--no-limit` to `tests for`, and
`--head` to `tests for` alone.
`tests for` reads the checkout's own `HEAD` unless the caller names one, `tests
since` always reads it, and `symbols of` always reads it and takes no `--head`
of its own; all three refuse a graph whose recorded commit disagrees with it,
in both directions, because a test set or a test's reach read from another tree
is a wrong answer rather than a small one. A revision is resolved through
`git diff --name-only` **and** `git ls-files --others --exclude-standard`, so a
file the index has never seen is selected rather than silently omitted; a path
the graph does not hold is a named `unindexed` blind spot.

**Every answer carries the same sentence: a subset for iteration; the merge
gate runs the full suite.** A selection is regression-test _candidate_
selection, and no surface may present it as a substitute for the gate. The
graph records the commit it was built from; a caller that names another one is
refused, because a test set read from another tree is a wrong answer rather
than a small one. A graph that recorded no commit is answered with a `no_commit`
blind spot: unknown freshness is not freshness.

The human render is the wire form's facts, not a summary of them: its `graph`
line carries the recorded commit, the index time, the age, the depth the walk
used, whether that depth was clamped and how many tests the suite holds
(`depth`, `clamped`, `suite`), and the inverse answer carries `depth` and
`unattributed` in their place. A `no_limit` answer at half the suite or more is
named `suite_share` on the `cut` line with nothing dropped, beside the `warn`
line that says how much of the suite it is. Two renders of one answer differ
only in `age_ms`, which is measured from the clock.

`tests` and `symbols` are the two protocol methods over that selection. The
daemon answers both from `replen_cli::selection`, rooted at the workspace it owns:
`tests` takes `paths` and answers one row per attributed and unattributed test
plus a `unknown` blind spot row per gap, `symbols` takes one `test` identity
and answers the symbols it reaches. Each test and symbol row carries the
zero-based declaration `line` the graph holds, so a client can open the file at
its line; a client adds one before opening an editor. The `detail` on a blind
spot row is why nothing reaches the path - an unindexed file, a dispatch table,
test order - never a bare label. The `claim` is the graph's sentence and is
always present: a surface that drops it must not present the rows as a gate.

## What this document does not decide

- Wire encoding of binary artifacts. Bytes stay on disk; the event carries a
  path and a digest.
- How long an artifact is kept. That is the writer's rule, not the protocol's:
  a provider response body lives under `http/<run>/` and a run keeps the two
  sets before it, removing the rest at its start (`docs/providers.md`). The
  event stream never promises a path is still there.
- Authentication beyond file permissions. v1 is loopback, one owner, and the
  socket's `0600` mode inside a `0700` directory is the boundary: there is no
  token, no peer credential check and no TLS. A second principal that can read
  the socket file can speak the protocol, and nothing here would notice.
- The shape of a plan projection, an event payload or a permission rule. Those
  belong to `replen-plan`, `replen-events` and `replen-permissions`, and are versioned by
  `SCHEMA`.
- Which methods the daemon answers today. `replend serve` implements `hello`,
  `session.create`, `session.ensure`, `session.list`, `session.resume`,
  `session.prompt`, `session.cancel`, `subscribe`, `budget.get`, `agent.card`,
  `board.status`, `graph.overview`, `graph.view`, `graph.node`, `graph.rebuild`,
  `tests`, `symbols`, `workflow.graph`, `config.explain`, `config.set` and
  `permissions.explain` from an in-process
  registry, the agent loop, the ledger, the graph index, the workflow layer and
  the permission broker. It refuses `plan.get`, `run.list` and `run.get` with
  `protocol.unsupported_method` until the plan and the run readers exist.
  There is no interactive permission ask: a capability whose policy answers
  `deny` returns the typed refusal, and there is no pending question to answer.
- Which capabilities the daemon registers. Every run declares the `fs`,
  `search`, `proc`, `http`, `mcp`, `vault`, `knowledge` and `lsp` namespaces on
  the bridge its kernel answers through (a workspace with no vault omits
  `vault`); a namespace it has not declared is resolved dynamically by the
  runtime and refused by the bridge by name, with the declared list, rather
  than being silently absent from the model's world. The HTTP capability's
  client allowlist comes from the workspace's `[network] allow` entries and its
  permission decision from `net.http`; an empty allowlist reaches nothing.

## The workflow graph

`workflow.graph` is the one read a client has for a run. The daemon resolves the
workflow layer with `replen_config::workflow` (built-in, global, workspace,
project), parses the winning document with `replen_plan::workflow` and projects the
run with `replen_orchestrator::workflow::RunTrace` - the executor's own
`RunReport` plus the start, end and per-step stamps the host measured. A client
never names a file, a document or a layer, and it holds no second graph.

The result is bounded at 128 node cards and 256 edges. `total_nodes` and
`total_edges` are what the document holds; `cut` is true when the page dropped
something, and the client says `graph cut at N` on the line that draws it.

A node card is `id`, `label`, `kind` (`script`, `agent`, `gate`, `human` or
`record`), `state` (`pending`, `running`, `ok`, `failed`, `skipped` or
`waiting`), the command or role and model, the retries spent of the declared
bound, the elapsed time and cost when the host measured them, the inputs and
outputs, and the typed reason that stopped it. A node the run never entered is
`pending`; the node the run is at is `running`, or `waiting` when it is a human
approval; a bound that was reached is `failed` with `workflow-bound-reached`.

An edge carries its name (`on_success`, `on_error`, `on_refusal`, `verdict
pass`, `verdict fail`, `retry`, `loop`, `on_timeout`, `always`), the condition
the layer declared, the bound on a `retry` or `loop`, and whether the trace
took it. The client draws the error and retry branches dashed and a declared
loop as a return line, never as a footnote. `run` is absent when the daemon has
no trace: the graph is then the layer's document with every node `pending`, and
no step or retry is invented.

## Python terminal protocol projection

The terminal-first clients consume daemon-owned versioned records: `replen.terminal.v1`
summaries, `replen.terminal-run.v1` runs, `replen.terminal-snapshot.v1`
envelopes, `replen.terminal-delta.v1` events and `replen.terminal-event.v1`
run/notification/semantic records. Snapshots carry chat/caller scope, ordered
terminals with state/cursor/unread/purpose/owner read-only projection, tombstones,
subscriptions, pending notifications and a bounded budget; deltas carry monotonic
sequence, terminal id, cursor and event. Reconnect rebuilds the identical
transcript from snapshot plus deltas strictly after the cursor.

JSON terminal tools (`terminal_create`, `terminal_run`, `terminal_read`,
`terminal_wait`, `terminal_notify`, `terminal_status`, `terminal_list`,
`terminal_interrupt`, `terminal_terminate`, `terminal_update`, `terminal_start`) and
Python `replen.terminal.<method>` calls share identity, ordering, journal spans
and authorization; host tool call ids are the idempotency key. Observer snapshots
are read-only and observer mutations return typed `terminal.read_only` or
`permission.denied` journaled refusals. Notifications carry status/cursor only;
Web deep links use `/?session=<chat_session_id>`. UI rendering sanitizes ANSI/HTML/
links/images and bounds transcript/replay output; rendered UI events never enter
model context. Replay modes are exact recorded review, recorded fork replay and
live re-execution with divergence reports; original journals are immutable.
