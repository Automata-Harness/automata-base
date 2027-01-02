//! The capability vocabulary: what an addon may ask for, as a closed set.
//!
//! A capability is a string of the form `namespace:verb` - `plan:read`,
//! `tool:register` - and it is one of [`Capability::ALL`] or it is not a
//! capability at all. An addon whose manifest names one this build does not
//! know fails to load, naming the addon and the string, rather than starting up
//! and discovering at first use that half of it cannot work.
//!
//! # What is absent is the design
//!
//! The set below has no `fs:*`, no `net:*`, no `secret:*` and no `process:*`
//! variant. That is not an omission to be filled in later: ADR-0003 says layer
//! 4 may change tools, slash commands, render hooks and event reactions, and
//! **may not** change ambient filesystem, network or secrets. A vocabulary with
//! no word for ambient access is a stronger statement than a rule that refuses
//! it, because there is no expression an addon can write that asks.
//!
//! `vault:read` and `vault:write` are not that hole: the vault is a mediated
//! API the harness owns, not a path on a disk, and what an addon may reach
//! inside it is still the broker's question.
//!
//! # Who enforces it
//!
//! This crate decides whether an addon may *declare* a capability. Whether a
//! declared capability is *granted* is the permission broker's answer, and it
//! intersects the addon's list with the calling agent's profile - never unions
//! (ADR-0003 rule 1). [`Registry::granted`](crate::replen_addons::Registry::granted) is the
//! intersection this crate can compute: the union of the active addons' lists,
//! which a disabled addon contributes nothing to. No consumer crate reads that
//! set yet: the permission broker exists (F0.12) and reads no addon capability,
//! and the addon host (`X7.3`) is the caller that will hand this set to it.

use core::fmt;

use serde::Serialize;

/// One thing an addon may ask to do.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Capability {
    /// Read the plan and its items.
    PlanRead,
    /// Propose an edit to the plan. A proposal still goes through the board.
    PlanWrite,
    /// Draw a pane in the client.
    UiPane,
    /// Register a tool the model can call.
    ToolRegister,
    /// Register a slash command.
    CommandRegister,
    /// Receive harness events.
    EventSubscribe,
    /// Publish an event of its own into the session log.
    EventEmit,
    /// Read notes through the vault API.
    VaultRead,
    /// Write notes through the vault API.
    VaultWrite,
}

/// The tag spellings, written out rather than derived from the variant names.
///
/// A vocabulary that renames a variant without renaming its tag silently
/// rewrites the meaning of every manifest already written under the old tag, so
/// the two are spelled separately and a test holds them together.
macro_rules! tags {
    ($($variant:ident => $tag:literal),+ $(,)?) => {
        impl Capability {
            /// Every capability this build knows, in declaration order.
            pub const ALL: &'static [Self] = &[$(Self::$variant),+];

            /// The text a manifest writes.
            #[must_use]
            pub const fn tag(self) -> &'static str {
                match self {
                    $(Self::$variant => $tag),+
                }
            }

            /// Read a tag back, or `None` when no capability carries it.
            #[must_use]
            pub fn parse(text: &str) -> Option<Self> {
                match text {
                    $($tag => Some(Self::$variant),)+
                    _ => None,
                }
            }
        }
    };
}

tags! {
    PlanRead => "plan:read",
    PlanWrite => "plan:write",
    UiPane => "ui:pane",
    ToolRegister => "tool:register",
    CommandRegister => "command:register",
    EventSubscribe => "event:subscribe",
    EventEmit => "event:emit",
    VaultRead => "vault:read",
    VaultWrite => "vault:write",
}

impl Capability {
    /// The namespace half: `plan`, `ui`, `tool`, `command`, `event` or `vault`.
    ///
    /// Derived from the tag rather than stored, because the tag is the whole of
    /// the fact: a capability whose namespace disagreed with its spelling would
    /// be two answers to one question.
    #[must_use]
    pub fn namespace(self) -> &'static str {
        self.tag()
            .split_once(':')
            .map_or_else(|| self.tag(), |(namespace, _)| namespace)
    }

    /// Every tag, comma-separated, for a refusal that has to list them.
    #[must_use]
    pub fn catalogue() -> String {
        Self::ALL
            .iter()
            .map(|capability| capability.tag())
            .collect::<Vec<&str>>()
            .join(", ")
    }
}

impl fmt::Display for Capability {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.tag())
    }
}

#[cfg(test)]
mod tests {
    use super::Capability;

    #[test]
    fn every_tag_round_trips_and_has_one_namespace() {
        for capability in Capability::ALL {
            assert_eq!(Capability::parse(capability.tag()), Some(*capability));
            let (namespace, verb) = capability
                .tag()
                .split_once(':')
                .unwrap_or_else(|| panic!("`{capability}` has no `:`"));
            assert_eq!(capability.namespace(), namespace);
            assert!(!verb.is_empty(), "`{capability}` names no verb");
            assert!(
                capability
                    .tag()
                    .bytes()
                    .all(|byte| byte.is_ascii_lowercase() || byte == b':' || byte == b'-'),
                "`{capability}` is not lowercase ASCII"
            );
        }
    }

    #[test]
    fn the_tags_are_the_ones_the_item_names() {
        for tag in [
            "plan:read",
            "ui:pane",
            "tool:register",
            "event:subscribe",
            "plan:write",
            "command:register",
            "event:emit",
            "vault:read",
            "vault:write",
        ] {
            assert!(
                Capability::parse(tag).is_some(),
                "`{tag}` is not a capability"
            );
        }
        assert_eq!(Capability::ALL.len(), 9);
    }

    /// There is no word for ambient access, and that is the guarantee: an addon
    /// cannot ask for the filesystem, the network, a secret or a process,
    /// because no spelling of those is a capability.
    #[test]
    fn there_is_no_capability_for_ambient_access() {
        for tag in [
            "fs:read",
            "fs:write",
            "net:connect",
            "net:http",
            "secret:read",
            "process:spawn",
            "shell:exec",
            "env:read",
        ] {
            assert_eq!(Capability::parse(tag), None, "`{tag}` was accepted");
        }
        for capability in Capability::ALL {
            let namespace = capability.namespace();
            assert!(
                !["fs", "net", "secret", "process", "shell", "env"].contains(&namespace),
                "`{capability}` reaches ambient access through `{namespace}`"
            );
        }
    }

    #[test]
    fn an_unknown_spelling_is_not_folded_onto_a_known_one() {
        for tag in ["plan:Read", "PLAN:READ", "plan:reed", "plan", " plan:read"] {
            assert_eq!(Capability::parse(tag), None, "`{tag}` was accepted");
        }
    }

    #[test]
    fn the_catalogue_lists_every_tag() {
        let catalogue = Capability::catalogue();
        for capability in Capability::ALL {
            assert!(
                catalogue.contains(capability.tag()),
                "{capability} is missing"
            );
        }
    }
}
