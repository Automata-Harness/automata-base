# Compliance control matrix and gap assessment (internal readiness)

Date: 2026-12-25. Status: internal planning matrix only; not an audit opinion or
certification. It maps Replen's implemented controls and evidence to common
SOC 2 trust-services themes and ISO/IEC 27001 management/Annex A themes so an
auditor and owner can identify gaps. Official scope, control wording and
evidence sufficiency must be confirmed by a qualified auditor.

## SOC 2 trust-services readiness map

| Theme                                        | Implemented controls and evidence                                                                                                                                                                                                               | Gaps / owner action                                                                                                                                    |
| -------------------------------------------- | ----------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------ |
| Security governance and risk (CC1/CC2)       | Threat model and data-flow diagram in `docs/security/threat-model.md`; security policy `SECURITY.md`; roadmap and ownership docs; internal artifact audit script                                                                                | Owner risk acceptance, security sign-off and independent review are pending; no formal annual risk-assessment record                                   |
| Access control and identity (CC6)            | Organization/role model, workspace isolation, owner protection, service-account expiry/revocation, SCIM/OIDC mock tests and Web admin actions in `docs/enterprise/identity.md`                                                                  | Live OIDC/SAML and SCIM network endpoints, admin console UI, MFA/2FA evidence for GitHub and production identity provider are owner-gated              |
| Monitoring, logging and audit (CC4/CC7)      | Opt-in OTLP export, redacted crash bundles, tamper-evident JSONL/SIEM audit export and retention metadata (`docs/telemetry.md`); plugin/registry audit records; supervisor health JSON                                                          | Central SIEM deployment, alert routing, synthetic checks and post-launch review are owner/deployment-gated; no live monitoring evidence yet            |
| Encryption and data handling (CC6)           | Mode-0600 secret/state files, secret redaction, scoped/redacted encrypted archive envelopes, opt-in memory/search scope isolation and retention pruning (`docs/session-search.md`)                                                              | Encryption-at-rest volume/KMS guidance and key rotation must be deployed and evidenced per environment; disk encryption is not enforced by the harness |
| Availability, backup and recovery (CC7/A1)   | Atomic config/state writes, forward-only migrations with backups, verified `replen backup`/`restore`, signed updater rollback, supervisor restart policy (`docs/enterprise/backup-dr.md`, `docs/compatibility.md`)                              | Off-host replication, tested RPO/RTO, backup restore rehearsal logs and failure monitoring are pending owner/ops execution                             |
| Change management and supply chain (CC8/CC3) | Signed release artefacts, SBOM, SLSA provenance, pinned toolchains/actions, signed registry verification (namespace, digest, revocation, compatibility), locked gates and commit/DCO policy (`packaging/README.md`, `docs/registry-vetting.md`) | Owner-held release signing keys, enabled remote CI/rulesets and secret scanning require GitHub plan/owner actions; no production release signature yet |
| Vendoring/third-party risk (CC9)             | Dependency pinning, license files, plugin/tool vetting policy and closed capability catalogs                                                                                                                                                    | Curated production starter registry and vendor assessments are pending; external penetration test and vulnerability SLA tracking are required          |

## ISO/IEC 27001 readiness themes

| Theme                            | Existing coverage                                                                                                                  | Gaps / owner action                                                                                                                                                |
| -------------------------------- | ---------------------------------------------------------------------------------------------------------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------ |
| Organizational and governance    | `SECURITY.md`, `SUPPORT.md`, `CONTRIBUTING.md`, `MAINTAINERS.md`, `ROADMAP.md`, threat model, internal audit script                | Owner-approved ISMS scope, risk treatment, supplier policy, internal audit schedule and management review                                                          |
| People and access                | Role model, workspace membership, break-glass recovery, contributor/onboarding docs                                                | Live SSO/SCIM, joiner/mover/leaver evidence, privileged-access review and training records                                                                         |
| Physical and environmental       | Local/self-hosted deployment is customer-operated; no hosted datacenter claimed                                                    | Customer/deployment-provider responsibility; no physical controls evidence in this repo                                                                            |
| Technological controls           | Permission broker, sandbox, loopback defaults, state permissions, redaction, audit export, backup/restore, signed plugins/releases | External pen test and remediation evidence, centralized monitoring/alerting, key-management procedure, endpoint hardening evidence and production secrets handling |
| Incident response and continuity | Private disclosure process, rollback/restore runbooks, backup integrity verification, supervisor health file                       | Owner-approved incident severities/SLAs, on-call/response owners, annual continuity exercise and post-incident review records                                      |
| Compliance operations            | Evidence directory convention under `/tmp/opencode/evidence/<TASK-ID>/`; release/evidence matrices                                 | Restricted evidence retention, auditor access control and signed control matrix are pending; no certification claim                                                |

## Known limitations and open owner decisions

- Security sign-off, independent penetration test, risk acceptance and
  third-party audit are not complete.
- Live enterprise identity connectors, admin console UI, retention/encryption
  policy enforcement across all stores and key rotation need implementation
  and deployment proof.
- Public repository features, GitHub rulesets/2FA, secret scanning, signed
  production releases and monitoring/status pages depend on owner/plan actions.
- Support/SLA targets, incident response owners, RPO/RTO acceptance and launch
  go/no-go must be signed by the owner; this matrix does not substitute for
  external audit or legal/compliance review.
