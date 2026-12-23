# Fault fixtures

One directory per named way this harness is expected to break, and the typed
outcome the recovery path owes it. The corpus is consumed by
`crates/automata-testkit/src/faults.rs`; it is data, so a new fault is a directory
plus one entry in that file's `FIXTURES` list, which asserts the corpus is
exactly the eleven names - not a new test.

## The eleven names

The item names them, and the corpus must contain exactly these:

| Directory | What is broken | Expected outcome |
|---|---|---|
| `daemon-killed-mid-turn` | the daemon is SIGKILLed between a model call's start and its finish | a resume, naming the unfinished call |
| `kernel-killed-mid-cell` | the kernel process dies while a cell is running | a resume, naming the lost namespace |
| `child-agent-killed` | a delegated child is killed before it reports | a typed notice, never a silent empty answer |
| `provider-429` | the provider refuses the request with 429 and a `Retry-After` | a retry, after the named delay |
| `provider-500` | the provider answers 500 | a bounded retry, then a clean stop |
| `disk-full` | a write the kernel refuses with `ENOSPC` | a typed notice; no partial record |
| `corrupt-index` | a derived index file is damaged | a rebuild from source, not a fatal open |
| `truncated-stream` | the stream ends inside a frame | a typed truncation, not a parsed half-frame |
| `merge-conflict` | two branches changed the same lines | a clean stop with the conflicted paths named |
| `watcher-storm` | a burst of filesystem writes for a handful of paths | the last write per path is on disk; coalescing is not observed here |
| `addon-trap` | an addon child ignores `SIGTERM` | a clean stop: the escalation to `SIGKILL` is the answer |

## What is produced, and what is described

Eleven faults, and **not** eleven real injections. Each row says how the fault
is made, so a reader can tell a recovery that was walked from one whose
arithmetic was checked:

| Directory | How it is made |
|---|---|
| `daemon-killed-mid-turn` | **produced**: a real child process, a real `SIGKILL` at a pipe barrier |
| `kernel-killed-mid-cell` | **produced** kill, **written** half-snapshot: the child writes the exact bytes a kill inside a `write(2)` leaves, because racing that kill is a coin flip |
| `child-agent-killed` | **produced**: a real child, a real `SIGKILL` before it reports |
| `provider-429` | **described**: a status and a delay from this fixture; no socket is opened. The real handling is `automata-provider`'s |
| `provider-500` | **described**: same, with no delay, so the default backoff and the bound are what the test reads |
| `disk-full` | **produced**: the kernel refuses a write to `/dev/full` with its own `ENOSPC` |
| `corrupt-index` | **produced**: one byte of a real file flipped in place, and a checksum that stops matching |
| `truncated-stream` | **described**: a `Read` adapter that ends early, not a peer that closed mid-write |
| `merge-conflict` | **produced**: a real repository, a real `git merge` that refuses to decide, real conflict markers |
| `watcher-storm` | **the input only**: the writes are real, but no watcher is attached and no event is delivered. One coalesced unit per path is `automata-index`'s `Coalescer`, proved by that crate's tests |
| `addon-trap` | **produced**: a real shell child with a real `SIGTERM` handler, and a real `SIGKILL` escalation |

The four that are not produced are named here on purpose. A corpus that read as
eleven real injections would claim four recoveries this crate never walked.

## The shape

```json
{
  "name": "provider-429",
  "fault": "the provider refuses the request with 429 and names a delay",
  "expected": "retry",
  "injector": "faults_stream::ProviderFault",
  "witness": "what the test reads to know the fault happened at all",
  "recovery": "the call that must succeed afterwards",
  "status": 429,
  "retry_after_ms": 1000
}
```

`expected` is one of `notice`, `resume`, `retry`, `stop` - the four outcomes the
item allows, and the reason there is no fifth. `witness` is the observation that
proves the fault landed; without it a test passes for a system that never
failed. `recovery` is the next call that must succeed, because a fault test that
asserts only "it did not panic" asserts nothing.

## Why the fixtures are data

The same reason `fixtures/escape` is: an implementer and a reviewer must be
looking at one description of the fault. A number that lives only in a test's
body is a number the next reader has to reverse-engineer from an assertion
message, and a fault whose `cut_at` moved because someone edited the frame is a
fault nobody can find.
