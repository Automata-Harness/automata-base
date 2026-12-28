// SPDX-License-Identifier: MIT OR Apache-2.0
#![allow(
    clippy::expect_used,
    clippy::unwrap_used,
    clippy::too_many_lines,
    clippy::items_after_statements
)]
use std::collections::BTreeSet;

use automata_proto::identity::{
    Actor, IdentityError, Membership, OidcClaims, OidcProvider, Organization, Permission, Role,
    ScimUser, verify_oidc_claims,
};

fn org_with_roles() -> Organization {
    let mut org = Organization::new("org_1", "Acme", "owner");
    org.add_member("owner", "admin", Role::Admin, 1)
        .expect("admin");
    org.add_member("owner", "member", Role::Member, 2)
        .expect("member");
    org.add_member("owner", "auditor", Role::Auditor, 3)
        .expect("auditor");
    org.create_workspace("owner", "ws_1", 4).expect("workspace");
    org
}

#[test]
fn role_matrix_allows_and_denies_expected_permissions() {
    for permission in [
        Permission::Read,
        Permission::Write,
        Permission::ManageWorkspaces,
        Permission::ManageMembers,
        Permission::ManageTokens,
        Permission::ViewAudit,
        Permission::ExportAudit,
        Permission::ManagePolicy,
        Permission::TransferOwnership,
        Permission::DeleteOrganization,
    ] {
        assert!(permission.allowed_for(Role::Owner), "{permission:?}");
    }
    assert!(Permission::Write.allowed_for(Role::Admin));
    assert!(Permission::ManageMembers.allowed_for(Role::Admin));
    assert!(Permission::ManageTokens.allowed_for(Role::Admin));
    assert!(!Permission::TransferOwnership.allowed_for(Role::Admin));
    assert!(!Permission::DeleteOrganization.allowed_for(Role::Admin));
    assert!(Permission::Read.allowed_for(Role::Member));
    assert!(Permission::Write.allowed_for(Role::Member));
    assert!(!Permission::ManageMembers.allowed_for(Role::Member));
    assert!(!Permission::Write.allowed_for(Role::Auditor));
    assert!(Permission::ViewAudit.allowed_for(Role::Auditor));
    assert!(Permission::ExportAudit.allowed_for(Role::Auditor));
    assert!(!Permission::ManagePolicy.allowed_for(Role::Auditor));

    let owner = Role::Owner.protocol_scopes();
    assert!(owner.contains("admin") && owner.contains("read"));
    assert_eq!(
        Role::Member.protocol_scopes(),
        BTreeSet::from(["read", "write"])
    );
    assert_eq!(Role::Auditor.protocol_scopes(), BTreeSet::from(["read"]));
    assert_eq!(Role::parse("auditor").expect("parse"), Role::Auditor);
    assert!(matches!(
        Role::parse("superuser"),
        Err(IdentityError::UnknownRole(_))
    ));
}

#[test]
fn workspace_membership_isolates_projects_and_auditor_is_read_only() {
    let mut org = org_with_roles();
    org.create_workspace("admin", "ws_2", 5).expect("ws2");
    org.set_workspace_role("owner", "ws_1", "member", Role::Member, 6)
        .expect("member grant");
    org.set_workspace_role("owner", "ws_2", "member", Role::Auditor, 7)
        .expect("auditor grant");
    assert_eq!(
        org.authorize(Actor::User("member"), Some("ws_1"), Permission::Write, 10)
            .expect("member write"),
        Role::Member
    );
    let denied = org
        .authorize(Actor::User("member"), Some("ws_2"), Permission::Write, 10)
        .expect_err("auditor workspace write refused");
    assert!(
        matches!(denied, IdentityError::Forbidden { .. }),
        "{denied:?}"
    );
    assert_eq!(
        org.authorize(Actor::User("member"), Some("ws_2"), Permission::Read, 10)
            .expect("auditor read"),
        Role::Auditor
    );
    let no_membership = org
        .authorize(Actor::User("auditor"), Some("ws_1"), Permission::Read, 10)
        .expect_err("auditor not in workspace refused");
    assert!(matches!(no_membership, IdentityError::Forbidden { .. }));
    assert!(
        org.authorize(Actor::User("admin"), Some("ws_2"), Permission::Write, 10)
            .is_ok()
    );
}

#[test]
fn admin_cannot_escalate_to_owner_or_modify_owner_and_last_owner_is_protected() {
    let mut org = org_with_roles();
    let escalation = org
        .set_member_role("admin", "member", Role::Owner, 10)
        .expect_err("admin cannot promote owner");
    assert_eq!(escalation, IdentityError::OwnerProtected);
    let promote_self = org
        .set_member_role("admin", "admin", Role::Owner, 10)
        .expect_err("admin cannot self promote");
    assert_eq!(promote_self, IdentityError::OwnerProtected);
    let modify_owner = org
        .set_member_role("admin", "owner", Role::Member, 10)
        .expect_err("admin cannot demote owner");
    assert_eq!(modify_owner, IdentityError::OwnerProtected);
    let remove_owner = org
        .remove_member("admin", "owner", 10)
        .expect_err("admin cannot remove owner");
    assert_eq!(remove_owner, IdentityError::OwnerProtected);
    let member_manage = org
        .add_member("member", "newbie", Role::Member, 10)
        .expect_err("member cannot manage");
    assert!(matches!(member_manage, IdentityError::Forbidden { .. }));
    let last_owner = org
        .remove_member("owner", "owner", 10)
        .expect_err("last owner protected");
    assert_eq!(last_owner, IdentityError::LastOwner);
    org.set_member_role("owner", "admin", Role::Owner, 11)
        .expect("owner may promote admin");
    org.remove_member("owner", "owner", 12)
        .expect("one owner remains");
    assert_eq!(
        org.authorize(
            Actor::User("admin"),
            None,
            Permission::TransferOwnership,
            13
        )
        .expect("new owner"),
        Role::Owner
    );
    assert!(
        org.audit
            .iter()
            .any(|entry| entry.action == "member_role_set")
    );
}

#[test]
fn service_accounts_enforce_role_expiry_and_revocation() {
    let mut org = org_with_roles();
    org.create_service_account("admin", "ci-admin", Role::Admin, Some(100), 1)
        .expect("service account");
    assert!(
        org.authorize(
            Actor::ServiceAccount("ci-admin"),
            None,
            Permission::ManageTokens,
            50
        )
        .is_ok()
    );
    let expired = org
        .authorize(
            Actor::ServiceAccount("ci-admin"),
            None,
            Permission::Read,
            101,
        )
        .expect_err("expired refused");
    assert_eq!(
        expired,
        IdentityError::AccountInactive("ci-admin".to_owned())
    );
    org.revoke_service_account("admin", "ci-admin", 102)
        .expect("revoke");
    let revoked = org
        .authorize(
            Actor::ServiceAccount("ci-admin"),
            None,
            Permission::Read,
            103,
        )
        .expect_err("revoked refused");
    assert_eq!(
        revoked,
        IdentityError::AccountInactive("ci-admin".to_owned())
    );
    let escalation = org
        .create_service_account("admin", "root", Role::Owner, None, 104)
        .expect_err("admin owner token refused");
    assert_eq!(escalation, IdentityError::OwnerProtected);
    org.create_service_account("owner", "root", Role::Owner, None, 105)
        .expect("owner token");
    org.revoke_service_account("admin", "root", 106)
        .expect_err("admin cannot revoke owner account");
}

#[test]
fn mock_idp_oidc_and_scim_provision_change_role_and_deprovision() {
    let mut org = org_with_roles();
    org.set_scim_group("owner", "eng", "Engineering", Role::Member, 10)
        .expect("eng group");
    org.set_scim_group("owner", "audit", "Audit", Role::Auditor, 11)
        .expect("audit group");
    let escalation = org
        .set_scim_group("admin", "root", "Root", Role::Owner, 12)
        .expect_err("admin owner group refused");
    assert_eq!(escalation, IdentityError::OwnerProtected);
    let provider = OidcProvider {
        issuer: String::from("https://idp.example"),
        client_id: String::from("automata"),
        allowed_email_domains: BTreeSet::from([String::from("acme.example")]),
    };
    let claims = OidcClaims {
        issuer: provider.issuer.clone(),
        client_id: provider.client_id.clone(),
        subject: String::from("alice"),
        email: String::from("alice@acme.example"),
        email_verified: true,
        groups: BTreeSet::from([String::from("eng")]),
        display_name: String::from("Alice"),
    };
    let scim = verify_oidc_claims(&provider, &claims).expect("claims verified");
    org.sync_scim_user("admin", &scim, 20).expect("provision");
    assert_eq!(
        org.authorize(Actor::User("alice"), None, Permission::Write, 21)
            .expect("member write"),
        Role::Member
    );
    assert!(org.scim_groups["eng"].members.contains("alice"));

    let mut bad_claims = claims.clone();
    bad_claims.issuer = String::from("https://evil.example");
    assert!(matches!(
        verify_oidc_claims(&provider, &bad_claims),
        Err(IdentityError::InvalidClaim(_))
    ));
    let mut unverified = claims.clone();
    unverified.email_verified = false;
    assert!(verify_oidc_claims(&provider, &unverified).is_err());
    let mut bad_domain = claims;
    bad_domain.email = String::from("alice@other.example");
    assert!(verify_oidc_claims(&provider, &bad_domain).is_err());

    let mut auditor = scim.clone();
    auditor.groups = BTreeSet::from([String::from("audit")]);
    org.sync_scim_user("admin", &auditor, 30)
        .expect("role update");
    assert_eq!(
        org.authorize(Actor::User("alice"), None, Permission::Read, 31)
            .expect("auditor read"),
        Role::Auditor
    );
    assert!(
        org.authorize(Actor::User("alice"), None, Permission::Write, 31)
            .is_err()
    );
    assert!(!org.scim_groups["eng"].members.contains("alice"));
    assert!(org.scim_groups["audit"].members.contains("alice"));

    let mut deprovisioned = auditor.clone();
    deprovisioned.active = false;
    org.sync_scim_user("admin", &deprovisioned, 40)
        .expect("deprovision");
    assert!(!org.members.contains_key("alice"));
    assert!(
        org.authorize(Actor::User("alice"), None, Permission::Read, 41)
            .is_err()
    );
    assert!(!org.scim_groups["audit"].members.contains("alice"));
    let audit_actions: Vec<&str> = org
        .audit
        .iter()
        .map(|entry| entry.action.as_str())
        .collect();
    assert!(audit_actions.contains(&"scim_user_sync"));
    assert!(audit_actions.contains(&"scim_user_deprovision"));
}

#[test]
fn break_glass_is_one_time_scoped_and_expires() {
    let mut org = org_with_roles();
    org.issue_break_glass("owner", "g1", "admin", 100, 1)
        .expect("grant");
    let wrong_user = org
        .redeem_break_glass("g1", "member", 2)
        .expect_err("wrong user");
    assert!(matches!(wrong_user, IdentityError::BreakGlassRefused(_)));
    org.redeem_break_glass("g1", "admin", 3).expect("redeem");
    assert_eq!(
        org.authorize(
            Actor::User("admin"),
            None,
            Permission::DeleteOrganization,
            4
        )
        .expect("owner restored"),
        Role::Owner
    );
    let replay = org
        .redeem_break_glass("g1", "admin", 5)
        .expect_err("replay refused");
    assert!(matches!(replay, IdentityError::BreakGlassRefused(_)));
    org.issue_break_glass("admin", "g2", "member", 20, 6)
        .expect("second grant");
    let expired = org
        .redeem_break_glass("g2", "member", 21)
        .expect_err("expired refused");
    assert!(matches!(expired, IdentityError::BreakGlassRefused(_)));
}

#[test]
fn organization_model_round_trips_and_rejects_unknown_fields() {
    let mut org = org_with_roles();
    org.members.insert(
        String::from("external"),
        Membership {
            role: Role::Auditor,
            groups: BTreeSet::from([String::from("audit")]),
            display_name: String::from("External Auditor"),
            active: true,
        },
    );
    let text = serde_json::to_string(&org).expect("serialize");
    let parsed: Organization = serde_json::from_str(&text).expect("deserialize");
    assert_eq!(parsed, org);
    let mut value: serde_json::Value = serde_json::from_str(&text).expect("json");
    value["unexpected"] = serde_json::json!(true);
    assert!(serde_json::from_value::<Organization>(value).is_err());
    let scim = ScimUser {
        id: String::from("x"),
        user_name: String::from("x@example"),
        display_name: String::new(),
        active: true,
        groups: BTreeSet::new(),
    };
    assert_eq!(
        serde_json::from_str::<ScimUser>(&serde_json::to_string(&scim).unwrap()).unwrap(),
        scim
    );
}
