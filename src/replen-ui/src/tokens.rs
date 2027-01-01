// SPDX-License-Identifier: MIT OR Apache-2.0
//! Shared semantic design tokens and cross-surface primitive mappings.
//!
//! Every surface (Web CSS adapter, TUI cell painter and GUI egui palette)
//! resolves the same theme catalog and primitive roles through this module.
//! The snapshot is deterministic and serializable so parity tests compare
//! surfaces against one token source instead of hand-maintained copies.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::replen_ui::theme::{Theme, ThemeError};

/// Canonical semantic colour roles in stable order.
pub const TOKEN_ROLE_NAMES: [&str; 16] = [
    "bg",
    "surface",
    "surface-raised",
    "text",
    "muted",
    "faint",
    "accent",
    "success",
    "warning",
    "danger",
    "border",
    "diff-add",
    "diff-remove",
    "selection",
    "focus",
    "link",
];

/// Base spacing scale in CSS pixels.
pub const SPACING_SCALE_PX: [u16; 8] = [0, 4, 8, 12, 16, 24, 32, 48];
/// Desktop/web surface radius in pixels.
pub const RADIUS_DESKTOP_PX: u16 = 10;
/// TUI/GUI chrome radius in pixels.
pub const RADIUS_CHROME_PX: u16 = 2;
/// Visible focus ring width in pixels.
pub const FOCUS_RING_WIDTH_PX: u16 = 2;
/// Focus ring offset in pixels.
pub const FOCUS_RING_OFFSET_PX: u16 = 2;
/// Minimum touch target in CSS pixels.
pub const TOUCH_TARGET_MIN_PX: u16 = 44;
/// Minimum keyboard target in CSS pixels.
pub const KEYBOARD_TARGET_MIN_PX: u16 = 24;
/// Fast functional motion duration in milliseconds.
pub const MOTION_FAST_MS: u16 = 120;
/// Normal functional motion duration in milliseconds.
pub const MOTION_NORMAL_MS: u16 = 160;
/// Slow functional motion duration in milliseconds.
pub const MOTION_SLOW_MS: u16 = 200;
/// Shared functional easing curve.
pub const MOTION_EASING: &str = "ease-out";

/// Motion speed bucket.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum MotionSpeed {
    /// Fast state change.
    Fast,
    /// Normal state change.
    Normal,
    /// Slow transition.
    Slow,
}

impl MotionSpeed {
    /// Canonical wire name.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Fast => "fast",
            Self::Normal => "normal",
            Self::Slow => "slow",
        }
    }
}

/// Whether the user prefers reduced motion.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum MotionPreference {
    /// Full motion.
    Full,
    /// Collapse motion to zero duration.
    Reduced,
}

/// Resolve a motion duration, collapsing to zero under reduced motion.
#[must_use]
pub const fn motion_duration_ms(speed: MotionSpeed, preference: MotionPreference) -> u16 {
    if matches!(preference, MotionPreference::Reduced) {
        return 0;
    }
    match speed {
        MotionSpeed::Fast => MOTION_FAST_MS,
        MotionSpeed::Normal => MOTION_NORMAL_MS,
        MotionSpeed::Slow => MOTION_SLOW_MS,
    }
}

/// Shared motion token snapshot.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MotionTokens {
    pub fast_ms: u16,
    pub normal_ms: u16,
    pub slow_ms: u16,
    pub easing: String,
    pub reduced_motion_ms: u16,
}

/// Shared motion tokens.
#[must_use]
pub fn motion_tokens() -> MotionTokens {
    MotionTokens {
        fast_ms: MOTION_FAST_MS,
        normal_ms: MOTION_NORMAL_MS,
        slow_ms: MOTION_SLOW_MS,
        easing: MOTION_EASING.to_owned(),
        reduced_motion_ms: 0,
    }
}

/// Semantic status tone shared by status labels, badges and indicators.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum StatusTone {
    Idle,
    Running,
    Ok,
    Warning,
    Error,
    Denied,
    Unread,
    Observer,
}

impl StatusTone {
    /// Every status tone in stable order.
    pub const ALL: [Self; 8] = [
        Self::Idle,
        Self::Running,
        Self::Ok,
        Self::Warning,
        Self::Error,
        Self::Denied,
        Self::Unread,
        Self::Observer,
    ];

    /// Canonical wire name.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Idle => "idle",
            Self::Running => "running",
            Self::Ok => "ok",
            Self::Warning => "warning",
            Self::Error => "error",
            Self::Denied => "denied",
            Self::Unread => "unread",
            Self::Observer => "observer",
        }
    }

    /// Semantic token role carrying the tone colour.
    #[must_use]
    pub const fn token_role(self) -> &'static str {
        match self {
            Self::Idle => "muted",
            Self::Running | Self::Unread => "accent",
            Self::Ok => "success",
            Self::Warning => "warning",
            Self::Error | Self::Denied => "danger",
            Self::Observer => "focus",
        }
    }

    /// Human-readable label (non-colour signal).
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Idle => "Idle",
            Self::Running => "Running",
            Self::Ok => "OK",
            Self::Warning => "Warning",
            Self::Error => "Error",
            Self::Denied => "Denied",
            Self::Unread => "Unread",
            Self::Observer => "Observer",
        }
    }

    /// ASCII glyph (non-colour signal).
    #[must_use]
    pub const fn glyph(self) -> &'static str {
        match self {
            Self::Idle => "o",
            Self::Running => ">",
            Self::Ok => "+",
            Self::Warning => "!",
            Self::Error => "x",
            Self::Denied => "-",
            Self::Unread => "*",
            Self::Observer => "[]",
        }
    }
}

/// Resolved status style.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StatusStyle {
    pub tone: String,
    pub label: String,
    pub glyph: String,
    pub role: String,
    pub colour: String,
}

/// Semantic transcript cell kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SemanticCellKind {
    Diff,
    Table,
    Markdown,
    Error,
    Output,
    RunBoundary,
    State,
}

impl SemanticCellKind {
    /// Every semantic cell kind in stable order.
    pub const ALL: [Self; 7] = [
        Self::Diff,
        Self::Table,
        Self::Markdown,
        Self::Error,
        Self::Output,
        Self::RunBoundary,
        Self::State,
    ];

    /// Canonical wire name.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Diff => "diff",
            Self::Table => "table",
            Self::Markdown => "markdown",
            Self::Error => "error",
            Self::Output => "output",
            Self::RunBoundary => "run-boundary",
            Self::State => "state",
        }
    }

    /// Primary text token role.
    #[must_use]
    pub const fn token_role(self) -> &'static str {
        match self {
            Self::Diff | Self::Table | Self::Markdown | Self::Output => "text",
            Self::Error => "danger",
            Self::RunBoundary => "muted",
            Self::State => "accent",
        }
    }

    /// Accent/rule token role.
    #[must_use]
    pub const fn accent_role(self) -> &'static str {
        match self {
            Self::Diff | Self::State => "accent",
            Self::Table => "border",
            Self::Markdown => "link",
            Self::Error => "danger",
            Self::Output | Self::RunBoundary => "muted",
        }
    }

    /// Background token role.
    #[must_use]
    pub const fn background_role(self) -> &'static str {
        match self {
            Self::Diff | Self::Error | Self::Output => "bg",
            Self::Table | Self::Markdown | Self::RunBoundary | Self::State => "surface",
        }
    }

    /// Plain-text prefix for fallback rendering.
    #[must_use]
    pub const fn prefix(self) -> &'static str {
        match self {
            Self::Diff => "diff",
            Self::Table => "table",
            Self::Markdown => "md",
            Self::Error => "error",
            Self::Output => "out",
            Self::RunBoundary => "run",
            Self::State => "state",
        }
    }
}

/// Resolved semantic cell style.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CellStyle {
    pub kind: String,
    pub prefix: String,
    pub text_role: String,
    pub accent_role: String,
    pub background_role: String,
    pub text_colour: String,
    pub accent_colour: String,
    pub background_colour: String,
    pub diff_add_colour: Option<String>,
    pub diff_remove_colour: Option<String>,
}

/// Terminal ANSI 16-colour palette role.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum AnsiColour {
    Black,
    Red,
    Green,
    Yellow,
    Blue,
    Magenta,
    Cyan,
    White,
    BrightBlack,
    BrightRed,
    BrightGreen,
    BrightYellow,
    BrightBlue,
    BrightMagenta,
    BrightCyan,
    BrightWhite,
}

impl AnsiColour {
    /// Every ANSI colour in index order.
    pub const ALL: [Self; 16] = [
        Self::Black,
        Self::Red,
        Self::Green,
        Self::Yellow,
        Self::Blue,
        Self::Magenta,
        Self::Cyan,
        Self::White,
        Self::BrightBlack,
        Self::BrightRed,
        Self::BrightGreen,
        Self::BrightYellow,
        Self::BrightBlue,
        Self::BrightMagenta,
        Self::BrightCyan,
        Self::BrightWhite,
    ];

    /// ANSI index 0..15.
    #[must_use]
    pub const fn code(self) -> u8 {
        match self {
            Self::Black => 0,
            Self::Red => 1,
            Self::Green => 2,
            Self::Yellow => 3,
            Self::Blue => 4,
            Self::Magenta => 5,
            Self::Cyan => 6,
            Self::White => 7,
            Self::BrightBlack => 8,
            Self::BrightRed => 9,
            Self::BrightGreen => 10,
            Self::BrightYellow => 11,
            Self::BrightBlue => 12,
            Self::BrightMagenta => 13,
            Self::BrightCyan => 14,
            Self::BrightWhite => 15,
        }
    }

    /// Canonical wire name.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Black => "black",
            Self::Red => "red",
            Self::Green => "green",
            Self::Yellow => "yellow",
            Self::Blue => "blue",
            Self::Magenta => "magenta",
            Self::Cyan => "cyan",
            Self::White => "white",
            Self::BrightBlack => "bright-black",
            Self::BrightRed => "bright-red",
            Self::BrightGreen => "bright-green",
            Self::BrightYellow => "bright-yellow",
            Self::BrightBlue => "bright-blue",
            Self::BrightMagenta => "bright-magenta",
            Self::BrightCyan => "bright-cyan",
            Self::BrightWhite => "bright-white",
        }
    }

    /// Semantic token role this ANSI colour maps onto.
    #[must_use]
    pub const fn token_role(self) -> &'static str {
        match self {
            Self::Black | Self::BrightBlack => "faint",
            Self::Red | Self::BrightRed => "danger",
            Self::Green | Self::BrightGreen => "success",
            Self::Yellow | Self::BrightYellow => "warning",
            Self::Blue | Self::BrightBlue | Self::Cyan | Self::BrightCyan => "link",
            Self::Magenta | Self::BrightMagenta => "accent",
            Self::White => "muted",
            Self::BrightWhite => "text",
        }
    }

    /// Whether the bright variant adds bold weight.
    #[must_use]
    pub const fn bold(self) -> bool {
        matches!(
            self,
            Self::BrightRed
                | Self::BrightGreen
                | Self::BrightYellow
                | Self::BrightBlue
                | Self::BrightMagenta
                | Self::BrightCyan
                | Self::BrightWhite
        )
    }

    /// Resolve from an ANSI palette index.
    #[must_use]
    pub fn from_code(code: u8) -> Option<Self> {
        Self::ALL.into_iter().find(|colour| colour.code() == code)
    }
}

/// Resolved ANSI colour style.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AnsiStyle {
    pub code: u8,
    pub name: String,
    pub role: String,
    pub colour: String,
    pub bold: bool,
}

/// Shared button variant.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ButtonVariant {
    Primary,
    Secondary,
    Danger,
    Quiet,
    Disabled,
}

impl ButtonVariant {
    /// Every button variant in stable order.
    pub const ALL: [Self; 5] = [
        Self::Primary,
        Self::Secondary,
        Self::Danger,
        Self::Quiet,
        Self::Disabled,
    ];

    /// Canonical wire name.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Primary => "primary",
            Self::Secondary => "secondary",
            Self::Danger => "danger",
            Self::Quiet => "quiet",
            Self::Disabled => "disabled",
        }
    }

    /// Background token role.
    #[must_use]
    pub const fn bg_role(self) -> &'static str {
        match self {
            Self::Primary => "accent",
            Self::Secondary | Self::Quiet | Self::Disabled => "surface",
            Self::Danger => "danger",
        }
    }

    /// Foreground token role.
    #[must_use]
    pub const fn fg_role(self) -> &'static str {
        match self {
            Self::Primary | Self::Danger => "surface",
            Self::Secondary => "text",
            Self::Quiet => "muted",
            Self::Disabled => "faint",
        }
    }

    /// Border token role.
    #[must_use]
    pub const fn border_role(self) -> &'static str {
        match self {
            Self::Primary => "accent",
            Self::Danger => "danger",
            Self::Secondary | Self::Quiet | Self::Disabled => "border",
        }
    }
}

/// Resolved button style including focus ring.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ButtonStyle {
    pub variant: String,
    pub bg_role: String,
    pub fg_role: String,
    pub border_role: String,
    pub bg_colour: String,
    pub fg_colour: String,
    pub border_colour: String,
    pub focus_role: String,
    pub focus_colour: String,
    pub radius_px: u16,
    pub focus_ring_px: u16,
}

/// Resolved focus ring.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FocusRing {
    pub role: String,
    pub colour: String,
    pub width_px: u16,
    pub offset_px: u16,
}

/// Resolved status badge style.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BadgeStyle {
    pub tone: String,
    pub label: String,
    pub glyph: String,
    pub fg_role: String,
    pub bg_role: String,
    pub border_role: String,
    pub fg_colour: String,
    pub bg_colour: String,
    pub border_colour: String,
}

/// Typography token for one role.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TypographyToken {
    pub family: String,
    pub stack: String,
    pub line_height: String,
    pub tabular_numerals: bool,
}

/// Shared typography roles.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TypographyTokens {
    pub chrome: TypographyToken,
    pub prose: TypographyToken,
    pub code: TypographyToken,
    pub numeric: TypographyToken,
}

/// Shared responsive and DPI scale tokens.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResponsiveTokens {
    pub web_mobile_max_px: u16,
    pub web_tablet_min_px: u16,
    pub web_desktop_min_px: u16,
    pub tui_large: String,
    pub tui_medium: String,
    pub tui_compact: String,
    pub gui_sizes: Vec<String>,
    pub dpi_scales: Vec<String>,
}

fn role_colour(theme: &Theme, role: &str) -> String {
    theme
        .tokens
        .role(role)
        .unwrap_or(&theme.tokens.text)
        .to_owned()
}

/// Resolve one status style from the theme tokens.
#[must_use]
pub fn status_style(theme: &Theme, tone: StatusTone) -> StatusStyle {
    let role = tone.token_role();
    StatusStyle {
        tone: tone.as_str().to_owned(),
        label: tone.label().to_owned(),
        glyph: tone.glyph().to_owned(),
        role: role.to_owned(),
        colour: role_colour(theme, role),
    }
}

/// Resolve one semantic cell style from the theme tokens.
#[must_use]
pub fn semantic_cell_style(theme: &Theme, kind: SemanticCellKind) -> CellStyle {
    let diff = kind == SemanticCellKind::Diff;
    CellStyle {
        kind: kind.as_str().to_owned(),
        prefix: kind.prefix().to_owned(),
        text_role: kind.token_role().to_owned(),
        accent_role: kind.accent_role().to_owned(),
        background_role: kind.background_role().to_owned(),
        text_colour: role_colour(theme, kind.token_role()),
        accent_colour: role_colour(theme, kind.accent_role()),
        background_colour: role_colour(theme, kind.background_role()),
        diff_add_colour: diff.then(|| role_colour(theme, "diff-add")),
        diff_remove_colour: diff.then(|| role_colour(theme, "diff-remove")),
    }
}

/// Resolve one ANSI colour style from the theme tokens.
#[must_use]
pub fn ansi_style(theme: &Theme, colour: AnsiColour) -> AnsiStyle {
    let role = colour.token_role();
    AnsiStyle {
        code: colour.code(),
        name: colour.as_str().to_owned(),
        role: role.to_owned(),
        colour: role_colour(theme, role),
        bold: colour.bold(),
    }
}

/// Resolve one button style from the theme tokens.
#[must_use]
pub fn button_style(theme: &Theme, variant: ButtonVariant) -> ButtonStyle {
    ButtonStyle {
        variant: variant.as_str().to_owned(),
        bg_role: variant.bg_role().to_owned(),
        fg_role: variant.fg_role().to_owned(),
        border_role: variant.border_role().to_owned(),
        bg_colour: role_colour(theme, variant.bg_role()),
        fg_colour: role_colour(theme, variant.fg_role()),
        border_colour: role_colour(theme, variant.border_role()),
        focus_role: String::from("focus"),
        focus_colour: role_colour(theme, "focus"),
        radius_px: RADIUS_DESKTOP_PX,
        focus_ring_px: FOCUS_RING_WIDTH_PX,
    }
}

/// Resolve the shared focus ring from the theme tokens.
#[must_use]
pub fn focus_ring(theme: &Theme) -> FocusRing {
    FocusRing {
        role: String::from("focus"),
        colour: role_colour(theme, "focus"),
        width_px: FOCUS_RING_WIDTH_PX,
        offset_px: FOCUS_RING_OFFSET_PX,
    }
}

/// Resolve one status badge style from the theme tokens.
#[must_use]
pub fn badge_style(theme: &Theme, tone: StatusTone) -> BadgeStyle {
    let fg = tone.token_role();
    BadgeStyle {
        tone: tone.as_str().to_owned(),
        label: tone.label().to_owned(),
        glyph: tone.glyph().to_owned(),
        fg_role: fg.to_owned(),
        bg_role: String::from("surface-raised"),
        border_role: fg.to_owned(),
        fg_colour: role_colour(theme, fg),
        bg_colour: role_colour(theme, "surface-raised"),
        border_colour: role_colour(theme, fg),
    }
}

/// Shared typography tokens.
#[must_use]
pub fn typography_tokens() -> TypographyTokens {
    const SANS: &str =
        "'Instrument Sans', 'Noto Sans', 'DejaVu Sans', system-ui, -apple-system, sans-serif";
    const MONO: &str = "'JetBrains Mono', 'Fira Code', 'DejaVu Sans Mono', ui-monospace, monospace";
    let token =
        |family: &str, stack: &str, line_height: &str, tabular_numerals: bool| TypographyToken {
            family: family.to_owned(),
            stack: stack.to_owned(),
            line_height: line_height.to_owned(),
            tabular_numerals,
        };
    TypographyTokens {
        chrome: token("sans", SANS, "1.4", false),
        prose: token("sans", SANS, "1.4", false),
        code: token("mono", MONO, "1.2", true),
        numeric: token("mono", MONO, "1.4", true),
    }
}

/// Shared responsive and DPI scale tokens.
#[must_use]
pub fn responsive_tokens() -> ResponsiveTokens {
    ResponsiveTokens {
        web_mobile_max_px: 767,
        web_tablet_min_px: 768,
        web_desktop_min_px: 1280,
        tui_large: String::from("120x36"),
        tui_medium: String::from("80x24"),
        tui_compact: String::from("60x16"),
        gui_sizes: vec![
            String::from("1280x800"),
            String::from("1024x700"),
            String::from("800x600"),
        ],
        dpi_scales: vec![
            String::from("1.0"),
            String::from("1.5"),
            String::from("2.0"),
        ],
    }
}

/// Deterministic token snapshot consumed by surface parity tests.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TokenSnapshot {
    pub schema: String,
    pub theme: String,
    pub dark: bool,
    pub roles: BTreeMap<String, String>,
    pub typography: TypographyTokens,
    pub spacing_px: Vec<u16>,
    pub radius_desktop_px: u16,
    pub radius_chrome_px: u16,
    pub touch_target_min_px: u16,
    pub keyboard_target_min_px: u16,
    pub focus: FocusRing,
    pub motion: MotionTokens,
    pub responsive: ResponsiveTokens,
    pub statuses: BTreeMap<String, StatusStyle>,
    pub ansi: BTreeMap<String, AnsiStyle>,
    pub cells: BTreeMap<String, CellStyle>,
    pub buttons: BTreeMap<String, ButtonStyle>,
    pub badges: BTreeMap<String, BadgeStyle>,
}

/// Build the deterministic token snapshot for one theme.
#[must_use]
pub fn snapshot(theme: &Theme) -> TokenSnapshot {
    let roles = TOKEN_ROLE_NAMES
        .into_iter()
        .filter_map(|role| {
            theme
                .tokens
                .role(role)
                .map(|colour| (role.to_owned(), colour.to_owned()))
        })
        .collect();
    let statuses = StatusTone::ALL
        .into_iter()
        .map(|tone| (tone.as_str().to_owned(), status_style(theme, tone)))
        .collect();
    let ansi = AnsiColour::ALL
        .into_iter()
        .map(|colour| (colour.as_str().to_owned(), ansi_style(theme, colour)))
        .collect();
    let cells = SemanticCellKind::ALL
        .into_iter()
        .map(|kind| (kind.as_str().to_owned(), semantic_cell_style(theme, kind)))
        .collect();
    let buttons = ButtonVariant::ALL
        .into_iter()
        .map(|variant| (variant.as_str().to_owned(), button_style(theme, variant)))
        .collect();
    let badges = StatusTone::ALL
        .into_iter()
        .map(|tone| (tone.as_str().to_owned(), badge_style(theme, tone)))
        .collect();
    TokenSnapshot {
        schema: String::from("replen.ui-tokens.v1"),
        theme: theme.name.clone(),
        dark: theme.dark,
        roles,
        typography: typography_tokens(),
        spacing_px: SPACING_SCALE_PX.to_vec(),
        radius_desktop_px: RADIUS_DESKTOP_PX,
        radius_chrome_px: RADIUS_CHROME_PX,
        touch_target_min_px: TOUCH_TARGET_MIN_PX,
        keyboard_target_min_px: KEYBOARD_TARGET_MIN_PX,
        focus: focus_ring(theme),
        motion: motion_tokens(),
        responsive: responsive_tokens(),
        statuses,
        ansi,
        cells,
        buttons,
        badges,
    }
}

/// Serialize the deterministic token snapshot as pretty JSON.
///
/// # Errors
///
/// Returns a serialization error when the snapshot cannot be encoded.
pub fn snapshot_json(theme: &Theme) -> Result<String, serde_json::Error> {
    serde_json::to_string_pretty(&snapshot(theme))
}

/// Render one theme as a Web CSS custom-property adapter block.
#[must_use]
pub fn css_custom_properties(theme: &Theme) -> String {
    let mut out = format!("[data-theme='{}'] {{\n", theme.name);
    for role in TOKEN_ROLE_NAMES {
        if let Some(value) = theme.tokens.role(role) {
            out.push_str("  --");
            out.push_str(role);
            out.push_str(": ");
            out.push_str(value);
            out.push_str(";\n");
        }
    }
    out.push_str("  color-scheme: ");
    out.push_str(if theme.dark { "dark" } else { "light" });
    out.push_str(";\n}\n");
    out
}

/// Validate a theme's colours, critical contrast pairs and focus ring.
///
/// # Errors
///
/// Returns the first malformed colour or low-contrast pair.
pub fn validate_theme(theme: &Theme) -> Result<(), ThemeError> {
    theme.tokens.validate()?;
    for (foreground, background, minimum) in [
        ("text", "bg", 4.5),
        ("text", "surface", 4.5),
        ("text", "surface-raised", 4.5),
        ("muted", "bg", 3.0),
        ("faint", "bg", 2.0),
        ("accent", "bg", 3.0),
        ("success", "bg", 3.0),
        ("warning", "bg", 3.0),
        ("danger", "bg", 3.0),
        ("link", "bg", 3.0),
        ("focus", "bg", 3.0),
        ("focus", "surface", 3.0),
        ("selection", "bg", 1.0),
    ] {
        let ratio = theme.tokens.contrast(foreground, background)?;
        if ratio < minimum {
            return Err(ThemeError::LowContrast {
                role: format!("{foreground}/{background}"),
                ratio,
                minimum,
            });
        }
    }
    Ok(())
}
