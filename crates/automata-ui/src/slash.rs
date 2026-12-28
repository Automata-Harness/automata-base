// SPDX-License-Identifier: MIT OR Apache-2.0
//! Shared slash-command catalog for the TUI, web and GUI composers.
//!
//! Built-in spellings and parser live here so every surface offers the same
//! names, aliases and argument hints. Plugins contribute their own slash
//! commands through the snapshot's `plugin_commands` array.

use serde_json::Value;

/// One UI surface that renders a slash menu.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SlashSurface {
    Tui,
    Web,
    Gui,
}

/// One built-in slash command.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SlashCommand {
    pub name: &'static str,
    pub aliases: &'static [&'static str],
    pub description: &'static str,
    pub arguments: Option<&'static str>,
    pub action: &'static str,
    pub tui: bool,
    pub web: bool,
    pub gui: bool,
}

impl SlashCommand {
    /// Whether this built-in is offered on one surface.
    #[must_use]
    pub const fn available_on(self, surface: SlashSurface) -> bool {
        match surface {
            SlashSurface::Tui => self.tui,
            SlashSurface::Web => self.web,
            SlashSurface::Gui => self.gui,
        }
    }

    /// Every spelling that selects this command.
    #[must_use]
    pub fn spellings(self) -> Vec<&'static str> {
        let mut out = Vec::with_capacity(1 + self.aliases.len());
        out.push(self.name);
        out.extend(self.aliases.iter().copied());
        out
    }
}

macro_rules! cmd {
    ($name:literal, $aliases:expr, $desc:literal, $args:expr, $action:literal, $tui:literal, $web:literal, $gui:literal) => {
        SlashCommand {
            name: $name,
            aliases: $aliases,
            description: $desc,
            arguments: $args,
            action: $action,
            tui: $tui,
            web: $web,
            gui: $gui,
        }
    };
}

/// Built-in slash commands in display order.
pub const BUILTINS: &[SlashCommand] = &[
    cmd!(
        "/init",
        &[],
        "Initialize AGENTS.md for this workspace",
        None,
        "init_agents",
        true,
        false,
        false
    ),
    cmd!(
        "/new",
        &[],
        "New session",
        None,
        "new_session",
        true,
        true,
        true
    ),
    cmd!(
        "/cd",
        &[],
        "Switch the TUI to another workspace",
        Some("<path>"),
        "workspace_open",
        true,
        false,
        false
    ),
    cmd!(
        "/sessions",
        &[],
        "Manage sessions",
        None,
        "sessions_menu",
        true,
        false,
        false
    ),
    cmd!(
        "/models",
        &[],
        "Choose configured model",
        None,
        "model_picker",
        true,
        false,
        false
    ),
    cmd!(
        "/effort",
        &["/thinking", "/variants"],
        "Choose reasoning effort",
        None,
        "effort_picker",
        true,
        false,
        false
    ),
    cmd!(
        "/agent",
        &["/agents"],
        "Cycle agent role",
        None,
        "agent_cycle",
        true,
        false,
        false
    ),
    cmd!(
        "/theme",
        &[],
        "Choose theme",
        None,
        "theme_menu",
        true,
        false,
        false
    ),
    cmd!(
        "/style",
        &["/skin"],
        "Choose visual style",
        None,
        "style_menu",
        true,
        false,
        false
    ),
    cmd!(
        "/providers",
        &["/connect"],
        "Connect or add provider",
        None,
        "providers_menu",
        true,
        false,
        false
    ),
    cmd!(
        "/rename",
        &[],
        "Rename session",
        None,
        "rename_session",
        true,
        false,
        false
    ),
    cmd!(
        "/fork",
        &[],
        "Fork from a message",
        None,
        "fork_conversation",
        true,
        false,
        false
    ),
    cmd!(
        "/rewind",
        &[],
        "Rewind conversation",
        None,
        "rewind_conversation",
        true,
        false,
        false
    ),
    cmd!(
        "/search",
        &["/find"],
        "Search transcript",
        None,
        "search",
        true,
        true,
        true
    ),
    cmd!(
        "/copy",
        &[],
        "Copy last assistant source",
        None,
        "copy_last_source",
        true,
        false,
        false
    ),
    cmd!(
        "/help",
        &[],
        "Keyboard shortcuts",
        None,
        "help",
        true,
        true,
        true
    ),
    cmd!(
        "/plugins",
        &[],
        "Plugin controls",
        None,
        "plugin_control",
        true,
        false,
        false
    ),
    cmd!(
        "/sidebar",
        &[],
        "Toggle sidebar",
        None,
        "toggle_sidebar",
        true,
        false,
        false
    ),
    cmd!(
        "/pause",
        &[],
        "Pause harness",
        None,
        "harness_pause",
        true,
        true,
        true
    ),
    cmd!(
        "/resume",
        &[],
        "Resume harness",
        None,
        "harness_resume",
        true,
        true,
        true
    ),
    cmd!(
        "/stop",
        &[],
        "Stop current run",
        None,
        "stop",
        true,
        true,
        true
    ),
    cmd!(
        "/queue",
        &[],
        "Toggle queued prompt delivery mode",
        None,
        "queue_toggle_mode",
        true,
        false,
        false
    ),
    cmd!(
        "/queue-clear",
        &[],
        "Clear queued prompts",
        None,
        "queue_clear",
        true,
        true,
        true
    ),
    cmd!(
        "/undo",
        &["/undo-rewind"],
        "Undo last rewind",
        None,
        "undo_rewind",
        true,
        true,
        true
    ),
    cmd!(
        "/goal",
        &[],
        "Set or inspect the session goal",
        Some("<objective | status | pause | resume | complete | clear>"),
        "goal",
        true,
        true,
        true
    ),
];

/// One row in a surface's slash menu.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SlashEntry {
    /// Slash spelling including the leading `/`.
    pub name: String,
    /// Every alias spelling including the leading `/`.
    pub aliases: Vec<String>,
    pub description: String,
    pub arguments: Option<String>,
    /// Built-in canonical action; `None` for plugin commands.
    pub action: Option<&'static str>,
    /// Plugin command id when this entry comes from a plugin.
    pub plugin_id: Option<String>,
}

/// Split composer input into the leading slash token and its arguments.
///
/// Returns `None` unless the trimmed input begins with `/`. The token keeps
/// its leading slash; arguments are trimmed and empty when absent.
#[must_use]
pub fn split_input(input: &str) -> Option<(&str, &str)> {
    let trimmed = input.trim();
    if !trimmed.starts_with('/') {
        return None;
    }
    Some(
        trimmed
            .find(char::is_whitespace)
            .map_or((trimmed, ""), |index| {
                (&trimmed[..index], trimmed[index..].trim())
            }),
    )
}

/// The first token of a slash draft for menu filtering.
///
/// Returns `None` once the draft contains whitespace or does not start with
/// `/`: the menu closes once arguments begin.
#[must_use]
pub fn menu_query(draft: &str) -> Option<&str> {
    let trimmed = draft.trim_start();
    if !trimmed.starts_with('/') {
        return None;
    }
    if trimmed.chars().any(char::is_whitespace) {
        return None;
    }
    Some(&trimmed[1..])
}

/// Find a built-in by token (exact match on name or alias).
#[must_use]
pub fn find_builtin(surface: SlashSurface, token: &str) -> Option<&'static SlashCommand> {
    BUILTINS
        .iter()
        .filter(|command| command.available_on(surface))
        .find(|command| command.spellings().contains(&token))
}

/// Plugin slash commands present in a snapshot, in registration order.
#[must_use]
pub fn plugin_entries(snapshot: &Value) -> Vec<SlashEntry> {
    let mut entries = Vec::new();
    let Some(commands) = snapshot.get("plugin_commands").and_then(Value::as_array) else {
        return entries;
    };
    for command in commands {
        let Some(id) = command.get("id").and_then(Value::as_str) else {
            continue;
        };
        let Some(slash) = command
            .get("slash")
            .and_then(Value::as_str)
            .filter(|slash| slash.starts_with('/') && slash.len() > 1)
        else {
            continue;
        };
        let slash_ok = command
            .get("contexts")
            .and_then(Value::as_array)
            .is_some_and(|contexts| {
                contexts
                    .iter()
                    .any(|context| context.as_str() == Some("slash"))
            });
        if !slash_ok {
            continue;
        }
        let title = command
            .get("title")
            .and_then(Value::as_str)
            .unwrap_or(slash);
        let description = command
            .get("description")
            .and_then(Value::as_str)
            .filter(|text| !text.is_empty())
            .unwrap_or(title);
        entries.push(SlashEntry {
            name: slash.to_owned(),
            aliases: Vec::new(),
            description: description.to_owned(),
            arguments: None,
            action: None,
            plugin_id: Some(id.to_owned()),
        });
    }
    entries
}

/// Built-in and plugin entries available on a surface, before filtering.
#[must_use]
pub fn entries(snapshot: &Value, surface: SlashSurface) -> Vec<SlashEntry> {
    let mut entries: Vec<SlashEntry> = BUILTINS
        .iter()
        .filter(|command| command.available_on(surface))
        .map(|command| SlashEntry {
            name: command.name.to_owned(),
            aliases: command
                .aliases
                .iter()
                .map(|alias| (*alias).to_owned())
                .collect(),
            description: command.description.to_owned(),
            arguments: command.arguments.map(str::to_owned),
            action: Some(command.action),
            plugin_id: None,
        })
        .collect();
    entries.extend(plugin_entries(snapshot));
    entries
}

/// Filter entries by the text typed after `/`.
#[must_use]
pub fn filter_entries(entries: &[SlashEntry], query: &str) -> Vec<SlashEntry> {
    let needle = query.trim().trim_start_matches('/').to_lowercase();
    if needle.is_empty() {
        return entries.to_vec();
    }
    let mut out = Vec::new();
    for entry in entries {
        let matches_name = entry
            .name
            .trim_start_matches('/')
            .to_lowercase()
            .contains(&needle);
        let matches_alias = entry.aliases.iter().any(|alias| {
            alias
                .trim_start_matches('/')
                .to_lowercase()
                .contains(&needle)
        });
        let matches_description = entry.description.to_lowercase().contains(&needle);
        if matches_name || matches_alias || matches_description {
            out.push(entry.clone());
        }
    }
    out
}

/// Filtered menu rows for a draft's slash token.
#[must_use]
pub fn menu_entries(snapshot: &Value, surface: SlashSurface, query: &str) -> Vec<SlashEntry> {
    filter_entries(&entries(snapshot, surface), query)
}

/// Find a plugin command whose declared slash equals `token`.
#[must_use]
pub fn find_plugin(snapshot: &Value, token: &str) -> Option<(String, String)> {
    plugin_entries(snapshot).into_iter().find_map(|entry| {
        if entry.name == token {
            entry.plugin_id.map(|id| (id, entry.description))
        } else {
            None
        }
    })
}

#[cfg(test)]
mod tests {
    use super::{
        SlashSurface, entries, filter_entries, find_builtin, find_plugin, menu_entries, menu_query,
        split_input,
    };
    use serde_json::json;

    #[test]
    fn split_and_menu_query_keep_arguments_separate() {
        assert_eq!(split_input("/goal ship it"), Some(("/goal", "ship it")));
        assert_eq!(split_input("/status"), Some(("/status", "")));
        assert_eq!(split_input("plain"), None);
        assert_eq!(menu_query("/go"), Some("go"));
        assert_eq!(menu_query("/goal ship"), None);
        assert_eq!(menu_query("hi /go"), None);
    }

    #[test]
    fn builtins_filter_by_name_alias_and_surface() {
        assert_eq!(
            find_builtin(SlashSurface::Tui, "/thinking").map(|command| command.action),
            Some("effort_picker")
        );
        assert!(find_builtin(SlashSurface::Web, "/models").is_none());
        let entries = entries(&json!({}), SlashSurface::Web);
        let filtered = filter_entries(&entries, "st");
        assert!(filtered.iter().any(|entry| entry.name == "/stop"));
        let menu = menu_entries(&json!({}), SlashSurface::Gui, "help");
        assert!(menu.iter().any(|entry| entry.name == "/help"));
    }

    #[test]
    fn plugin_slash_entries_require_slash_context_and_arguments_are_parsed() {
        let snapshot = json!({
            "plugin_commands": [
                {
                    "id": "automata-ui.status",
                    "title": "Show status",
                    "description": "Notify status",
                    "contexts": ["global", "slash"],
                    "slash": "/status"
                },
                {
                    "id": "hidden.palette",
                    "title": "Palette only",
                    "contexts": ["palette"],
                    "slash": "/hidden"
                }
            ]
        });
        assert_eq!(
            find_plugin(&snapshot, "/status").map(|(id, _)| id),
            Some(String::from("automata-ui.status"))
        );
        assert!(find_plugin(&snapshot, "/hidden").is_none());
        let filtered = menu_entries(&snapshot, SlashSurface::Tui, "stat");
        assert!(filtered.iter().any(|entry| entry.name == "/status"));
        assert!(!filtered.iter().any(|entry| entry.name == "/hidden"));
    }
}
