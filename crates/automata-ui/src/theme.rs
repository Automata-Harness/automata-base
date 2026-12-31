//! Semantic colour roles, bundled themes and WCAG contrast checks.

use std::collections::BTreeMap;

mod tinty;

use serde::{Deserialize, Serialize};

/// The sixteen semantic colour roles every Automata UI theme defines.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Tokens {
    pub bg: String,
    pub surface: String,
    pub text: String,
    pub muted: String,
    pub faint: String,
    pub accent: String,
    pub success: String,
    pub warning: String,
    pub danger: String,
    pub border: String,
    pub diff_add: String,
    pub diff_remove: String,
    pub selection: String,
    pub surface_raised: String,
    pub focus: String,
    pub link: String,
}

impl Tokens {
    /// Resolve one role by its kebab/snake name.
    #[must_use]
    pub fn role(&self, role: &str) -> Option<&str> {
        Some(match role {
            "bg" => &self.bg,
            "surface" => &self.surface,
            "text" => &self.text,
            "muted" => &self.muted,
            "faint" => &self.faint,
            "accent" => &self.accent,
            "success" => &self.success,
            "warning" => &self.warning,
            "danger" => &self.danger,
            "border" => &self.border,
            "diff-add" | "diff_add" => &self.diff_add,
            "diff-remove" | "diff_remove" => &self.diff_remove,
            "selection" => &self.selection,
            "surface-raised" | "surface_raised" => &self.surface_raised,
            "focus" => &self.focus,
            "link" => &self.link,
            _ => return None,
        })
    }

    /// Validate every colour is a six-digit RGB hex string.
    ///
    /// # Errors
    ///
    /// Returns the first malformed role name and value.
    pub fn validate(&self) -> Result<(), ThemeError> {
        for (name, value) in [
            ("bg", &self.bg),
            ("surface", &self.surface),
            ("text", &self.text),
            ("muted", &self.muted),
            ("faint", &self.faint),
            ("accent", &self.accent),
            ("success", &self.success),
            ("warning", &self.warning),
            ("danger", &self.danger),
            ("border", &self.border),
            ("diff-add", &self.diff_add),
            ("diff-remove", &self.diff_remove),
            ("selection", &self.selection),
            ("surface-raised", &self.surface_raised),
            ("focus", &self.focus),
            ("link", &self.link),
        ] {
            parse_hex(value).map_err(|reason| ThemeError::BadColour {
                role: name.to_owned(),
                value: value.clone(),
                reason,
            })?;
        }
        Ok(())
    }

    /// The WCAG contrast ratio between two roles.
    ///
    /// # Errors
    ///
    /// Returns an error when either role is unknown or malformed.
    pub fn contrast(&self, left: &str, right: &str) -> Result<f64, ThemeError> {
        let a = self
            .role(left)
            .ok_or_else(|| ThemeError::UnknownRole(left.to_owned()))?;
        let b = self
            .role(right)
            .ok_or_else(|| ThemeError::UnknownRole(right.to_owned()))?;
        let a = relative_luminance(parse_hex(a).map_err(|reason| ThemeError::BadColour {
            role: left.to_owned(),
            value: a.to_owned(),
            reason,
        })?);
        let b = relative_luminance(parse_hex(b).map_err(|reason| ThemeError::BadColour {
            role: right.to_owned(),
            value: b.to_owned(),
            reason,
        })?);
        let (light, dark) = if a >= b { (a, b) } else { (b, a) };
        Ok((light + 0.05) / (dark + 0.05))
    }
}

/// AST syntax-colouring roles derived from a theme's semantic palette.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyntaxTokens {
    pub keyword: String,
    pub string: String,
    pub comment: String,
    pub number: String,
    pub function: String,
    pub type_name: String,
    pub operator: String,
    pub constant: String,
    pub variable: String,
    pub punctuation: String,
}

impl SyntaxTokens {
    /// Derive rich syntax colours from the base semantic palette.
    #[must_use]
    pub fn from_tokens(tokens: &Tokens) -> Self {
        Self {
            keyword: tokens.accent.clone(),
            string: tokens.success.clone(),
            comment: tokens.faint.clone(),
            number: tokens.warning.clone(),
            function: tokens.link.clone(),
            type_name: tokens.warning.clone(),
            operator: tokens.muted.clone(),
            constant: tokens.warning.clone(),
            variable: tokens.text.clone(),
            punctuation: tokens.muted.clone(),
        }
    }

    /// Validate every syntax colour is a six-digit RGB hex string.
    ///
    /// # Errors
    ///
    /// Returns the first malformed role name and value.
    pub fn validate(&self) -> Result<(), ThemeError> {
        for (name, value) in [
            ("syntax.keyword", &self.keyword),
            ("syntax.string", &self.string),
            ("syntax.comment", &self.comment),
            ("syntax.number", &self.number),
            ("syntax.function", &self.function),
            ("syntax.type-name", &self.type_name),
            ("syntax.operator", &self.operator),
            ("syntax.constant", &self.constant),
            ("syntax.variable", &self.variable),
            ("syntax.punctuation", &self.punctuation),
        ] {
            parse_hex(value).map_err(|reason| ThemeError::BadColour {
                role: name.to_owned(),
                value: value.clone(),
                reason,
            })?;
        }
        Ok(())
    }

    /// Resolve one syntax role by name.
    #[must_use]
    pub fn role(&self, role: &str) -> Option<&str> {
        Some(match role {
            "keyword" => &self.keyword,
            "string" => &self.string,
            "comment" => &self.comment,
            "number" => &self.number,
            "function" => &self.function,
            "type-name" | "type_name" => &self.type_name,
            "operator" => &self.operator,
            "constant" => &self.constant,
            "variable" => &self.variable,
            "punctuation" => &self.punctuation,
            _ => return None,
        })
    }
}
/// One resolved syntax role style: foreground colour plus display attributes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "SyntaxStyle is the serialized theme style record; each attribute is independent"
)]
pub struct SyntaxStyle {
    pub fg: String,
    /// Optional highlight background for this AST symbol style.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bg: Option<String>,
    #[serde(default)]
    pub bold: bool,
    #[serde(default)]
    pub italic: bool,
    #[serde(default)]
    pub underline: bool,
    #[serde(default)]
    pub dim: bool,
    #[serde(default)]
    pub reverse: bool,
}

impl SyntaxStyle {
    /// Validate foreground and optional highlight background colours.
    ///
    /// # Errors
    /// Returns a colour error naming the syntax role and value.
    pub fn validate(&self, role: &str) -> Result<(), ThemeError> {
        parse_hex(&self.fg).map_err(|reason| ThemeError::BadColour {
            role: format!("syntax.{role}"),
            value: self.fg.clone(),
            reason,
        })?;
        if let Some(bg) = &self.bg {
            parse_hex(bg).map_err(|reason| ThemeError::BadColour {
                role: format!("syntax.{role}.bg"),
                value: bg.clone(),
                reason,
            })?;
        }
        Ok(())
    }
}

/// Every AST syntax role a theme resolves, in stable order.
pub const SYNTAX_ROLE_NAMES: [&str; 43] = [
    "keyword",
    "keyword.control",
    "keyword.function",
    "keyword.type",
    "string",
    "string.escape",
    "string.regex",
    "comment",
    "comment.doc",
    "number",
    "number.float",
    "constant",
    "constant.builtin",
    "function",
    "function.definition",
    "function.method",
    "function.call",
    "function.builtin",
    "type",
    "type.definition",
    "type.builtin",
    "type.parameter",
    "variable",
    "variable.definition",
    "variable.parameter",
    "variable.member",
    "property",
    "attribute",
    "decorator",
    "operator",
    "operator.keyword",
    "punctuation",
    "delimiter",
    "markup",
    "markup.heading",
    "markup.link",
    "markup.code",
    "markup.quote",
    "markup.list",
    "tag",
    "tag.attribute",
    "special",
    "invalid",
];

fn mix_hex(left: &str, right: &str, amount: f64) -> String {
    let Ok((lr, lg, lb)) = crate::colour::rgb_from_hex(left) else {
        return left.to_owned();
    };
    let Ok((rr, rg, rb)) = crate::colour::rgb_from_hex(right) else {
        return left.to_owned();
    };
    crate::colour::hex_from_rgb(crate::colour::mix((lr, lg, lb), (rr, rg, rb), amount))
}

/// Resolve a syntax style from the theme's token and syntax palettes.
///
/// Every AST symbol kind receives its own foreground, attribute combination
/// and optional highlight background so custom themes can override any role.
#[expect(
    clippy::too_many_lines,
    reason = "one role table for every AST symbol style"
)]
#[must_use]
pub fn derived_syntax_style(tokens: &Tokens, syntax: &SyntaxTokens, role: &str) -> SyntaxStyle {
    let normal = role.replace('_', "-");
    let style = |fg: &str,
                 bg: Option<String>,
                 bold: bool,
                 italic: bool,
                 underline: bool,
                 dim: bool,
                 reverse: bool| {
        SyntaxStyle {
            fg: fg.to_owned(),
            bg,
            bold,
            italic,
            underline,
            dim,
            reverse,
        }
    };
    let highlight = |colour: &str, amount: f64| Some(mix_hex(&tokens.bg, colour, amount));
    match normal.as_str() {
        "keyword" => return style(&syntax.keyword, None, true, false, false, false, false),
        "keyword.control" => {
            return style(
                &mix_hex(&syntax.keyword, &tokens.link, 0.35),
                None,
                true,
                false,
                false,
                false,
                false,
            );
        }
        "keyword.function" => {
            return style(
                &mix_hex(&syntax.keyword, &syntax.function, 0.35),
                None,
                true,
                false,
                true,
                false,
                false,
            );
        }
        "keyword.type" => {
            return style(
                &mix_hex(&syntax.keyword, &syntax.type_name, 0.35),
                None,
                true,
                true,
                false,
                false,
                false,
            );
        }
        "string" => return style(&syntax.string, None, false, false, false, false, false),
        "string.escape" => {
            return style(
                &mix_hex(&syntax.string, &tokens.warning, 0.35),
                None,
                true,
                false,
                false,
                false,
                false,
            );
        }
        "string.regex" => {
            return style(
                &mix_hex(&syntax.string, &tokens.danger, 0.25),
                None,
                false,
                true,
                false,
                false,
                false,
            );
        }
        "comment" => return style(&syntax.comment, None, false, true, false, false, false),
        "comment.doc" => return style(&syntax.comment, None, true, true, false, false, false),
        "number" => return style(&syntax.number, None, false, false, false, false, false),
        "number.float" => {
            return style(
                &mix_hex(&syntax.number, &tokens.warning, 0.25),
                None,
                false,
                false,
                true,
                false,
                false,
            );
        }
        "constant" => return style(&syntax.constant, None, true, false, false, false, false),
        "constant.builtin" => {
            return style(
                &mix_hex(&syntax.constant, &tokens.accent, 0.3),
                highlight(&tokens.accent, 0.08),
                true,
                false,
                false,
                false,
                false,
            );
        }
        "function" => return style(&syntax.function, None, false, false, false, false, false),
        "function.definition" => {
            return style(
                &mix_hex(&syntax.function, &tokens.accent, 0.18),
                None,
                true,
                false,
                true,
                false,
                false,
            );
        }
        "function.call" => {
            return style(&syntax.function, None, false, true, true, false, false);
        }
        "function.method" | "function.builtin" => {
            return style(
                &mix_hex(&syntax.function, &tokens.accent, 0.25),
                None,
                true,
                true,
                false,
                false,
                false,
            );
        }
        "type" | "type-name" => {
            return style(&syntax.type_name, None, false, false, false, false, false);
        }
        "type.definition" => {
            return style(&syntax.type_name, None, true, false, true, false, false);
        }
        "type.builtin" => {
            return style(
                &mix_hex(&syntax.type_name, &tokens.danger, 0.25),
                None,
                true,
                false,
                false,
                false,
                false,
            );
        }
        "type.parameter" => {
            return style(
                &mix_hex(&syntax.type_name, &tokens.accent, 0.25),
                None,
                false,
                true,
                false,
                false,
                false,
            );
        }
        "variable" => return style(&syntax.variable, None, false, false, false, false, false),
        "variable.definition" => {
            return style(&syntax.variable, None, true, false, false, false, false);
        }
        "variable.parameter" => {
            return style(&syntax.variable, None, false, true, false, false, false);
        }
        "variable.member" => {
            return style(
                &mix_hex(&syntax.variable, &tokens.link, 0.25),
                None,
                false,
                false,
                false,
                false,
                false,
            );
        }
        "property" => {
            return style(
                &mix_hex(&syntax.variable, &tokens.accent, 0.25),
                None,
                true,
                false,
                false,
                false,
                false,
            );
        }
        "attribute" | "decorator" => {
            return style(
                &mix_hex(&syntax.keyword, &tokens.warning, 0.4),
                None,
                false,
                true,
                false,
                false,
                false,
            );
        }
        "operator" => return style(&syntax.operator, None, true, false, false, false, false),
        "operator.keyword" => {
            return style(
                &mix_hex(&syntax.operator, &syntax.keyword, 0.35),
                None,
                true,
                true,
                false,
                false,
                false,
            );
        }
        "punctuation" => return style(&syntax.punctuation, None, false, false, false, true, false),
        "delimiter" => {
            return style(
                &mix_hex(&syntax.punctuation, &tokens.text, 0.25),
                None,
                false,
                false,
                false,
                true,
                false,
            );
        }
        "markup" => return style(&tokens.link, None, true, false, true, false, false),
        "markup.heading" => {
            return style(
                &tokens.link,
                highlight(&tokens.link, 0.12),
                true,
                false,
                true,
                false,
                false,
            );
        }
        "markup.link" => return style(&tokens.link, None, false, true, true, false, false),
        "markup.code" => {
            return style(
                &mix_hex(&tokens.link, &tokens.success, 0.3),
                None,
                true,
                false,
                false,
                false,
                false,
            );
        }
        "markup.quote" => return style(&tokens.muted, None, false, true, false, false, false),
        "markup.list" => return style(&tokens.accent, None, true, false, false, false, false),
        "tag" => return style(&tokens.danger, None, true, false, false, false, false),
        "tag.attribute" => {
            return style(
                &mix_hex(&tokens.danger, &tokens.warning, 0.3),
                None,
                false,
                true,
                false,
                false,
                false,
            );
        }
        "special" => {
            return style(
                &tokens.warning,
                highlight(&tokens.warning, 0.1),
                true,
                true,
                false,
                false,
                false,
            );
        }
        "invalid" => {
            return style(
                &tokens.danger,
                highlight(&tokens.danger, 0.18),
                true,
                false,
                true,
                false,
                false,
            );
        }
        other => {
            let base = other.split('.').next().unwrap_or("variable");
            if base != other {
                return derived_syntax_style(tokens, syntax, base);
            }
        }
    }
    style(&syntax.variable, None, false, false, false, false, false)
}

type StyleSignature = (String, Option<String>, bool, bool, bool, bool, bool);

/// Build the complete derived role table, disambiguating roles whose
/// preferred foreground/attribute signature collides in a given theme.
#[must_use]
pub fn resolved_syntax_styles(
    tokens: &Tokens,
    syntax: &SyntaxTokens,
) -> BTreeMap<String, SyntaxStyle> {
    let mut out: BTreeMap<String, SyntaxStyle> = BTreeMap::new();
    let mut used: std::collections::BTreeSet<StyleSignature> = std::collections::BTreeSet::new();
    for role in SYNTAX_ROLE_NAMES {
        let mut style = derived_syntax_style(tokens, syntax, role);
        let sig = |item: &SyntaxStyle| {
            (
                item.fg.to_ascii_lowercase(),
                item.bg.as_deref().map(str::to_ascii_lowercase),
                item.bold,
                item.italic,
                item.underline,
                item.dim,
                item.reverse,
            )
        };
        if used.contains(&sig(&style)) {
            let base = style.clone();
            let mut chosen = None;
            for mask in 1u8..64 {
                let mut candidate = base.clone();
                if mask & 1 != 0 {
                    candidate.bold = true;
                }
                if mask & 2 != 0 {
                    candidate.italic = true;
                }
                if mask & 4 != 0 {
                    candidate.underline = true;
                }
                if mask & 8 != 0 {
                    candidate.dim = true;
                }
                if mask & 16 != 0 {
                    candidate.reverse = true;
                }
                if mask & 32 != 0 && candidate.bg.is_none() {
                    candidate.bg = Some(mix_hex(&tokens.bg, &base.fg, 0.1));
                }
                if !used.contains(&sig(&candidate)) {
                    chosen = Some(candidate);
                    break;
                }
            }
            if let Some(candidate) = chosen {
                style = candidate;
            }
        }
        used.insert(sig(&style));
        out.insert(role.to_owned(), style);
    }
    out
}

struct ResolvedStylesCacheKey {
    tokens: Tokens,
    syntax: SyntaxTokens,
}

thread_local! {
    static RESOLVED_STYLES_CACHE: std::cell::RefCell<
        Option<(ResolvedStylesCacheKey, BTreeMap<String, SyntaxStyle>)>,
    > = const { std::cell::RefCell::new(None) };
}

impl Theme {
    /// Resolve one syntax role, honoring per-role overrides and longest-prefix
    /// fallback (`function.method` falls back to `function`).
    #[must_use]
    pub fn syntax_style(&self, role: &str) -> SyntaxStyle {
        let mut probe = role.replace('_', "-");
        loop {
            if let Some(style) = self.syntax_styles.get(&probe) {
                return style.clone();
            }
            if let Some((parent, _)) = probe.rsplit_once('.') {
                probe = parent.to_owned();
            } else {
                break;
            }
        }
        let normalized = role.replace('_', "-");
        let alias = match normalized.as_str() {
            "type-name" => "type",
            "variable.other.member" => "variable.member",
            other => other,
        };
        // `syntax_styles` usually carries only per-role overrides, so most
        // token roles land here. Rebuilding the complete resolved role table
        // per token made syntax-heavy renders and DebugRaw extremely costly;
        // reuse one resolved table per thread and theme palette.
        let cached = RESOLVED_STYLES_CACHE.with(|cell| {
            let mut slot = cell.borrow_mut();
            let hit = slot
                .as_ref()
                .is_some_and(|(key, _)| key.tokens == self.tokens && key.syntax == self.syntax);
            if !hit {
                *slot = Some((
                    ResolvedStylesCacheKey {
                        tokens: self.tokens.clone(),
                        syntax: self.syntax.clone(),
                    },
                    resolved_syntax_styles(&self.tokens, &self.syntax),
                ));
            }
            let mut fallback = alias.to_owned();
            let resolved = slot.as_ref().map(|(_, styles)| styles)?;
            loop {
                if let Some(style) = resolved.get(&fallback) {
                    return Some(style.clone());
                }
                if let Some((parent, _)) = fallback.rsplit_once('.') {
                    fallback = parent.to_owned();
                } else {
                    return None;
                }
            }
        });
        cached.unwrap_or_else(|| derived_syntax_style(&self.tokens, &self.syntax, alias))
    }
}

/// True for retired sidebar-era built-in style ids that must not come back
/// through plugin control. Pulse is the only remaining built-in style.
#[must_use]
pub fn is_retired_style_name(name: &str) -> bool {
    matches!(
        name,
        "loom"
            | "folio"
            | "signal"
            | "atrium"
            | "foundry"
            | "nocturne"
            | "ayu-slate"
            | "paper-editorial"
            | "phosphor-lab"
            | "orchid-blueprint"
            | "nord-fjord"
            | "gruvbox-cabin"
            | "solarized-daylight"
            | "tokyo-signal"
            | "mono-press"
            | "ember-atelier"
            | "cobalt-ledger"
            | "rose-dusk"
            | "verdant-field"
            | "base16-tomorrow"
    )
}

/// A named theme.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Theme {
    pub name: String,
    pub label: String,
    pub description: String,
    pub dark: bool,
    pub tokens: Tokens,
    pub syntax: SyntaxTokens,
    /// Optional per-role syntax style overrides (canonical role names).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub syntax_styles: BTreeMap<String, SyntaxStyle>,
}

/// Failure while validating or selecting a theme.
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum ThemeError {
    #[error("unknown theme role '{0}'")]
    UnknownRole(String),
    #[error("theme role '{role}' has invalid colour '{value}': {reason}")]
    BadColour {
        role: String,
        value: String,
        reason: String,
    },
    #[error("theme '{0}' does not exist")]
    UnknownTheme(String),
    #[error("theme '{role}' pair contrast {ratio:.2} is below {minimum:.2}")]
    LowContrast {
        role: String,
        ratio: f64,
        minimum: f64,
    },
}

fn parse_hex(value: &str) -> Result<[u8; 3], String> {
    let raw = value
        .strip_prefix('#')
        .ok_or_else(|| String::from("missing #"))?;
    if raw.len() != 6 || !raw.is_ascii() {
        return Err(String::from("expected six hex digits"));
    }
    let byte = |start: usize| -> Result<u8, String> {
        u8::from_str_radix(&raw[start..start + 2], 16).map_err(|_| String::from("not hexadecimal"))
    };
    Ok([byte(0)?, byte(2)?, byte(4)?])
}

#[expect(
    clippy::suboptimal_flops,
    reason = "the WCAG luminance formula is written as the published weighted sum"
)]
fn relative_luminance(rgb: [u8; 3]) -> f64 {
    let linear = |channel: u8| {
        let value = f64::from(channel) / 255.0;
        if value <= 0.039_28 {
            value / 12.92
        } else {
            ((value + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * linear(rgb[0]) + 0.7152 * linear(rgb[1]) + 0.0722 * linear(rgb[2])
}

/// The bundled theme catalog.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ThemeCatalog {
    themes: Vec<Theme>,
    default: String,
}

impl ThemeCatalog {
    /// The built-in themes: Ayu Dark is the product default.
    #[must_use]
    #[expect(
        clippy::too_many_lines,
        reason = "the bundled catalog is one table of themes; splitting it would hide the palette list"
    )]
    pub fn bundled() -> Self {
        let mut themes = vec![
            theme(
                "ayu-dark",
                "Ayu Dark",
                "Ink-blue working notebook",
                true,
                [
                    "#0d1017", "#10141c", "#bfbdb6", "#626a73", "#565b66", "#e6b450", "#7fd962",
                    "#ffb454", "#d95757", "#1b1f29", "#7fd962", "#d95757", "#475266", "#141821",
                    "#e6b450", "#59c2ff",
                ],
            ),
            theme(
                "ayu-light",
                "Ayu Light",
                "Warm daylight working notebook",
                false,
                [
                    "#f7f5f0", "#ffffff", "#1f2328", "#57606a", "#8c959f", "#1f6feb", "#1a7f37",
                    "#9a6700", "#cf222e", "#d0d7de", "#1a7f37", "#cf222e", "#b6d4fe", "#ffffff",
                    "#1f6feb", "#0969da",
                ],
            ),
            theme(
                "ayumi",
                "Ayumi",
                "Soft slate with teal focus",
                true,
                [
                    "#0f1419", "#151b22", "#d8dee9", "#6b7785", "#56616d", "#88c0d0", "#a3be8c",
                    "#ebcb8b", "#bf616a", "#222a33", "#a3be8c", "#bf616a", "#3b4a5a", "#1b232c",
                    "#88c0d0", "#81a1c1",
                ],
            ),
            theme(
                "ember",
                "Ember",
                "Warm charcoal and ember accent",
                true,
                [
                    "#17110e", "#211813", "#e8ddd4", "#8a776a", "#6d5d52", "#ff9d5c", "#9ccf7a",
                    "#f6c177", "#ef6f6c", "#33241d", "#9ccf7a", "#ef6f6c", "#5a3f3a", "#2a1d17",
                    "#ff9d5c", "#7dcfff",
                ],
            ),
            theme(
                "signal",
                "Signal",
                "Pulse black chassis with cyan accent and magenta links",
                true,
                [
                    "#020203", "#09090b", "#ededef", "#a0a0a8", "#6c6c74", "#5ad8e6", "#3ecf8e",
                    "#f5a524", "#ff6166", "#1c1d23", "#3ecf8e", "#ff6166", "#242031", "#101013",
                    "#5ad8e6", "#f068c8",
                ],
            ),
            theme(
                "paper",
                "Paper",
                "Editorial paper with oxblood accent",
                false,
                [
                    "#f6f1e7", "#fffdf8", "#2d2419", "#6f6251", "#988a75", "#8c2f39", "#3f6f4f",
                    "#9a6a1c", "#a12a2a", "#d8ccb8", "#3f6f4f", "#a12a2a", "#ead8b8", "#fffaf0",
                    "#8c2f39", "#1f5f8f",
                ],
            ),
            theme(
                "monochrome",
                "Monochrome",
                "Accessible single-ink contrast",
                true,
                [
                    "#000000", "#111111", "#f5f5f5", "#b8b8b8", "#8a8a8a", "#ffffff", "#ffffff",
                    "#ffffff", "#ffffff", "#333333", "#ffffff", "#ffffff", "#4a4a4a", "#181818",
                    "#ffffff", "#ffffff",
                ],
            ),
            theme(
                "tokyo-night",
                "Tokyo Night",
                "Electric blue after-hours editor",
                true,
                [
                    "#1a1b26", "#24283b", "#c0caf5", "#7a84a8", "#565f89", "#7aa2f7", "#9ece6a",
                    "#e0af68", "#f7768e", "#2f3549", "#9ece6a", "#f7768e", "#33467c", "#1f2335",
                    "#7aa2f7", "#7dcfff",
                ],
            ),
            theme(
                "catppuccin-mocha",
                "Catppuccin Mocha",
                "Soft pastel night",
                true,
                [
                    "#1e1e2e", "#181825", "#cdd6f4", "#6c7086", "#585b70", "#89b4fa", "#a6e3a1",
                    "#f9e2af", "#f38ba8", "#313244", "#a6e3a1", "#f38ba8", "#45475a", "#242938",
                    "#89b4fa", "#89dceb",
                ],
            ),
            theme(
                "catppuccin-latte",
                "Catppuccin Latte",
                "Soft pastel daylight",
                false,
                [
                    "#eff1f5", "#e6e9ef", "#4c4f69", "#6c6f85", "#9ca0b0", "#1e66f5", "#2e7d1f",
                    "#9a5b00", "#d20f39", "#ccd0da", "#2e7d1f", "#d20f39", "#bcc0cc", "#ffffff",
                    "#1e66f5", "#186e7f",
                ],
            ),
            theme(
                "gruvbox-dark",
                "Gruvbox Dark",
                "Warm retro terminal",
                true,
                [
                    "#282828", "#3c3836", "#ebdbb2", "#a89984", "#7c6f64", "#fabd2f", "#b8bb26",
                    "#fe8019", "#fb4934", "#504945", "#b8bb26", "#fb4934", "#504945", "#32302f",
                    "#fabd2f", "#83a598",
                ],
            ),
            theme(
                "nord",
                "Nord",
                "Arctic blue minimalism",
                true,
                [
                    "#2e3440", "#3b4252", "#eceff4", "#81a1c1", "#7b88a1", "#88c0d0", "#a3be8c",
                    "#ebcb8b", "#bf616a", "#434c5e", "#a3be8c", "#bf616a", "#4c566a", "#3b4252",
                    "#88c0d0", "#5e81ac",
                ],
            ),
            theme(
                "kanagawa",
                "Kanagawa",
                "Ink wash and ukiyo-e blues",
                true,
                [
                    "#1f1f28", "#2a2a37", "#dcd7ba", "#727169", "#54546d", "#7e9cd8", "#98bb6c",
                    "#e6c384", "#c34043", "#363646", "#98bb6c", "#c34043", "#2d4f67", "#223249",
                    "#7e9cd8", "#7fb4ca",
                ],
            ),
            theme(
                "rose-pine",
                "Rose Pine",
                "Muted botanical twilight",
                true,
                [
                    "#191724", "#1f1d2e", "#e0def4", "#908caa", "#6e6a86", "#c4a7e7", "#9ccfd8",
                    "#f6c177", "#eb6f92", "#26233a", "#9ccfd8", "#eb6f92", "#403d52", "#21202e",
                    "#c4a7e7", "#31748f",
                ],
            ),
            theme(
                "everforest",
                "Everforest",
                "Mossy forest calm",
                true,
                [
                    "#2d353b", "#343f44", "#d3c6aa", "#859289", "#7a8478", "#a7c080", "#a7c080",
                    "#dbbc7f", "#e67e80", "#475258", "#a7c080", "#e67e80", "#4f585e", "#3d484d",
                    "#a7c080", "#83c092",
                ],
            ),
            theme(
                "solarized-dark",
                "Solarized Dark",
                "Precision low-contrast classic",
                true,
                [
                    "#002b36", "#073642", "#eee8d5", "#839496", "#586e75", "#b58900", "#859900",
                    "#cb4b16", "#dc322f", "#073642", "#859900", "#dc322f", "#073642", "#073642",
                    "#b58900", "#268bd2",
                ],
            ),
            theme(
                "solarized-light",
                "Solarized Light",
                "Warm paper with cool ink",
                false,
                [
                    "#fdf6e3", "#eee8d5", "#4a5e63", "#586e75", "#839496", "#1a6fa8", "#5f6f00",
                    "#8a6700", "#b3261e", "#eee8d5", "#5f6f00", "#b3261e", "#eee8d5", "#fffaf0",
                    "#1a6fa8", "#1f7a82",
                ],
            ),
            styled_theme(
                "ayu-slate",
                "Ayu Slate",
                "Dark blue cockpit with cyan tabs and amber syntax",
                true,
                [
                    "#0b0e14", "#0c1119", "#d4deec", "#8fa1ba", "#6f8099", "#59c2ff", "#7fd962",
                    "#ffb454", "#f07178", "#1f2e44", "#7fd962", "#f07178", "#1a2a40", "#101a28",
                    "#59c2ff", "#ffd173",
                ],
                [
                    "#ff8f70", "#a5e075", "#60728a", "#ffd173", "#ffd173", "#ffd173", "#9fb0c9",
                    "#ffd173", "#d4deec", "#7a8aa3",
                ],
            ),
            styled_theme(
                "paper-editorial",
                "Paper Editorial",
                "Warm paper reading room with terracotta accent",
                false,
                [
                    "#f3eee5", "#fbf8f1", "#2d2822", "#6f6252", "#8a7c69", "#b4552d", "#356e4d",
                    "#8a5a12", "#a6463a", "#d8cdbc", "#356e4d", "#a6463a", "#eadfce", "#fffdf8",
                    "#b4552d", "#1f5f8f",
                ],
                [
                    "#a54524", "#46723d", "#8b7c68", "#72590a", "#72590a", "#72590a", "#6b5e4e",
                    "#72590a", "#2d2822", "#756957",
                ],
            ),
            styled_theme(
                "phosphor-lab",
                "Phosphor Lab",
                "Green CRT instrument terminal with amber highlights",
                true,
                [
                    "#07100c", "#0a1a12", "#cdebd8", "#7fae94", "#55836a", "#72f29b", "#72f29b",
                    "#ffd166", "#ff7b72", "#24563e", "#72f29b", "#ff7b72", "#1a3a2a", "#0c2117",
                    "#72f29b", "#ffd166",
                ],
                [
                    "#ff9f6e", "#8be28b", "#507d65", "#ffd166", "#ffd166", "#ffd166", "#86b49b",
                    "#ffd166", "#cdebd8", "#7fae94",
                ],
            ),
            styled_theme(
                "orchid-blueprint",
                "Orchid Blueprint",
                "Violet rail and persistent inspector with mint focus",
                true,
                [
                    "#0d0f1e", "#0a0c18", "#d8dcf7", "#838bb8", "#6f77a6", "#b18cff", "#6ee7a8",
                    "#ffc66d", "#ff7a90", "#2a315b", "#6ee7a8", "#ff7a90", "#25204a", "#171b36",
                    "#b18cff", "#4fe3c1",
                ],
                [
                    "#ff8fa3", "#7de3bd", "#6770a2", "#ffd28a", "#ffd28a", "#ffd28a", "#9aa2d2",
                    "#ffd28a", "#d8dcf7", "#838bb8",
                ],
            ),
        ];
        themes.extend(tinty::themes());
        Self {
            themes,
            default: String::from("signal"),
        }
    }

    /// All bundled themes.
    #[must_use]
    pub fn themes(&self) -> &[Theme] {
        &self.themes
    }

    /// The default theme name.
    #[must_use]
    pub fn default_name(&self) -> &str {
        &self.default
    }

    /// Look up one theme by name.
    ///
    /// # Errors
    ///
    /// Returns [`ThemeError::UnknownTheme`] when no theme has that name.
    pub fn get(&self, name: &str) -> Result<&Theme, ThemeError> {
        self.themes
            .iter()
            .find(|theme| theme.name == name)
            .ok_or_else(|| ThemeError::UnknownTheme(name.to_owned()))
    }

    /// Add or replace custom themes, validating colours and contrast pairs.
    ///
    /// # Errors
    /// Returns the first malformed colour or low-contrast pair in the extra
    /// themes. The catalog is left unchanged on error.
    pub fn with_extra(mut self, extra: Vec<Theme>) -> Result<Self, ThemeError> {
        for theme in extra {
            theme.tokens.validate()?;
            theme.syntax.validate()?;
            validate_contrast(&theme)?;
            if let Some(index) = self.themes.iter().position(|item| item.name == theme.name) {
                self.themes[index] = theme;
            } else {
                self.themes.push(theme);
            }
        }
        Ok(self)
    }

    /// Validate every theme's colours and critical contrast pairs.
    ///
    /// # Errors
    ///
    /// Returns the first bad colour or low-contrast pair.
    pub fn validate(&self) -> Result<(), ThemeError> {
        for theme in &self.themes {
            theme.tokens.validate()?;
            theme.syntax.validate()?;
            for (role, style) in &theme.syntax_styles {
                style.validate(role)?;
            }
            validate_contrast(theme)?;
        }
        Ok(())
    }
}

fn theme(name: &str, label: &str, description: &str, dark: bool, colours: [&str; 16]) -> Theme {
    let c = |index: usize| colours[index].to_owned();
    let tokens = Tokens {
        bg: c(0),
        surface: c(1),
        text: c(2),
        muted: c(3),
        faint: c(4),
        accent: c(5),
        success: c(6),
        warning: c(7),
        danger: c(8),
        border: c(9),
        diff_add: c(10),
        diff_remove: c(11),
        selection: c(12),
        surface_raised: c(13),
        focus: c(14),
        link: c(15),
    };
    let syntax = SyntaxTokens::from_tokens(&tokens);
    Theme {
        name: name.to_owned(),
        label: label.to_owned(),
        description: description.to_owned(),
        dark,
        tokens,
        syntax,
        syntax_styles: BTreeMap::new(),
    }
}
fn styled_theme(
    name: &str,
    label: &str,
    description: &str,
    dark: bool,
    colours: [&str; 16],
    syntax_colours: [&str; 10],
) -> Theme {
    let mut theme = theme(name, label, description, dark, colours);
    theme.syntax = SyntaxTokens {
        keyword: syntax_colours[0].to_owned(),
        string: syntax_colours[1].to_owned(),
        comment: syntax_colours[2].to_owned(),
        number: syntax_colours[3].to_owned(),
        function: syntax_colours[4].to_owned(),
        type_name: syntax_colours[5].to_owned(),
        operator: syntax_colours[6].to_owned(),
        constant: syntax_colours[7].to_owned(),
        variable: syntax_colours[8].to_owned(),
        punctuation: syntax_colours[9].to_owned(),
    };
    theme
}

fn validate_contrast(theme: &Theme) -> Result<(), ThemeError> {
    crate::tokens::validate_theme(theme)
}

#[cfg(test)]
mod tests {
    use super::ThemeCatalog;

    #[test]
    fn bundled_themes_validate_and_default_is_signal() {
        let catalog = ThemeCatalog::bundled();
        assert_eq!(catalog.default_name(), "signal");
        assert!(catalog.themes().len() >= 45);
        catalog.validate().expect("bundled themes pass contrast");
    }

    #[test]
    fn unknown_theme_is_refused() {
        let catalog = ThemeCatalog::bundled();
        assert!(catalog.get("missing").is_err());
    }
}
