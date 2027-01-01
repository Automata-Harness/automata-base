// SPDX-License-Identifier: MIT OR Apache-2.0
//! Bounded custom-pane escape hatch for bespoke plugin visuals.
//!
//! Declarative UI documents cover ordinary regions. When an intrinsic cannot
//! express a bespoke widget, a plugin may return a validated `custom_pane`
//! payload: host-rendered canvas cells or primitive scene (TUI/GUI/Web), or a
//! strictly sanitized self-contained static HTML fragment rendered in a sandboxed
//! Web iframe with an opaque origin and no network/script capabilities. The
//! plugin process is never on the render path; adapters parse and render this
//! JSON data only.

use std::collections::BTreeSet;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use thiserror::Error;

use crate::replen_ui::document::{ActionId, UiSurface};

/// Only custom-pane schema version understood by this build.
pub const SCHEMA_VERSION: u32 = 1;
/// Maximum declared pane width in cells/CSS px units.
pub const MAX_WIDTH: u16 = 64;
/// Maximum declared pane height in cells/CSS px units.
pub const MAX_HEIGHT: u16 = 24;
/// Maximum cells in a canvas render.
pub const MAX_CELLS: usize = MAX_WIDTH as usize * MAX_HEIGHT as usize;
/// Maximum primitives in a host-rendered scene.
pub const MAX_PRIMITIVES: usize = 64;
/// Maximum bytes in a sandboxed static HTML fragment.
pub const MAX_HTML_BYTES: usize = 16 * 1024;
/// Maximum update rate declared by a pane, in Hz.
pub const MAX_UPDATE_RATE_HZ: u16 = 30;
/// Maximum allowed pane actions.
pub const MAX_ACTIONS: usize = 8;
/// Maximum message bytes accepted through the action bridge.
pub const MAX_MESSAGE_BYTES: usize = 512;

const fn default_rate() -> u16 {
    5
}

const fn default_width() -> u16 {
    40
}

const fn default_height() -> u16 {
    12
}

/// One custom-pane rendering mode.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum PaneRender {
    /// Bounded primitive scene drawn by the host adapter.
    Scene(SceneRender),
    /// Bounded cell grid drawn by the host adapter.
    Canvas(CanvasRender),
    /// Strictly sanitized static HTML rendered in a sandboxed Web iframe.
    Html(HtmlRender),
}

/// Bounded host-rendered primitive scene.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SceneRender {
    /// Primitives in draw order.
    pub primitives: Vec<PanePrimitive>,
}

/// Bounded cell grid.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CanvasRender {
    /// Grid width in cells.
    pub width: u16,
    /// Grid height in rows.
    pub height: u16,
    /// Exact rows, each at most `width` characters.
    pub rows: Vec<String>,
}

/// Static HTML fragment for the sandboxed Web resource viewer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HtmlRender {
    /// Self-contained HTML fragment without scripts or external references.
    pub html: String,
}

/// One host-rendered scene primitive.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum PanePrimitive {
    /// Text at grid coordinates.
    Text {
        /// X coordinate.
        x: u16,
        /// Y coordinate.
        y: u16,
        /// Short label text.
        text: String,
    },
    /// Filled outlined rectangle.
    Rect {
        /// X coordinate.
        x: u16,
        /// Y coordinate.
        y: u16,
        /// Width.
        width: u16,
        /// Height.
        height: u16,
    },
    /// Straight line segment.
    Line {
        /// Start X.
        x1: u16,
        /// Start Y.
        y1: u16,
        /// End X.
        x2: u16,
        /// End Y.
        y2: u16,
    },
}

/// One validated custom-pane contribution.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CustomPaneSpec {
    /// Schema version; must equal [`SCHEMA_VERSION`].
    pub schema_version: u32,
    /// Stable pane id used by audit and action messages.
    pub id: String,
    /// Human title and accessible label.
    pub title: String,
    /// Explicit target surfaces; empty lists are refused.
    pub targets: Vec<UiSurface>,
    /// Closed, non-authority actions the pane may emit.
    #[serde(default)]
    pub actions: Vec<String>,
    /// Declared update rate ceiling in Hz.
    #[serde(default = "default_rate")]
    pub update_rate_hz: u16,
    /// Declared maximum pane width.
    #[serde(default = "default_width")]
    pub max_width: u16,
    /// Declared maximum pane height.
    #[serde(default = "default_height")]
    pub max_height: u16,
    /// Fallback text shown when a surface cannot render the pane.
    pub fallback: String,
    /// Bounded rendering payload.
    pub render: PaneRender,
}

/// Whether a custom pane declares support for one surface.
impl CustomPaneSpec {
    /// True when this pane targets the surface.
    #[must_use]
    pub fn supports(&self, surface: UiSurface) -> bool {
        self.targets.contains(&surface)
    }

    /// Validate and render a fallback label.
    #[must_use]
    pub fn fallback_text(&self) -> &str {
        if self.fallback.trim().is_empty() {
            "Custom pane unavailable"
        } else {
            &self.fallback
        }
    }
}

/// Whether a pane message came from the sandboxed pane iframe.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum MessageSource {
    /// The sandboxed pane iframe posted the message.
    Pane,
    /// Any other source posted the message.
    External,
}

/// Typed custom-pane refusal.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum PaneError {
    /// Unsupported schema version.
    #[error("unsupported custom pane schema version {found}")]
    UnsupportedSchema {
        /// Version seen.
        found: u32,
    },
    /// Malformed schema or content.
    #[error("invalid custom pane: {0}")]
    Invalid(String),
    /// Exceeded a size/dimension/rate/content cap.
    #[error("custom pane content exceeds limit: {0}")]
    Oversized(String),
    /// Static HTML contained scripts, event handlers or external references.
    #[error("forbidden custom pane HTML: {0}")]
    ForbiddenHtml(&'static str),
    /// Action was not on the closed safe list or was an authority action.
    #[error("custom pane action refused: {0}")]
    InvalidAction(String),
    /// Surface is not a declared target.
    #[error("custom pane is not rendered on {0:?}")]
    UnsupportedSurface(UiSurface),
    /// Message source did not match the pane frame.
    #[error("custom pane message source refused: {0}")]
    SourceRefused(&'static str),
    /// Message origin did not match the sandboxed pane origin.
    #[error("custom pane message origin refused: {0}")]
    OriginRefused(&'static str),
    /// Message shape, pane id, nonce or payload size refused.
    #[error("custom pane message refused: {0}")]
    MessageRefused(&'static str),
    /// Forged or authority action refused.
    #[error("custom pane action refused: {0}")]
    ActionRefused(&'static str),
    /// Update/update-message rate ceiling exceeded.
    #[error("custom pane rate limit exceeded")]
    RateLimited,
}

impl PaneError {
    /// Stable diagnostic code for tests, logs and audit records.
    #[must_use]
    pub const fn code(&self) -> &'static str {
        match self {
            Self::UnsupportedSchema { .. } => "pane.unsupported_schema",
            Self::Invalid(_) => "pane.invalid_schema",
            Self::Oversized(_) => "pane.oversized",
            Self::ForbiddenHtml(_) => "pane.forbidden_html",
            Self::InvalidAction(_) | Self::ActionRefused(_) => "pane.action_refused",
            Self::UnsupportedSurface(_) => "pane.unsupported_surface",
            Self::SourceRefused(_) => "pane.source_refused",
            Self::OriginRefused(_) => "pane.origin_refused",
            Self::MessageRefused(_) => "pane.message_refused",
            Self::RateLimited => "pane.rate_limited",
        }
    }
}

/// Parse and validate a custom-pane JSON payload.
///
/// # Errors
///
/// Returns a typed refusal for unknown fields, unsupported schema, oversized
/// content, protected actions or forbidden HTML.
pub fn parse_custom_pane(value: &Value) -> Result<CustomPaneSpec, PaneError> {
    let spec: CustomPaneSpec = serde_json::from_value(value.clone())
        .map_err(|error| PaneError::Invalid(error.to_string()))?;
    validate_spec(&spec)?;
    Ok(spec)
}

/// Validate one typed custom-pane spec.
///
/// # Errors
///
/// Returns the first deterministic refusal.
pub fn validate_spec(spec: &CustomPaneSpec) -> Result<(), PaneError> {
    if spec.schema_version != SCHEMA_VERSION {
        return Err(PaneError::UnsupportedSchema {
            found: spec.schema_version,
        });
    }
    if !valid_pane_id(&spec.id) {
        return Err(PaneError::Invalid(String::from(
            "id must be lowercase ASCII letters, digits, '.', '_' or '-' (1..=64)",
        )));
    }
    validate_label(&spec.title, "title", 128)?;
    validate_label(&spec.fallback, "fallback", 256)?;
    if spec.targets.is_empty() {
        return Err(PaneError::Invalid(String::from(
            "targets must name at least one of tui, web or gui",
        )));
    }
    let mut targets = BTreeSet::new();
    for surface in &spec.targets {
        if !targets.insert(surface.as_str()) {
            return Err(PaneError::Invalid(format!(
                "target surface {} is duplicated",
                surface.as_str()
            )));
        }
    }
    if !(1..=MAX_UPDATE_RATE_HZ).contains(&spec.update_rate_hz) {
        return Err(PaneError::Invalid(format!(
            "update_rate_hz must be 1..={MAX_UPDATE_RATE_HZ}"
        )));
    }
    if !(4..=MAX_WIDTH).contains(&spec.max_width) || !(2..=MAX_HEIGHT).contains(&spec.max_height) {
        return Err(PaneError::Invalid(format!(
            "max_width/max_height must be within 4..={MAX_WIDTH} x 2..={MAX_HEIGHT}"
        )));
    }
    if spec.actions.len() > MAX_ACTIONS {
        return Err(PaneError::Invalid(format!(
            "actions may list at most {MAX_ACTIONS} entries"
        )));
    }
    let mut actions = BTreeSet::new();
    for action in &spec.actions {
        let Some(id) = ActionId::parse(action) else {
            return Err(PaneError::InvalidAction(action.clone()));
        };
        if id.is_protected_authority() {
            return Err(PaneError::InvalidAction(format!(
                "{action} is a protected authority action"
            )));
        }
        if !actions.insert(action.clone()) {
            return Err(PaneError::InvalidAction(format!("{action} is duplicated")));
        }
    }
    match &spec.render {
        PaneRender::Scene(scene) => validate_scene(scene, spec)?,
        PaneRender::Canvas(canvas) => validate_canvas(canvas, spec)?,
        PaneRender::Html(html) => {
            if !spec.targets.contains(&UiSurface::Web) {
                return Err(PaneError::Invalid(String::from(
                    "html render requires the web target",
                )));
            }
            validate_sandbox_html(&html.html)?;
        }
    }
    Ok(())
}

fn valid_pane_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && id.as_bytes().first().is_some_and(u8::is_ascii_lowercase)
        && id.bytes().all(|byte| {
            byte.is_ascii_lowercase() || byte.is_ascii_digit() || matches!(byte, b'.' | b'_' | b'-')
        })
}

fn validate_label(value: &str, field: &str, limit: usize) -> Result<(), PaneError> {
    if value.trim().is_empty() || value.len() > limit {
        return Err(PaneError::Invalid(format!(
            "{field} must be 1..={limit} bytes"
        )));
    }
    if value.chars().any(char::is_control) {
        return Err(PaneError::Invalid(format!(
            "{field} must not contain control characters"
        )));
    }
    Ok(())
}

fn validate_scene(scene: &SceneRender, spec: &CustomPaneSpec) -> Result<(), PaneError> {
    if scene.primitives.len() > MAX_PRIMITIVES {
        return Err(PaneError::Oversized(format!(
            "scene has {} primitives, over {MAX_PRIMITIVES}",
            scene.primitives.len()
        )));
    }
    let max_x = u32::from(spec.max_width);
    let max_y = u32::from(spec.max_height);
    for primitive in &scene.primitives {
        match primitive {
            PanePrimitive::Text { x, y, text } => {
                if u32::from(*x) >= max_x || u32::from(*y) >= max_y {
                    return Err(PaneError::Oversized(String::from(
                        "scene text is outside declared bounds",
                    )));
                }
                validate_label(text, "scene text", 128)?;
            }
            PanePrimitive::Rect {
                x,
                y,
                width,
                height,
            } => {
                if u32::from(*x).saturating_add(u32::from(*width)) > max_x
                    || u32::from(*y).saturating_add(u32::from(*height)) > max_y
                    || *width == 0
                    || *height == 0
                {
                    return Err(PaneError::Oversized(String::from(
                        "scene rectangle is outside declared bounds",
                    )));
                }
            }
            PanePrimitive::Line { x1, y1, x2, y2 } => {
                if u32::from(*x1) >= max_x
                    || u32::from(*x2) >= max_x
                    || u32::from(*y1) >= max_y
                    || u32::from(*y2) >= max_y
                {
                    return Err(PaneError::Oversized(String::from(
                        "scene line is outside declared bounds",
                    )));
                }
            }
        }
    }
    Ok(())
}

fn validate_canvas(canvas: &CanvasRender, spec: &CustomPaneSpec) -> Result<(), PaneError> {
    if canvas.width == 0
        || canvas.height == 0
        || canvas.width > spec.max_width
        || canvas.height > spec.max_height
        || canvas.width > MAX_WIDTH
        || canvas.height > MAX_HEIGHT
    {
        return Err(PaneError::Oversized(format!(
            "canvas {}x{} exceeds declared {}x{}",
            canvas.width, canvas.height, spec.max_width, spec.max_height
        )));
    }
    let cells = usize::from(canvas.width) * usize::from(canvas.height);
    if cells > MAX_CELLS || canvas.rows.len() != usize::from(canvas.height) {
        return Err(PaneError::Oversized(format!(
            "canvas rows must match height {} and fit {MAX_CELLS} cells",
            canvas.height
        )));
    }
    for (index, row) in canvas.rows.iter().enumerate() {
        if row.chars().count() > usize::from(canvas.width) {
            return Err(PaneError::Oversized(format!(
                "canvas row {index} is wider than {}",
                canvas.width
            )));
        }
        if row.chars().any(char::is_control) {
            return Err(PaneError::Invalid(format!(
                "canvas row {index} contains a control character"
            )));
        }
    }
    Ok(())
}

/// Allowed tags in a sandboxed static HTML fragment.
pub const ALLOWED_HTML_TAGS: &[&str] = &[
    "div", "span", "p", "strong", "em", "b", "i", "u", "ul", "ol", "li", "table", "thead", "tbody",
    "tr", "td", "th", "pre", "code", "svg", "g", "rect", "line", "circle", "path", "text", "style",
    "h1", "h2", "h3", "h4", "br", "hr",
];

/// Allowed attributes in a sandboxed static HTML fragment.
pub const ALLOWED_HTML_ATTRS: &[&str] = &[
    "class",
    "style",
    "width",
    "height",
    "viewbox",
    "x",
    "y",
    "x1",
    "y1",
    "x2",
    "y2",
    "r",
    "cx",
    "cy",
    "d",
    "fill",
    "stroke",
    "stroke-width",
    "text-anchor",
    "dominant-baseline",
    "font-size",
    "role",
    "aria-label",
];

fn contains_forbidden_html(lower: &str) -> Option<&'static str> {
    for (needle, reason) in [
        ("<script", "script tag"),
        ("</script", "script tag"),
        ("javascript:", "javascript URL"),
        ("vbscript:", "vbscript URL"),
        ("http://", "external URL"),
        ("https://", "external URL"),
        ("//", "protocol-relative URL"),
        ("data:text/html", "data HTML URL"),
        ("url(", "CSS url()"),
        ("expression(", "CSS expression"),
        ("@import", "CSS import"),
        ("<iframe", "nested iframe"),
        ("<object", "object tag"),
        ("<embed", "embed tag"),
        ("<link", "link tag"),
        ("<form", "form tag"),
        ("<base", "base tag"),
        ("<meta", "meta tag"),
        ("<img", "image tag"),
        ("src=", "src attribute"),
        ("href=", "href attribute"),
        ("srcset=", "srcset attribute"),
        ("formaction=", "formaction attribute"),
        ("<!--", "HTML comment"),
        ("<!", "declaration"),
        ("<?", "processing instruction"),
    ] {
        if lower.contains(needle) {
            return Some(reason);
        }
    }
    None
}

/// Validate a static self-contained HTML fragment.
///
/// # Errors
///
/// Returns [`PaneError::ForbiddenHtml`] for scripts, event handlers, forms,
/// external/network references or disallowed tags/attributes, and
/// [`PaneError::Oversized`] over [`MAX_HTML_BYTES`].
pub fn validate_sandbox_html(html: &str) -> Result<(), PaneError> {
    if html.len() > MAX_HTML_BYTES {
        return Err(PaneError::Oversized(format!(
            "html is {} bytes, over {MAX_HTML_BYTES}",
            html.len()
        )));
    }
    if html.trim().is_empty() {
        return Err(PaneError::ForbiddenHtml("empty HTML"));
    }
    let lower = html.to_ascii_lowercase();
    if let Some(reason) = contains_forbidden_html(&lower) {
        return Err(PaneError::ForbiddenHtml(reason));
    }
    let bytes = lower.as_bytes();
    let mut index = 0usize;
    while let Some(offset) = bytes[index..].iter().position(|byte| *byte == b'<') {
        let start = index + offset;
        let Some(close_offset) = bytes[start..].iter().position(|byte| *byte == b'>') else {
            return Err(PaneError::ForbiddenHtml("unterminated tag"));
        };
        let end = start + close_offset;
        let inside = lower[start + 1..end].trim();
        let closing = inside.starts_with('/');
        let body = inside.trim_start_matches('/').trim();
        let tag_end = body
            .find(|character: char| character.is_ascii_whitespace() || character == '/')
            .unwrap_or(body.len());
        let tag = &body[..tag_end];
        if tag.is_empty() || !ALLOWED_HTML_TAGS.contains(&tag) {
            return Err(PaneError::ForbiddenHtml("tag not allowed"));
        }
        if !closing {
            validate_html_attrs(&body[tag_end..])?;
        } else if !body[tag_end..].trim().is_empty() {
            return Err(PaneError::ForbiddenHtml("attributes on closing tag"));
        }
        index = end + 1;
    }
    Ok(())
}

fn validate_html_attrs(mut rest: &str) -> Result<(), PaneError> {
    loop {
        rest = rest.trim_start();
        if rest.is_empty() || rest == "/" {
            return Ok(());
        }
        let name_end = rest
            .find(|character: char| {
                character.is_ascii_whitespace() || character == '=' || character == '/'
            })
            .unwrap_or(rest.len());
        let name = &rest[..name_end];
        if name.is_empty() {
            return Err(PaneError::ForbiddenHtml("malformed attribute"));
        }
        if name.starts_with("on") || !ALLOWED_HTML_ATTRS.contains(&name) {
            return Err(PaneError::ForbiddenHtml("attribute not allowed"));
        }
        rest = rest[name_end..].trim_start();
        if !rest.starts_with('=') {
            continue;
        }
        rest = rest[1..].trim_start();
        let (value, remaining) =
            if let Some(quote) = rest.chars().next().filter(|c| *c == '"' || *c == '\'') {
                let Some(end) = rest[1..].find(quote) else {
                    return Err(PaneError::ForbiddenHtml("unterminated attribute value"));
                };
                (&rest[1..=end], &rest[2 + end..])
            } else {
                let end = rest.find(char::is_whitespace).unwrap_or(rest.len());
                (&rest[..end], &rest[end..])
            };
        if value.contains(['<', '>']) {
            return Err(PaneError::ForbiddenHtml("tag in attribute value"));
        }
        rest = remaining;
    }
}

/// Wrap validated static HTML in a host-owned sandbox document with a strict
/// Content-Security-Policy meta tag. The plugin fragment cannot add meta,
/// script or external references.
#[must_use]
pub fn sandbox_html_document(html: &str) -> String {
    format!(
        "<!doctype html><meta http-equiv=\"Content-Security-Policy\" content=\"default-src 'none'; style-src 'unsafe-inline'; img-src data:\"><style>html,body{{margin:0;padding:0;background:transparent;color:inherit;font:inherit;}}</style>{html}"
    )
}

/// One audit record for pane updates/messages/actions; never carries payloads.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PaneAuditRecord {
    /// Pane id.
    pub pane: String,
    /// Action id or `message`/`update`.
    pub action: String,
    /// `ok` or `denied`.
    pub outcome: &'static str,
    /// Stable reason code/name.
    pub reason: String,
}

/// Strict action/message bridge and update-rate limiter for one pane.
#[derive(Debug)]
pub struct PaneBridge {
    pane_id: String,
    allowed_actions: BTreeSet<String>,
    nonce: String,
    max_rate_hz: u16,
    window_start: Instant,
    updates: u16,
    audit: Vec<PaneAuditRecord>,
}

impl PaneBridge {
    /// Build a bridge from a validated pane and a host-issued nonce.
    #[must_use]
    pub fn new(spec: &CustomPaneSpec, nonce: impl Into<String>) -> Self {
        Self {
            pane_id: spec.id.clone(),
            allowed_actions: spec.actions.iter().cloned().collect(),
            nonce: nonce.into(),
            max_rate_hz: spec.update_rate_hz,
            window_start: Instant::now(),
            updates: 0,
            audit: Vec::new(),
        }
    }

    /// Audit records in arrival order.
    #[must_use]
    pub fn audit(&self) -> &[PaneAuditRecord] {
        &self.audit
    }

    fn record(&mut self, action: &str, outcome: &'static str, reason: &str) {
        self.audit.push(PaneAuditRecord {
            pane: self.pane_id.clone(),
            action: action.chars().take(32).collect(),
            outcome,
            reason: reason.chars().take(64).collect(),
        });
    }

    fn take_update_slot(&mut self, now: Instant) -> bool {
        if now.duration_since(self.window_start) >= Duration::from_secs(1) {
            self.window_start = now;
            self.updates = 0;
        }
        if self.updates >= self.max_rate_hz {
            false
        } else {
            self.updates = self.updates.saturating_add(1);
            true
        }
    }

    /// Rate-limit one rendered update for this pane.
    ///
    /// # Errors
    ///
    /// Returns [`PaneError::RateLimited`] after the pane's declared Hz ceiling.
    pub fn allow_update(&mut self, now: Instant) -> Result<(), PaneError> {
        if self.take_update_slot(now) {
            Ok(())
        } else {
            self.record("update", "denied", "rate_limited");
            Err(PaneError::RateLimited)
        }
    }

    /// Validate one pane action message and apply source/origin/nonce/action
    /// checks plus rate limiting and audit.
    ///
    /// # Errors
    ///
    /// Returns the typed refusal for spoofed source/origin, malformed message,
    /// forged/protected action, nonce mismatch or rate limit.
    pub fn accept_message(
        &mut self,
        message: &Value,
        source: MessageSource,
        origin: &str,
        expected_origin: &str,
        now: Instant,
    ) -> Result<ActionId, PaneError> {
        if matches!(source, MessageSource::External) {
            self.record("message", "denied", "source_mismatch");
            return Err(PaneError::SourceRefused(
                "message did not originate from the pane iframe",
            ));
        }
        if origin != expected_origin {
            self.record("message", "denied", "origin_mismatch");
            return Err(PaneError::OriginRefused(
                "message origin is not pane origin",
            ));
        }
        if message.to_string().len() > MAX_MESSAGE_BYTES {
            self.record("message", "denied", "oversized_message");
            return Err(PaneError::MessageRefused("message over size limit"));
        }
        let Some(object) = message.as_object() else {
            self.record("message", "denied", "not_object");
            return Err(PaneError::MessageRefused("message must be an object"));
        };
        if object.len() != 5
            || object.keys().any(|key| {
                !matches!(
                    key.as_str(),
                    "type" | "pane" | "action" | "nonce" | "sequence"
                )
            })
        {
            self.record("message", "denied", "unknown_fields");
            return Err(PaneError::MessageRefused(
                "message carries missing or unknown fields",
            ));
        }
        if object.get("type").and_then(Value::as_str) != Some("replen.pane.action") {
            self.record("message", "denied", "type_mismatch");
            return Err(PaneError::MessageRefused("message type is not pane action"));
        }
        if object.get("pane").and_then(Value::as_str) != Some(self.pane_id.as_str()) {
            self.record("message", "denied", "pane_mismatch");
            return Err(PaneError::MessageRefused("message names another pane"));
        }
        if object.get("nonce").and_then(Value::as_str) != Some(self.nonce.as_str()) {
            self.record("message", "denied", "nonce_mismatch");
            return Err(PaneError::MessageRefused("message nonce does not match"));
        }
        if !object.get("sequence").is_some_and(Value::is_u64) {
            self.record("message", "denied", "missing_sequence");
            return Err(PaneError::MessageRefused(
                "message sequence must be an unsigned integer",
            ));
        }
        let Some(action) = object.get("action").and_then(Value::as_str) else {
            self.record("message", "denied", "missing_action");
            return Err(PaneError::MessageRefused("message action must be a string"));
        };
        let Some(action_id) = ActionId::parse(action) else {
            self.record(action, "denied", "unknown_action");
            return Err(PaneError::ActionRefused("action is not in the closed set"));
        };
        if action_id.is_protected_authority() {
            self.record(action, "denied", "protected_action");
            return Err(PaneError::ActionRefused("protected authority action"));
        }
        if !self.allowed_actions.contains(action) {
            self.record(action, "denied", "action_not_declared");
            return Err(PaneError::ActionRefused("action not declared by pane"));
        }
        if !self.take_update_slot(now) {
            self.record(action, "denied", "rate_limited");
            return Err(PaneError::RateLimited);
        }
        self.record(action, "ok", "action_accepted");
        Ok(action_id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn chart_spec() -> Value {
        json!({
            "schema_version": 1,
            "id": "sample.chart",
            "title": "Activity chart",
            "targets": ["tui", "web", "gui"],
            "actions": ["focus", "toggle"],
            "update_rate_hz": 5,
            "max_width": 32,
            "max_height": 10,
            "fallback": "Activity chart unavailable",
            "render": {
                "kind": "canvas",
                "width": 8,
                "height": 3,
                "rows": ["  ▁  ▃  ", " ▄█▄██▄ ", "▁██████▁"]
            }
        })
    }

    #[test]
    fn sample_chart_validates_and_rejects_oversized_or_bad_fields() -> Result<(), PaneError> {
        let spec = parse_custom_pane(&chart_spec())?;
        assert!(spec.supports(UiSurface::Tui));
        assert_eq!(spec.fallback_text(), "Activity chart unavailable");
        assert_eq!(parse_custom_pane(&chart_spec())?.actions.len(), 2);

        let mut bad = chart_spec();
        bad["schema_version"] = json!(2);
        assert_eq!(
            parse_custom_pane(&bad)
                .err()
                .unwrap_or_else(|| panic!("{}", "schema"))
                .code(),
            "pane.unsupported_schema"
        );
        let mut bad = chart_spec();
        bad["max_width"] = json!(300);
        assert_eq!(
            parse_custom_pane(&bad)
                .err()
                .unwrap_or_else(|| panic!("{}", "width"))
                .code(),
            "pane.invalid_schema"
        );
        let mut bad = chart_spec();
        bad["update_rate_hz"] = json!(100);
        assert_eq!(
            parse_custom_pane(&bad)
                .err()
                .unwrap_or_else(|| panic!("{}", "rate"))
                .code(),
            "pane.invalid_schema"
        );
        let mut bad = chart_spec();
        bad["targets"] = json!([]);
        assert_eq!(
            parse_custom_pane(&bad)
                .err()
                .unwrap_or_else(|| panic!("{}", "targets"))
                .code(),
            "pane.invalid_schema"
        );
        let mut bad = chart_spec();
        bad["actions"] = json!(["permission_answer"]);
        assert_eq!(
            parse_custom_pane(&bad)
                .err()
                .unwrap_or_else(|| panic!("{}", "protected"))
                .code(),
            "pane.action_refused"
        );
        let mut bad = chart_spec();
        bad["render"]["rows"] = json!(["too wide row here"]);
        assert_eq!(
            parse_custom_pane(&bad)
                .err()
                .unwrap_or_else(|| panic!("{}", "rows"))
                .code(),
            "pane.oversized"
        );
        let mut bad = chart_spec();
        bad["render"]["height"] = json!(30);
        bad["max_height"] = json!(24);
        assert_eq!(
            parse_custom_pane(&bad)
                .err()
                .unwrap_or_else(|| panic!("{}", "height"))
                .code(),
            "pane.oversized"
        );
        let mut extra = chart_spec();
        extra["unexpected"] = json!(true);
        assert_eq!(
            parse_custom_pane(&extra)
                .err()
                .unwrap_or_else(|| panic!("{}", "unknown"))
                .code(),
            "pane.invalid_schema"
        );
        Ok(())
    }

    #[test]
    fn sandbox_html_blocks_scripts_events_network_and_dom_escape() {
        let good = json!({
            "schema_version": 1,
            "id": "sample.svg",
            "title": "Static chart",
            "targets": ["web"],
            "fallback": "Chart fallback",
            "render": {"kind": "html", "html": "<div class=\"chart\"><svg viewBox=\"0 0 100 40\"><rect x=\"1\" y=\"2\" width=\"8\" height=\"9\" fill=\"#44aa88\"/><text x=\"2\" y=\"12\" aria-label=\"Chart\">75</text></svg></div>"}
        });
        let spec =
            parse_custom_pane(&good).unwrap_or_else(|error| panic!("{}: {error:?}", "static html"));
        assert!(spec.supports(UiSurface::Web));
        let doc = sandbox_html_document("<p>safe</p>");
        assert!(doc.contains("Content-Security-Policy"));
        assert!(doc.contains("default-src 'none'"));

        for (label, html) in [
            ("script", "<div><script>alert(1)</script></div>"),
            ("event", "<div onload=\"alert(1)\">x</div>"),
            (
                "fetch",
                "<div style=\"background:url(https://evil.test/x)\">x</div>",
            ),
            ("img", "<img src=\"https://evil.test/x\">"),
            ("iframe", "<iframe srcdoc=\"x\"></iframe>"),
            ("form", "<form action=\"x\"><input></form>"),
            ("comment", "<div><!-- hidden --></div>"),
            ("escape", "<div><a href=\"javascript:alert(1)\">x</a></div>"),
            ("unknown", "<canvas>fallback</canvas>"),
        ] {
            let mut bad = good.clone();
            bad["render"]["html"] = json!(html);
            let error = parse_custom_pane(&bad)
                .err()
                .unwrap_or_else(|| panic!("{}", label));
            assert!(
                matches!(error.code(), "pane.forbidden_html" | "pane.invalid_schema"),
                "{label}: {}",
                error.code()
            );
        }
        let mut oversized = good.clone();
        oversized["render"]["html"] = json!(format!("<div>{}</div>", "x".repeat(MAX_HTML_BYTES)));
        assert_eq!(
            parse_custom_pane(&oversized)
                .err()
                .unwrap_or_else(|| panic!("{}", "oversized"))
                .code(),
            "pane.oversized"
        );
        let mut non_web = good;
        non_web["targets"] = json!(["tui", "gui"]);
        assert_eq!(
            parse_custom_pane(&non_web)
                .err()
                .unwrap_or_else(|| panic!("{}", "non-web html"))
                .code(),
            "pane.invalid_schema"
        );
    }

    #[test]
    fn scene_primitives_are_bounded_and_validated() -> Result<(), PaneError> {
        let spec = parse_custom_pane(&json!({
            "schema_version": 1,
            "id": "sample.scene",
            "title": "Bars",
            "targets": ["tui", "web", "gui"],
            "fallback": "Bars unavailable",
            "render": {
                "kind": "scene",
                "primitives": [
                    {"kind": "rect", "x": 1, "y": 1, "width": 5, "height": 3},
                    {"kind": "line", "x1": 1, "y1": 4, "x2": 6, "y2": 4},
                    {"kind": "text", "x": 2, "y": 2, "text": "75%"}
                ]
            }
        }))?;
        assert!(matches!(spec.render, PaneRender::Scene(_)));
        let outside = json!({
            "schema_version": 1,
            "id": "sample.scene",
            "title": "Bars",
            "targets": ["tui"],
            "max_width": 10,
            "max_height": 5,
            "fallback": "fallback",
            "render": {"kind": "scene", "primitives": [
                {"kind": "line", "x1": 0, "y1": 0, "x2": 20, "y2": 1}
            ]}
        });
        assert_eq!(
            parse_custom_pane(&outside)
                .err()
                .unwrap_or_else(|| panic!("{}", "bounds"))
                .code(),
            "pane.oversized"
        );
        Ok(())
    }

    fn assert_spoofed_messages_refused(bridge: &mut PaneBridge, valid: &Value, now: Instant) {
        assert_eq!(
            bridge
                .accept_message(valid, MessageSource::External, "null", "null", now)
                .err()
                .unwrap_or_else(|| panic!("{}", "source")),
            PaneError::SourceRefused("message did not originate from the pane iframe")
        );
        assert_eq!(
            bridge
                .accept_message(valid, MessageSource::Pane, "https://evil.test", "null", now)
                .err()
                .unwrap_or_else(|| panic!("{}", "origin"))
                .code(),
            "pane.origin_refused"
        );
        let mut forged_action = valid.clone();
        forged_action["action"] = json!("delete_session");
        assert_eq!(
            bridge
                .accept_message(&forged_action, MessageSource::Pane, "null", "null", now)
                .err()
                .unwrap_or_else(|| panic!("{}", "authority"))
                .code(),
            "pane.action_refused"
        );
        let mut undeclared = valid.clone();
        undeclared["action"] = json!("scroll");
        assert_eq!(
            bridge
                .accept_message(&undeclared, MessageSource::Pane, "null", "null", now)
                .err()
                .unwrap_or_else(|| panic!("{}", "undeclared"))
                .code(),
            "pane.action_refused"
        );
        let mut wrong_nonce = valid.clone();
        wrong_nonce["nonce"] = json!("forged-nonce");
        assert_eq!(
            bridge
                .accept_message(&wrong_nonce, MessageSource::Pane, "null", "null", now)
                .err()
                .unwrap_or_else(|| panic!("{}", "nonce"))
                .code(),
            "pane.message_refused"
        );
        let mut extra = valid.clone();
        extra["command"] = json!("rm");
        assert_eq!(
            bridge
                .accept_message(&extra, MessageSource::Pane, "null", "null", now)
                .err()
                .unwrap_or_else(|| panic!("{}", "extra"))
                .code(),
            "pane.message_refused"
        );
    }

    #[test]
    fn bridge_refuses_forged_actions_spoofed_messages_and_floods() -> Result<(), PaneError> {
        let spec = parse_custom_pane(&chart_spec())?;
        let mut bridge = PaneBridge::new(&spec, "host-nonce");
        let now = Instant::now();
        let valid = json!({
            "type": "replen.pane.action",
            "pane": "sample.chart",
            "action": "toggle",
            "nonce": "host-nonce",
            "sequence": 1
        });
        assert_spoofed_messages_refused(&mut bridge, &valid, now);
        assert_eq!(
            bridge
                .accept_message(&valid, MessageSource::Pane, "null", "null", now)
                .unwrap_or_else(|error| panic!("{}: {error:?}", "valid")),
            ActionId::Toggle
        );
        for _ in 0..4 {
            assert!(bridge.allow_update(now).is_ok());
        }
        assert_eq!(
            bridge
                .allow_update(now)
                .err()
                .unwrap_or_else(|| panic!("{}", "flood")),
            PaneError::RateLimited
        );
        assert_eq!(
            bridge
                .accept_message(&valid, MessageSource::Pane, "null", "null", now)
                .err()
                .unwrap_or_else(|| panic!("{}", "message flood")),
            PaneError::RateLimited
        );
        assert!(
            bridge
                .audit()
                .iter()
                .any(|record| record.outcome == "denied" && record.reason == "source_mismatch")
        );
        assert!(
            bridge
                .audit()
                .iter()
                .any(|record| record.outcome == "denied" && record.reason == "protected_action")
        );
        assert!(
            bridge
                .audit()
                .iter()
                .any(|record| record.outcome == "ok" && record.action == "toggle")
        );
        let audit = serde_json::to_string(bridge.audit())
            .map_err(|_| PaneError::Invalid(String::from("audit")))?;
        assert!(!audit.contains("host-nonce"));
        assert!(!audit.contains("forged-nonce"));
        Ok(())
    }

    #[test]
    fn unsupported_surface_uses_fallback_text() -> Result<(), PaneError> {
        let spec = parse_custom_pane(&json!({
            "schema_version": 1,
            "id": "sample.canvas",
            "title": "Canvas",
            "targets": ["web"],
            "fallback": "Canvas fallback",
            "render": {"kind": "canvas", "width": 1, "height": 1, "rows": ["x"]}
        }))?;
        assert!(!spec.supports(UiSurface::Tui));
        assert!(!spec.supports(UiSurface::Gui));
        assert!(spec.supports(UiSurface::Web));
        assert_eq!(spec.fallback_text(), "Canvas fallback");
        Ok(())
    }
}
