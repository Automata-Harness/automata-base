//! The role capability vocabulary and the broker's action vocabulary cannot
//! drift.
//!
//! `replen-roles` names a capability the way the kernel and the permission broker
//! spell an action, and its own docs say the correspondence is asserted by the
//! delegate wiring rather than by that data crate. This is that assertion: every
//! capability a role can hold parses as an `replen_base::replen_permissions::Action`, so a
//! capability added to one vocabulary without the other is a red test here and
//! not a broker request that fails at run time.

use std::error::Error;

use replen_base::replen_permissions::Action;
use replen_base::replen_roles::Capability;

type Fallible = Result<(), Box<dyn Error + Send + Sync>>;

#[test]
fn every_capability_name_is_a_permissions_action() -> Fallible {
    let capabilities = Capability::all();
    assert!(
        !capabilities.is_empty(),
        "the capability vocabulary is empty"
    );
    let mut names = Vec::new();
    for capability in capabilities {
        let name = capability.name();
        Action::parse(name)
            .map_err(|error| format!("capability `{name}` is not a permissions action: {error}"))?;
        assert!(
            !names.contains(&name),
            "capability `{name}` is declared twice"
        );
        names.push(name);
    }
    assert!(
        names.contains(&"agent.spawn"),
        "the delegate dispatch capability is missing from the vocabulary"
    );
    Ok(())
}
