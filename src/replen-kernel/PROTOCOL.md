# Kernel protocol

Status: **implemented.** `R2.1` designed it and wrote the supervisor. The protocol
lives in `crates/replen-kernel/src/protocol.rs`; `crates/replen-kernel/src/supervisor.rs`
is the loop that reads it and `python/replen_runtime` is the peer that speaks it
(`python/replen_runtime/stub.py` is the protocol fixture the conformance suite
drives). This document is the contract. If the two disagree, the code is the bug:
`crates/replen-kernel/tests/protocol_conformance.rs` reads the frame, field, nested
object and cap tables below and fails when the encoder or the constant and this
file drift apart. The descriptor table is the one table it does not read: there
is no encoder for a descriptor until the bridge publishes one (`R2.4`), so that
table is documentation rather than a checked claim.

What this is: the one wire between `replen-kernel` and the CPython runtime it
supervises, for one agent run.

What it is not: the client protocol (`docs/protocol.md`, owned by `F0.6`, spoken
between a client and the daemon), a public API, or a second protocol. A client
never speaks this wire and a runtime never speaks that one. There is exactly one
kernel protocol and this is it.

`R2.1` built the frame set and the supervisor. `R2.2` added the two frames a
namespace needs to outlive its process - `snapshot` and `restore` out, `snapshot`
and `restored` in - and the interpreter that answers them. `R2.4` added the three
frames a capability call needs - `call` and `abandon` in, `return` out - because
the determinism boundary is a property of the host and a cell has to be able to
reach it and be told no. `P1.12` added `display`, the frame a cell writes when it
has something to show rather than something to say (`ADR-0009`). `H9.2b` added
the `done` frame's `namespace` member, because the delta a cell leaves in the
namespace is the one fact about a cell that only the interpreter can observe.

## Transport and framing

- **stdin and stdout of the runtime process.** The host writes requests to the
  child's stdin and reads events from its stdout. No socket, no port, no
  handshake over the network: the process boundary is the transport.
- **One JSON object per line**, `\n` terminated, UTF-8, no `Content-Length`.
- **A frame never contains a literal newline.** A string with a newline in it
  travels escaped (`\n`, two bytes) and arrives intact. The writer refuses a
  frame that would break the rule rather than trusting the serializer.
- **A frame string is one the reader can carry.** The frame is UTF-8, so the
  writer escapes a lone surrogate (`\ud800` as the six characters that name it)
  before framing. `serde_json` refuses an unpaired surrogate escape and a
  refused frame closes the stream; the escape is the writer's because a value,
  an argument name and an exception message all reach the wire as strings.
- **A frame is bounded** at `MAX_FRAME_BYTES` (26 MiB), which is derived from
  the caps below rather than picked:

  ```text
  2 * 1,048,576 characters * 12 bytes  = 24 MiB  (an error's two capped strings)
  + 1 MiB                                        (a result artifact's path, ids)
  + 1 MiB                                        (the frame's own keys and counts)
  ```

  The derivation is a `const` assertion in `protocol.rs`, so an edit that
  shrinks the bound below a permitted frame fails the build. The reader stops
  accumulating at the bound instead of growing an allocation: a runtime that
  never sends a newline costs one frame and then a typed refusal.

- **A malformed request is survivable; a malformed event is not.** The runtime
  answers an unreadable _request_ with a `protocol_error` event and keeps
  serving, because one bad frame must not cost a session its namespace. The
  host cannot return the favour: a malformed _event_ may be the `done` the
  request is waiting for, so the host refuses it by name and tears the kernel
  down. The runtime's repair channel is the `protocol_error` event, which is a
  documented frame rather than an unreadable one; the host counts those, and
  sixteen in one cell is a runtime that does not speak this protocol.
- **The tag is the frame's name.** Requests carry `"type"`, events carry
  `"event"`. A frame with neither is refused, and a tag naming a kind outside
  the tables below is refused by name rather than ignored.
- **A field the tables below do not list is refused.** An undocumented field is
  a field nobody validates; the decoder compares the object's keys against the
  documented set before it deserializes anything.

## Version

The wire version is `2.2` (`KERNEL_PROTOCOL`). The `ready` frame carries it, and
the host applies the handshake rule, `replen_core::Version::check_peer`: the
runtime must speak the same major and the same minor as the host. Anything else
is a refusal that names both versions, and the kernel is torn down, because a
peer that decodes these bytes under rules the host does not share will fail
later somewhere that says nothing about the version.

**The rule is lockstep, not the data rule.** `replen_core::Version::check` - same
major, minor no newer - is for reading a manifest, a plan or an event log: an
older file carries no member the reader has never seen. The kernel wire is not a
file. Both halves write, and every frame is a closed object whose unlisted
fields are refused, so an older runtime beside a newer host would meet that
refusal at the first frame carrying a new field - naming a field instead of the
version, in the middle of a run. The host also spawns the runtime from this tree
(`python/replen_runtime`), so there is no deployed older runtime to stay compatible
with; a mismatch is a configuration mistake, and `ready` is where it is named.

The major moved from `1.0` to `2.0` when the `snapshot` reply began carrying the
written file's `(device, inode)` and a `restore` began requiring it back. That is
an incompatible change rather than a compatible one with a default: a 1.0 runtime
cannot report an identity the host records, and a 1.0 host cannot send one the
runtime checks, so the two halves would fail separately and quietly. A required
field is a major version, and the check above is where it is enforced.

The minor moved from `2.0` to `2.1` when `call` gained the optional `background`
field and the runtime gained the `wait` event. Both additions are optional on the
wire, but a 2.0 host refuses the field as undocumented and a 2.0 runtime never
sends the event, so the lockstep rule still applies: the change is a version,
not a silent extra.

The minor moved from `2.1` to `2.2` when `done` gained the optional `namespace`
member. It is optional because a peer that reports no delta says nothing about
the namespace, but the frame is a closed object: a 2.1 host refuses an unlisted
member by name and tears the kernel down, which is the mid-run failure the
handshake exists to prevent. An optional member on a closed frame is still a
version.

The version is deliberately separate from `replen_core::PROTOCOL`. The client
protocol and the kernel wire change for different reasons and neither may force
the other's number.

## Requests (host to runtime)

Six, and no more. The runtime serves one request at a time, except that an
`interrupt` is written from another thread while a cell runs, and a `return` is
written while the cell that asked is blocked inside the call it answers.

### `execute` (host -> runtime)

| field    | type   | required | meaning                                                    |
| -------- | ------ | -------- | ---------------------------------------------------------- |
| `type`   | string | yes      | The tag: `execute`.                                        |
| `id`     | string | yes      | The request id the cell's frames are keyed by, `cell-<n>`. |
| `code`   | string | yes      | The cell's source.                                         |
| `stdout` | string | yes      | The file fd 1 is redirected onto for this cell.            |
| `stderr` | string | yes      | The file fd 2 is redirected onto for this cell.            |

The two paths are created by the host before the frame is written, under the
cell's own directory `out/<n>/`. The runtime redirects the cell's file
descriptors onto them, so a cell's bytes never cross the wire.

### `interrupt` (host -> runtime)

| field  | type   | required | meaning                                                     |
| ------ | ------ | -------- | ----------------------------------------------------------- |
| `type` | string | yes      | The tag: `interrupt`.                                       |
| `id`   | string | no       | The request to interrupt; absent means whatever is running. |

An interrupt is a frame, not a signal, and it does not queue behind the cell it
interrupts: the host writes it from another thread while the cell is running.
The runtime decides how to stop the cell (R2.2 owns the mechanism).

**An interrupt with no cell in flight applies to the next cell.** A caller that
cancels a cell it has just asked for means to cancel that cell, and the host
cannot order its own two writes against the runtime's read of them. A runtime
that dropped the frame instead would make cancellation a race, so it holds the
request until a cell runs and answers that cell with `status: interrupted`.

**An interrupt that names a cell applies to that cell.** When `id` is present it
is not advice: the request is held for the next cell with that id, and a cell
running under a different id is left alone. The unnamed form is the "whatever is
running" spelling and matches any cell.

### `return` (host -> runtime)

| field         | type     | required | meaning                                                             |
| ------------- | -------- | -------- | ------------------------------------------------------------------- |
| `type`        | string   | yes      | The tag: `return`.                                                  |
| `call`        | string   | yes      | The correlation id the `call` event carried, `call-<n>`.            |
| `status`      | string   | yes      | `ok` or `error`.                                                    |
| `result`      | any JSON | no       | The capability's value, when it returned.                           |
| `error`       | object   | no       | `{code, message, details, retryable, correlation_id}`: the refusal. |
| `duration_ms` | number   | yes      | How long the handler took, as the host measured it.                 |

The answer to a `call`, and the only frame a host writes while a cell is running
besides an `interrupt`. The frame is validated, not trusted:

- `status: ok` carries a `result` and no `error`; `status: error` carries an
  `error` and no `result`.
- `result` is at most `RESULT_INLINE_CAP_CHARS` characters once encoded. A
  capability with more to say than that returns a path to an artifact, which is
  `SPEC.md` section 6 mechanism 4 and the same rule a cell's own value follows.
- `error` is the `capability_error` envelope below: a code from
  `docs/errors.md`, one sentence, structured `details`, the class-derived
  `retryable`, and the `correlation_id` naming the `call` this refusal answers.
  The `call` and `error.correlation_id` are both written from the `call` event
  being answered, never from a handler: a handler is given the cell and the
  deadline, not the call id. A refusal that travelled as a bare string would be
  a refusal the model cannot branch on, which is the whole reason the envelope
  exists.

A `return` for a call nobody is waiting for is dropped by the runtime, not
refused: the cell that asked was interrupted and its `abandon` event says so.
The host cannot order its own answer against a signal delivered inside the
runtime, so the runtime is the side that decides whether the answer still has a
reader.

### `snapshot` (host -> runtime)

| field  | type   | required | meaning                                |
| ------ | ------ | -------- | -------------------------------------- |
| `type` | string | yes      | The tag: `snapshot`.                   |
| `id`   | string | yes      | The request id the answer is keyed by. |
| `path` | string | yes      | The file the namespace is written to.  |

The host chooses the path, and it is not under a cell's `out/<n>/`: a snapshot
outlives the cell that produced it and is read back by a different process, so
it cannot live where the artifact store confines a claim to one cell.

### `restore` (host -> runtime)

| field      | type   | required | meaning                                                         |
| ---------- | ------ | -------- | --------------------------------------------------------------- |
| `type`     | string | yes      | The tag: `restore`.                                             |
| `id`       | string | yes      | The request id the answer is keyed by.                          |
| `path`     | string | yes      | The file the namespace is read from.                            |
| `identity` | string | yes      | The `device:inode` the host recorded from the `snapshot` reply. |

A restore **replaces** the namespace's bindings rather than merging into them:
the names that come back are the names the snapshot held, and a name the live
namespace had and the snapshot did not is gone. Merging would make the result
depend on which cells ran between the snapshot and the restore, which is the one
thing a restore exists to remove. `__builtins__` and other dunder entries are
the interpreter's, not the namespace's, and are neither written nor cleared. The
`ai` binding is the interpreter's for the same reason: it is a handle on this
process's wire, the next interpreter installs its own, and a snapshot that tried
to carry it would carry a dead file descriptor.

`identity` is what makes the request name a _file_ rather than a path. The two
requests are separated by cells the host runs in between, and every directory a
snapshot can live in is a directory the cell's own `bash()` can write, so a cell
can rename a regular file it wrote over the snapshot's name. The runtime opens
the path without following its last component, requires one regular file with
one name, and compares the opened descriptor's `(device, inode)` with this value
before reading a byte. A mismatch is `status: error` with `kind: unreadable` and
a message naming the file; a request whose `identity` is missing or is not
`device:inode` is the same refusal. A snapshot the host did not record has no
identity to send, and the host refuses the restore before this frame exists -
restoring a snapshot taken in another session needs the identity recorded
somewhere durable, which is a separate feature.

### `shutdown` (host -> runtime)

| field  | type   | required | meaning                                                     |
| ------ | ------ | -------- | ----------------------------------------------------------- |
| `type` | string | yes      | The tag: `shutdown`.                                        |
| `id`   | string | no       | The request id, when the caller wants a `done` frame first. |

The `id` is accepted and not answered: a `done` frame names a cell's two output
files and a shutdown has none, so the answer to a shutdown is `exit` and nothing
else. The field exists so a caller that numbers its requests does not have to
special-case this one.

## Events (runtime to host)

Eleven, and no more. `ready` is the first frame and is sent before any request is
read.

### `ready` (runtime -> host)

| field      | type   | required | meaning                                        |
| ---------- | ------ | -------- | ---------------------------------------------- |
| `event`    | string | yes      | The tag: `ready`.                              |
| `protocol` | string | yes      | The wire version, `major.minor`.               |
| `runtime`  | string | yes      | The runtime package's version, for the log.    |
| `python`   | string | yes      | The interpreter's version string, for the log. |

### `stderr` (runtime -> host)

| field       | type   | required | meaning                                  |
| ----------- | ------ | -------- | ---------------------------------------- |
| `event`     | string | yes      | The tag: `stderr`.                       |
| `id`        | string | yes      | The request the text belongs to.         |
| `text`      | string | yes      | The text, truncated to `TEXT_CAP_CHARS`. |
| `truncated` | bool   | yes      | Whether the runtime clipped it.          |

A cell that prints to stderr produces these, one per write the runtime chooses to
report, before its `done`. The full bytes are also in the cell's `stderr.txt`,
which the `done` frame names: the event is what the model reads inline, the file
is what it reads when the event was clipped or dropped. The host keeps at most
`MAX_STDERR_NOTICES` (256) per cell and reports how many it dropped.

### `display` (runtime -> host)

| field   | type   | required | meaning                                           |
| ------- | ------ | -------- | ------------------------------------------------- |
| `event` | string | yes      | The tag: `display`.                               |
| `id`    | string | yes      | The cell that emitted it.                         |
| `kind`  | string | yes      | The display kind, one word, from the table below. |
| `data`  | object | yes      | The fact's members, as that kind documents them.  |

The frame a cell writes when it has something to show rather than something to
say. It carries a **fact**, never a drawing: `{kind: "diff", path, hunks}`, not
`"--- a/x\n+++ b/x\n@@ ..."`. Colours, box drawing, width fitting and collapsing
belong to the client, because only the client knows the terminal, the theme and
the density setting (`ADR-0009`).

Two rules make the frame safe to add to a live wire:

- **`kind` is open.** A kind this build has never heard of is a kind a newer
  runtime added, and a client that does not know it draws nothing. The kind's
  _shape_ is closed - one word, lowercase ASCII, digits and `_` - because a kind
  is a name a client compares, and a name with a space in it is a sentence
  somebody forgot to make a fact.
- **`data` is one object within `MAX_DISPLAY_CHARS`.** Above the cap the frame is
  refused by name, never clipped: a truncated diff draws a line that was never in
  the file. The remedy is an artifact and a `note` naming it, which is `SPEC.md`
  section 6 mechanism 4 applied to a drawing.

A `display` frame does not block the cell: it is a notification, not a round
trip, so a cell emits it and continues. The host collects them in order and
bounds their number with `MAX_DISPLAY_FACTS` (256) per cell, reporting what it
dropped. A capability that changes a file states its own `diff` on the same list
without the model being asked - the hunks were known before the bytes were
written.

### `call` (runtime -> host)

| field        | type   | required | meaning                                                            |
| ------------ | ------ | -------- | ------------------------------------------------------------------ |
| `event`      | string | yes      | The tag: `call`.                                                   |
| `id`         | string | yes      | The cell that asked.                                               |
| `call`       | string | yes      | The correlation id the answer is keyed by, `call-<n>`.             |
| `capability` | string | yes      | `namespace.member`, as the Python name spells it.                  |
| `arguments`  | object | yes      | The keyword arguments, one JSON object.                            |
| `background` | bool   | no       | Ask for a job; the answer is `{job: <call>}` instead of the value. |

The frame a cell writes when it calls a native capability, and the only frame
that arrives while a cell is running. The cell blocks until the matching
`return` is read, so a `call` is a round trip and not a notification: the answer
is the cell's value, and there is no second way to get one.

`background` asks the host to register the call as a job under `call`. The
descriptor's deferral class decides whether the answer is permitted: `optional`
accepts the flag, `always` requires it, and `never` refuses it with
`tool.invalid_argument`. A deferred call returns `{"job": "<call>"}` immediately
and the cell may end; a later cell asks for the outcome with `wait`.

`arguments` is an object and nothing else, because a capability takes keyword
arguments and a positional list has no name to validate a parameter against. Its
size is bounded by `MAX_FRAME_BYTES` and by nothing else: a capability that
takes bytes - a file write - is why the frame bound is 26 MiB rather than 16 KiB.

The host refuses a `call` from a cell that is not the running one, and refuses a
second call while one is unanswered: the runtime serves one cell at a time, so
either is a runtime that is out of step with the host, and the frame set has no
way to say which of two answers belongs to which question.

### `abandon` (runtime -> host)

| field   | type   | required | meaning                                  |
| ------- | ------ | -------- | ---------------------------------------- |
| `event` | string | yes      | The tag: `abandon`.                      |
| `call`  | string | yes      | The call nobody is waiting for any more. |

A cell interrupted while it is blocked in a capability stops waiting before the
host has answered, and the answer then has no reader. The runtime says which
call it stopped waiting for rather than leaving the host to infer it, and the
host records the abandonment in the cell's outcome: an answer nobody wanted is a
fact about the run, not a fault in it.

An `abandon` names a call the host answered in this cell. A name it never
answered is a runtime that invented one, and is refused like any other frame
that cannot be true.

### `wait` (runtime -> host)

| field   | type   | required | meaning                                     |
| ------- | ------ | -------- | ------------------------------------------- |
| `event` | string | yes      | The tag: `wait`.                            |
| `call`  | string | yes      | The call whose job the cell is waiting for. |

A background call answered `{"job": "<call>"}` and the cell ended. A later cell
holds the call id and writes this event; the host blocks until the job is
terminal or the cell's deadline passes, then answers with a `return` frame keyed
by the same call id. The wait is a condition wait, not a poll loop: the worker
notifies it once, and a timeout leaves the job registered for a later cell. The
`return` for a wait carries the job's value or its typed refusal exactly as a
synchronous call's does.

### `protocol_error` (runtime -> host)

| field     | type   | required | meaning                                               |
| --------- | ------ | -------- | ----------------------------------------------------- |
| `event`   | string | yes      | The tag: `protocol_error`.                            |
| `id`      | string | no       | The request id, when the malformed frame carried one. |
| `message` | string | yes      | One sentence naming what was wrong.                   |

### `done` (runtime -> host)

| field             | type   | required | meaning                                                      |
| ----------------- | ------ | -------- | ------------------------------------------------------------ |
| `event`           | string | yes      | The tag: `done`.                                             |
| `id`              | string | yes      | The request the frame settles.                               |
| `status`          | string | yes      | `ok`, `error` or `interrupted`.                              |
| `result`          | string | no       | The value, when it is within `RESULT_INLINE_CAP_CHARS`.      |
| `result_artifact` | object | no       | `{path, bytes}`: the value, when it is not.                  |
| `error`           | object | no       | `{kind, message, traceback?}`: what went wrong.              |
| `stdout`          | object | yes      | `{path, bytes}`: the file fd 1 was redirected onto.          |
| `stderr`          | object | yes      | `{path, bytes}`: the file fd 2 was redirected onto.          |
| `namespace`       | object | no       | `{added, read, hidden}`: what the cell did to the namespace. |
| `duration_ms`     | number | yes      | How long the cell took, as the runtime measured it.          |

The frame is validated, not trusted:

- `status: ok` carries no `error`; `status: error` and `status: interrupted`
  carry one.
- `status: interrupted` requires `error.kind: interrupted`, and `status: error`
  refuses that kind. A cancellation and a raise are different facts and the
  frame cannot blur them.
- At most one of `result` and `result_artifact` is present.
- `result` is at most `RESULT_INLINE_CAP_CHARS`; above it the value must be an
  artifact, and a frame that broke the rule is refused rather than shown to the
  model.
- `error.message` and `error.traceback` are at most `TEXT_CAP_CHARS` each.
- `result_artifact.path` must resolve inside the cell's own directory and the
  length must match the file. A frame that names a file it did not write is a
  refusal.
- `namespace.added` and `namespace.read` are at most `MAX_DELTA_NAMES` each,
  every name is a Python identifier of at most `MAX_DELTA_NAME_CHARS`
  characters, and no list names the same name twice. The delta carries **names
  and kinds, never values**: a constant can hold a credential, and a frame is a
  durable copy of what it carries.

**The name rule is one rule, and both halves hold it.** The grammar is CPython's

- `XID_Start` for the first character, `XID_Continue` for the rest, which is
  what `str.isidentifier` decides - so `a` followed by a combining mark is a name
  and `x²` is not. The runtime applies it before it writes a frame
  (`python/replen_runtime/delta.py`), dropping a name it cannot carry and counting it
  in `hidden`; the host applies it to every name it reads
  (`check_binding_name`). Neither side may be stricter than the other: a name the
  runtime emits and the host refuses is a refused frame, and a refused event tears
  the kernel down, so the session would die over a name a legal cell bound. The
  host's copy of the grammar is `crates/replen-kernel/src/xid.rs`, and
  `crates/replen-kernel/tests/xid.rs` compares it with the interpreter's own answer
  over every code point rather than trusting a table.

### What `namespace` reports

The one fact about a cell that only the interpreter can observe. `added` is the
set of names bound after the cell that were not bound before it, each with the
kind of the binding that survived; `read` is the earlier names the cell's own
statements load; `hidden` is how many names the report dropped - the caps, and a
name the frame could not carry at all - so a bounded report never reads as a
complete one.

Both halves are **facts the runtime can support**, and each says exactly what it
can:

- `added` is a diff of the live namespace before and after the cell, so a cell
  that raised still reports what it bound before it raised, a name bound twice
  in one cell is one entry with its final kind, and a name that already existed
  and was rebound is not new.
- `read` is the `Name` loads of the cell's own statements, taken from its AST
  before it runs. It is not a call graph: "the cell read `helper`" is what this
  field states, and "the cell called `helper` twice" is not something this wire
  can say. It is **syntactic rather than a record of what ran**: a name on a
  branch that never executed is still listed, and an augmented assignment is not
  a load - `x += 1` compiles to a `Store` target, so an earlier `x` is not
  reported. A name that appears **only** inside a `def`, a `lambda` or a
  generator expression's body is not read: defining a function does not run it,
  and what the definition itself runs is read now - a decorator, a default
  value, an annotation, the iterable a generator expression is built from.
- **`read` under-approximates, and this is the paragraph that says so.** A
  deferred body that the **same cell** calls or iterates is not reported either:
  `total = sum(helper() for _ in range(1))`, `def f(): return helper()` followed
  by `result = f()`, a lambda called in its own cell, and `next(gen)` on a
  generator the cell has just built all report an empty `read` for `helper`,
  though the cell loaded it while it ran. Telling a deferred body that runs from
  one that does not needs a call graph, and this field promises none, so the
  report states the syntactic fact and the omission is named here instead of
  guessed at. `read` is a lower bound on what the cell read, never a complete
  list, and a reader that needs to know what ran must read the cell's output.
- The runtime's own names (`ai`, `bash`, `audit`, `ui`) and the interpreter's
  dunders are not the model's work and are in neither list.

Absent is not empty. A peer that does not report a delta says nothing about the
namespace; an empty delta says the cell ran and bound nothing.

### `exit` (runtime -> host)

| field    | type   | required | meaning                                                                              |
| -------- | ------ | -------- | ------------------------------------------------------------------------------------ |
| `event`  | string | yes      | The tag: `exit`.                                                                     |
| `status` | string | yes      | `ok` when the drain finished, `error` when something the cell started would not die. |

### `snapshot` (runtime -> host)

| field            | type                       | required | meaning                                                                                                      |
| ---------------- | -------------------------- | -------- | ------------------------------------------------------------------------------------------------------------ |
| `event`          | string                     | yes      | The tag: `snapshot`.                                                                                         |
| `id`             | string                     | yes      | The request the frame settles.                                                                               |
| `status`         | string                     | yes      | `ok` or `error`.                                                                                             |
| `path`           | string                     | yes      | The file it wrote.                                                                                           |
| `bytes`          | number                     | yes      | The file's length.                                                                                           |
| `backend`        | string                     | yes      | `dill` or `pickle`: which serializer produced the bytes.                                                     |
| `bindings`       | array of string            | yes      | The names that travelled, sorted.                                                                            |
| `omitted`        | array of `omitted_binding` | yes      | The names that did not, and why.                                                                             |
| `skills`         | array of string            | yes      | The bound skill names the process was started with, sorted.                                                  |
| `missing_skills` | array of string            | yes      | On a restore, the snapshot's skills this process was not started with. Empty on a snapshot.                  |
| `identity`       | string                     | no       | The written file's `device:inode`, taken from the descriptor the runtime created. Absent on an error report. |
| `error`          | object                     | no       | `{kind, message}`: what went wrong, when something did.                                                      |
| `duration_ms`    | number                     | yes      | How long the write took, as the runtime measured it.                                                         |

The frame is validated, not trusted: `status: ok` carries no `error` and
`status: error` requires one, and every name list is at most
`MAX_REPORTED_BINDINGS` entries. An empty `omitted` list is a complete
snapshot; a non-empty one is a snapshot whose gaps are named, which is the
difference between a namespace that lost a module and a namespace that pretends
it did not.

### `restored` (runtime -> host)

| field            | type                       | required | meaning                                                                                                                        |
| ---------------- | -------------------------- | -------- | ------------------------------------------------------------------------------------------------------------------------------ |
| `event`          | string                     | yes      | The tag: `restored`.                                                                                                           |
| `id`             | string                     | yes      | The request the frame settles.                                                                                                 |
| `status`         | string                     | yes      | `ok` or `error`.                                                                                                               |
| `path`           | string                     | yes      | The file it read.                                                                                                              |
| `bytes`          | number                     | yes      | The file's length.                                                                                                             |
| `backend`        | string                     | yes      | `dill` or `pickle`: which serializer wrote the bytes.                                                                          |
| `bindings`       | array of string            | yes      | The names that came back, sorted.                                                                                              |
| `omitted`        | array of `omitted_binding` | yes      | The names that did not come back, and why.                                                                                     |
| `skills`         | array of string            | yes      | The snapshot's bound skill names, sorted.                                                                                      |
| `missing_skills` | array of string            | yes      | The snapshot's skills this process was not started with.                                                                       |
| `identity`       | string                     | no       | The read file's `device:inode`, taken from the descriptor the runtime verified against the request. Absent on an error report. |
| `error`          | object                     | no       | `{kind, message}`: what went wrong, when something did.                                                                        |
| `duration_ms`    | number                     | yes      | How long the read took, as the runtime measured it.                                                                            |

Same shape as `snapshot` and for the same reason: what was written and what came
back are the same three facts. `status: ok` with a non-empty `omitted` is a
partial restore, and the names are in the frame rather than in a log line the
model cannot read. `missing_skills` is the other disappearance: the snapshot
carried a skill the new process was not started with, and the restore names it
rather than leaving the next cell to find a `NameError`.

## Display facts

The display kinds this channel carries, one per shape family. The table is the
contract a conformance test reads: `crates/replen-kernel/tests/protocol_conformance.rs`
compares this list with `replen_kernel::display::DISPLAY_KINDS`, so a kind added to
one and not the other is a red test rather than a frame the client ignores.

| object       | what it states                                           | members                                                   |
| ------------ | -------------------------------------------------------- | --------------------------------------------------------- |
| `diff`       | a file changed                                           | `path`, `hunks`, `created`, `deleted`, `bytes`, `clipped` |
| `progress`   | a long operation is running                              | `done`, `total`, `label`                                  |
| `permission` | a decision was asked for or made                         | `action`, `resource`, `decision`                          |
| `plan`       | an item changed state                                    | `item`, `from`, `to`                                      |
| `compaction` | the context was cut                                      | `kept`, `dropped`                                         |
| `cell`       | a cell started, returned, raised or was cancelled        | `status`, `source`, `value`, `error`                      |
| `note`       | free text a cell wanted said                             | `text`                                                    |
| `tree`       | a directory change, an index pass, a layout              | `root`, `nodes`                                           |
| `table`      | columns and rows of scalar cells                         | `headers`, `rows`, `code`, `language`                     |
| `json`       | a value a cell computed                                  | the value's own members, one object                       |
| `log`        | a build, a test run, a gate                              | `lines`, `artifact`                                       |
| `show`       | one inert value a cell showed to the user and/or context | `kind`, `value`, `fallback`, `targets`, `context`         |
| `symbols`    | symbols a cell defined or changed                        | `cell`, `terminal`, `symbols`, `removed`, `hidden`        |

Only `diff` has a host-side derivation: the kernel states it from the result of
`fs.write`, `fs.edit` or `fs.multi_edit`, because those capabilities compute the
change before they write it. `tree`, `table`, `json` and `log` are emitted by the
cell itself through `ui.tree(...)`, `ui.table(...)`, `ui.json(...)` and
`ui.log(...)`: the data is the cell's, and a capability has nothing to derive it
from. `progress`, `cell` and `note` are emitted by the runtime directly too;
`permission`, `plan` and `compaction` are carried and drawn, with their emitters
still to come.

A `tree` fact is a flat `nodes` list of `{path, parent, status, added, removed,
dir}` objects. `parent` is the node's index in that list, `dir` marks a
directory, and the client sorts the children and counts a cycle rather than
being sent a drawn tree. A `table` fact is `headers` and `rows` of scalar cells;
`code` names a column whose cells are code and `language` is what it highlights
as. A `json` fact's `data` **is** the value: one JSON object, not a serialized
string a client would parse again. A `log` fact is `lines`, with an optional
`artifact` naming the file that holds the whole log.

A `show` fact's inner `kind` selects the presentation: `plain`, `markdown`,
`latex`, `code`, `log`, `json`, `diff`, `table`, `tree`, `tests` or
`github`. A `tests` value is `{passed, failed, skipped, total, duration_ms?,
cases?}` with case rows `{name, state, duration_ms?, message?}` and state
`passed`, `failed` or `skipped`. A `github` value is `{kind: "pull_request" |
"issue", number, title, state, author?, draft?, labels?, checks?: {passed,
failed, pending}, url?, summary?}`. Both carry a plain-text `fallback` so a
client that does not know the kind still shows the summary.

A `diff` fact carries `hunks` always, possibly empty: `[]` is what a whole-file
write states, because the capability never read what was there and a diff
against content nobody saw would be the drawing inventing the fact. `created`,
`deleted`, `bytes` and `clipped` are present only when true or known, so a client
never has to interpret a `false` that means "nothing to say".

A hunk is `{line, removed, added}`: `line` is the 1-based line in the file as it
was before the change, and the two lists are the lines themselves, without a `+`
or `-` prefix. The client decides how to mark them, which is the whole point of
sending the lines rather than a patch.

`clipped` is the one member a client must not ignore: it says the tool stopped at
its own line cap, so the drawing is a part of the change and not the whole of it.
It is carried rather than smoothed over because a diff that hides its own
truncation is the lie `MAX_DISPLAY_CHARS` exists to prevent.

## Nested objects

| object              | field            | type   | meaning                                                                                   |
| ------------------- | ---------------- | ------ | ----------------------------------------------------------------------------------------- |
| `file_report`       | `path`           | string | The path the runtime wrote.                                                               |
| `file_report`       | `bytes`          | number | The bytes it wrote there.                                                                 |
| `artifact_claim`    | `path`           | string | The path the runtime wrote the result to.                                                 |
| `artifact_claim`    | `bytes`          | number | The bytes it claims to have written.                                                      |
| `cell_error`        | `kind`           | string | `cell_error`, `timeout`, `interrupted`, `protocol` or `internal`.                         |
| `cell_error`        | `message`        | string | One sentence, the exception's `str` for a raise.                                          |
| `cell_error`        | `traceback`      | string | The formatted traceback, when there is one.                                               |
| `capability_error`  | `code`           | string | The stable code, `namespace.reason`, from `docs/errors.md`.                               |
| `capability_error`  | `message`        | string | One sentence: what failed, why, what to do next.                                          |
| `capability_error`  | `details`        | object | Structured detail, never a secret.                                                        |
| `capability_error`  | `retryable`      | bool   | Whether the same call may succeed later, from the code's class.                           |
| `capability_error`  | `correlation_id` | string | The `call` this refusal answers, written from the `call` event; never an artifact handle. |
| `omitted_binding`   | `name`           | string | The binding's name in the namespace.                                                      |
| `omitted_binding`   | `reason`         | string | `unpicklable`, `module_missing` or `load_failed`.                                         |
| `namespace_binding` | `name`           | string | The name the cell bound.                                                                  |
| `namespace_binding` | `kind`           | string | `constant` or `function`.                                                                 |
| `snapshot_error`    | `kind`           | string | `unwritable`, `unreadable`, `format`, `backend` or `internal`.                            |
| `snapshot_error`    | `message`        | string | One sentence.                                                                             |

`capability_error` is `docs/errors.md`'s envelope, field for field, because that
document is the contract a model branches on: the code is stable and the message
may change. A refusal that crossed this wire as a string would be a refusal the
model has to pattern-match on English.

`correlation_id` is the call this refusal answers: the `return` frame's `call`
event wrote it, and a handler cannot supply it. The envelope has no artifact
field; when a refusal's full detail is written to an artifact, the wider
`ErrorReport` record names it in `artifact` and the rendered inline text names
its path (`docs/errors.md`). `correlation_id` is never that handle.

`cell_error.kind` is a closed set. There is no free-form error: a runtime that
wants to report a new kind of failure extends this table and the decoder, in one
commit, which is the only way the model-facing surface stays reviewable.
`omitted_binding.reason` and `snapshot_error.kind` are closed for the same
reason, and the split between them is the one that matters: an omitted binding
is a name the namespace survives without, and a `snapshot_error` is the
operation itself failing.

## Caps

| cap                       | value                | what it bounds                                    |
| ------------------------- | -------------------- | ------------------------------------------------- |
| `TEXT_CAP_CHARS`          | 1,048,576 characters | `error.message`, `error.traceback`, `stderr.text` |
| `RESULT_INLINE_CAP_CHARS` | 16,384 characters    | `result`                                          |
| `MAX_FRAME_BYTES`         | 26 MiB, derived      | one frame, before it is read                      |
| `MAX_STDERR_NOTICES`      | 256 per cell         | how many `stderr` events the host keeps           |
| `MAX_REPAIRS`             | 16 per cell          | malformed events tolerated before teardown        |
| `MAX_REPORTED_BINDINGS`   | 4,096 names          | `bindings` and `omitted` in one report            |
| `MAX_DELTA_NAMES`         | 256 names            | `namespace.added` and `namespace.read`, each      |
| `MAX_DELTA_NAME_CHARS`    | 256 characters       | one name in either delta list                     |
| `MAX_DISPLAY_CHARS`       | 16,384 characters    | `data` in one `display` frame                     |
| `MAX_DISPLAY_FACTS`       | 256 per cell         | how many `display` facts the host keeps           |
| `TAIL_CAP_BYTES`          | 4,096 bytes          | one digest tail, and one bounded slice of a file  |

The frame caps are characters, not bytes, because the runtime measures a Python
`str` by its length and the host must accept every frame the cap permits. The one
byte cap is the digest: it is measured on a file the host reads, not on a frame it
receives, and it is what makes a large output cost a fixed number of tokens
instead of its own size.

## Error frames

Three layers, and none of them is an error string:

1. **A cell failure** is a `done` frame with `status: error` and a typed
   `error.kind`. It is the cell's outcome, not the protocol's failure, and the
   kernel keeps serving.
2. **A protocol failure the runtime can repair** is a `protocol_error` event.
   The runtime keeps serving and the host counts the repair.
3. **A protocol failure the host cannot repair** - an unknown kind, an
   undocumented field, a frame past the cap, a `done` that contradicts itself -
   is a typed refusal from the decoder. It tears the kernel down, because the
   rest of the stream may be a fragment of the same frame.

An _artifact_ refusal is the one case that does not end the kernel: the `done`
frame was read and the stream is still in step, so the cell is what failed and
the interpreter is still usable.

`replen-kernel`'s `ProtocolError` is that third layer, and every variant names the
frame and the field it refused.

## The descriptor contract

A capability is a Python name a cell may call, backed by Rust. The descriptor
states what it is, and the one field that is not documentation is
`determinism`:

| field         | type                                  | meaning                                 |
| ------------- | ------------------------------------- | --------------------------------------- |
| `name`        | string                                | `namespace.member`, lowercase ASCII.    |
| `determinism` | `deterministic` or `nondeterministic` | Which side of the determinism boundary. |
| `summary`     | string                                | One sentence, for `help(ai.fs)`.        |

There is no default for `determinism`: a capability cannot be declared without
saying whether a second call with the same arguments returns the same result.
The claim is enforced rather than believed. On its first invocation with a given
argument, a `deterministic` capability is run **twice** and the canonical
encodings of the two results are compared; disagreement is a
`NotDeterministic` refusal and the capability is poisoned for the rest of the
kernel's life. Agreement stores the canonical result under the canonical
arguments, so a later identical call returns the stored bytes and never reaches
the implementation. A `nondeterministic` capability is run once and never
memoized: caching a model call or a clock read would make "non-deterministic"
mean "wrong in a way that looks stable".

Canonical arguments are `serde_json::to_vec` of the argument value: an ordered
object map, no whitespace. Two spellings of one object are one key; `1` and
`1.0` are two keys, because they are two arguments to a typed function.

### A declaration is a claim about the arguments, and about nothing else

The memo is what makes the declaration load-bearing, and it is why the rule that
governs it is written down here rather than left to each capability:

> **A capability that reads mutable world state must not declare itself
> `deterministic`.**

The registry proves a deterministic declaration by running the capability twice
on its first call with a given argument and comparing the two results, and it
then **stores** the answer under that argument. Every later identical call
returns the stored bytes without running anything. A capability that reads a
file, a clock, a network, a process table or a repository may answer differently
the second time - not because it is broken, but because the world moved - and
the memo converts its first reading into the permanent one. So `fs.read` is
`nondeterministic` even though two reads of an unchanged file agree: the second
read has to reach the handler, or a cell that wrote a file and read it back is
handed the text it started with.

The one mutable state a deterministic capability may read is the host's own
schema table, and only because the table is not the world: it is the thing being
published, and it changes in one place, when a capability is declared. The
registry keys each memo on the table's declaration generation, so declaring a
capability drops the answers computed before it and `capability.list` names the
new capability on its next call. A catalog memoized without that key would
answer "two capabilities" forever while the third one sat in the table,
unreachable through the surface whose whole job is to name it.

The descriptor table reaches Python when the bridge publishes it (`R2.4`). The
enforcement above does not wait for the bridge: it is a property of
`CapabilityRegistry`, and its tests call `invoke` twice rather than reading the
descriptor.

## The capability surface, from a cell

A cell reaches a capability by one route and no other:

```text
ai.fs.read(path="a.txt")
  -> python/replen_runtime/ai/_bridge.py        one `call` event
  -> protocol: call                          (runtime -> host, cell blocked)
  -> replen_bridge::Bridge::call                the one door
  -> CapabilityRegistry::invoke              the determinism check
  -> the handler, in Rust
```

`Bridge::call` is the only function in the tree that calls
`CapabilityRegistry::invoke`, and `_bridge.call` is the only Python function that
writes a `call` frame. Both are asserted rather than promised, and asserted by
resolving names rather than by matching text:

- **The writer.** The Python suite parses every module of the `ai` package,
  resolves each import to the canonical path it binds (`from replen_runtime.wire
import write_frame as _write` binds `_write` to
  `replen_runtime.wire.write_frame`) and refuses a module other than `_bridge.py`
  that names the frame writer, `os.write` or `sys.stdin` in any spelling. A
  guard that compared strings would miss the alias, which is the mutation that
  found this rule.
- **The surface.** Every public function of a public module of the package is
  exactly `return _call("<namespace>.<member>", {...})` with `_call` resolved
  through the module's imports to `replen_runtime.ai._bridge.call` - so a module
  cannot define its own `_call` - or a `NotImplementedError` for a surface that
  is declared and not wired.
- **The determinism rule**, from the other side: `replen-bridge`'s tests drive a
  real cell through a real interpreter and observe two runs on first use, the
  memo on the second call, and a world-reading capability that sees the second
  state of the file it read - which is a property only the registry can produce.

The stub modules under `python/replen_runtime/ai/` are generated from the Rust
schema (`crates/replen-bridge/src/schema.rs`) by `stub.rs`, and the generation is a
test rather than a step: `tests/stub_drift.rs` regenerates and compares the bytes,
so a capability added to the host without regenerating the stubs is a red test,
not a name the model cannot complete. A capability the host declares and no stub
covers still works - `ai.<namespace>.<member>` resolves through the bridge - which
is what "a new tool appears without a codegen step at runtime" means: the stubs
are for completions and `help()`, not for reachability.

## Shutdown drain

The host drains a kernel in one sequence, and the sequence is the contract:

1. Write `shutdown`.
2. Read until `exit` arrives or the runtime closes its stream, within the grace
   (`DEFAULT_SHUTDOWN_GRACE`, two seconds). Both count as `Drained`.
3. If the grace passes with neither, signal the process group with `SIGKILL` and
   report `Killed`. The report is never hidden: a drain that needed the kill is
   a fact about the runtime, not a detail to smooth over.
4. Reap the child, join the reader thread, and remove the journal entry.

`SIGKILL` rather than `SIGTERM` because the drain is the graceful path and it has
already had its grace; a second signal after a failed drain would be a policy,
and there is none.

A kernel that is dropped without a shutdown is killed the same way. Its journal
entry survives only if the removal failed, and the next daemon's reconciliation
is what finds it: an entry is a pid plus the process's start time, and a pid
whose start time moved is a different process and is never signalled.

## What a cancelled cell leaves behind

- `out/<n>/stdout.txt` and `out/<n>/stderr.txt` hold whatever the cell wrote
  before it stopped, and the `done` frame names them with their lengths.
- The namespace keeps whatever the cell bound before the interrupt. Undoing it
  would be a second interpreter; the snapshot names what is there (R2.2).
- A capability call the cell was blocked in is abandoned: the runtime says so
  with `abandon`, the host counts it, and the answer it produces afterwards is
  discarded. The handler was already running and is not killed - a Rust function
  is not preempted - which is why the outcome reports the abandonment rather
  than pretending the call never happened.
- The kernel survives. Interruption is not teardown: the next cell runs in the
  same interpreter with the same names.
- A command the cell started with `bash()` keeps running. It is a process, not a
  statement, and a cancellation stops the cell rather than the work it delegated.
  The handle the cell bound stays bound and stays usable - a later cell polls it,
  reads its output and kills it, because otherwise the command would be a leak
  with no owner until the kernel is torn down. The kernel's teardown ends whatever
  is left (see the artifact tree below).

## The artifact tree

`out/` is one tree per session, one directory per cell, and it is the only place
a cell's bytes go. The wire never carries them.

| path                          | what it holds                                                                                                                                                                                       |
| ----------------------------- | --------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `out/<n>/stdout.txt`          | fd 1 of cell `n`.                                                                                                                                                                                   |
| `out/<n>/stderr.txt`          | fd 2 of cell `n`.                                                                                                                                                                                   |
| `out/<n>/result.txt`          | the value, when it was past `RESULT_INLINE_CAP_CHARS`.                                                                                                                                              |
| `out/<n>/bash/<m>/stdout.txt` | fd 1 of the `m`th `bash()` command cell `n` started.                                                                                                                                                |
| `out/<n>/bash/<m>/stderr.txt` | fd 2 of that command.                                                                                                                                                                               |
| `out/groups.txt`              | the inode the runtime registers live groups in. The kernel creates it before the runtime starts and keeps a descriptor; the runtime pins the same inode and unlinks the name before the first cell. |

Two accessors read it, and neither can return an unbounded amount:

- **`out(n)`** names cell `n`'s files with their lengths, and a digest of the
  last `TAIL_CAP_BYTES` of each. A cell that printed forty megabytes answers with
  four kilobytes and a byte count, which is the mechanism in `SPEC.md` section 6:
  the bytes are on disk and the model reads the slice it needs.
- **A bounded slice** at an offset, refused above `TAIL_CAP_BYTES`. There is no
  whole-file read, because a whole file is the thing the tree exists to keep out
  of a context window.

`out/groups.txt` is the one entry here that is not a cell's output. A `bash()`
command leads a process group of its own, so the handle's `kill` reaches whatever
the command started; a group of its own is a group the kernel's signal does not
reach, so the runtime lists the live ones and the host signals them when it tears
the kernel down. The **inode** is the registry and the path is not: the kernel
creates the file before the runtime starts and holds a descriptor, the runtime
opens that exact inode (the `REPLEN_GROUPS_ID` pair) and unlinks the name before the
first cell, and teardown reads through the kernel's descriptor. A cell therefore
has no name to swap for a forged list or a FIFO, which is the difference between
a teardown that works and one a cell controls. A stale line costs an `ESRCH` and
nothing else. The list is what makes the sentence above true rather than hopeful:
a handle that survives an interrupt is only safe because the kernel can still end
its group if the cell never gets the chance.

## What this document does not decide

- **Containment.** Landlock, the permission broker and the capability tokens are
  the boundary (`replen-sandbox`, `replen-permissions`). The runtime's import policy
  and audit hook (`R2.9`) are guardrails against accident, and this protocol
  makes no containment claim: a frame is a message from a process that is
  already running.
- **How a cell is stopped.** The frame is specified; the mechanism inside the
  interpreter belongs to R2.2. What it turned out to be, and why: a trace hook
  cannot stop a cell that is blocked in a syscall, because no bytecode runs, so
  the runtime signals the main thread (`SIGUSR1`) and a handler raises
  `CellInterrupted` there. The cell's own `except Exception` cannot swallow it.
- **What a snapshot preserves.** The frames say which names travelled and which
  did not; whether a name _should_ have travelled is the interpreter's problem,
  and `R2.2`'s report states the boundary.
- **Artifact retention.** Bytes stay on disk; who deletes them is the session's
  policy, not the wire's.
