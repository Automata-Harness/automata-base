// SPDX-License-Identifier: MIT OR Apache-2.0
//! Canonical plugin names and legacy aliases.

use std::borrow::Cow;

/// Canonical plugin name for a bundled plugin or its legacy alias.
#[must_use]
pub fn canonical_plugin_name(name: &str) -> &str {
    match name {
        "ui-panels" | "go-ui-panels" | "replen-ui" => "replen-ui",
        "goal" | "replen-goal" => "replen-goal",
        "todo" | "replen-todo" => "replen-todo",
        other => other,
    }
}

/// Canonical action/command id for a legacy or canonical id.
#[must_use]
pub fn canonical_action_id(id: &str) -> Cow<'_, str> {
    for (legacy, canonical) in [
        ("ui-panels.", "replen-ui."),
        ("go-ui-panels.", "replen-ui."),
        ("goal.", "replen-goal."),
        ("todo.", "replen-todo."),
    ] {
        if let Some(rest) = id.strip_prefix(legacy) {
            return Cow::Owned(format!("{canonical}{rest}"));
        }
    }
    Cow::Borrowed(id)
}

#[cfg(test)]
mod tests {
    use super::{canonical_action_id, canonical_plugin_name};

    #[test]
    fn plugin_aliases_map_to_canonical_names() {
        assert_eq!(canonical_plugin_name("ui-panels"), "replen-ui");
        assert_eq!(canonical_plugin_name("goal"), "replen-goal");
        assert_eq!(canonical_plugin_name("todo"), "replen-todo");
        assert_eq!(canonical_plugin_name("custom"), "custom");
    }

    #[test]
    fn action_ids_map_legacy_prefixes() {
        assert_eq!(canonical_action_id("ui-panels.status"), "replen-ui.status");
        assert_eq!(canonical_action_id("goal.command"), "replen-goal.command");
        assert_eq!(canonical_action_id("todo.open"), "replen-todo.open");
        assert_eq!(canonical_action_id("replen-ui.status"), "replen-ui.status");
    }
}
