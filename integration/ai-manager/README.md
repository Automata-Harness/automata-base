# `integration/ai-manager`

The harness's half of the `ai-manager` contract, versioned so an external
consumer can pin it.

| file             | what it is                                                                                                                                                                                                                                          |
| ---------------- | --------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `contract.json`  | the machine-readable contract: protocol version, feature flags, frame rules, the four verbs and their exact params, the event kinds a runner reads, the `stop` vocabulary `run.finished` carries, the refusal vocabulary, the state-ownership split |
| `conformance.py` | a stdlib-only client that checks a live `automatad` against the fixture; no `ai-manager` import, no Rust toolchain                                                                                                                                  |

Nothing here imports, copies or depends on the `ai-manager` repository. The
runner trait, the portfolio and the dependency edge live there; this directory
is what that repository consumes.

## Pinning it

`contract.json` carries `"contract": "automata.manager"` and `"version": 2`. A
consumer pins this directory at a commit, reads `version`, and refuses a daemon
whose `welcome` disagrees with `protocol` or omits a `features` flag. A shape
change is a version bump; a value change inside a version is a defect, because
it is exactly the drift the contract exists to prevent.

Version 2 adds two rows to `refusals`: `permission.denied` (-32008) and
`tool.failed` (-32009), both `terminal`. They are not new codes - `docs/errors.md`
has carried both since the permission broker and the capability bridge existed -
but the protocol's `Code` set had never emitted them, so the fixture, which
mirrors that set row for row, did not carry them either. `A6.31` emits both: an
application adapter is a capability surface, and a refused `app.control` is a
`permission.denied` that names the action and the target. A consumer on version 1
does not know these two, so it must read `version` before it branches on a code.

The fixture cannot rot: `crates/automata-client/tests/ai_manager_contract.rs`
compares every field with the code that serves it - the method table, each
method's params, `Code::ALL` with its class and JSON-RPC integer,
`FeatureSet::server()`, `MAX_FRAME_BYTES` and the serialized `EventEnvelope` -
serves a real `Hub` and calls every method the fixture names, and refuses an
event kind `docs/protocol.md` does not describe. `event.stops` is compared with
`automata_proto::Stop::ALL` by `crates/automata-proto/src/stop.rs`, beside the type it
records, so a stop added to the protocol without the fixture reddens there.

## Running it

Start a daemon for the workspace, then run the script against its socket:

```sh
automatad serve --root . --socket "$HOME/.local/state/automata/run/automata.sock" &
python3 integration/ai-manager/conformance.py \
    --socket "$HOME/.local/state/automata/run/automata.sock"
```

Exit codes: `0` clean, `1` a check failed, `2` the check could not run (no
socket, no readable fixture). The same convention as `scripts/gates/`.

## What it does not check

- state ownership, the event kinds and the prose: those are the Rust contract
  test's, where the protocol's own tables are in scope;
- the `ai-manager` side of the boundary. A cross-repository build is
  `ai-manager`'s CI, not this workspace's gate.
