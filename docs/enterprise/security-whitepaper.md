# Replen security whitepaper (private pre-production)

Date: 2026-12-25. Status: internal readiness whitepaper. No SOC 2, ISO 27001
or third-party penetration-test attestation is claimed; see
[compliance-matrix.md](compliance-matrix.md) for known gaps.

## System overview and data flow

Replen is a local-first agent harness. The daemon (`replend`) owns the
workspace event log, permission broker, sandboxed kernel/tools, plugin runtime,
model providers, MCP servers, optional remote listener and loopback web
surface. CLI, TUI, GUI and Web clients project daemon state and send typed
actions. Sessions, configuration, permissions, trust records, session search
index and opt-in memory live under the workspace `.replen/` directory and
optional global `~/.replen` layer.

Trust boundaries and assets are detailed in [../security/threat-model.md](../security/threat-model.md).
Untrusted inputs include model output, tool/MCP/plugin responses, pasted
prompts, web clients, webhooks and notification endpoints. Authority-bearing
actions (permissions, trust, sandbox, secrets, policy answers) are closed to
plugin hooks; unknown methods fail closed.

## Identity, RBAC and administration

The pure identity policy model in `replen-proto` defines organizations,
owner/admin/member/auditor roles, workspace membership, service accounts with
expiry/revocation, SCIM groups/users, mock OIDC claim validation, one-time
scoped break-glass recovery, owner protections and audit records. Daemon Web
admin actions persist organization state mode 0600 with atomic replace and
enforce the role matrix. See [identity.md](identity.md). Live OIDC/SAML network
connectors, real SCIM provisioning endpoints and a dedicated admin console UI
remain roadmap gaps; the current surface is a mock/local administrative store.

## Data protection and privacy

- Secrets: credential files are mode 0600; broker/env handling avoids writing
  secrets to logs, snapshots, telemetry, notifications and share views.
  Secret-shaped tokens in session search and persistent memory are redacted
  before indexing/storage.
- Memory and session search: persistent memory is disabled by default with
  explicit scope opt-in, provenance/confidence, per-entry delete, clear and
  retention expiry. Search requires a workspace filter, carries stable source
  links/snippets, excludes redacted sessions by default and supports retention
  pruning. See [../session-search.md](../session-search.md).
- Archives and shares: session archive export/import is scoped, redacted and
  covered by integrity digests/signatures/encryption envelopes; share views are
  expiring read-only projections without actions (see [../security.md](../security.md)).
- Local state and backup: config migrations keep backups; event logs use
  transactional forward-only migrations; restored state is checksum-verified.
  Encryption at rest for deployment volumes, key rotation and external key
  management are deployment/owner responsibilities and remain gaps for formal
  compliance evidence (see [deployment.md](deployment.md) and [backup-dr.md](backup-dr.md)).

## Telemetry, audit and operations

Telemetry export (OTLP/HTTP traces/metrics/logs) and crash/support bundles are
opt-in/default off with redaction, failure isolation and kill-switch behavior.
Audit export produces tamper-evident hash-chained JSONL/SIEM output with
retention metadata; plugin runtime and registry lifecycle keep bounded audit
records. See [../telemetry.md](../telemetry.md) and [../registry-vetting.md](../registry-vetting.md).
Operational health/restart supervision, backup/restore and rollback procedures
are documented in [deployment.md](deployment.md) and [backup-dr.md](backup-dr.md).

## Extension and supply-chain security

Plugins are signed and trust-pinned; registry entries require trusted publisher
keys, signed metadata, digest verification, closed capability catalogs, host
and schema compatibility, revocation/yank handling, namespace ownership and
manifest-conflict refusal. Install/update/rollback are atomic and audited; no
unsigned bypass exists. Supply-chain scripts pin toolchains/actions, produce
CycloneDX SBOM and SLSA provenance with signed release indexes, and refuse
unsigned/tampered artifacts. See [../../packaging/README.md](../../packaging/README.md),
[../extensions.md](../extensions.md) and [../permissions.md](../permissions.md).

## Disclosure and incident response

Security reports are handled privately under [../../SECURITY.md](../../SECURITY.md)
with triage targets and coordinated disclosure after owner approval. Incident
response runbooks cover rollback, backup restore and restricted evidence under
`/tmp/opencode/evidence/`; owner SLAs, public advisories and post-launch
monitoring/hypercare remain owner-gated. The internal artifact audit script and
threat model are in `docs/security/` and `scripts/security/`; independent
penetration testing and remediation SLA tracking are still required before a
production security sign-off.
