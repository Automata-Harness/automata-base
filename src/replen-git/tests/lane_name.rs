//! A lane name is one string that becomes a branch component and a directory.
//!
//! Git refuses a branch ending in `.lock`, `..` or a trailing dot, and a name
//! reaching git to be refused later is an error whose message names git rather
//! than the item. The parser rejects the shapes it can see, so the refusal names
//! the name and the rule.

use std::error::Error;

use replen_base::replen_git::{LaneError, LaneName};

type Fallible = Result<(), Box<dyn Error + Send + Sync>>;

#[test]
fn a_lane_name_may_not_end_with_a_period() -> Fallible {
    match LaneName::new("A6.5.") {
        Err(LaneError::InvalidName { reason, .. }) => {
            assert!(reason.contains("end with"), "{reason}");
        }
        other => return Err(format!("a trailing dot was accepted: {other:?}").into()),
    }
    let accepted = LaneName::new("A6.5")?;
    assert_eq!(accepted.as_str(), "A6.5");
    Ok(())
}

#[test]
fn a_lane_name_may_not_end_with_a_lock_suffix() -> Fallible {
    match LaneName::new("A6.5.lock") {
        Err(LaneError::InvalidName { reason, .. }) => {
            assert!(reason.contains(".lock"), "{reason}");
        }
        other => return Err(format!("a `.lock` suffix was accepted: {other:?}").into()),
    }
    // The rule is case-sensitive on both sides: git refuses `.lock`, not
    // `.LOCK`, and the name also becomes a directory rather than a ref.
    let accepted = LaneName::new("A6.5.LOCK")?;
    assert_eq!(accepted.as_str(), "A6.5.LOCK");
    Ok(())
}

#[test]
fn a_separator_bearing_lock_name_is_still_refused() -> Fallible {
    match LaneName::new("a/b.lock") {
        Err(LaneError::InvalidName { .. }) => {}
        other => return Err(format!("a separator-bearing name was accepted: {other:?}").into()),
    }
    Ok(())
}
