# Enterprise identity and administration model

Status: the pure organization/RBAC/SCIM/OIDC/break-glass model is implemented in
<code>replen-proto/src/identity.rs</code> (base commit <code>8701ed0</code>)
with integration tests in <code>crates/replen-proto/tests/identity.rs</code>.
Daemon/web endpoints, real OIDC/SAML/SCIM network connectors, admin console UI,
retention/encryption enforcement and compliance attestations remain follow-up
work. See [deployment.md](deployment.md), [backup-dr.md](backup-dr.md),
[security-whitepaper.md](security-whitepaper.md) and
[compliance-matrix.md](compliance-matrix.md) for deployment, recovery,
security and control-gap guidance. No SOC 2 or ISO 27001 claim is made without
an external audit.

## Organization model

An organization contains:

- members keyed by stable user id with a role, SCIM/IdP groups, display name and
  active flag;
- workspaces with explicit per-user workspace roles (owners/admins can manage
  all workspaces; members/auditors need explicit workspace membership);
- service accounts with a role, active flag and optional expiry timestamp;
- SCIM group mappings (group id, display name, mapped role, current members);
- scoped one-time break-glass grants for owner recovery;
- identity audit entries (actor, action, target, outcome, timestamp).

Roles are closed: <code>owner</code>, <code>admin</code>, <code>member</code>,
<code>auditor</code>. Owners have all permissions including ownership transfer
and organization deletion. Admins manage workspaces, members and tokens but
cannot transfer/delete the organization, modify/remove owners, assign owner
role or create/revoke owner service accounts. Members can read/write; auditors
can only read, view audit and export audit. Auditors cannot write.

## OIDC / SCIM mock IdP rules

- <code>verify_oidc_claims</code> requires exact issuer and client-id match,
  verified email, non-empty subject and an allowed email domain when configured,
  then returns a SCIM user payload.
- SCIM group mappings determine a user's role by highest mapped privilege; users
  with no mapped group retain their existing role or become members.
- SCIM deprovisioning (<code>active = false</code>) immediately removes the user
  from the organization and all groups/workspaces; later authorization is
  refused.
- Owner protections are enforced on every grant, removal and SCIM sync path.
- Break-glass grants are owner-issued, scoped to one user, expire, can be
  redeemed once and restore owner role; replay/expiry/wrong-user are refused.

## Local tests

The integration suite covers the full role matrix, workspace isolation,
auditor read-only enforcement, admin-to-owner privilege escalation refusal,
last-owner protection, service-account expiry/revocation, mock OIDC claim
validation, SCIM provisioning/role change/deprovisioning, break-glass expiry and
one-time use, and serde round-trip/unknown-field refusal.

## Web admin actions

The daemon-web backend persists state under .replen/state/admin/state.json
(mode 0600, atomic replace) and exposes admin actions: admin_state,
admin_bootstrap, admin_configure_oidc, admin_member_add/admin_member_role/
admin_member_remove, admin_workspace_create/admin_workspace_role,
admin_service_account_create/admin_service_account_revoke,
admin_scim_group_set/admin_scim_user_sync, admin_oidc_login, admin_authorize
and admin_break_glass_issue/admin_break_glass_redeem. Snapshots include the
persisted admin state. Mutating actions enforce the identity role matrix and
return admin_error refusals for escalation, owner protection, expiry,
deprovisioning and break-glass replay. A Web integration test covers bootstrap,
mock OIDC login, SCIM role update/deprovisioning, service-account expiry,
break-glass and owner/admin escalation refusal.
