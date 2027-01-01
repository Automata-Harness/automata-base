# Compatibility and replay policy

The compatibility gate (`scripts/gates/compat.sh`) pins the public wire and
storage contracts across the public release line.

- **JSON-RPC protocol** — `crates/replen-proto/tests/compat.rs` owns a v1
  golden frame snapshot (`tests/fixtures/protocol-v1.jsonl`). Every frame must
  parse and serialize back byte-for-byte; a shape or key-order change requires
  a protocol version bump and a new fixture.
- **Event store** — migrations are forward-only, numbered from one without
  gaps. A database with a newer `user_version` is refused rather than
  downgraded. Rollback means restoring the previous binary and its snapshot
  from `state/backups/`; there is no destructive down-migration.
- **Plugin and REPL-Tool manifests** — plugin `plugin.toml` and REPL-Tool
  `tool.toml` contract tests run against the pinned submodules. A plugin
  manifest declares runtime and per-surface UI contributions with closed
  capability sets and `manifest_version = 2`. Unknown fields, unsupported
  manifest formats, invalid surfaces, empty or duplicate declarations or
  unresolved entries fail the same gate.

## Compatibility matrix and drift checks

The protocol version is `1.1` (`replen_core::PROTOCOL`). The protocol
handshake requires an exact major and minor match: a client one minor behind or
ahead is refused with `protocol.version_mismatch` naming both versions. Features
are negotiated as an open intersection: a flag one side does not know is
ignored, never fatal. Unknown JSON-RPC methods return the typed
`protocol.unknown_method`; methods a build implements but does not serve return
`protocol.unsupported_method`. Unknown event kinds are ignored by clients, which
is what lets the daemon add kinds without a protocol bump. `tests/compat.rs` in
`replen-proto` pins the v1 golden frames, version matrix, feature negotiation
and method refusals; `replen-store` tests pin the event-store schema and
newer-store refusal; `scripts/gates/compat.sh` runs those checks with the Go and
Python extension manifest contract tests.

Multi-client guarantees are single-writer state: two clients attaching to one
session see one ordered event stream; `session.ensure` creates one first
session under a barrier; a concurrent `config.set` hash race refuses the loser;
The removed `permissions.answer` method accepted exactly one answer per pending ask under
concurrency; duplicate queued dispatch is refused; a lagged subscriber resets
and replays from its last cursor without lost events. These are covered by
daemon server, queue and permission-hub tests.

## Rollback drill and unsupported downgrade

Migrations are forward-only. A config document or event store written with a
newer schema is refused before any mutation; config migrations keep backups
under `state/backups/` and the rollback drill verifies:

1. a legacy split config migrates to canonical files with a backup and the
   legacy value preserved;
2. a newer `schema_version` document is refused even beside another file in
   the same layer;
3. restoring the pre-upgrade `.replen` snapshot makes `config check` pass
   again without corruption.

Run the drill with a built CLI binary:

```sh
REPLEN_BIN=target/debug/replen bash scripts/ci/compat_rollback_drill.sh
```

There is no destructive down-migration: rollback means restoring the previous
binary and the previous state snapshot or config backup. Signed release updates preserve the same rule: `replen-update update`
keeps a verified copy of the previous manifest-owned files under
`<prefix>/share/replen/updater/rollback/previous/`, and
`replen-update rollback` restores that manifest and file set; it does not
downgrade migrated data files. The event store refuses a newer `event_schema`
with a typed schema refusal before reading rows; the log store refuses a newer
`user_version` and writes a pre-migration copy of the old log (with WAL
siblings) under a timestamped `backups/` directory beside the log before
applying a forward migration (transactional; failed migration rolls back and
leaves the old version). Config migrations already back up the previous file
under `state/backups/`.

### Backup, restore and upgrade/downgrade procedure

Before changing binaries/config on a workspace, capture verified state:

```sh
replen backup --root ~/project --out /safe/replen-before-upgrade
replen restore --from /safe/replen-before-upgrade --verify-only --root ~/project
# upgrade binary, then downgrade if needed:
replen-update rollback
replen restore --from /safe/replen-before-upgrade --root ~/project
```

Backups cover `.replen` config, permissions, sessions/event logs (with WAL/SHM),
checkpoints, plans/todo/vault, plugin KV and durable automation state; derived
index/cache/http/run/runtime directories are excluded. `--include-global` adds
the operator global config/credentials/trust files, restored only with
`--restore-global`. The manifest has a schema version and BLAKE3 checksums;
restore refuses tampered/missing/extra files and newer manifests before staging,
atomically swaps the marker into place, and keeps the previous marker as
`.replen.pre-restore-<stamp>` for rollback. Upgrade compatibility fixtures
include old-schema logs/configs, newer-schema refusal, rollback drill snapshots
and fault-injected backup/restore (disk full/partial writes) with integrity
checks.

Service supervision uses bounded exponential backoff and a health file
(`replen supervise`): stale socket files are cleaned by the daemon bind
only when no listener owns them, clean exits stop, deterministic refusals are
not restarted, and repeated crashes stop in `crash_loop` with health JSON
(`manual`/`crash_loop` diagnosis for the operator).
