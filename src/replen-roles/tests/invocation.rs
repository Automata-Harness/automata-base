//! Where a role may be invoked: main, subagent, both.

use std::error::Error;

use replen_base::replen_roles::{Invocation, Role, RoleId, Session};

type Fallible = Result<(), Box<dyn Error>>;

#[test]
fn the_invocation_table_is_plan_main_and_build_both() -> Fallible {
    let expected = [
        (RoleId::Plan, Invocation::Main),
        (RoleId::Implementer, Invocation::Both),
    ];
    for (id, invocation) in expected {
        let role = Role::of(id)?;
        assert_eq!(role.invocation(), invocation);
        assert_eq!(role.record().invocation, invocation);
    }
    assert_eq!(
        RoleId::eligible(Invocation::Main),
        vec![RoleId::Plan, RoleId::Implementer]
    );
    assert_eq!(
        RoleId::eligible(Invocation::Subagent),
        vec![RoleId::Implementer]
    );
    assert_eq!(
        RoleId::eligible(Invocation::Both),
        vec![RoleId::Implementer]
    );
    Ok(())
}

#[test]
fn plan_is_not_a_subagent_and_build_is_both() -> Fallible {
    assert!(Role::of(RoleId::Plan)?.as_subagent().is_err());
    assert_eq!(Session::of(RoleId::Plan)?.main().id(), RoleId::Plan);
    assert!(Role::of(RoleId::Implementer)?.as_subagent().is_ok());
    assert_eq!(
        Session::of(RoleId::Implementer)?.main().id(),
        RoleId::Implementer
    );
    Ok(())
}
