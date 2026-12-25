// SPDX-License-Identifier: MIT OR Apache-2.0
//! Organization, RBAC, SCIM, mock OIDC and service-account admin model.
//!
//! This module defines the pure policy model used by enterprise deployments:
//! organizations contain owner/admin/member/auditor roles, workspace
//! memberships, SCIM group mappings, service accounts and break-glass grants.
//! Every authorization decision fails closed and owner/admin mutations cannot
//! escalate beyond the actor's role.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use serde::{Deserialize, Serialize};

/// Closed set of organization roles.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    /// Organization owner with final authority.
    Owner,
    /// Organization administrator without ownership transfer/delete rights.
    Admin,
    /// Regular workspace member.
    Member,
    /// Read-only auditor with audit export rights.
    Auditor,
}

impl Role {
    /// Stable wire name.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Owner => "owner",
            Self::Admin => "admin",
            Self::Member => "member",
            Self::Auditor => "auditor",
        }
    }

    /// Parse a role name, refusing unknown values.
    ///
    /// # Errors
    ///
    /// Returns an identity error for an unknown role string.
    pub fn parse(value: &str) -> Result<Self, IdentityError> {
        match value {
            "owner" => Ok(Self::Owner),
            "admin" => Ok(Self::Admin),
            "member" => Ok(Self::Member),
            "auditor" => Ok(Self::Auditor),
            other => Err(IdentityError::UnknownRole(other.to_owned())),
        }
    }

    /// Scope names this role maps to in the remote protocol.
    #[must_use]
    pub fn protocol_scopes(self) -> BTreeSet<&'static str> {
        let mut scopes = BTreeSet::new();
        match self {
            Self::Owner | Self::Admin => {
                scopes.insert("read");
                scopes.insert("write");
                scopes.insert("admin");
            }
            Self::Member => {
                scopes.insert("read");
                scopes.insert("write");
            }
            Self::Auditor => {
                scopes.insert("read");
            }
        }
        scopes
    }
}

/// Closed set of administrative permissions.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Permission {
    /// Read sessions/workspaces/configuration.
    Read,
    /// Mutate sessions/workspaces and run work.
    Write,
    /// Create or remove workspaces.
    ManageWorkspaces,
    /// Invite/remove users and change non-owner roles.
    ManageMembers,
    /// Create/rotate/revoke service accounts.
    ManageTokens,
    /// View audit log entries.
    ViewAudit,
    /// Export audit log entries to SIEM.
    ExportAudit,
    /// Change organization policy/security settings.
    ManagePolicy,
    /// Transfer ownership or delete the organization.
    TransferOwnership,
    /// Delete organization data or perform retention purge.
    DeleteOrganization,
}

impl Permission {
    /// Stable wire name.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Read => "read",
            Self::Write => "write",
            Self::ManageWorkspaces => "manage_workspaces",
            Self::ManageMembers => "manage_members",
            Self::ManageTokens => "manage_tokens",
            Self::ViewAudit => "view_audit",
            Self::ExportAudit => "export_audit",
            Self::ManagePolicy => "manage_policy",
            Self::TransferOwnership => "transfer_ownership",
            Self::DeleteOrganization => "delete_organization",
        }
    }

    /// Whether a role grants this permission.
    #[must_use]
    pub const fn allowed_for(self, role: Role) -> bool {
        match role {
            Role::Owner => true,
            Role::Admin => !matches!(self, Self::TransferOwnership | Self::DeleteOrganization),
            Role::Member => matches!(self, Self::Read | Self::Write),
            Role::Auditor => matches!(self, Self::Read | Self::ViewAudit | Self::ExportAudit),
        }
    }
}

/// Actor identity for an authorization or admin operation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Actor<'a> {
    /// Human organization member.
    User(&'a str),
    /// Token/service account identity.
    ServiceAccount(&'a str),
}

/// User membership in an organization.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Membership {
    /// Role in the organization.
    pub role: Role,
    /// External `SCIM`/`IdP` group ids attached to the user.
    #[serde(default)]
    pub groups: BTreeSet<String>,
    /// Display name from `SCIM`/`OIDC`.
    #[serde(default)]
    pub display_name: String,
    /// Whether `SCIM` provisioning marks the user active.
    #[serde(default = "default_active")]
    pub active: bool,
}

const fn default_active() -> bool {
    true
}

/// One workspace and its explicit member roles.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Workspace {
    /// Workspace identifier.
    pub id: String,
    /// Member id to workspace role.
    #[serde(default)]
    pub members: BTreeMap<String, Role>,
}

/// Organization token/service account.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ServiceAccount {
    /// Stable token/service-account id.
    pub id: String,
    /// Role granted to the token.
    pub role: Role,
    /// Whether the account is active.
    #[serde(default = "default_active")]
    pub active: bool,
    /// Optional expiry timestamp in milliseconds since wall clock epoch.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at_ms: Option<u64>,
}

/// `SCIM` group to role mapping maintained by an administrator.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScimGroup {
    /// Group id from the `IdP`.
    pub id: String,
    /// Human-readable display name.
    pub display_name: String,
    /// Role granted to members of this group.
    pub role: Role,
    /// User ids currently in the group.
    #[serde(default)]
    pub members: BTreeSet<String>,
}

/// Scoped break-glass recovery grant.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BreakGlassGrant {
    /// One-time grant id.
    pub id: String,
    /// User who may redeem it.
    pub user_id: String,
    /// Expiry timestamp in milliseconds.
    pub expires_at_ms: u64,
    /// Whether the grant was already redeemed.
    #[serde(default)]
    pub used: bool,
}

/// Configuration for one `OIDC` identity provider.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OidcProvider {
    /// Exact expected issuer claim.
    pub issuer: String,
    /// Expected audience/client id.
    pub client_id: String,
    /// Allowed email domains (lowercase, no at-sign).
    #[serde(default)]
    pub allowed_email_domains: BTreeSet<String>,
}

/// Minimal verified `OIDC` claim set used by the mock `IdP` tests.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OidcClaims {
    /// Issuer claim.
    pub issuer: String,
    /// Audience/client id claim.
    pub client_id: String,
    /// Stable subject/user id.
    pub subject: String,
    /// Email claim.
    pub email: String,
    /// Whether the `IdP` verified the email.
    pub email_verified: bool,
    /// Group ids from the `IdP`.
    #[serde(default)]
    pub groups: BTreeSet<String>,
    /// Display name.
    #[serde(default)]
    pub display_name: String,
}

/// `SCIM` user payload accepted by provisioning sync.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScimUser {
    /// Stable external id/user id.
    pub id: String,
    /// Username or email.
    pub user_name: String,
    /// Display name.
    #[serde(default)]
    pub display_name: String,
    /// Whether the `IdP` marks the user active.
    #[serde(default = "default_active")]
    pub active: bool,
    /// Group ids from `SCIM`.
    #[serde(default)]
    pub groups: BTreeSet<String>,
}

/// Audit record for identity mutations.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct IdentityAudit {
    /// Actor id or literal system.
    pub actor: String,
    /// Action name.
    pub action: String,
    /// Target user/account/group id.
    pub target: String,
    /// ok or refusal reason.
    pub outcome: String,
    /// Timestamp supplied by the caller.
    pub at_ms: u64,
}

/// Organization, workspace, `SCIM`, token and break-glass state.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Organization {
    /// Organization id.
    pub id: String,
    /// Human-readable name.
    pub name: String,
    /// Members keyed by user id.
    #[serde(default)]
    pub members: BTreeMap<String, Membership>,
    /// Workspaces keyed by workspace id.
    #[serde(default)]
    pub workspaces: BTreeMap<String, Workspace>,
    /// Service accounts keyed by account id.
    #[serde(default)]
    pub service_accounts: BTreeMap<String, ServiceAccount>,
    /// `SCIM` groups keyed by group id.
    #[serde(default)]
    pub scim_groups: BTreeMap<String, ScimGroup>,
    /// Break-glass recovery grants.
    #[serde(default)]
    pub break_glass: Vec<BreakGlassGrant>,
    /// Audit log entries.
    #[serde(default)]
    pub audit: Vec<IdentityAudit>,
}

/// Identity/admin model refusal.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum IdentityError {
    /// Unknown role string.
    UnknownRole(String),
    /// Requested role is not parsed from the given value.
    InvalidClaim(String),
    /// Actor has no permission for the operation.
    Forbidden {
        /// Actor id.
        actor: String,
        /// Permission or action refused.
        action: String,
    },
    /// Unknown member id.
    UnknownMember(String),
    /// Unknown workspace id.
    UnknownWorkspace(String),
    /// Unknown service account.
    UnknownServiceAccount(String),
    /// Removing/demoting the final owner is refused.
    LastOwner,
    /// Administrator tried to modify or assign owner authority.
    OwnerProtected,
    /// Service account is inactive, expired or revoked.
    AccountInactive(String),
    /// Break-glass grant is unknown, expired, already used or wrong user.
    BreakGlassRefused(String),
    /// Email/`OIDC`/`SCIM` validation failed.
    InvalidIdentity(String),
}

impl fmt::Display for IdentityError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnknownRole(role) => write!(formatter, "unknown role {role:?}"),
            Self::InvalidClaim(detail) => write!(formatter, "invalid identity claim: {detail}"),
            Self::Forbidden { actor, action } => {
                write!(formatter, "actor {actor:?} is not allowed to {action}")
            }
            Self::UnknownMember(member) => write!(formatter, "unknown member {member:?}"),
            Self::UnknownWorkspace(workspace) => {
                write!(formatter, "unknown workspace {workspace:?}")
            }
            Self::UnknownServiceAccount(account) => {
                write!(formatter, "unknown service account {account:?}")
            }
            Self::LastOwner => write!(formatter, "cannot remove or demote the last owner"),
            Self::OwnerProtected => {
                write!(
                    formatter,
                    "only an owner can modify or assign owner authority"
                )
            }
            Self::AccountInactive(account) => {
                write!(
                    formatter,
                    "service account {account:?} is inactive or expired"
                )
            }
            Self::BreakGlassRefused(detail) => write!(formatter, "break-glass refused: {detail}"),
            Self::InvalidIdentity(detail) => write!(formatter, "invalid identity: {detail}"),
        }
    }
}

impl std::error::Error for IdentityError {}

impl Organization {
    /// Create an organization with one owner member.
    #[must_use]
    pub fn new(id: impl Into<String>, name: impl Into<String>, owner_id: &str) -> Self {
        let mut members = BTreeMap::new();
        members.insert(
            owner_id.to_owned(),
            Membership {
                role: Role::Owner,
                groups: BTreeSet::new(),
                display_name: owner_id.to_owned(),
                active: true,
            },
        );
        Self {
            id: id.into(),
            name: name.into(),
            members,
            workspaces: BTreeMap::new(),
            service_accounts: BTreeMap::new(),
            scim_groups: BTreeMap::new(),
            break_glass: Vec::new(),
            audit: Vec::new(),
        }
    }

    fn record(&mut self, actor: &str, action: &str, target: &str, outcome: &str, at_ms: u64) {
        self.audit.push(IdentityAudit {
            actor: actor.to_owned(),
            action: action.to_owned(),
            target: target.to_owned(),
            outcome: outcome.to_owned(),
            at_ms,
        });
    }

    /// Effective role for an actor, optionally scoped to one workspace.
    ///
    /// # Errors
    ///
    /// Refuses unknown/inactive actors, inactive or expired service accounts,
    /// unknown workspaces and actors without a workspace membership.
    pub fn effective_role(
        &self,
        actor: Actor<'_>,
        workspace: Option<&str>,
        now_ms: u64,
    ) -> Result<Role, IdentityError> {
        let role =
            match actor {
                Actor::User(user_id) => {
                    let member = self
                        .members
                        .get(user_id)
                        .ok_or_else(|| IdentityError::UnknownMember(user_id.to_owned()))?;
                    if !member.active {
                        return Err(IdentityError::Forbidden {
                            actor: user_id.to_owned(),
                            action: String::from("authenticate"),
                        });
                    }
                    if let Some(workspace_id) = workspace {
                        let workspace = self.workspaces.get(workspace_id).ok_or_else(|| {
                            IdentityError::UnknownWorkspace(workspace_id.to_owned())
                        })?;
                        match workspace.members.get(user_id) {
                            Some(role) => *role,
                            None if member.role == Role::Owner => Role::Owner,
                            None if member.role == Role::Admin => Role::Admin,
                            None => {
                                return Err(IdentityError::Forbidden {
                                    actor: user_id.to_owned(),
                                    action: format!("access workspace {workspace_id}"),
                                });
                            }
                        }
                    } else {
                        member.role
                    }
                }
                Actor::ServiceAccount(account_id) => {
                    let account = self.service_accounts.get(account_id).ok_or_else(|| {
                        IdentityError::UnknownServiceAccount(account_id.to_owned())
                    })?;
                    if !account.active
                        || account
                            .expires_at_ms
                            .is_some_and(|expires| now_ms > expires)
                    {
                        return Err(IdentityError::AccountInactive(account_id.to_owned()));
                    }
                    if let Some(workspace_id) = workspace
                        && !self.workspaces.contains_key(workspace_id)
                    {
                        return Err(IdentityError::UnknownWorkspace(workspace_id.to_owned()));
                    }
                    account.role
                }
            };
        Ok(role)
    }

    /// Authorize one permission for an actor and optional workspace.
    ///
    /// # Errors
    ///
    /// Returns the effective-role refusal or a forbidden error when the role
    /// does not grant the permission.
    pub fn authorize(
        &self,
        actor: Actor<'_>,
        workspace: Option<&str>,
        permission: Permission,
        now_ms: u64,
    ) -> Result<Role, IdentityError> {
        let role = self.effective_role(actor, workspace, now_ms)?;
        if permission.allowed_for(role) {
            return Ok(role);
        }
        let actor_id = match actor {
            Actor::User(id) | Actor::ServiceAccount(id) => id.to_owned(),
        };
        Err(IdentityError::Forbidden {
            actor: actor_id,
            action: permission.as_str().to_owned(),
        })
    }

    fn actor_user_role(&self, actor_id: &str) -> Result<Role, IdentityError> {
        let member = self
            .members
            .get(actor_id)
            .ok_or_else(|| IdentityError::UnknownMember(actor_id.to_owned()))?;
        if !member.active {
            return Err(IdentityError::Forbidden {
                actor: actor_id.to_owned(),
                action: String::from("authenticate"),
            });
        }
        Ok(member.role)
    }

    fn can_manage_members(&self, actor_id: &str) -> Result<Role, IdentityError> {
        let role = self.actor_user_role(actor_id)?;
        if Permission::ManageMembers.allowed_for(role) {
            Ok(role)
        } else {
            Err(IdentityError::Forbidden {
                actor: actor_id.to_owned(),
                action: String::from("manage_members"),
            })
        }
    }

    fn owner_count(&self) -> usize {
        self.members
            .values()
            .filter(|member| member.active && member.role == Role::Owner)
            .count()
    }

    fn ensure_can_touch_owner(
        &self,
        actor_id: &str,
        actor_role: Role,
        target_role: Option<Role>,
        new_role: Option<Role>,
    ) -> Result<(), IdentityError> {
        if actor_role != Role::Owner
            && (target_role == Some(Role::Owner) || new_role == Some(Role::Owner))
        {
            return Err(IdentityError::OwnerProtected);
        }
        if target_role == Some(Role::Owner)
            && new_role != Some(Role::Owner)
            && self.owner_count() <= 1
        {
            return Err(IdentityError::LastOwner);
        }
        let _ = actor_id;
        Ok(())
    }

    /// Add a member with the given role.
    ///
    /// # Errors
    ///
    /// Refuses non-admin actors, owner assignment by non-owners and malformed ids.
    pub fn add_member(
        &mut self,
        actor_id: &str,
        user_id: &str,
        role: Role,
        now_ms: u64,
    ) -> Result<(), IdentityError> {
        let actor_role = self.can_manage_members(actor_id)?;
        if user_id.trim().is_empty() {
            return Err(IdentityError::InvalidIdentity(
                "member id is empty".to_owned(),
            ));
        }
        if actor_role != Role::Owner && role == Role::Owner {
            return Err(IdentityError::OwnerProtected);
        }
        self.members.insert(
            user_id.to_owned(),
            Membership {
                role,
                groups: BTreeSet::new(),
                display_name: user_id.to_owned(),
                active: true,
            },
        );
        self.record(actor_id, "member_add", user_id, "ok", now_ms);
        Ok(())
    }

    /// Change one member's role with owner protections.
    ///
    /// # Errors
    ///
    /// Refuses unauthorized actors, owner modifications by admins and demoting
    /// the last owner.
    pub fn set_member_role(
        &mut self,
        actor_id: &str,
        user_id: &str,
        new_role: Role,
        now_ms: u64,
    ) -> Result<(), IdentityError> {
        let actor_role = self.can_manage_members(actor_id)?;
        let target_role = self
            .members
            .get(user_id)
            .map(|member| member.role)
            .ok_or_else(|| IdentityError::UnknownMember(user_id.to_owned()))?;
        self.ensure_can_touch_owner(actor_id, actor_role, Some(target_role), Some(new_role))?;
        if let Some(member) = self.members.get_mut(user_id) {
            member.role = new_role;
        }
        self.record(
            actor_id,
            "member_role_set",
            user_id,
            new_role.as_str(),
            now_ms,
        );
        Ok(())
    }

    /// Remove a member and clear workspace/group references.
    ///
    /// # Errors
    ///
    /// Refuses unauthorized actors, admin removal of owners and removing the
    /// last owner.
    pub fn remove_member(
        &mut self,
        actor_id: &str,
        user_id: &str,
        now_ms: u64,
    ) -> Result<(), IdentityError> {
        let actor_role = self.can_manage_members(actor_id)?;
        let target = self
            .members
            .get(user_id)
            .cloned()
            .ok_or_else(|| IdentityError::UnknownMember(user_id.to_owned()))?;
        self.ensure_can_touch_owner(actor_id, actor_role, Some(target.role), None)?;
        self.members.remove(user_id);
        for workspace in self.workspaces.values_mut() {
            workspace.members.remove(user_id);
        }
        for group in self.scim_groups.values_mut() {
            group.members.remove(user_id);
        }
        self.record(actor_id, "member_remove", user_id, "ok", now_ms);
        Ok(())
    }

    /// Create a workspace managed by admins/owners.
    ///
    /// # Errors
    ///
    /// Refuses actors without workspace-management permission and duplicate ids.
    pub fn create_workspace(
        &mut self,
        actor_id: &str,
        workspace_id: &str,
        now_ms: u64,
    ) -> Result<(), IdentityError> {
        let role = self.actor_user_role(actor_id)?;
        if !Permission::ManageWorkspaces.allowed_for(role) {
            return Err(IdentityError::Forbidden {
                actor: actor_id.to_owned(),
                action: String::from("manage_workspaces"),
            });
        }
        if workspace_id.trim().is_empty() || self.workspaces.contains_key(workspace_id) {
            return Err(IdentityError::InvalidIdentity(format!(
                "workspace id {workspace_id:?} is invalid or already exists"
            )));
        }
        self.workspaces.insert(
            workspace_id.to_owned(),
            Workspace {
                id: workspace_id.to_owned(),
                members: BTreeMap::new(),
            },
        );
        self.record(actor_id, "workspace_create", workspace_id, "ok", now_ms);
        Ok(())
    }

    /// Assign a member's role in a workspace.
    ///
    /// # Errors
    ///
    /// Refuses unknown workspace/member, unauthorized actors, admin owner
    /// escalation and owner-protection rules.
    pub fn set_workspace_role(
        &mut self,
        actor_id: &str,
        workspace_id: &str,
        user_id: &str,
        role: Role,
        now_ms: u64,
    ) -> Result<(), IdentityError> {
        let actor_role = self.actor_user_role(actor_id)?;
        if !Permission::ManageWorkspaces.allowed_for(actor_role) {
            return Err(IdentityError::Forbidden {
                actor: actor_id.to_owned(),
                action: String::from("manage_workspaces"),
            });
        }
        if !self.members.contains_key(user_id) {
            return Err(IdentityError::UnknownMember(user_id.to_owned()));
        }
        if actor_role != Role::Owner && role == Role::Owner {
            return Err(IdentityError::OwnerProtected);
        }
        let workspace = self
            .workspaces
            .get_mut(workspace_id)
            .ok_or_else(|| IdentityError::UnknownWorkspace(workspace_id.to_owned()))?;
        workspace.members.insert(user_id.to_owned(), role);
        self.record(
            actor_id,
            "workspace_role_set",
            &format!("{workspace_id}:{user_id}"),
            role.as_str(),
            now_ms,
        );
        Ok(())
    }

    /// Create a service account with optional expiry.
    ///
    /// # Errors
    ///
    /// Refuses actors without token-management permission, duplicate ids and
    /// non-owner creation of owner service accounts.
    pub fn create_service_account(
        &mut self,
        actor_id: &str,
        account_id: &str,
        role: Role,
        expires_at_ms: Option<u64>,
        now_ms: u64,
    ) -> Result<(), IdentityError> {
        let actor_role = self.actor_user_role(actor_id)?;
        if !Permission::ManageTokens.allowed_for(actor_role) {
            return Err(IdentityError::Forbidden {
                actor: actor_id.to_owned(),
                action: String::from("manage_tokens"),
            });
        }
        if account_id.trim().is_empty() || self.service_accounts.contains_key(account_id) {
            return Err(IdentityError::InvalidIdentity(format!(
                "service account {account_id:?} is invalid or already exists"
            )));
        }
        if actor_role != Role::Owner && role == Role::Owner {
            return Err(IdentityError::OwnerProtected);
        }
        self.service_accounts.insert(
            account_id.to_owned(),
            ServiceAccount {
                id: account_id.to_owned(),
                role,
                active: true,
                expires_at_ms,
            },
        );
        self.record(actor_id, "service_account_create", account_id, "ok", now_ms);
        Ok(())
    }

    /// Revoke a service account so further authorization is refused.
    ///
    /// # Errors
    ///
    /// Refuses actors without token-management permission, unknown accounts
    /// and non-owner revocation of owner service accounts.
    pub fn revoke_service_account(
        &mut self,
        actor_id: &str,
        account_id: &str,
        now_ms: u64,
    ) -> Result<(), IdentityError> {
        let actor_role = self.actor_user_role(actor_id)?;
        if !Permission::ManageTokens.allowed_for(actor_role) {
            return Err(IdentityError::Forbidden {
                actor: actor_id.to_owned(),
                action: String::from("manage_tokens"),
            });
        }
        let target_role = self
            .service_accounts
            .get(account_id)
            .map(|account| account.role)
            .ok_or_else(|| IdentityError::UnknownServiceAccount(account_id.to_owned()))?;
        if actor_role != Role::Owner && target_role == Role::Owner {
            return Err(IdentityError::OwnerProtected);
        }
        if let Some(account) = self.service_accounts.get_mut(account_id) {
            account.active = false;
        }
        self.record(actor_id, "service_account_revoke", account_id, "ok", now_ms);
        Ok(())
    }

    /// Insert or update a `SCIM` group mapping.
    ///
    /// # Errors
    ///
    /// Refuses unauthorized actors and non-owner assignment/modification of a
    /// group mapped to the Owner role.
    pub fn set_scim_group(
        &mut self,
        actor_id: &str,
        group_id: &str,
        display_name: &str,
        role: Role,
        now_ms: u64,
    ) -> Result<(), IdentityError> {
        let actor_role = self.can_manage_members(actor_id)?;
        if group_id.trim().is_empty() {
            return Err(IdentityError::InvalidIdentity(
                "SCIM group id is empty".to_owned(),
            ));
        }
        let existing_owner = self
            .scim_groups
            .get(group_id)
            .is_some_and(|group| group.role == Role::Owner);
        if actor_role != Role::Owner && (role == Role::Owner || existing_owner) {
            return Err(IdentityError::OwnerProtected);
        }
        let members = self
            .scim_groups
            .get(group_id)
            .map_or_else(BTreeSet::new, |group| group.members.clone());
        self.scim_groups.insert(
            group_id.to_owned(),
            ScimGroup {
                id: group_id.to_owned(),
                display_name: display_name.to_owned(),
                role,
                members,
            },
        );
        self.record(actor_id, "scim_group_set", group_id, role.as_str(), now_ms);
        Ok(())
    }

    /// Apply one `SCIM` user sync from an `IdP`, including deprovisioning.
    ///
    /// # Errors
    ///
    /// Refuses unauthorized actors, owner escalation by non-owners, last-owner
    /// deprovision/demotion and malformed user ids.
    pub fn sync_scim_user(
        &mut self,
        actor_id: &str,
        scim: &ScimUser,
        now_ms: u64,
    ) -> Result<(), IdentityError> {
        let actor_role = self.can_manage_members(actor_id)?;
        if scim.id.trim().is_empty() || scim.user_name.trim().is_empty() {
            return Err(IdentityError::InvalidIdentity(
                "SCIM user id and user_name are required".to_owned(),
            ));
        }
        let existing = self.members.get(&scim.id).cloned();
        if !scim.active {
            if let Some(member) = &existing {
                self.ensure_can_touch_owner(actor_id, actor_role, Some(member.role), None)?;
            }
            self.members.remove(&scim.id);
            for workspace in self.workspaces.values_mut() {
                workspace.members.remove(&scim.id);
            }
            for group in self.scim_groups.values_mut() {
                group.members.remove(&scim.id);
            }
            self.record(actor_id, "scim_user_deprovision", &scim.id, "ok", now_ms);
            return Ok(());
        }
        let mut mapped_role: Option<Role> = None;
        for group_id in &scim.groups {
            if let Some(group) = self.scim_groups.get(group_id)
                && mapped_role.is_none_or(|current| role_rank(group.role) > role_rank(current))
            {
                mapped_role = Some(group.role);
            }
        }
        let existing_role = existing.as_ref().map(|member| member.role);
        let new_role = mapped_role.or(existing_role).unwrap_or(Role::Member);
        self.ensure_can_touch_owner(actor_id, actor_role, existing_role, Some(new_role))?;
        for (group_id, group) in &mut self.scim_groups {
            if scim.groups.contains(group_id) {
                group.members.insert(scim.id.clone());
            } else {
                group.members.remove(&scim.id);
            }
        }
        self.members.insert(
            scim.id.clone(),
            Membership {
                role: new_role,
                groups: scim.groups.clone(),
                display_name: if scim.display_name.is_empty() {
                    scim.user_name.clone()
                } else {
                    scim.display_name.clone()
                },
                active: true,
            },
        );
        self.record(
            actor_id,
            "scim_user_sync",
            &scim.id,
            new_role.as_str(),
            now_ms,
        );
        Ok(())
    }

    /// Issue a one-time break-glass owner recovery grant.
    ///
    /// # Errors
    ///
    /// Refuses non-owner actors, unknown users, duplicate grant ids and
    /// non-future expiry timestamps.
    pub fn issue_break_glass(
        &mut self,
        actor_id: &str,
        grant_id: &str,
        user_id: &str,
        expires_at_ms: u64,
        now_ms: u64,
    ) -> Result<(), IdentityError> {
        let actor_role = self.actor_user_role(actor_id)?;
        if actor_role != Role::Owner {
            return Err(IdentityError::Forbidden {
                actor: actor_id.to_owned(),
                action: String::from("issue_break_glass"),
            });
        }
        if grant_id.trim().is_empty()
            || expires_at_ms <= now_ms
            || self.break_glass.iter().any(|grant| grant.id == grant_id)
        {
            return Err(IdentityError::InvalidIdentity(String::from(
                "break-glass grant id, expiry or uniqueness is invalid",
            )));
        }
        if !self.members.contains_key(user_id) {
            return Err(IdentityError::UnknownMember(user_id.to_owned()));
        }
        self.break_glass.push(BreakGlassGrant {
            id: grant_id.to_owned(),
            user_id: user_id.to_owned(),
            expires_at_ms,
            used: false,
        });
        self.record(actor_id, "break_glass_issue", grant_id, "ok", now_ms);
        Ok(())
    }

    /// Redeem a break-glass grant once and restore owner authority.
    ///
    /// # Errors
    ///
    /// Refuses unknown, expired, replayed or wrong-user grants.
    pub fn redeem_break_glass(
        &mut self,
        grant_id: &str,
        user_id: &str,
        now_ms: u64,
    ) -> Result<(), IdentityError> {
        let Some(index) = self
            .break_glass
            .iter()
            .position(|grant| grant.id == grant_id)
        else {
            return Err(IdentityError::BreakGlassRefused(String::from(
                "unknown grant",
            )));
        };
        let grant = self.break_glass[index].clone();
        if grant.used {
            return Err(IdentityError::BreakGlassRefused(String::from(
                "grant already used",
            )));
        }
        if now_ms > grant.expires_at_ms {
            return Err(IdentityError::BreakGlassRefused(String::from(
                "grant expired",
            )));
        }
        if grant.user_id != user_id {
            return Err(IdentityError::BreakGlassRefused(String::from("wrong user")));
        }
        let member = self
            .members
            .get_mut(user_id)
            .ok_or_else(|| IdentityError::UnknownMember(user_id.to_owned()))?;
        member.role = Role::Owner;
        member.active = true;
        self.break_glass[index].used = true;
        self.record("system", "break_glass_redeem", grant_id, user_id, now_ms);
        Ok(())
    }
}

const fn role_rank(role: Role) -> u8 {
    match role {
        Role::Owner => 4,
        Role::Admin => 3,
        Role::Member => 2,
        Role::Auditor => 1,
    }
}

/// Validate mock `OIDC` claims against provider settings and return a `SCIM` user.
///
/// # Errors
///
/// Refuses issuer/audience mismatch, unverified email, missing subject,
/// malformed email and disallowed email domains.
pub fn verify_oidc_claims(
    provider: &OidcProvider,
    claims: &OidcClaims,
) -> Result<ScimUser, IdentityError> {
    if claims.issuer != provider.issuer || claims.client_id != provider.client_id {
        return Err(IdentityError::InvalidClaim(String::from(
            "issuer or audience does not match provider",
        )));
    }
    if claims.subject.trim().is_empty() {
        return Err(IdentityError::InvalidClaim(String::from(
            "subject is empty",
        )));
    }
    if !claims.email_verified {
        return Err(IdentityError::InvalidClaim(String::from(
            "email is not verified",
        )));
    }
    let Some((_, domain)) = claims.email.rsplit_once('@') else {
        return Err(IdentityError::InvalidClaim(String::from(
            "email is malformed",
        )));
    };
    let domain = domain.to_ascii_lowercase();
    if domain.is_empty()
        || (!provider.allowed_email_domains.is_empty()
            && !provider.allowed_email_domains.contains(&domain))
    {
        return Err(IdentityError::InvalidClaim(String::from(
            "email domain is not allowed",
        )));
    }
    Ok(ScimUser {
        id: claims.subject.clone(),
        user_name: claims.email.clone(),
        display_name: claims.display_name.clone(),
        active: true,
        groups: claims.groups.clone(),
    })
}
