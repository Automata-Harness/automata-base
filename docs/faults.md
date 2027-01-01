# Fault injection, fuzzing and chaos guarantees

Replen treats faults as typed outcomes, not crashes or silent fallbacks. Two
layers cover the matrix:

1. **Base fault corpus** (`components/base/crates/replen-testkit/src/faults.rs`,
   `fixtures/faults/`): provider 429/500/truncated stream, real `SIGKILL`,
   `/dev/full` ENOSPC, merge conflict, byte flips, signal handling, watcher
   storms, malformed plugin JSON and protocol frame bounds. The base faults
   gate requires the corpus and at least 25 tests; provider/net/event/store unit
   suites own the recovery paths (retryable 429/timeout, corrupt WAL refusal,
   replay determinism, plugin timeout/deny).
2. **Integration chaos/fuzz harness** (`scripts/faults/chaos_fuzz.py`): drives
   the built `replend` and `replen-web` binaries with a deterministic seed
   corpus, malformed protocol/HTTP frames, random byte/NUL/newline mutations,
   oversized requests and a real `kill -9` daemon restart. It asserts:
   - malformed frames get typed JSON-RPC/HTTP refusals or bounded disconnects,
     never a panic/hang; daemon/web remain healthy afterward;
   - valid clients still handshake/list/create sessions after faults;
   - `kill -9` leaves the socket stale; a second daemon either refuses a live/stale socket or safely rebinds a dead
     socket (never clobbering a live listener); restart succeeds and the session
     list/event log remains readable with no corruption;
   - duplicate/reordered subscription cursors or malformed event frames are
     rejected without corrupting prior state.

## Fault matrix

| fault                                       | expected behavior                                                          | coverage                                          |
| ------------------------------------------- | -------------------------------------------------------------------------- | ------------------------------------------------- |
| provider 429 / 500                          | retry/backoff with typed exhaustion; no spend on refusal                   | base provider/toolkit tests                       |
| truncated/malformed provider stream         | typed stream refusal, no false answer                                      | base provider tests + parser fuzz                 |
| disk full (`/dev/full` ENOSPC)              | atomic write leaves previous state; typed error                            | base testkit/storage tests                        |
| daemon `kill -9` / restart                  | dead stale socket safely recovered or refused; restart replays durable log | `chaos_fuzz.py` + serve/store tests               |
| malformed protocol frame / oversized line   | typed refusal or bounded close; daemon survives                            | `chaos_fuzz.py`                                   |
| malformed HTTP action body / oversized body | 4xx refusal; server health stays 200                                       | `chaos_fuzz.py`                                   |
| plugin malformed JSON / hang / crash        | fail closed/deny; last-good retained                                       | base plugin tests + `chaos_fuzz.py` mutate corpus |
| corrupt session/event log                   | refusal with named error; no rewrite                                       | storage tests + `chaos_fuzz.py` corrupt fixture   |
| duplicate/reordered event frames            | idempotent projection/cursor; no dropped prior state                       | base event/store tests + `chaos_fuzz.py`          |
| path traversal / symlink escape             | refused by kernel path guard                                               | base kernel/tools tests + fuzz corpus             |

## Running

```sh
python3 scripts/faults/chaos_fuzz.py \
  --replen ../replen-daemon/target/debug/replen \
  --daemon ../replen-daemon/target/debug/replend \
  --web ../replen-daemon/target/debug/replen-web \
  --out /tmp/opencode/faults
python3 -m unittest scripts/faults/test_chaos_fuzz.py -v
```

The CI `faults-smoke` job runs the fast deterministic suite on every event and
builds the daemon/web binaries with pinned actions. Nightly/full fuzz length
can be increased with `--rounds` / `--soak`; failures print a reproducible seed
and retain the mutated frame/case artifact. A crash, hang, 5xx for a malformed
frame, or failed recovery invariant exits nonzero; a missing binary exits 2
(never green).
