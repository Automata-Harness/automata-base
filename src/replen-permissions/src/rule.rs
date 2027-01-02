//! One rule: an action, the resources it governs, a decision, and the scope it
//! came from.

use core::fmt;

use serde::{Deserialize, Serialize};

use crate::replen_permissions::action::Action;
use crate::replen_permissions::decision::Decision;
use crate::replen_permissions::error::PermissionError;
use crate::replen_permissions::pattern::{Pattern, Shape};
use crate::replen_permissions::request::Request;
use crate::replen_permissions::resource::{Resource, ResourceKind};
use crate::replen_permissions::scope::Scope;

/// A rule as a config file, a skill manifest or a role profile declares it.
///
/// A rule is data. It carries no closure, no callback and no reference to the
/// broker, so it serializes into an event and replays into the same decision.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Rule {
    action: Action,
    pattern: Pattern,
    decision: Decision,
    scope: Scope,
    note: Option<String>,
}

impl Rule {
    /// Build a rule.
    #[must_use]
    pub const fn new(action: Action, pattern: Pattern, decision: Decision, scope: Scope) -> Self {
        Self {
            action,
            pattern,
            decision,
            scope,
            note: None,
        }
    }

    /// A rule for one exact resource.
    #[must_use]
    pub fn exact(action: Action, resource: &str, decision: Decision, scope: Scope) -> Self {
        Self::new(action, Pattern::exact(resource), decision, scope)
    }

    /// A rule for a prefix of resources.
    #[must_use]
    pub fn prefix(action: Action, prefix: &str, decision: Decision, scope: Scope) -> Self {
        Self::new(action, Pattern::prefix(prefix), decision, scope)
    }

    /// A rule for a glob. The pattern is validated here, so a malformed glob
    /// cannot become a rule that matches nothing and silently allows.
    ///
    /// # Errors
    ///
    /// Returns [`PermissionError::MalformedGlob`] when `glob` is empty or
    /// contains a NUL.
    pub fn glob(
        action: Action,
        glob: &str,
        decision: Decision,
        scope: Scope,
    ) -> Result<Self, PermissionError> {
        Ok(Self::new(action, Pattern::glob(glob)?, decision, scope))
    }

    /// A rule read from one `[permissions]` entry: `"<action>:<pattern>"`.
    ///
    /// The syntax is the one `docs/skills.md` already uses for a skill's
    /// declared filesystem permissions (`read:.`, `write:crates/**`), narrowed
    /// to this crate's closed action vocabulary. The action half is parsed, not
    /// trusted: a typo is a [`PermissionError::UnknownAction`] rather than a
    /// rule that matches nothing. The pattern half is a glob, so an exact
    /// resource (`"fs.write:.git/config"`) and a tree (`"fs.write:.git/**"`) are
    /// spelled by the same grammar; an empty one is refused.
    ///
    /// The pattern is then checked against the resource the action takes, and a
    /// pattern that resource can never contain is refused. A path request is a
    /// normalized relative path, so a `..` or `.` component, an empty component
    /// or a leading `/` can never appear in one; a network resource has no
    /// fragment, so a literal `#` can never appear in one. The glob's own `?` is
    /// a one-character wildcard and stays valid.
    ///
    /// The decision and the scope are the caller's, because one setting cannot
    /// say either: `allow` and `deny` are separate lists, and the scope is the
    /// layer the list was read from.
    ///
    /// # Errors
    ///
    /// Returns [`PermissionError::MalformedRule`] when the entry is not
    /// `<action>:<pattern>` or the pattern can never match the action's
    /// resource, [`PermissionError::UnknownAction`] for an action name outside
    /// the set, and [`PermissionError::MalformedGlob`] for a pattern that is
    /// empty or contains a NUL.
    pub fn from_setting(
        entry: &str,
        decision: Decision,
        scope: Scope,
    ) -> Result<Self, PermissionError> {
        let Some((action, pattern)) = entry.split_once(':') else {
            return Err(PermissionError::MalformedRule {
                entry: entry.to_owned(),
                message: "the entry is not `<action>:<pattern>`",
            });
        };
        let action = Action::parse(action)?;
        let pattern = Pattern::glob(pattern)?;
        check_can_match(action, entry, pattern.as_str())?;
        Ok(Self::new(action, pattern, decision, scope))
    }

    /// The action this rule governs.
    #[must_use]
    pub const fn action(&self) -> Action {
        self.action
    }

    /// The resources it governs.
    #[must_use]
    pub const fn pattern(&self) -> &Pattern {
        &self.pattern
    }

    /// The decision it makes.
    #[must_use]
    pub const fn decision(&self) -> Decision {
        self.decision
    }

    /// The scope it came from.
    #[must_use]
    pub const fn scope(&self) -> Scope {
        self.scope
    }

    /// The operator's note, when there is one. It is what `explain` shows next
    /// to the rule, so a refusal can say why somebody wrote it.
    #[must_use]
    pub fn note(&self) -> Option<&str> {
        self.note.as_deref()
    }

    /// Attach the note an operator wrote next to the rule.
    #[must_use]
    pub fn with_note(mut self, note: impl Into<String>) -> Self {
        self.note = Some(note.into());
        self
    }

    /// How the rule is spelled. Descriptive only: a shape is not a rank, and
    /// what orders two rules is [`Pattern::contains`].
    #[must_use]
    pub const fn shape(&self) -> Shape {
        self.pattern.shape()
    }

    /// Whether this rule applies to `request`: same action, and the resource is
    /// in the pattern.
    ///
    /// A command is the one resource with two match texts, and both are
    /// checked. The **program and arguments** are one text - `cargo publish` -
    /// so a pattern that names arguments governs that command and not another
    /// argv of the same program. The **program alone** is the second text, so a
    /// pattern that names only the program governs every argv of it. Without
    /// the first, a deny written over an argument set is inert against the argv
    /// form; without the second, every program-only allow written before
    /// arguments joined the text would stop matching.
    #[must_use]
    pub fn matches(&self, request: &Request) -> bool {
        if self.action != request.action() {
            return false;
        }
        match request.resource() {
            Resource::Command(command) => {
                self.pattern.matches(&request.match_text())
                    || self.pattern.matches(command.program())
            }
            _ => self.pattern.matches(&request.match_text()),
        }
    }

    /// Whether two rules govern exactly the same set for the same action.
    ///
    /// The same set, not the same text: `any` and `glob "**"` are one rule as
    /// far as resolution is concerned, and so are `exact "a"` and `glob "a"`.
    #[must_use]
    pub fn governs_same_set_as(&self, other: &Self) -> bool {
        self.action == other.action && self.pattern.governs_same_set(&other.pattern)
    }
}

impl fmt::Display for Rule {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{} {} for `{}` ({}, {})",
            self.action,
            self.decision,
            self.pattern,
            self.scope,
            self.shape()
        )?;
        if let Some(note) = &self.note {
            write!(f, ": {note}")?;
        }
        Ok(())
    }
}

/// Refuse a setting pattern the action's resource can never contain.
///
/// A rule that can never match is a permission nobody meant: it looks like a
/// grant or a prohibition in the file and decides nothing. The check is the
/// resource grammar's, not the filesystem's. A path request is normalized, so
/// `..`, `.`, an empty component and a leading `/` never appear in its match
/// text. A network resource has no fragment - `NetworkTarget::parse` drops one -
/// so a literal `#` never appears in one. The glob's own `?` is a one-character
/// wildcard, not a query, and stays valid.
fn check_can_match(action: Action, entry: &str, pattern: &str) -> Result<(), PermissionError> {
    let dead = |message: &'static str| PermissionError::MalformedRule {
        entry: entry.to_owned(),
        message,
    };
    match action.kind() {
        ResourceKind::Path => {
            if pattern.starts_with('/') {
                return Err(dead(
                    "a path pattern is relative to the workspace; a leading `/` can never match",
                ));
            }
            for component in pattern.split('/') {
                if component == ".." {
                    return Err(dead(
                        "a path pattern cannot contain a `..` component: a path request never \
                         can, so the rule would never match",
                    ));
                }
                if component == "." {
                    return Err(dead(
                        "a path pattern cannot contain a `.` component: a normalized path never \
                         has one, so the rule would never match",
                    ));
                }
                if component.is_empty() {
                    return Err(dead(
                        "a path pattern cannot contain an empty component: a normalized path \
                         never has one, so the rule would never match",
                    ));
                }
            }
            Ok(())
        }
        ResourceKind::Network => {
            if pattern.contains('#') {
                return Err(dead(
                    "a network pattern cannot contain `#`: the fragment is not part of the \
                     resource, so the rule would never match",
                ));
            }
            Ok(())
        }
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    const ROOT: &str = "/replen-test-root-that-does-not-exist";

    #[test]
    fn a_rule_matches_its_action_and_its_pattern() -> Result<(), Box<dyn std::error::Error>> {
        let rule = Rule::glob(Action::FsWrite, ".git/**", Decision::Deny, Scope::Workspace)?;
        let hit = Request::parse("fs.write", ".git/config", Path::new(ROOT))?;
        let miss_action = Request::parse("fs.read", ".git/config", Path::new(ROOT))?;
        let miss_pattern = Request::parse("fs.write", "src/main.rs", Path::new(ROOT))?;
        assert!(rule.matches(&hit));
        assert!(!rule.matches(&miss_action));
        assert!(!rule.matches(&miss_pattern));
        Ok(())
    }

    #[test]
    fn a_rule_renders_its_scope_and_shape() -> Result<(), Box<dyn std::error::Error>> {
        let rule = Rule::glob(Action::FsWrite, ".git/**", Decision::Deny, Scope::Workspace)?
            .with_note("the git directory is owned by the coordinator");
        let rendered = rule.to_string();
        assert!(rendered.contains("fs.write deny"), "{rendered}");
        assert!(rendered.contains("workspace"), "{rendered}");
        assert!(rendered.contains("glob"), "{rendered}");
        assert!(rendered.contains("coordinator"), "{rendered}");
        Ok(())
    }

    #[test]
    fn a_malformed_glob_cannot_become_a_rule() {
        assert!(Rule::glob(Action::FsWrite, "", Decision::Deny, Scope::Workspace).is_err());
    }

    #[test]
    fn a_settings_entry_becomes_the_rule_it_names() -> Result<(), Box<dyn std::error::Error>> {
        let rule = Rule::from_setting("fs.write:.git/**", Decision::Deny, Scope::Workspace)?;
        assert_eq!(rule.action(), Action::FsWrite);
        assert_eq!(rule.decision(), Decision::Deny);
        assert_eq!(rule.scope(), Scope::Workspace);
        let request = Request::parse("fs.write", ".git/config", Path::new(ROOT))?;
        assert!(rule.matches(&request), "the glob covers the tree");
        assert_eq!(
            Rule::from_setting("fs.read:.git/config", Decision::Allow, Scope::Project)?
                .pattern()
                .as_str(),
            ".git/config",
            "an exact resource is a pattern with no wildcard"
        );
        Ok(())
    }

    #[test]
    fn a_settings_entry_the_broker_cannot_read_is_refused() {
        // No colon: there is no action and no pattern, so there is no rule.
        assert!(matches!(
            Rule::from_setting("fs.write", Decision::Deny, Scope::Workspace),
            Err(PermissionError::MalformedRule { .. })
        ));
        // An unknown action is refused rather than becoming a rule that matches
        // nothing: a permission the operator believes they wrote is worse than
        // a refusal.
        assert!(matches!(
            Rule::from_setting("fs.chmod:src/**", Decision::Deny, Scope::Workspace),
            Err(PermissionError::UnknownAction { .. })
        ));
        // An empty pattern matches only the empty resource, which nobody means.
        assert!(matches!(
            Rule::from_setting("fs.write:", Decision::Deny, Scope::Workspace),
            Err(PermissionError::MalformedGlob { .. })
        ));
    }

    #[test]
    fn a_settings_pattern_that_can_never_match_is_refused() -> Result<(), Box<dyn std::error::Error>>
    {
        // The characteristic dead rule: a path request with `..` is refused by
        // `Resource::parse`, so a pattern containing one can never match. The
        // rule used to be accepted and held in the policy, where the enforcer
        // could never reach it and the explain path only found out when a
        // request was already malformed.
        let refusal = Rule::from_setting("fs.write:../escape", Decision::Deny, Scope::Workspace)
            .err()
            .ok_or("a `..` path pattern became a rule")?;
        assert!(
            matches!(&refusal, PermissionError::MalformedRule { .. }),
            "unexpected refusal: {refusal}"
        );
        let rendered = refusal.to_string();
        assert!(rendered.contains("fs.write:../escape"), "{rendered}");
        assert!(rendered.contains("`..` component"), "{rendered}");
        assert!(rendered.contains("never match"), "{rendered}");

        // The rest of the normalized-path grammar: an absolute pattern, a `.`
        // component, and an empty component (a doubled or trailing slash) can
        // never appear in a path request's match text either.
        for entry in [
            "fs.write:/etc/passwd",
            "fs.write:./src/main.rs",
            "fs.write:src//main.rs",
            "fs.write:src/",
        ] {
            assert!(
                Rule::from_setting(entry, Decision::Deny, Scope::Workspace).is_err(),
                "{entry} became a rule"
            );
        }

        // A network resource has no fragment: `NetworkTarget::parse` drops one,
        // so a literal `#` is dead. Build the request the fragment would have
        // to match, and the match text does not contain it.
        let request = Request::parse(
            "net.http",
            "https://example.com:443/api#v1",
            Path::new(ROOT),
        )?;
        println!("fragment request match text: {:?}", request.match_text());
        assert_eq!(request.match_text(), "https://example.com:443/api");
        assert!(
            !request.match_text().contains('#'),
            "the fragment reached the match text"
        );
        let fragment = Rule::from_setting(
            "net.http:https://example.com:443/api#v1",
            Decision::Allow,
            Scope::Workspace,
        )
        .err()
        .ok_or("a fragment pattern became a rule")?;
        println!("fragment rule refusal: {fragment}");
        assert!(fragment.to_string().contains("fragment"), "{fragment}");
        Ok(())
    }

    #[test]
    fn a_valid_glob_is_still_a_rule() -> Result<(), Box<dyn std::error::Error>> {
        // The refusal above must not cost a live pattern. `?` is the glob's
        // one-character wildcard, not a query delimiter, and a tree glob is the
        // ordinary shape.
        let tree = Rule::from_setting("fs.write:.git/**", Decision::Deny, Scope::Workspace)?;
        let inside = Request::parse("fs.write", ".git/config", Path::new(ROOT))?;
        assert!(tree.matches(&inside));

        let wildcard = Rule::from_setting("fs.read:file?.txt", Decision::Allow, Scope::Workspace)?;
        let matchable = Request::parse("fs.read", "file1.txt", Path::new(ROOT))?;
        assert!(
            wildcard.matches(&matchable),
            "`?` is a one-character wildcard, not a query"
        );

        // A network glob keeps its `?` wildcard; only the fragment is refused.
        assert!(
            Rule::from_setting(
                "net.http:https://example.com/ap?",
                Decision::Allow,
                Scope::Workspace
            )
            .is_ok()
        );
        Ok(())
    }

    #[test]
    fn two_rules_govern_the_same_set_by_set_not_by_text() -> Result<(), Box<dyn std::error::Error>>
    {
        let exact = Rule::exact(Action::FsRead, "a", Decision::Allow, Scope::Global);
        let same = Rule::exact(Action::FsRead, "a", Decision::Deny, Scope::Workspace);
        let other_action = Rule::exact(Action::FsWrite, "a", Decision::Allow, Scope::Global);
        assert!(exact.governs_same_set_as(&same));
        assert!(!exact.governs_same_set_as(&other_action));

        // Two spellings of one set are one rule for resolution's purposes.
        let everything = Rule::new(
            Action::FsRead,
            Pattern::any(),
            Decision::Allow,
            Scope::Global,
        );
        let glob = Rule::glob(Action::FsRead, "**", Decision::Deny, Scope::Global)?;
        assert!(everything.governs_same_set_as(&glob));
        let literal = Rule::glob(Action::FsRead, "a", Decision::Allow, Scope::Global)?;
        assert!(exact.governs_same_set_as(&literal));
        Ok(())
    }
}
