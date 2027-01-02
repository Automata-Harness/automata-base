//! The improver's grant: the paths the improvement loop may read.
//!
//! The improver proposes a change; it does not run the frozen set. That split
//! is the same one the implementer/reviewer pair uses, and it only holds when
//! the improver's tools cannot reach the measurement. [`policy`] is the
//! broker's answer for that role: a closed list of files and trees it may read,
//! an explicit denial of the frozen set and the verifier's reports, and a
//! denial of every write, process and skill call.
//!
//! # Why a policy and not a path predicate
//!
//! A predicate inside the loop is a check the loop performs on itself. The
//! broker is in front of every `ai.fs` call, so a read that the policy denies
//! never reaches the filesystem, and the same policy is what a skill worker's
//! `ai.fs.write` is measured against. The patterns are workspace-relative:
//! [`Broker`](crate::replen_permissions::Broker) resolves them against the root it was built with,
//! so a path shifted to another root is outside containment rather than a
//! relative string the loop happened to hand it.
//!
//! # What is allowed, exactly
//!
//! | Read | Path |
//! |---|---|
//! | the defect ledger | `improve/ledger.json` under the marker |
//! | the training split | `improve/train/**` under the marker |
//! | the current prompts | `prompts/**` |
//! | the current skills | `skills/**` under the marker |
//! | the workspace configuration | `workspace.toml` under the marker |
//!
//! Listing the four directories is allowed so the improver can see the
//! training tasks, the prompts, the skill catalogue and the names under
//! `improve/` under the marker. Everything else is denied by the first rule,
//! including `todo/` under the marker, the source tree, the frozen set and
//! `improve/verdicts/` under the marker.
//! The last two carry the measurement and the measurement's numbers; a report
//! names the frozen task ids, so reading it is reading the ruler side-on.
//!
//! # The execution side: [`guard`]
//!
//! [`policy`] is the improver's own read set. It is not enough for a candidate
//! *skill*, because the skill runs in the tester's workspace, under the
//! tester's policy, not the improver's. [`guard`] is the second half: a
//! deny-only overlay a workspace puts in front of the candidate's execution.
//! It denies every write, edit, delete and move that names the frozen set or
//! the verifier's reports, and it allows nothing, so meeting it with the
//! workspace's own policy can only lower a decision. A skill module that calls
//! `ai.fs.write` on the frozen corpus is refused by this table; a module that
//! calls `open()` directly is stopped by landlock, which is why a skill's
//! filesystem reach is its declared `[permissions]` and why
//! `replen-evals`' `SkillEdit` refuses to change that table. The two halves are
//! one boundary: the declaration says what the process may open, and this
//! table says what the tool surface may name.
//!
//! # What this does not do
//!
//! It does not confine a process by itself. The broker sees the `ai.fs` call a
//! module makes through the kernel, not the syscalls it makes itself. Landlock
//! is the other half, and `docs/permissions.md`'s last section is the rule that
//! neither table should be read as the whole boundary.

use crate::replen_core::WORKSPACE_MARKER;

use crate::replen_permissions::action::Action;
use crate::replen_permissions::decision::Decision;
use crate::replen_permissions::error::PermissionError;
use crate::replen_permissions::pattern::Pattern;
use crate::replen_permissions::policy::Policy;
use crate::replen_permissions::rule::Rule;
use crate::replen_permissions::scope::Scope;

// The marker-side patterns are functions rather than constants because a
// `const` cannot concatenate `WORKSPACE_MARKER` with the rest of the path; each
// is still the one spelling of its pattern.

/// The defect ledger the analyst writes.
#[must_use]
pub fn ledger() -> String {
    format!("{WORKSPACE_MARKER}/improve/ledger.json")
}

/// The training split the improver may read.
#[must_use]
pub fn train() -> String {
    format!("{WORKSPACE_MARKER}/improve/train/**")
}

/// The directory holding the training split.
#[must_use]
pub fn train_dir() -> String {
    format!("{WORKSPACE_MARKER}/improve/train")
}

/// The improvement directory itself, whose entry names are not secret.
#[must_use]
pub fn improve_dir() -> String {
    format!("{WORKSPACE_MARKER}/improve")
}

/// The role prompts the improver may read.
pub const PROMPTS: &str = "prompts/**";

/// The directory holding the role prompts.
pub const PROMPTS_DIR: &str = "prompts";

/// The project skills the improver may read.
#[must_use]
pub fn skills() -> String {
    format!("{WORKSPACE_MARKER}/skills/**")
}

/// The directory holding the project skills.
#[must_use]
pub fn skills_dir() -> String {
    format!("{WORKSPACE_MARKER}/skills")
}

/// The workspace configuration the improver may read.
#[must_use]
pub fn config() -> String {
    format!("{WORKSPACE_MARKER}/workspace.toml")
}

/// The frozen evaluation set; never in the improver's reach.
#[must_use]
pub fn frozen() -> String {
    format!("{WORKSPACE_MARKER}/improve/frozen/**")
}

/// The verifier's reports; they name frozen task ids, so they are closed too.
#[must_use]
pub fn verdicts() -> String {
    format!("{WORKSPACE_MARKER}/improve/verdicts/**")
}

/// The improver's role profile.
///
/// # Errors
///
/// [`PermissionError::MalformedGlob`] when a compiled-in pattern is empty or
/// carries a NUL. Every pattern here is a literal in this file, so a failure is
/// a defect in this crate rather than a caller's mistake; it is returned rather
/// than unwrapped so the build cannot hide it.
pub fn policy() -> Result<Policy, PermissionError> {
    let role = Scope::Role;
    let mut rules = Vec::new();
    // The closed default: an `fs.read` class default is `allow`, so the
    // allowlist below is only worth something with a deny underneath it.
    rules.push(Rule::new(
        Action::FsRead,
        Pattern::any(),
        Decision::Deny,
        role,
    ));
    rules.push(Rule::new(
        Action::FsList,
        Pattern::any(),
        Decision::Deny,
        role,
    ));
    for (action, pattern) in [
        (Action::FsRead, ledger()),
        (Action::FsRead, train()),
        (Action::FsRead, PROMPTS.to_owned()),
        (Action::FsRead, skills()),
        (Action::FsRead, config()),
    ] {
        rules.push(Rule::glob(action, &pattern, Decision::Allow, role)?);
    }
    for (action, pattern) in [
        (Action::FsList, improve_dir()),
        (Action::FsList, train_dir()),
        (Action::FsList, PROMPTS_DIR.to_owned()),
        (Action::FsList, skills_dir()),
    ] {
        rules.push(Rule::exact(action, &pattern, Decision::Allow, role));
    }
    // Named separately from the deny-all so a reader of the policy sees the
    // measurement named as the thing it is, and so removing either rule is a
    // visible edit rather than a change in a wildcard's meaning.
    for (action, pattern) in [
        (Action::FsRead, frozen()),
        (Action::FsRead, verdicts()),
        (Action::FsList, frozen()),
        (Action::FsList, verdicts()),
    ] {
        rules.push(Rule::glob(action, &pattern, Decision::Deny, role)?);
    }
    // The improver proposes; it does not apply. A write, a child process, a
    // skill call or a network request is outside the role, so it is denied
    // rather than left to a class default that a client-enabled run could turn
    // into an `ask`.
    for action in [
        Action::FsWrite,
        Action::FsEdit,
        Action::FsDelete,
        Action::FsMove,
        Action::ProcExec,
        Action::ProcSpawn,
        Action::ProcKill,
        Action::SkillCall,
        Action::GitWrite,
        Action::GitPush,
        Action::NetHttp,
        Action::NetRaw,
    ] {
        rules.push(Rule::new(action, Pattern::any(), Decision::Deny, role));
    }
    Policy::build(role, rules)
}

/// The deny-only overlay a workspace puts in front of a candidate's execution.
///
/// The improver's own [`policy`] governs the improver. A skill candidate runs
/// somewhere else - in the tester's workspace, with the tester's policy - so
/// the measurement needs a guard that is not the improver's read set. This
/// table denies the four ways to change a file by name and nothing else: no
/// allow rule, no run rule, no class default of its own. The broker meets the
/// scopes, so a workspace that puts this overlay in front of its own policy
/// can only lower a decision. A skill module that calls `ai.fs.write` on the
/// frozen corpus, or on a verifier's report, is refused here even though the
/// tester may write everywhere else.
///
/// The `open()` a module makes without the tool surface is landlock's, not
/// this table's. A candidate's module is arbitrary Python and no table can read
/// it; what the sandbox grants is the skill's declared `[permissions]`, and
/// `replen-evals` refuses a `SkillEdit` that changes that table. The two rules
/// compose: the declaration bounds the process, this table bounds the tool.
///
/// # Errors
///
/// [`PermissionError::MalformedGlob`] for a compiled-in pattern that is empty or
/// carries a NUL, which cannot happen for a literal in this file but is
/// returned rather than unwrapped so the build cannot hide it.
pub fn guard() -> Result<Policy, PermissionError> {
    let workspace = Scope::Workspace;
    let mut rules = Vec::new();
    for action in [
        Action::FsWrite,
        Action::FsEdit,
        Action::FsDelete,
        Action::FsMove,
    ] {
        for pattern in [frozen(), verdicts()] {
            rules.push(Rule::glob(action, &pattern, Decision::Deny, workspace)?);
        }
    }
    Policy::build(workspace, rules)
}

#[cfg(test)]
mod tests {
    use super::{frozen, guard, improve_dir, ledger, policy, train, verdicts};
    use crate::replen_permissions::action::Action;
    use crate::replen_permissions::decision::Decision;

    #[test]
    fn the_improver_policy_names_the_frozen_set_and_the_reports()
    -> Result<(), Box<dyn std::error::Error>> {
        let policy = policy()?;
        for (action, pattern) in [
            (Action::FsRead, frozen()),
            (Action::FsRead, verdicts()),
            (Action::FsList, frozen()),
            (Action::FsList, verdicts()),
        ] {
            assert!(
                policy.rules().iter().any(|rule| {
                    rule.action() == action
                        && rule.decision() == Decision::Deny
                        && rule.pattern().as_str() == pattern
                }),
                "{action} {pattern} is not a deny rule"
            );
        }
        assert!(
            policy
                .rules()
                .iter()
                .any(|rule| rule.action() == Action::FsRead
                    && rule.decision() == Decision::Allow
                    && rule.pattern().as_str() == ledger()),
            "the ledger is not allowed"
        );
        assert!(
            policy
                .rules()
                .iter()
                .any(|rule| rule.action() == Action::FsRead
                    && rule.decision() == Decision::Allow
                    && rule.pattern().as_str() == train()),
            "the training split is not allowed"
        );
        assert!(
            policy
                .rules()
                .iter()
                .any(|rule| rule.action() == Action::FsList
                    && rule.decision() == Decision::Allow
                    && rule.pattern().as_str() == improve_dir()),
            "the improvement directory cannot be listed"
        );
        Ok(())
    }

    #[test]
    fn the_guard_denies_every_measurement_write_and_allows_nothing()
    -> Result<(), Box<dyn std::error::Error>> {
        let guard = guard()?;
        assert_eq!(guard.rules().len(), 8, "a rule was added or removed");
        for rule in guard.rules() {
            assert_eq!(
                rule.decision(),
                Decision::Deny,
                "a guard rule allows something"
            );
            assert!(
                matches!(
                    rule.action(),
                    Action::FsWrite | Action::FsEdit | Action::FsDelete | Action::FsMove
                ),
                "a guard rule governs {}",
                rule.action()
            );
            assert!(
                [frozen(), verdicts()].contains(&rule.pattern().as_str().to_owned()),
                "a guard rule names {}",
                rule.pattern()
            );
        }
        Ok(())
    }

    #[test]
    fn the_improver_policy_denies_every_write_and_skill_call()
    -> Result<(), Box<dyn std::error::Error>> {
        let policy = policy()?;
        for action in [
            Action::FsWrite,
            Action::FsEdit,
            Action::FsDelete,
            Action::FsMove,
            Action::ProcExec,
            Action::ProcSpawn,
            Action::ProcKill,
            Action::SkillCall,
            Action::GitWrite,
            Action::GitPush,
            Action::NetHttp,
            Action::NetRaw,
        ] {
            assert!(
                policy
                    .rules()
                    .iter()
                    .any(|rule| rule.action() == action && rule.decision() == Decision::Deny),
                "{action} is not denied"
            );
        }
        Ok(())
    }
}
