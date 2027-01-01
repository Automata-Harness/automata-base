# Backup, disaster recovery and restore runbook

Date: 2026-12-25. Status: private pre-production runbook for workspace and
operator-global state. It complements [../configuration.md](../configuration.md)
and [../compatibility.md](../compatibility.md).

## Scope and recovery objectives

Back up the workspace `.replen/` state (config, permissions, sessions/event
logs with WAL/SHM, checkpoints, plans/todo/vault, plugin KV, registries,
automation state and durable session memory/index state) and, when needed, the
operator global `~/.replen` config/credentials/trust layer. Derived caches
(`.replen/index`, `cache`, `http`, `run`, `state/backups` and runtime
plugin builds) are excluded and rebuilt. Define and record RPO/RTO per
deployment; the built-in procedure is operator-driven and has no automatic
off-host replication.

## Capture a verified backup

1. Quiesce or stop the daemon for the workspace so the event log and state files
   are consistent; do not copy a live `events.sqlite` with its WAL siblings
   mid-write unless using a filesystem snapshot consistent across all files.
2. Run the built-in verified backup from the installed CLI:

   replen backup --root /srv/replen/work --out /safe/replen-backup-1

   # include operator global config/credentials/trust when needed:

   replen backup --root /srv/replen/work --out /safe/global-backup --include-global

3. Confirm exit 0, then copy the backup directory off-host with encryption at
   rest and restricted access. Keep at least one earlier copy before upgrades.
4. The backup contains `manifest.json`, `manifest.blake3` and the archived
   state; never edit it in place.

## Verify and restore

Test restore on a scratch workspace/prefix before relying on it in an incident:

    replen restore --from /safe/replen-backup-1 --verify-only --root /scratch/work
    replen restore --from /safe/replen-backup-1 --root /scratch/work
    # global layer requires explicit opt-in:
    replen restore --from /safe/global-backup --root /scratch/work --restore-global

Restore refuses tampered, missing or extra files and newer manifests before
staging, atomically swaps the restored state into place, and keeps the previous
marker as `.replen.pre-restore-<stamp>` for rollback. For an incident:

1. Stop the daemon/supervisor and preserve a copy of the failed workspace
   directory and logs for diagnosis.
2. Run `--verify-only`; if it fails, recover from the previous off-host copy
   and record the integrity failure.
3. Restore to a scratch path first, run `replen doctor` and a read-only
   session listing, then restore the production path and restart the daemon.
4. Verify health, a recent session read, plugin trust and audit/telemetry
   state. Never hand-edit SQLite/WAL files or bypass manifest verification.

## Binary upgrade and rollback

Capture backup, run the signed updater per [../../packaging/README.md](../../packaging/README.md),
and verify with `install.sh --verify`. If the new binary or migrated state is
unacceptable, stop the service, run `replen-update rollback` for the previous
signed file set, restore the pre-upgrade backup, and restart. State migrations
are forward-only: a restored older config/schema is accepted only when the
binary matches; newer schemas are refused with a typed error instead of being
silently downgraded.

## Rehearsal record

Record date, operator, source/target prefix, backup command, `--verify-only`
result, restored session/health check, rollback command and any failures under
the restricted launch evidence. This local runbook does not replace external
audit, tested off-site replication or owner-approved RPO/RTO acceptance.
