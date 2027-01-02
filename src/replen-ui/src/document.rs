// SPDX-License-Identifier: MIT OR Apache-2.0
//! Versioned plugin UI document model, validation, bindings and fallback.
//!
//! The document is declarative data. It never carries scripts or arbitrary
//! code, only closed intrinsic kinds, closed action ids, safe bindings over
//! snapshot collections and explicit fallback text. Renderers validate the
//! document, report their supported intrinsics and resolve unsupported nodes
//! to their declared fallback instead of panicking or blanking a surface.

use std::collections::{BTreeMap, BTreeSet};

use serde::ser::{SerializeStruct, Serializer};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use thiserror::Error;

/// The only schema version this model accepts.
pub const DOCUMENT_SCHEMA_VERSION: u32 = 1;
/// Maximum serialized document size in bytes.
pub const MAX_DOCUMENT_BYTES: usize = 65_536;
/// Maximum number of nodes in one document.
pub const MAX_DOCUMENT_NODES: usize = 256;
/// Maximum tree depth; the root node is depth 1.
pub const MAX_DOCUMENT_DEPTH: usize = 16;
/// Maximum UTF-8 bytes in one text, title or fallback string.
pub const MAX_TEXT_BYTES: usize = 8_192;
/// Maximum UTF-8 bytes in a node title.
pub const MAX_TITLE_BYTES: usize = 512;
/// Maximum length of a node or hint key.
pub const MAX_KEY_BYTES: usize = 64;
/// Maximum entries in a binding filter map.
pub const MAX_BINDING_FIELDS: usize = 8;
/// Maximum entries in a node hints or props map.
pub const MAX_NODE_MAP: usize = 16;
/// Maximum tokens in a binding format template.
pub const MAX_FORMAT_TOKENS: usize = 4;
/// Maximum items taken from one bound collection.
pub const MAX_BINDING_TAKE: u16 = 16;

/// Protected authority regions that plugin documents may never claim.
pub const PROTECTED_REGION_SEGMENTS: [&str; 20] = [
    "permission",
    "permissions",
    "trust",
    "policy",
    "auth",
    "credential",
    "credentials",
    "rename",
    "delete",
    "approval",
    "approve",
    "deny",
    "secret",
    "secrets",
    "audit",
    "consent",
    "plugins",
    "disable",
    "warning",
    "warnings",
];

/// Closed names of authority actions that plugin documents can never request.
pub const PROTECTED_ACTION_NAMES: [&str; 10] = [
    "permission_answer",
    "approval_answer",
    "approval_decision",
    "trust_decision",
    "auth_answer",
    "secret_input",
    "plugin_consent",
    "plugin_disable",
    "audit_acknowledge",
    "policy_override",
];

/// Authority vocabulary that plugin document labels may never spoof.
pub const PROTECTED_LABEL_TOKENS: [&str; 22] = [
    "permission",
    "permissions",
    "approval",
    "approve",
    "approved",
    "allow",
    "deny",
    "denied",
    "trust",
    "policy",
    "auth",
    "authenticate",
    "credential",
    "credentials",
    "secret",
    "secrets",
    "audit",
    "consent",
    "rename",
    "delete",
    "disable",
    "warning",
];

/// A declarative intrinsic node kind supported through surface adapters.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Intrinsic {
    Stack,
    Row,
    #[serde(rename = "col")]
    Column,
    Box,
    Border,
    Text,
    Markdown,
    Code,
    Diff,
    Table,
    Tree,
    List,
    Card,
    Button,
    Input,
    Select,
    Toggle,
    TabStrip,
    Overlay,
    HoverCard,
    Modal,
    Toast,
    Separator,
    Progress,
    SceneRef,
}

impl Intrinsic {
    /// Every intrinsic in stable order.
    pub const ALL: [Self; 25] = [
        Self::Stack,
        Self::Row,
        Self::Column,
        Self::Box,
        Self::Border,
        Self::Text,
        Self::Markdown,
        Self::Code,
        Self::Diff,
        Self::Table,
        Self::Tree,
        Self::List,
        Self::Card,
        Self::Button,
        Self::Input,
        Self::Select,
        Self::Toggle,
        Self::TabStrip,
        Self::Overlay,
        Self::HoverCard,
        Self::Modal,
        Self::Toast,
        Self::Separator,
        Self::Progress,
        Self::SceneRef,
    ];

    /// Canonical wire spelling.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Stack => "stack",
            Self::Row => "row",
            Self::Column => "col",
            Self::Box => "box",
            Self::Border => "border",
            Self::Text => "text",
            Self::Markdown => "markdown",
            Self::Code => "code",
            Self::Diff => "diff",
            Self::Table => "table",
            Self::Tree => "tree",
            Self::List => "list",
            Self::Card => "card",
            Self::Button => "button",
            Self::Input => "input",
            Self::Select => "select",
            Self::Toggle => "toggle",
            Self::TabStrip => "tab-strip",
            Self::Overlay => "overlay",
            Self::HoverCard => "hover-card",
            Self::Modal => "modal",
            Self::Toast => "toast",
            Self::Separator => "separator",
            Self::Progress => "progress",
            Self::SceneRef => "scene-ref",
        }
    }

    /// Parse a canonical intrinsic spelling.
    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|kind| kind.as_str() == value)
    }
}

/// Closed action ids a document node may request.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ActionId {
    CloseSessionTab,
    NewSession,
    SelectSession,
    Submit,
    Cancel,
    PermissionAnswer,
    RenameSession,
    DeleteSession,
    OpenPane,
    Dismiss,
    Toggle,
    Focus,
    Scroll,
    Expand,
    Collapse,
}

impl ActionId {
    /// Every closed action id in stable order.
    pub const ALL: [Self; 15] = [
        Self::CloseSessionTab,
        Self::NewSession,
        Self::SelectSession,
        Self::Submit,
        Self::Cancel,
        Self::PermissionAnswer,
        Self::RenameSession,
        Self::DeleteSession,
        Self::OpenPane,
        Self::Dismiss,
        Self::Toggle,
        Self::Focus,
        Self::Scroll,
        Self::Expand,
        Self::Collapse,
    ];

    /// Canonical wire spelling.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::CloseSessionTab => "close_session_tab",
            Self::NewSession => "new_session",
            Self::SelectSession => "select_session",
            Self::Submit => "submit",
            Self::Cancel => "cancel",
            Self::PermissionAnswer => "permission_answer",
            Self::RenameSession => "rename_session",
            Self::DeleteSession => "delete_session",
            Self::OpenPane => "open_pane",
            Self::Dismiss => "dismiss",
            Self::Toggle => "toggle",
            Self::Focus => "focus",
            Self::Scroll => "scroll",
            Self::Expand => "expand",
            Self::Collapse => "collapse",
        }
    }

    /// Parse a canonical action id.
    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|action| action.as_str() == value)
    }

    /// Authority actions must stay in host-owned protected UI.
    #[must_use]
    pub const fn is_protected_authority(self) -> bool {
        matches!(
            self,
            Self::PermissionAnswer | Self::RenameSession | Self::DeleteSession
        )
    }
}

/// Whether a raw action name is on the protected authority deny list.
#[must_use]
pub fn is_protected_action_name(action: &str) -> bool {
    PROTECTED_ACTION_NAMES.contains(&action)
}

fn homoglyph_fold(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.to_lowercase().chars() {
        let mapped = match ch {
            'а' | 'α' => Some('a'),
            'е' | 'ε' => Some('e'),
            'о' | 'ο' | 'σ' => Some('o'),
            'р' | 'ρ' => Some('p'),
            'с' => Some('c'),
            'у' | 'υ' => Some('y'),
            'х' | 'χ' => Some('x'),
            'і' | 'ι' => Some('i'),
            'к' | 'κ' => Some('k'),
            'м' => Some('m'),
            'т' | 'τ' => Some('t'),
            'в' => Some('b'),
            'н' => Some('h'),
            'ј' => Some('j'),
            'ѕ' => Some('s'),
            'ԁ' => Some('d'),
            'ɡ' => Some('g'),
            'ν' => Some('v'),
            other if other.is_ascii_alphanumeric() => Some(other),
            other if other.is_whitespace() || matches!(other, '-' | '_' | '.' | '/' | ':') => {
                Some(' ')
            }
            _ => None,
        };
        if let Some(mapped) = mapped {
            out.push(mapped);
        }
    }
    out
}

/// Whether a document label or text spoofs a protected authority term.
#[must_use]
pub fn contains_protected_label(text: &str) -> bool {
    let normalized = homoglyph_fold(text);
    if normalized.split_whitespace().any(|token| {
        PROTECTED_LABEL_TOKENS.contains(&token.trim_matches(|ch: char| !ch.is_ascii_alphanumeric()))
    }) {
        return true;
    }
    ["permission", "approval", "credential", "consent", "audit"]
        .iter()
        .any(|needle| normalized.contains(needle))
}

fn contains_format_abuse(text: &str) -> bool {
    text.chars().any(|ch| {
        matches!(
            ch,
            '\u{200b}'..='\u{200f}'
                | '\u{202a}'..='\u{202e}'
                | '\u{2066}'..='\u{2069}'
                | '\u{feff}'
                | '\u{00ad}'
        )
    })
}

/// UI surface identity for capability negotiation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UiSurface {
    Tui,
    Web,
    Gui,
}

impl UiSurface {
    /// Every document surface.
    pub const ALL: [Self; 3] = [Self::Tui, Self::Web, Self::Gui];

    /// Canonical wire spelling.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Tui => "tui",
            Self::Web => "web",
            Self::Gui => "gui",
        }
    }
}

/// Scalar values allowed in props, filters and conditions.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Scalar {
    Bool(bool),
    Integer(i64),
    String(String),
}

impl Scalar {
    /// String spelling used by format templates and diagnostics.
    #[must_use]
    pub fn as_text(&self) -> String {
        match self {
            Self::Bool(value) => value.to_string(),
            Self::Integer(value) => value.to_string(),
            Self::String(value) => value.clone(),
        }
    }
}

/// Snapshot collection or object a binding reads from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BindingSource {
    Sessions,
    OpenSessions,
    Workspace,
    Context,
    Transcript,
    Sidebar,
    SidebarPanels,
    PluginProjections,
}

impl BindingSource {
    /// Every closed binding source.
    pub const ALL: [Self; 8] = [
        Self::Sessions,
        Self::OpenSessions,
        Self::Workspace,
        Self::Context,
        Self::Transcript,
        Self::Sidebar,
        Self::SidebarPanels,
        Self::PluginProjections,
    ];

    /// Canonical wire spelling.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Sessions => "sessions",
            Self::OpenSessions => "open_sessions",
            Self::Workspace => "workspace",
            Self::Context => "context",
            Self::Transcript => "transcript",
            Self::Sidebar => "sidebar",
            Self::SidebarPanels => "sidebar_panels",
            Self::PluginProjections => "plugin_projections",
        }
    }

    /// Parse a canonical source spelling.
    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|source| source.as_str() == value)
    }

    /// Snapshot keys this source may read, in fallback order.
    #[must_use]
    pub const fn snapshot_keys(self) -> &'static [&'static str] {
        match self {
            Self::Sessions => &["sessions"],
            Self::OpenSessions => &["open_sessions", "sessions"],
            Self::Workspace => &["workspace"],
            Self::Context => &["context"],
            Self::Transcript => &["transcript"],
            Self::Sidebar => &["sidebar", "sidebar_panels"],
            Self::SidebarPanels => &["sidebar_panels", "sidebar"],
            Self::PluginProjections => &["plugin_projections", "plugins"],
        }
    }

    /// Whether the source is normally a collection of items.
    #[must_use]
    pub const fn is_collection(self) -> bool {
        matches!(
            self,
            Self::Sessions
                | Self::OpenSessions
                | Self::Transcript
                | Self::Sidebar
                | Self::SidebarPanels
                | Self::PluginProjections
        )
    }
}

/// A format token or filter field allowed for a binding source.
const fn allowed_fields(source: BindingSource) -> &'static [&'static str] {
    match source {
        BindingSource::Sessions | BindingSource::OpenSessions => &[
            "id",
            "title",
            "status",
            "active",
            "branch",
            "model",
            "agent",
            "cells",
            "workspace",
            "context",
            "updated_at",
        ],
        BindingSource::Workspace => &["name", "path", "branch"],
        BindingSource::Context => &["used", "window", "percent", "measured", "model", "sections"],
        BindingSource::Transcript => &[
            "type",
            "id",
            "text",
            "role",
            "title",
            "state",
            "action",
            "resource",
            "ask",
            "code",
            "stdout",
            "result",
            "state",
            "artifacts",
            "annotations",
        ],
        BindingSource::Sidebar | BindingSource::SidebarPanels => &[
            "id",
            "title",
            "state",
            "items",
            "description",
            "controls",
            "source",
            "empty",
        ],
        BindingSource::PluginProjections => &[
            "id",
            "name",
            "label",
            "state",
            "title",
            "description",
            "items",
            "projections",
            "plugins",
            "tools",
            "panes",
            "blocks",
            "themes",
            "controls",
            "keybindings",
        ],
    }
}

/// Safe condition over a selected binding item.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BindingCondition {
    pub field: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub equals: Option<Scalar>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub truthy: Option<bool>,
}

/// Declarative binding from a snapshot source into text or filtering.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Binding {
    pub source: BindingSource,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub field: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub filter: BTreeMap<String, Scalar>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub format: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub when: Option<BindingCondition>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub take: Option<u16>,
}

/// One declarative UI node.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UiNode {
    pub id: String,
    pub kind: Intrinsic,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fallback: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bind: Option<Binding>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub action: Option<ActionId>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub hints: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub props: BTreeMap<String, Scalar>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub children: Vec<Self>,
}

/// One versioned UI document.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UiDocument {
    pub schema_version: u32,
    pub root: UiNode,
}

impl UiNode {
    /// Find one node by id in depth-first order.
    #[must_use]
    pub fn find(&self, id: &str) -> Option<&Self> {
        if self.id == id {
            return Some(self);
        }
        self.children.iter().find_map(|child| child.find(id))
    }
}

/// Named validation or binding error with a stable diagnostic code.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum DocumentError {
    #[error("document size {actual} exceeds limit {limit} bytes")]
    TooLarge { limit: usize, actual: usize },
    #[error("invalid JSON document: {message}")]
    InvalidJson { message: String },
    #[error("unsupported schema version {found}; expected {supported}")]
    UnsupportedSchema { found: u32, supported: u32 },
    #[error("unknown field '{field}' at {path}")]
    UnknownField { path: String, field: String },
    #[error("missing required field '{field}' at {path}")]
    MissingField { path: String, field: String },
    #[error("invalid field '{field}' at {path}: {reason}")]
    InvalidField {
        path: String,
        field: String,
        reason: String,
    },
    #[error("document {kind} limit exceeded: {actual} > {limit}")]
    LimitExceeded {
        kind: &'static str,
        limit: usize,
        actual: usize,
    },
    #[error("duplicate node id '{id}' at {path}")]
    DuplicateId { path: String, id: String },
    #[error("invalid binding at {path}: {reason}")]
    InvalidBinding { path: String, reason: String },
    #[error("protected region '{id}' at {path}: {reason}")]
    ProtectedRegion {
        path: String,
        id: String,
        reason: String,
    },
    #[error("invalid action '{action}' at {path}")]
    InvalidAction { path: String, action: String },
    #[error("invalid intrinsic '{kind}' at {path}")]
    InvalidIntrinsic { path: String, kind: String },
}

impl DocumentError {
    /// Stable diagnostic code for tests and clients.
    #[must_use]
    pub const fn code(&self) -> &'static str {
        match self {
            Self::TooLarge { .. } => "document.too_large",
            Self::InvalidJson { .. } => "document.invalid_json",
            Self::UnsupportedSchema { .. } => "document.unsupported_schema",
            Self::UnknownField { .. } => "document.unknown_field",
            Self::MissingField { .. } => "document.missing_field",
            Self::InvalidField { .. } => "document.invalid_field",
            Self::LimitExceeded { .. } => "document.limit_exceeded",
            Self::DuplicateId { .. } => "document.duplicate_id",
            Self::InvalidBinding { .. } => "document.invalid_binding",
            Self::ProtectedRegion { .. } => "document.protected_region",
            Self::InvalidAction { .. } => "document.invalid_action",
            Self::InvalidIntrinsic { .. } => "document.invalid_intrinsic",
        }
    }
}

impl Binding {
    /// Validate field paths, filters, templates, conditions and limits.
    ///
    /// # Errors
    ///
    /// Returns a named binding diagnostic when any part is unsafe or malformed.
    pub fn validate(&self, path: &str) -> Result<(), DocumentError> {
        if let Some(field) = &self.field {
            validate_field_path(self.source, field).map_err(|reason| {
                DocumentError::InvalidBinding {
                    path: path.to_owned(),
                    reason,
                }
            })?;
        }
        if self.filter.len() > MAX_BINDING_FIELDS {
            return Err(DocumentError::InvalidBinding {
                path: path.to_owned(),
                reason: format!(
                    "filter has {} entries; limit is {MAX_BINDING_FIELDS}",
                    self.filter.len()
                ),
            });
        }
        for (field, value) in &self.filter {
            validate_field_path(self.source, field).map_err(|reason| {
                DocumentError::InvalidBinding {
                    path: path.to_owned(),
                    reason,
                }
            })?;
            if let Scalar::String(text) = value
                && (text.len() > 256 || text.chars().any(char::is_control))
            {
                return Err(DocumentError::InvalidBinding {
                    path: path.to_owned(),
                    reason: format!("filter value for '{field}' exceeds 256 printable bytes"),
                });
            }
        }
        if let Some(format) = &self.format {
            validate_format(self.source, format).map_err(|reason| {
                DocumentError::InvalidBinding {
                    path: path.to_owned(),
                    reason,
                }
            })?;
        }
        if let Some(condition) = &self.when {
            validate_field_path(self.source, &condition.field).map_err(|reason| {
                DocumentError::InvalidBinding {
                    path: path.to_owned(),
                    reason: format!("condition: {reason}"),
                }
            })?;
            if let Some(Scalar::String(text)) = &condition.equals
                && (text.len() > 256 || text.chars().any(char::is_control))
            {
                return Err(DocumentError::InvalidBinding {
                    path: path.to_owned(),
                    reason: String::from("condition value exceeds 256 printable bytes"),
                });
            }
            if condition.equals.is_none() && condition.truthy != Some(true) {
                return Err(DocumentError::InvalidBinding {
                    path: path.to_owned(),
                    reason: String::from("condition needs equals or truthy=true"),
                });
            }
        }
        if let Some(take) = self.take
            && (take == 0 || take > MAX_BINDING_TAKE)
        {
            return Err(DocumentError::InvalidBinding {
                path: path.to_owned(),
                reason: format!("take {take} is outside 1..={MAX_BINDING_TAKE}"),
            });
        }
        Ok(())
    }

    /// Resolve matching snapshot items for this binding, bounded by take.
    #[must_use]
    pub fn resolve_items<'a>(&self, snapshot: &'a Value) -> Vec<&'a Value> {
        let root = self
            .source
            .snapshot_keys()
            .iter()
            .find_map(|key| snapshot.get(*key))
            .unwrap_or(&Value::Null);
        let candidates: Vec<&Value> = if self.source.is_collection() {
            root.as_array()
                .map_or_else(Vec::new, |items| items.iter().collect())
        } else if root.is_null() {
            Vec::new()
        } else {
            vec![root]
        };
        let take = self.take.unwrap_or(MAX_BINDING_TAKE) as usize;
        candidates
            .into_iter()
            .filter(|item| self.matches_filter(item) && self.matches_condition(item))
            .take(take)
            .collect()
    }

    /// Format the first matching item or field as text, or None when no item
    /// matches. Validation must run before this method is used.
    #[must_use]
    pub fn format_value(&self, snapshot: &Value) -> Option<String> {
        let item = self.resolve_items(snapshot).into_iter().next()?;
        if let Some(format) = &self.format {
            return Some(render_format(format, item));
        }
        if let Some(field) = &self.field {
            return value_at(item, field)
                .or_else(|| value_at(snapshot, field))
                .map(json_to_text);
        }
        None
    }

    fn format_item(&self, item: &Value) -> String {
        if let Some(format) = &self.format {
            return render_format(format, item);
        }
        if let Some(field) = &self.field {
            return value_at(item, field).map_or_default(json_to_text);
        }
        for key in ["title", "name", "text", "label", "id"] {
            if let Some(value) = item.get(key) {
                let text = json_to_text(value);
                if !text.is_empty() {
                    return text;
                }
            }
        }
        String::new()
    }

    fn matches_filter(&self, item: &Value) -> bool {
        self.filter.iter().all(|(field, expected)| {
            value_at(item, field).is_some_and(|value| scalar_eq(value, expected))
        })
    }

    fn matches_condition(&self, item: &Value) -> bool {
        let Some(condition) = &self.when else {
            return true;
        };
        let Some(value) = value_at(item, &condition.field) else {
            return false;
        };
        if let Some(expected) = &condition.equals {
            return scalar_eq(value, expected);
        }
        match condition.truthy {
            Some(false) => !truthy(value),
            _ => truthy(value),
        }
    }
}

fn value_at<'a>(value: &'a Value, path: &str) -> Option<&'a Value> {
    let mut current = value;
    for segment in path.split('.') {
        if segment.is_empty() {
            return None;
        }
        current = current.get(segment)?;
    }
    Some(current)
}

fn scalar_eq(value: &Value, expected: &Scalar) -> bool {
    match expected {
        Scalar::Bool(expected) => value.as_bool() == Some(*expected),
        Scalar::Integer(expected) => value.as_i64() == Some(*expected),
        Scalar::String(expected) => value.as_str() == Some(expected.as_str()),
    }
}

fn truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(value) => *value,
        Value::Number(number) => number.as_i64() != Some(0),
        Value::String(text) => !text.is_empty(),
        Value::Array(items) => !items.is_empty(),
        Value::Object(items) => !items.is_empty(),
    }
}

fn json_to_text(value: &Value) -> String {
    match value {
        Value::Null => String::new(),
        Value::String(text) => text.clone(),
        Value::Bool(value) => value.to_string(),
        Value::Number(number) => number.to_string(),
        Value::Array(_) | Value::Object(_) => value.to_string(),
    }
}

fn render_format(format: &str, item: &Value) -> String {
    let mut out = String::new();
    let mut rest = format;
    while let Some(open) = rest.find('{') {
        out.push_str(&rest[..open]);
        let after = &rest[open + 1..];
        let Some(close) = after.find('}') else {
            break;
        };
        let token = &after[..close];
        if let Some(value) = value_at(item, token) {
            out.push_str(&json_to_text(value));
        }
        rest = &after[close + 1..];
    }
    out.push_str(rest);
    out
}

fn validate_field_path(source: BindingSource, field: &str) -> Result<(), String> {
    if field.is_empty() || field.len() > 128 {
        return Err(String::from("field path must be 1..=128 bytes"));
    }
    if field.contains("..") || field.contains('/') || field.contains('\\') {
        return Err(format!("field path '{field}' contains traversal"));
    }
    let segments: Vec<&str> = field.split('.').collect();
    if segments.len() > 4 {
        return Err(format!("field path '{field}' exceeds 4 segments"));
    }
    for segment in &segments {
        if !is_safe_segment(segment) {
            return Err(format!(
                "field path '{field}' has unsafe segment '{segment}'"
            ));
        }
    }
    let Some(first) = segments.first() else {
        return Err(String::from("field path is empty"));
    };
    if !allowed_fields(source).contains(first) {
        return Err(format!(
            "field path '{field}' is not allowed for source '{}'",
            source.as_str()
        ));
    }
    Ok(())
}

fn is_safe_segment(segment: &str) -> bool {
    !segment.is_empty()
        && segment.len() <= 32
        && segment.as_bytes()[0].is_ascii_lowercase()
        && segment
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'_')
}

fn validate_format(source: BindingSource, format: &str) -> Result<(), String> {
    if format.len() > 128 || format.chars().any(char::is_control) {
        return Err(String::from(
            "format template must be at most 128 printable bytes",
        ));
    }
    let mut rest = format;
    let mut tokens = 0usize;
    while let Some(open) = rest.find('{') {
        if rest[..open].contains('}') {
            return Err(String::from(
                "format template has an unmatched closing brace",
            ));
        }
        let after = &rest[open + 1..];
        let Some(close) = after.find('}') else {
            return Err(String::from("format template has an unclosed token"));
        };
        let token = &after[..close];
        if token.contains('{') || token.contains(':') || token.contains('!') {
            return Err(format!(
                "format token '{{{token}}}' is not a safe field name"
            ));
        }
        tokens += 1;
        if tokens > MAX_FORMAT_TOKENS {
            return Err(format!(
                "format template exceeds {MAX_FORMAT_TOKENS} tokens"
            ));
        }
        validate_field_path(source, token)?;
        rest = &after[close + 1..];
    }
    if rest.contains('}') {
        return Err(String::from(
            "format template has an unmatched closing brace",
        ));
    }
    Ok(())
}

const DOCUMENT_FIELDS: [&str; 2] = ["schema_version", "root"];
const NODE_FIELD_SET: [&str; 10] = [
    "id", "kind", "text", "title", "fallback", "bind", "action", "hints", "props", "children",
];
const BINDING_FIELDS: [&str; 6] = ["source", "field", "filter", "format", "when", "take"];
const CONDITION_FIELDS: [&str; 3] = ["field", "equals", "truthy"];

#[derive(Default)]
struct WalkState {
    ids: BTreeSet<String>,
    nodes: usize,
}

impl UiDocument {
    /// Parse and validate one JSON document with size, depth, node, binding
    /// and protected-region checks.
    ///
    /// # Errors
    ///
    /// Returns a named diagnostic code for every invalid fixture.
    pub fn parse_str(input: &str) -> Result<Self, DocumentError> {
        if input.len() > MAX_DOCUMENT_BYTES {
            return Err(DocumentError::TooLarge {
                limit: MAX_DOCUMENT_BYTES,
                actual: input.len(),
            });
        }
        let value: Value =
            serde_json::from_str(input).map_err(|error| DocumentError::InvalidJson {
                message: error.to_string(),
            })?;
        Self::parse_value(&value)
    }

    /// Parse and validate one JSON value.
    ///
    /// # Errors
    ///
    /// Returns a named diagnostic code for every invalid fixture.
    pub fn parse_value(value: &Value) -> Result<Self, DocumentError> {
        let Some(object) = value.as_object() else {
            return Err(DocumentError::InvalidField {
                path: String::from("$"),
                field: String::from("document"),
                reason: String::from("document must be a JSON object"),
            });
        };
        for field in object.keys() {
            if !DOCUMENT_FIELDS.contains(&field.as_str()) {
                return Err(DocumentError::UnknownField {
                    path: String::from("$"),
                    field: field.clone(),
                });
            }
        }
        let Some(version_value) = object.get("schema_version") else {
            return Err(DocumentError::MissingField {
                path: String::from("$"),
                field: String::from("schema_version"),
            });
        };
        let Some(version) = version_value.as_u64() else {
            return Err(DocumentError::InvalidField {
                path: String::from("$"),
                field: String::from("schema_version"),
                reason: String::from("schema_version must be a positive integer"),
            });
        };
        if version != u64::from(DOCUMENT_SCHEMA_VERSION) {
            return Err(DocumentError::UnsupportedSchema {
                found: u32::try_from(version).unwrap_or(u32::MAX),
                supported: DOCUMENT_SCHEMA_VERSION,
            });
        }
        let Some(root) = object.get("root") else {
            return Err(DocumentError::MissingField {
                path: String::from("$"),
                field: String::from("root"),
            });
        };
        let mut state = WalkState::default();
        validate_raw_node(root, "root", 1, &mut state)?;
        let document: Self =
            serde_json::from_value(value.clone()).map_err(|error| DocumentError::InvalidField {
                path: String::from("$"),
                field: String::from("document"),
                reason: error.to_string(),
            })?;
        document.validate()?;
        Ok(document)
    }

    /// Validate this typed document, including programmatically built nodes.
    ///
    /// # Errors
    ///
    /// Returns the first deterministic diagnostic in depth-first order.
    pub fn validate(&self) -> Result<(), DocumentError> {
        if self.schema_version != DOCUMENT_SCHEMA_VERSION {
            return Err(DocumentError::UnsupportedSchema {
                found: self.schema_version,
                supported: DOCUMENT_SCHEMA_VERSION,
            });
        }
        let mut state = WalkState::default();
        validate_typed_node(&self.root, "root", 1, &mut state)
    }

    /// Serialize this document back to compact JSON.
    ///
    /// # Errors
    ///
    /// Returns a diagnostic if serialization fails.
    pub fn to_json(&self) -> Result<String, DocumentError> {
        serde_json::to_string(self).map_err(|error| DocumentError::InvalidJson {
            message: error.to_string(),
        })
    }
}

const fn validate_raw_node_depth(depth: usize) -> Result<(), DocumentError> {
    if depth > MAX_DOCUMENT_DEPTH {
        return Err(DocumentError::LimitExceeded {
            kind: "depth",
            limit: MAX_DOCUMENT_DEPTH,
            actual: depth,
        });
    }
    Ok(())
}

fn validate_raw_node_identity<'a>(
    object: &'a serde_json::Map<String, Value>,
    path: &str,
    state: &mut WalkState,
) -> Result<&'a str, DocumentError> {
    let Some(id_value) = object.get("id") else {
        return Err(DocumentError::MissingField {
            path: path.to_owned(),
            field: String::from("id"),
        });
    };
    let Some(id) = id_value.as_str() else {
        return Err(DocumentError::InvalidField {
            path: path.to_owned(),
            field: String::from("id"),
            reason: String::from("id must be a string"),
        });
    };
    if !valid_id(id) {
        return Err(DocumentError::InvalidField {
            path: path.to_owned(),
            field: String::from("id"),
            reason: format!("id '{id}' must be 1..=64 lowercase identifier bytes"),
        });
    }
    if is_protected_id(id) {
        return Err(DocumentError::ProtectedRegion {
            path: path.to_owned(),
            id: id.to_owned(),
            reason: String::from("plugin documents cannot claim protected authority regions"),
        });
    }
    if !state.ids.insert(id.to_owned()) {
        return Err(DocumentError::DuplicateId {
            path: path.to_owned(),
            id: id.to_owned(),
        });
    }
    Ok(id)
}

fn validate_raw_node_kind(
    object: &serde_json::Map<String, Value>,
    path: &str,
) -> Result<(), DocumentError> {
    let Some(kind_value) = object.get("kind") else {
        return Err(DocumentError::MissingField {
            path: path.to_owned(),
            field: String::from("kind"),
        });
    };
    let Some(kind) = kind_value.as_str() else {
        return Err(DocumentError::InvalidField {
            path: path.to_owned(),
            field: String::from("kind"),
            reason: String::from("kind must be a string"),
        });
    };
    if Intrinsic::parse(kind).is_none() {
        return Err(DocumentError::InvalidIntrinsic {
            path: path.to_owned(),
            kind: kind.to_owned(),
        });
    }
    Ok(())
}

fn validate_raw_node_texts(
    object: &serde_json::Map<String, Value>,
    path: &str,
    id: &str,
) -> Result<(), DocumentError> {
    for (field, limit) in [
        ("text", MAX_TEXT_BYTES),
        ("title", MAX_TITLE_BYTES),
        ("fallback", MAX_TEXT_BYTES),
    ] {
        if let Some(value) = object.get(field) {
            let Some(text) = value.as_str() else {
                return Err(DocumentError::InvalidField {
                    path: path.to_owned(),
                    field: field.to_owned(),
                    reason: String::from("must be a string"),
                });
            };
            check_text_limit(text, limit, path, field)?;
            check_authority_label(text, path, id, field)?;
        }
    }
    Ok(())
}

fn validate_raw_node_action(
    object: &serde_json::Map<String, Value>,
    path: &str,
    id: &str,
) -> Result<(), DocumentError> {
    let Some(action) = object.get("action") else {
        return Ok(());
    };
    let Some(action) = action.as_str() else {
        return Err(DocumentError::InvalidField {
            path: path.to_owned(),
            field: String::from("action"),
            reason: String::from("action must be a string"),
        });
    };
    if is_protected_action_name(action) {
        return Err(DocumentError::ProtectedRegion {
            path: path.to_owned(),
            id: id.to_owned(),
            reason: format!("authority action '{action}' is host-owned"),
        });
    }
    let Some(parsed) = ActionId::parse(action) else {
        return Err(DocumentError::InvalidAction {
            path: path.to_owned(),
            action: action.to_owned(),
        });
    };
    if parsed.is_protected_authority() {
        return Err(DocumentError::ProtectedRegion {
            path: path.to_owned(),
            id: id.to_owned(),
            reason: format!("authority action '{}' is host-owned", parsed.as_str()),
        });
    }
    Ok(())
}

fn validate_raw_node_children(
    object: &serde_json::Map<String, Value>,
    path: &str,
    depth: usize,
    state: &mut WalkState,
) -> Result<(), DocumentError> {
    let Some(children) = object.get("children") else {
        return Ok(());
    };
    let Some(children) = children.as_array() else {
        return Err(DocumentError::InvalidField {
            path: path.to_owned(),
            field: String::from("children"),
            reason: String::from("children must be an array"),
        });
    };
    for (index, child) in children.iter().enumerate() {
        validate_raw_node(
            child,
            &format!("{path}.children[{index}]"),
            depth + 1,
            state,
        )?;
    }
    Ok(())
}

fn validate_raw_node(
    value: &Value,
    path: &str,
    depth: usize,
    state: &mut WalkState,
) -> Result<(), DocumentError> {
    validate_raw_node_depth(depth)?;
    let Some(object) = value.as_object() else {
        return Err(DocumentError::InvalidField {
            path: path.to_owned(),
            field: String::from("node"),
            reason: String::from("node must be a JSON object"),
        });
    };
    for field in object.keys() {
        if !NODE_FIELD_SET.contains(&field.as_str()) {
            return Err(DocumentError::UnknownField {
                path: path.to_owned(),
                field: field.clone(),
            });
        }
    }
    state.nodes += 1;
    if state.nodes > MAX_DOCUMENT_NODES {
        return Err(DocumentError::LimitExceeded {
            kind: "nodes",
            limit: MAX_DOCUMENT_NODES,
            actual: state.nodes,
        });
    }
    let id = validate_raw_node_identity(object, path, state)?;
    validate_raw_node_kind(object, path)?;
    validate_raw_node_texts(object, path, id)?;
    validate_raw_node_action(object, path, id)?;
    if let Some(hints) = object.get("hints") {
        validate_raw_hints(hints, path)?;
    }
    if let Some(props) = object.get("props") {
        validate_raw_props(props, path)?;
    }
    if let Some(binding) = object.get("bind") {
        validate_raw_binding(binding, &format!("{path}.bind"))?;
    }
    validate_raw_node_children(object, path, depth, state)
}

fn validate_typed_node(
    node: &UiNode,
    path: &str,
    depth: usize,
    state: &mut WalkState,
) -> Result<(), DocumentError> {
    if depth > MAX_DOCUMENT_DEPTH {
        return Err(DocumentError::LimitExceeded {
            kind: "depth",
            limit: MAX_DOCUMENT_DEPTH,
            actual: depth,
        });
    }
    state.nodes += 1;
    if state.nodes > MAX_DOCUMENT_NODES {
        return Err(DocumentError::LimitExceeded {
            kind: "nodes",
            limit: MAX_DOCUMENT_NODES,
            actual: state.nodes,
        });
    }
    if !valid_id(&node.id) {
        return Err(DocumentError::InvalidField {
            path: path.to_owned(),
            field: String::from("id"),
            reason: format!("id '{}' must be 1..=64 lowercase identifier bytes", node.id),
        });
    }
    if is_protected_id(&node.id) {
        return Err(DocumentError::ProtectedRegion {
            path: path.to_owned(),
            id: node.id.clone(),
            reason: String::from("plugin documents cannot claim protected authority regions"),
        });
    }
    if !state.ids.insert(node.id.clone()) {
        return Err(DocumentError::DuplicateId {
            path: path.to_owned(),
            id: node.id.clone(),
        });
    }
    if let Some(action) = node.action
        && action.is_protected_authority()
    {
        return Err(DocumentError::ProtectedRegion {
            path: path.to_owned(),
            id: node.id.clone(),
            reason: format!("authority action '{}' is host-owned", action.as_str()),
        });
    }
    if let Some(text) = &node.text {
        check_text_limit(text, MAX_TEXT_BYTES, path, "text")?;
        check_authority_label(text, path, &node.id, "text")?;
    }
    if let Some(title) = &node.title {
        check_text_limit(title, MAX_TITLE_BYTES, path, "title")?;
        check_authority_label(title, path, &node.id, "title")?;
    }
    if let Some(fallback) = &node.fallback {
        check_text_limit(fallback, MAX_TEXT_BYTES, path, "fallback")?;
        check_authority_label(fallback, path, &node.id, "fallback")?;
    }
    validate_typed_hints(&node.hints, path)?;
    validate_typed_props(&node.props, path)?;
    if let Some(binding) = &node.bind {
        binding.validate(&format!("{path}.bind"))?;
    }
    for (index, child) in node.children.iter().enumerate() {
        validate_typed_node(
            child,
            &format!("{path}.children[{index}]"),
            depth + 1,
            state,
        )?;
    }
    Ok(())
}

fn valid_id(id: &str) -> bool {
    let bytes = id.as_bytes();
    !bytes.is_empty()
        && bytes.len() <= MAX_KEY_BYTES
        && bytes[0].is_ascii_lowercase()
        && bytes.iter().all(|byte| {
            byte.is_ascii_lowercase()
                || byte.is_ascii_digit()
                || matches!(*byte, b'.' | b'_' | b'-')
        })
}

fn is_protected_id(id: &str) -> bool {
    id.split(['.', '_', '-'])
        .any(|segment| PROTECTED_REGION_SEGMENTS.contains(&segment))
}

fn check_text_limit(
    text: &str,
    limit: usize,
    path: &str,
    field: &str,
) -> Result<(), DocumentError> {
    if text.len() > limit {
        return Err(DocumentError::LimitExceeded {
            kind: if field == "title" {
                "title bytes"
            } else {
                "text bytes"
            },
            limit,
            actual: text.len(),
        });
    }
    if text.contains('\0') {
        return Err(DocumentError::InvalidField {
            path: path.to_owned(),
            field: field.to_owned(),
            reason: String::from("NUL is not allowed in text"),
        });
    }
    if contains_format_abuse(text) {
        return Err(DocumentError::InvalidField {
            path: path.to_owned(),
            field: field.to_owned(),
            reason: String::from("bidirectional or zero-width formatting is not allowed in text"),
        });
    }
    Ok(())
}

fn check_authority_label(
    text: &str,
    path: &str,
    id: &str,
    field: &str,
) -> Result<(), DocumentError> {
    if contains_protected_label(text) {
        return Err(DocumentError::ProtectedRegion {
            path: path.to_owned(),
            id: id.to_owned(),
            reason: format!("authority label spoof in '{field}' is host-owned"),
        });
    }
    Ok(())
}

fn validate_raw_hints(value: &Value, path: &str) -> Result<(), DocumentError> {
    let Some(hints) = value.as_object() else {
        return Err(DocumentError::InvalidField {
            path: path.to_owned(),
            field: String::from("hints"),
            reason: String::from("hints must be an object"),
        });
    };
    if hints.len() > MAX_NODE_MAP {
        return Err(DocumentError::LimitExceeded {
            kind: "hints",
            limit: MAX_NODE_MAP,
            actual: hints.len(),
        });
    }
    for (key, value) in hints {
        let Some(text) = value.as_str() else {
            validate_hint_key(key, path)?;
            return Err(DocumentError::InvalidField {
                path: path.to_owned(),
                field: format!("hints.{key}"),
                reason: String::from("hint value must be a string"),
            });
        };
        validate_hint_entry(key, text, path)?;
    }
    Ok(())
}

fn validate_typed_hints(hints: &BTreeMap<String, String>, path: &str) -> Result<(), DocumentError> {
    if hints.len() > MAX_NODE_MAP {
        return Err(DocumentError::LimitExceeded {
            kind: "hints",
            limit: MAX_NODE_MAP,
            actual: hints.len(),
        });
    }
    for (key, value) in hints {
        validate_hint_entry(key, value, path)?;
    }
    Ok(())
}

fn validate_hint_entry(key: &str, value: &str, path: &str) -> Result<(), DocumentError> {
    validate_hint_key(key, path)?;
    if value.len() > 256
        || value.contains('\0')
        || contains_format_abuse(value)
        || contains_protected_label(value)
    {
        return Err(DocumentError::InvalidField {
            path: path.to_owned(),
            field: format!("hints.{key}"),
            reason: String::from(
                "hint value must be at most 256 safe bytes without authority spoofing",
            ),
        });
    }
    validate_theme_hint(key, value, path)
}

fn validate_theme_hint(key: &str, value: &str, path: &str) -> Result<(), DocumentError> {
    if let Some(index) = key.find(".token") {
        let suffix = &key[index + ".token".len()..];
        let role = suffix.strip_prefix('.').unwrap_or("");
        if role.is_empty() || !crate::replen_ui::tokens::TOKEN_ROLE_NAMES.contains(&role) {
            return Err(DocumentError::InvalidField {
                path: path.to_owned(),
                field: format!("hints.{key}"),
                reason: format!("token override '{key}' must name a known semantic role"),
            });
        }
        if !crate::replen_ui::tokens::TOKEN_ROLE_NAMES.contains(&value) {
            return Err(DocumentError::InvalidField {
                path: path.to_owned(),
                field: format!("hints.{key}"),
                reason: format!(
                    "token override '{key}' must map to a semantic role, not raw colour '{value}'"
                ),
            });
        }
    }
    if key
        .rsplit_once('.')
        .is_some_and(|(_, suffix)| suffix == "theme")
        && crate::replen_ui::theme::ThemeCatalog::bundled()
            .get(value)
            .is_err()
    {
        return Err(DocumentError::InvalidField {
            path: path.to_owned(),
            field: format!("hints.{key}"),
            reason: format!("theme override '{value}' is not a bundled theme"),
        });
    }
    Ok(())
}

fn validate_hint_key(key: &str, path: &str) -> Result<(), DocumentError> {
    let valid = key.len() <= MAX_KEY_BYTES
        && (key.starts_with("tui.")
            || key.starts_with("web.")
            || key.starts_with("gui.")
            || key.starts_with("plugin."))
        && key.bytes().all(|byte| {
            byte.is_ascii_lowercase() || byte.is_ascii_digit() || matches!(byte, b'.' | b'_' | b'-')
        });
    if !valid {
        return Err(DocumentError::InvalidField {
            path: path.to_owned(),
            field: String::from("hints"),
            reason: format!("hint key '{key}' must be namespaced tui./web./gui./plugin."),
        });
    }
    Ok(())
}

fn validate_raw_props(value: &Value, path: &str) -> Result<(), DocumentError> {
    let Some(props) = value.as_object() else {
        return Err(DocumentError::InvalidField {
            path: path.to_owned(),
            field: String::from("props"),
            reason: String::from("props must be an object"),
        });
    };
    if props.len() > MAX_NODE_MAP {
        return Err(DocumentError::LimitExceeded {
            kind: "props",
            limit: MAX_NODE_MAP,
            actual: props.len(),
        });
    }
    for (key, value) in props {
        validate_prop_key(key, path)?;
        validate_raw_scalar(value, path, &format!("props.{key}"))?;
    }
    Ok(())
}

fn validate_typed_props(props: &BTreeMap<String, Scalar>, path: &str) -> Result<(), DocumentError> {
    if props.len() > MAX_NODE_MAP {
        return Err(DocumentError::LimitExceeded {
            kind: "props",
            limit: MAX_NODE_MAP,
            actual: props.len(),
        });
    }
    for (key, value) in props {
        validate_prop_key(key, path)?;
        match value {
            Scalar::String(text)
                if text.len() > 256
                    || text.contains('\0')
                    || contains_format_abuse(text)
                    || contains_protected_label(text) =>
            {
                return Err(DocumentError::InvalidField {
                    path: path.to_owned(),
                    field: format!("props.{key}"),
                    reason: String::from(
                        "prop string must be at most 256 safe bytes without authority spoofing",
                    ),
                });
            }
            Scalar::Integer(number) if number.abs() > 1_000_000 => {
                return Err(DocumentError::InvalidField {
                    path: path.to_owned(),
                    field: format!("props.{key}"),
                    reason: String::from("prop integer must be within +/-1000000"),
                });
            }
            _ => {}
        }
    }
    Ok(())
}

fn validate_prop_key(key: &str, path: &str) -> Result<(), DocumentError> {
    let valid = !key.is_empty()
        && key.len() <= 32
        && key.as_bytes()[0].is_ascii_lowercase()
        && key.bytes().all(|byte| {
            byte.is_ascii_lowercase() || byte.is_ascii_digit() || matches!(byte, b'_' | b'-')
        });
    if !valid {
        return Err(DocumentError::InvalidField {
            path: path.to_owned(),
            field: String::from("props"),
            reason: format!("prop key '{key}' is not a safe identifier"),
        });
    }
    Ok(())
}

fn validate_raw_scalar(value: &Value, path: &str, field: &str) -> Result<(), DocumentError> {
    match value {
        Value::Bool(_) => Ok(()),
        Value::Number(number)
            if number
                .as_i64()
                .is_some_and(|value| value.abs() <= 1_000_000) =>
        {
            Ok(())
        }
        Value::String(text)
            if text.len() <= 256
                && !text.contains('\0')
                && !contains_format_abuse(text)
                && !contains_protected_label(text) =>
        {
            Ok(())
        }
        _ => Err(DocumentError::InvalidField {
            path: path.to_owned(),
            field: field.to_owned(),
            reason: String::from(
                "value must be a bool, bounded integer (+/-1000000) or safe string up to 256 bytes",
            ),
        }),
    }
}

fn validate_raw_binding_source(
    object: &serde_json::Map<String, Value>,
    path: &str,
) -> Result<BindingSource, DocumentError> {
    let Some(source_value) = object.get("source") else {
        return Err(DocumentError::InvalidBinding {
            path: path.to_owned(),
            reason: String::from("binding needs a source"),
        });
    };
    let Some(source_str) = source_value.as_str() else {
        return Err(DocumentError::InvalidBinding {
            path: path.to_owned(),
            reason: String::from("binding source must be a string"),
        });
    };
    let Some(source) = BindingSource::parse(source_str) else {
        return Err(DocumentError::InvalidBinding {
            path: path.to_owned(),
            reason: format!("unknown binding source '{source_str}'"),
        });
    };
    Ok(source)
}

fn validate_raw_binding_field(
    object: &serde_json::Map<String, Value>,
    path: &str,
    source: BindingSource,
) -> Result<(), DocumentError> {
    let Some(field) = object.get("field") else {
        return Ok(());
    };
    let Some(field) = field.as_str() else {
        return Err(DocumentError::InvalidBinding {
            path: path.to_owned(),
            reason: String::from("binding field must be a string"),
        });
    };
    validate_field_path(source, field).map_err(|reason| DocumentError::InvalidBinding {
        path: path.to_owned(),
        reason,
    })
}

fn validate_raw_binding_filter(
    object: &serde_json::Map<String, Value>,
    path: &str,
    source: BindingSource,
) -> Result<(), DocumentError> {
    let Some(filter) = object.get("filter") else {
        return Ok(());
    };
    let Some(filter) = filter.as_object() else {
        return Err(DocumentError::InvalidBinding {
            path: path.to_owned(),
            reason: String::from("binding filter must be an object"),
        });
    };
    if filter.len() > MAX_BINDING_FIELDS {
        return Err(DocumentError::InvalidBinding {
            path: path.to_owned(),
            reason: format!("binding filter exceeds {MAX_BINDING_FIELDS} entries"),
        });
    }
    for (field, value) in filter {
        validate_field_path(source, field).map_err(|reason| DocumentError::InvalidBinding {
            path: path.to_owned(),
            reason,
        })?;
        validate_raw_scalar(value, path, &format!("filter.{field}")).map_err(|_| {
            DocumentError::InvalidBinding {
                path: path.to_owned(),
                reason: format!("filter value for '{field}' must be a scalar"),
            }
        })?;
    }
    Ok(())
}

fn validate_raw_binding_format(
    object: &serde_json::Map<String, Value>,
    path: &str,
    source: BindingSource,
) -> Result<(), DocumentError> {
    let Some(format) = object.get("format") else {
        return Ok(());
    };
    let Some(format) = format.as_str() else {
        return Err(DocumentError::InvalidBinding {
            path: path.to_owned(),
            reason: String::from("binding format must be a string"),
        });
    };
    validate_format(source, format).map_err(|reason| DocumentError::InvalidBinding {
        path: path.to_owned(),
        reason,
    })
}

fn validate_raw_binding_condition(
    object: &serde_json::Map<String, Value>,
    path: &str,
    source: BindingSource,
) -> Result<(), DocumentError> {
    let Some(condition) = object.get("when") else {
        return Ok(());
    };
    let Some(condition) = condition.as_object() else {
        return Err(DocumentError::InvalidBinding {
            path: path.to_owned(),
            reason: String::from("binding condition must be an object"),
        });
    };
    for field in condition.keys() {
        if !CONDITION_FIELDS.contains(&field.as_str()) {
            return Err(DocumentError::InvalidBinding {
                path: path.to_owned(),
                reason: format!("unknown condition field '{field}'"),
            });
        }
    }
    let Some(field) = condition.get("field").and_then(Value::as_str) else {
        return Err(DocumentError::InvalidBinding {
            path: path.to_owned(),
            reason: String::from("condition needs a string field"),
        });
    };
    validate_field_path(source, field).map_err(|reason| DocumentError::InvalidBinding {
        path: path.to_owned(),
        reason,
    })?;
    if let Some(equals) = condition.get("equals") {
        validate_raw_scalar(equals, path, "when.equals").map_err(|_| {
            DocumentError::InvalidBinding {
                path: path.to_owned(),
                reason: String::from("condition equals must be a scalar"),
            }
        })?;
    }
    if let Some(truthy) = condition.get("truthy")
        && !truthy.is_boolean()
    {
        return Err(DocumentError::InvalidBinding {
            path: path.to_owned(),
            reason: String::from("condition truthy must be a boolean"),
        });
    }
    Ok(())
}

fn validate_raw_binding_take(
    object: &serde_json::Map<String, Value>,
    path: &str,
) -> Result<(), DocumentError> {
    let Some(take) = object.get("take") else {
        return Ok(());
    };
    let Some(take) = take.as_u64() else {
        return Err(DocumentError::InvalidBinding {
            path: path.to_owned(),
            reason: String::from("binding take must be a positive integer"),
        });
    };
    if take == 0 || take > u64::from(MAX_BINDING_TAKE) {
        return Err(DocumentError::InvalidBinding {
            path: path.to_owned(),
            reason: format!("binding take must be 1..={MAX_BINDING_TAKE}"),
        });
    }
    Ok(())
}

fn validate_raw_binding(value: &Value, path: &str) -> Result<(), DocumentError> {
    let Some(object) = value.as_object() else {
        return Err(DocumentError::InvalidBinding {
            path: path.to_owned(),
            reason: String::from("binding must be an object"),
        });
    };
    for field in object.keys() {
        if !BINDING_FIELDS.contains(&field.as_str()) {
            return Err(DocumentError::InvalidBinding {
                path: path.to_owned(),
                reason: format!("unknown binding field '{field}'"),
            });
        }
    }
    let source = validate_raw_binding_source(object, path)?;
    validate_raw_binding_field(object, path, source)?;
    validate_raw_binding_filter(object, path, source)?;
    validate_raw_binding_format(object, path, source)?;
    validate_raw_binding_condition(object, path, source)?;
    validate_raw_binding_take(object, path)?;
    Ok(())
}

/// Surface feature report used for capability negotiation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SurfaceFeatures {
    surface: UiSurface,
    supported: BTreeSet<Intrinsic>,
}

impl SurfaceFeatures {
    /// Default capability report for one surface. Adapters support every
    /// intrinsic except embedded scene references, which fall back explicitly.
    #[must_use]
    pub fn new(surface: UiSurface) -> Self {
        let supported = Intrinsic::ALL
            .into_iter()
            .filter(|kind| *kind != Intrinsic::SceneRef)
            .collect();
        Self { surface, supported }
    }

    /// Construct a custom capability report, mainly for tests and new adapters.
    #[must_use]
    pub fn with_supported(surface: UiSurface, kinds: impl IntoIterator<Item = Intrinsic>) -> Self {
        Self {
            surface,
            supported: kinds.into_iter().collect(),
        }
    }

    /// Remove one intrinsic from the supported set.
    #[must_use]
    pub fn without(mut self, kind: Intrinsic) -> Self {
        self.supported.remove(&kind);
        self
    }

    /// Surface this report describes.
    #[must_use]
    pub const fn surface(&self) -> UiSurface {
        self.surface
    }

    /// Whether this surface renders the intrinsic natively.
    #[must_use]
    pub fn supports(&self, kind: Intrinsic) -> bool {
        self.supported.contains(&kind)
    }

    /// Serializable capability report for handshakes and conformance fixtures.
    #[must_use]
    pub fn capability_report(&self) -> CapabilityReport {
        let supported: Vec<String> = self
            .supported
            .iter()
            .map(|kind| kind.as_str().to_owned())
            .collect();
        let unsupported: Vec<String> = Intrinsic::ALL
            .into_iter()
            .filter(|kind| !self.supported.contains(kind))
            .map(|kind| kind.as_str().to_owned())
            .collect();
        CapabilityReport {
            surface: self.surface,
            schema_versions: vec![DOCUMENT_SCHEMA_VERSION],
            supported,
            unsupported,
            fallback: true,
        }
    }
}

/// Serialized capability negotiation record.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CapabilityReport {
    pub surface: UiSurface,
    pub schema_versions: Vec<u32>,
    pub supported: Vec<String>,
    pub unsupported: Vec<String>,
    pub fallback: bool,
}

/// Resolved node after capability negotiation and explicit fallback.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum ResolvedNode {
    Rendered {
        id: String,
        kind: Intrinsic,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        text: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        title: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        action: Option<ActionId>,
        #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
        hints: BTreeMap<String, String>,
        #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
        props: BTreeMap<String, Scalar>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        children: Vec<Self>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        items: Vec<ResolvedItem>,
    },
    Fallback {
        id: String,
        kind: Intrinsic,
        text: String,
    },
}

impl ResolvedNode {
    /// Stable node id preserved for hit testing and diagnostics.
    #[must_use]
    pub fn id(&self) -> &str {
        match self {
            Self::Rendered { id, .. } | Self::Fallback { id, .. } => id,
        }
    }

    /// Declared intrinsic of this node.
    #[must_use]
    pub const fn kind(&self) -> Intrinsic {
        match self {
            Self::Rendered { kind, .. } | Self::Fallback { kind, .. } => *kind,
        }
    }

    /// Whether this node resolved to fallback.
    #[must_use]
    pub const fn is_fallback(&self) -> bool {
        matches!(self, Self::Fallback { .. })
    }
}

/// One resolved binding item available to list and tab adapters.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct ResolvedItem {
    pub id: String,
    pub text: String,
    #[serde(default)]
    pub active: bool,
}

impl Serialize for ResolvedItem {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        let field_count = if self.active { 3 } else { 2 };
        let mut state = serializer.serialize_struct("ResolvedItem", field_count)?;
        state.serialize_field("id", &self.id)?;
        state.serialize_field("text", &self.text)?;
        if self.active {
            state.serialize_field("active", &self.active)?;
        }
        state.end()
    }
}

fn resolve_item(binding: &Binding, item: &Value) -> ResolvedItem {
    let raw_id = ["id", "name", "label", "title"]
        .iter()
        .find_map(|key| item.get(*key).and_then(Value::as_str))
        .filter(|value| !value.is_empty())
        .unwrap_or("item");
    let id: String = raw_id.chars().take(MAX_KEY_BYTES).collect();
    let text: String = binding
        .format_item(item)
        .chars()
        .take(MAX_TEXT_BYTES)
        .collect();
    let active = item.get("active").and_then(Value::as_bool).unwrap_or(false);
    ResolvedItem { id, text, active }
}

/// One explicit fallback decision produced while resolving a document.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FallbackDiagnostic {
    pub path: String,
    pub id: String,
    pub kind: Intrinsic,
    pub text: String,
}

/// Result of resolving one document for a surface capability report.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResolvedDocument {
    pub schema_version: u32,
    pub surface: UiSurface,
    pub root: ResolvedNode,
    #[serde(default)]
    pub diagnostics: Vec<FallbackDiagnostic>,
}

impl ResolvedDocument {
    /// Number of fallback nodes emitted during resolution.
    #[must_use]
    pub const fn fallback_count(&self) -> usize {
        self.diagnostics.len()
    }

    /// Whether any node fell back.
    #[must_use]
    pub const fn has_fallback(&self) -> bool {
        !self.diagnostics.is_empty()
    }
}

impl UiDocument {
    /// Resolve this document for a surface, applying safe bindings and
    /// replacing unsupported intrinsics with explicit fallback nodes.
    ///
    /// # Errors
    ///
    /// Returns a validation error if the document is invalid.
    pub fn resolve(
        &self,
        snapshot: &Value,
        features: &SurfaceFeatures,
    ) -> Result<ResolvedDocument, DocumentError> {
        self.validate()?;
        let mut diagnostics = Vec::new();
        let root = resolve_node(&self.root, snapshot, features, "root", &mut diagnostics);
        Ok(ResolvedDocument {
            schema_version: self.schema_version,
            surface: features.surface,
            root,
            diagnostics,
        })
    }
}

fn resolve_node(
    node: &UiNode,
    snapshot: &Value,
    features: &SurfaceFeatures,
    path: &str,
    diagnostics: &mut Vec<FallbackDiagnostic>,
) -> ResolvedNode {
    if !features.supports(node.kind) {
        let text = node
            .fallback
            .clone()
            .filter(|fallback| !fallback.is_empty())
            .unwrap_or_else(|| format!("[unsupported {}]", node.kind.as_str()));
        diagnostics.push(FallbackDiagnostic {
            path: path.to_owned(),
            id: node.id.clone(),
            kind: node.kind,
            text: text.clone(),
        });
        return ResolvedNode::Fallback {
            id: node.id.clone(),
            kind: node.kind,
            text,
        };
    }
    let bound = node
        .bind
        .as_ref()
        .and_then(|binding| binding.format_value(snapshot));
    let text = bound.or_else(|| node.text.clone());
    let children = node
        .children
        .iter()
        .enumerate()
        .map(|(index, child)| {
            resolve_node(
                child,
                snapshot,
                features,
                &format!("{path}.children[{index}]"),
                diagnostics,
            )
        })
        .collect();
    let items = node.bind.as_ref().map_or_default(|binding| {
        binding
            .resolve_items(snapshot)
            .into_iter()
            .map(|item| resolve_item(binding, item))
            .collect()
    });
    ResolvedNode::Rendered {
        id: node.id.clone(),
        kind: node.kind,
        text,
        title: node.title.clone(),
        action: node.action,
        hints: node.hints.clone(),
        props: node.props.clone(),
        children,
        items,
    }
}

/// Shared conformance fixtures consumed by TUI, Web and GUI client tests.
pub mod fixtures {
    /// Valid document containing session-tab and compact semantic nodes.
    pub const SESSION_TABS: &str = include_str!("../fixtures/documents/session_tabs_v1.json");
    /// Valid cross-surface document with one unsupported scene-ref fallback.
    pub const CROSS_SURFACE: &str = include_str!("../fixtures/documents/cross_surface_v1.json");
    /// Valid responsive panels document with session tabs, hover card and sidebar list.
    pub const RESPONSIVE_PANELS: &str =
        include_str!("../fixtures/documents/responsive_panels_v1.json");
    /// Valid default document defining every non-protected displayed region.
    pub const REGIONS: &str = include_str!("../fixtures/documents/regions_v1.json");
    /// Negative fixture with an unknown field.
    pub const INVALID_UNKNOWN_FIELD: &str =
        include_str!("../fixtures/documents/invalid_unknown_field.json");
    /// Negative fixture with an unsupported schema version.
    pub const INVALID_SCHEMA_VERSION: &str =
        include_str!("../fixtures/documents/invalid_schema_version.json");
    /// Negative fixture with a traversal binding field.
    pub const INVALID_BINDING_TRAVERSAL: &str =
        include_str!("../fixtures/documents/invalid_binding_traversal.json");
    /// Negative fixture claiming a protected authority region.
    pub const INVALID_PROTECTED_REGION: &str =
        include_str!("../fixtures/documents/invalid_protected_region.json");
    /// Negative fixture claiming a protected authority action.
    pub const INVALID_PROTECTED_ACTION: &str =
        include_str!("../fixtures/documents/invalid_protected_action.json");
    /// Negative fixture spoofing an authority label with a homoglyph.
    pub const INVALID_PROTECTED_LABEL: &str =
        include_str!("../fixtures/documents/invalid_protected_label.json");
    /// Negative fixture containing zero-width text formatting abuse.
    pub const INVALID_FORMAT_ABUSE: &str =
        include_str!("../fixtures/documents/invalid_format_abuse.json");
}
