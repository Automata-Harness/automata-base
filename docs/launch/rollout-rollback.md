# Rollout, rollback and incident communication runbook

Date: 2026-12-25. Status: scaffold for owner-gated launch rehearsal. No canary
with real users, monitoring configuration or rollback drill has been executed
yet; keep private until the owner records go/no-go.

## Preconditions

1. All P0 task evidence is linked in [evidence-matrix.md](evidence-matrix.md)
   with no unchecked P0 evidence; independent security review and owner risk
   acceptance recorded.
2. Frozen release candidate commit/tag has updated `versions.toml`,
   component pins, changelog/release notes/docs, green cold-cache full gate and
   integration gate, and a verified signed private bundle with SBOM/provenance.
3. Capture verified workspace/global backups using `replen backup` per
   [../enterprise/backup-dr.md](../enterprise/backup-dr.md), verify restore in a
   scratch prefix and confirm `replen-update rollback` capability.
4. Confirm opt-in telemetry review (default off unless explicitly enabled and
   disclosed), monitoring/alert routes, severity/triage/response owners and
   incident channel are staffed.

## Staged rollout

1. **Internal staging**: deploy the signed bundle to an isolated staging host
   or scratch prefix, run install verification, `replen doctor`, quickstart
   smoke, backup/restore and rollback drill; record command outputs/digests.
2. **Canary/private beta**: invite a small owner-chosen group of real users
   with explicit private access; monitor daemon crash/restart, eval regressions,
   install/update failures, permission/security reports, support load and
   opt-in telemetry health. Define pause/rollback thresholds before starting.
3. **Expansion**: only after canary exit criteria are met and owner approves,
   expand in small increments; keep the previous signed release and backups
   available for immediate rollback.

## Rollback triggers and procedure

Trigger rollback for crash loops, data corruption, security incident,
regression in core workflows, failed install/update verification or agreed
canary thresholds. Procedure:

1. Stop expansion and notify the incident owner/channel; preserve logs and
   evidence without secrets.
2. For a binary/update regression, run `replen-update rollback` to the
   previous signed file set and restart under `replen supervise`.
3. For state/config migration issues, stop the daemon, preserve the failed
   workspace, restore the pre-upgrade verified backup with `replen restore`
   (verify-only first; scratch restore for diagnosis), then restart.
4. Verify health, session reads, plugin trust, audit/telemetry state and a
   smoke workflow; confirm rollback success and record incident timeline,
   impact, root cause, remediation issue and regression test.
5. Never hand-edit SQLite/WAL files or bypass manifest/signature verification.
   State migrations are forward-only; use the matching previous binary and
   verified backup.

## Incident communication template

- Status: investigating / identified / mitigating / monitoring / resolved.
- Impact: affected surfaces, workspaces, versions, data/security impact.
- Timeline (UTC): detection, acknowledgement, mitigation, rollback/restore,
  resolution.
- Actions taken and rollback/restore confirmation; current safe version/tag.
- User workaround/next update time; private security reporting channel per
  `SECURITY.md`; post-incident review owner and follow-up issues.

## Rehearsal record

Record date, operator, chosen real-user beta cohort, telemetry review result,
deployment/rollback commands, synthetic checks, incident-comms dry run,
issues found and owner decision. Until this record exists, the checklist items
for rollout rehearsal, monitoring and owner go/no-go remain unchecked.
