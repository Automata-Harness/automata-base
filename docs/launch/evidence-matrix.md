# EX-07 launch evidence matrix (scaffold)

Date: 2026-12-25. Status: **scaffold only**; EX-07 checkboxes remain unchecked.
This pack indexes available task evidence and names missing artifacts required
before an owner go/no-go. It does not claim a frozen release, independent
review, production signatures, live eval vectors or post-launch monitoring.

## Candidate marker

- Candidate checkpoint tag: `v0.1.0-rc.1` at commit
  `9715a96a4a15649a9d68b1c90845133a21119fda` (annotated tag object
  `6af8babc1e1d173396a35ff40af24cb938bc079b`); not a public release.
- Current umbrella branch head at scaffold time: `3cb0677`; component pins live
  in `versions.toml`. A final freeze requires a new/updated candidate tag,
  full cold-cache gates, signed build and install/rollback evidence.

## Task completion snapshot

Plan status at scaffold time: 353 checked / 42 unchecked, with 41 of 48 tasks
fully checked and 7 partially open: QA-05, EX-01, EX-02, EX-03, EX-04, EX-06,
EX-07.

Fully checked task IDs:

`PP-01` `PP-02` `PP-03` `PP-04` `PP-05` `PP-06` `PP-07` `PP-08`
`PP-09` `PP-10` `PP-11` `PP-12` `PP-13` `PF-01` `PF-02` `PF-03`
`PF-04` `PF-05` `PF-06` `PF-07` `PF-08` `PF-09` `PF-10` `SW-01`
`SW-02` `SW-03` `SW-04` `SW-05` `SW-06` `SW-07` `SW-08` `QA-01`
`QA-02` `QA-03` `QA-04` `QA-06` `QA-07` `QA-08` `EX-05` `EX-08`
`EX-09`.

## Evidence artifact index

Evidence directories observed under `/tmp/opencode/evidence/`:

| Task        | Evidence location                     | Status / gaps                                                                                                           |
| ----------- | ------------------------------------- | ----------------------------------------------------------------------------------------------------------------------- |
| QA-04       | `/tmp/opencode/evidence/QA-04/`       | fault/chaos logs and summary present                                                                                    |
| QA-05       | `/tmp/opencode/evidence/QA-05/`       | internal audit only; independent pen test and security sign-off missing                                                 |
| QA-06       | `/tmp/opencode/evidence/QA-06/`       | telemetry/audit/crash evidence present                                                                                  |
| QA-07       | `/tmp/opencode/evidence/QA-07/`       | budget/usage evidence present                                                                                           |
| EX-01       | `/tmp/opencode/evidence/EX-01/`       | local preflight only; GitHub owner/plan actions and remote evidence missing                                             |
| EX-02       | `/tmp/opencode/evidence/EX-02/`       | local docs checks/smoke; owner stack/URL/private preview and fresh-reader feedback missing                              |
| EX-03       | `/tmp/opencode/evidence/EX-03/`       | local signed registry and UI evidence; production starter signing/owner approval missing                                |
| EX-04       | `/tmp/opencode/evidence/EX-04/`       | model, Web admin tests and docs; live IdP/SCIM, admin console, retention/key management and owner-signed matrix missing |
| EX-05       | `/tmp/opencode/evidence/EX-05/`       | complete local search/memory/archive evidence                                                                           |
| EX-06       | `/tmp/opencode/evidence/EX-06/`       | local policy/community evidence; public features, metrics and owner SLA sign-off missing                                |
| EX-07       | `/tmp/opencode/evidence/EX-07/`       | this scaffold and docs checks only; freeze, rehearsal, monitoring, owner go/no-go and hypercare missing                 |
| version-tag | `/tmp/opencode/evidence/version-tag/` | annotated `v0.1.0-rc.1` creation/push log                                                                               |

Other fully checked tasks (`PP-*`, `PF-*`, `SW-*`, `QA-01/02/03/08`,
`EX-08/EX-09`) are backed by plan completion notes and targeted check logs in
their implementation history; their evidence artifacts still need to be
consolidated into this restricted EX-07 pack before the matrix can be marked
complete.

## Launch artifact checklist (missing until produced)

- [ ] Final frozen release commit/tag with updated versions, pins, changelog,
      release notes and docs; cold-cache full gate + integration gate logs exit 0.
- [ ] Signed release bundle, SBOM, provenance, verification log and
      install/upgrade/rollback dry-run under a scratch prefix.
- [ ] Benchmark tables (QA-02/QA-03), live eval vectors (QA-01 with credential
      gating documented), compatibility matrix and known-issues list.
- [ ] Independent security sign-off/pen-test report and residual risk
      acceptance stored in restricted evidence.
- [ ] Launch evidence matrix linking every P0 task artifact; independent
      reviewer verification that no P0 evidence is unchecked.
- [ ] Owner written go/no-go record with accepted residual risks.
- [ ] Rollout/private-beta rehearsal log, rollback drill, monitoring/alerts
      synthetic-check evidence and 2-week hypercare issue review.

## Review and storage rules

Store restricted artifacts under `/tmp/opencode/evidence/EX-07/` (or the
owner-approved restricted location), record commands/exits/hashes rather than
secret values, and update this matrix only with linked artifacts. Do not mark
EX-07 checkboxes until each corresponding artifact exists and has been
reviewed.
