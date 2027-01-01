//! Colour maths, Base16 mapping and terminal colour profiles.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::replen_ui::theme::{SyntaxTokens, Theme, ThemeError, ThemeMode, Tokens};

/// Output colour capability negotiated once at startup.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ColourProfile {
    /// 24-bit RGB (`38;2;r;g;b`).
    #[default]
    Truecolor,
    /// xterm 256-colour indexes (`38;5;n`).
    Ansi256,
    /// ANSI 16-colour SGR codes (`30..37`, `90..97`).
    Ansi16,
    /// No colour; selection uses reverse video and emphasis uses attributes.
    Mono,
}

impl ColourProfile {
    /// Parse a profile name.
    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "truecolor" | "24bit" | "24-bit" | "rgb" | "always" => Some(Self::Truecolor),
            "256" | "ansi256" | "256color" | "256-colour" | "256-color" => Some(Self::Ansi256),
            "16" | "ansi16" | "ansi" | "4bit" | "4-bit" => Some(Self::Ansi16),
            "mono" | "none" | "no-color" | "nocolor" | "never" | "plain" => Some(Self::Mono),
            _ => None,
        }
    }

    /// Detect the profile from the environment.
    #[must_use]
    pub fn detect() -> Self {
        if let Ok(value) = std::env::var("REPLEN_COLOR_PROFILE")
            && let Some(profile) = Self::parse(&value)
        {
            return profile;
        }
        if std::env::var_os("NO_COLOR").is_some() {
            return Self::Mono;
        }
        if let Ok(value) = std::env::var("COLORTERM") {
            let lowered = value.to_ascii_lowercase();
            if lowered.contains("truecolor") || lowered.contains("24bit") {
                return Self::Truecolor;
            }
        }
        if let Ok(term) = std::env::var("TERM") {
            let lowered = term.to_ascii_lowercase();
            if lowered == "dumb" {
                return Self::Mono;
            }
            if lowered.contains("256color") {
                return Self::Ansi256;
            }
            if lowered.contains("color")
                || lowered.contains("xterm")
                || lowered.contains("screen")
                || lowered.contains("tmux")
                || lowered.contains("kitty")
                || lowered.contains("alacritty")
            {
                return Self::Ansi16;
            }
        }
        Self::Ansi16
    }
}

/// Parse `#rrggbb` into RGB bytes.
///
/// # Errors
/// Returns a message when the value is not six hex digits.
pub fn rgb_from_hex(value: &str) -> Result<(u8, u8, u8), String> {
    let raw = value.strip_prefix('#').unwrap_or(value);
    if raw.len() != 6 || !raw.is_ascii() {
        return Err(String::from("expected #rrggbb"));
    }
    let byte = |start: usize| -> Result<u8, String> {
        u8::from_str_radix(&raw[start..start + 2], 16).map_err(|_| String::from("not hexadecimal"))
    };
    Ok((byte(0)?, byte(2)?, byte(4)?))
}

/// Format RGB bytes as `#rrggbb`.
#[must_use]
pub fn hex_from_rgb(rgb: (u8, u8, u8)) -> String {
    format!("#{:02x}{:02x}{:02x}", rgb.0, rgb.1, rgb.2)
}

fn linear(channel: u8) -> f64 {
    let value = f64::from(channel) / 255.0;
    if value <= 0.04045 {
        value / 12.92
    } else {
        ((value + 0.055) / 1.055).powf(2.4)
    }
}

/// WCAG relative luminance of an RGB triple.
#[must_use]
pub fn relative_luminance(rgb: (u8, u8, u8)) -> f64 {
    0.0722f64.mul_add(
        linear(rgb.2),
        0.7152f64.mul_add(linear(rgb.1), 0.2126 * linear(rgb.0)),
    )
}

/// WCAG contrast ratio between two RGB triples.
#[must_use]
pub fn contrast_ratio(left: (u8, u8, u8), right: (u8, u8, u8)) -> f64 {
    let a = relative_luminance(left);
    let b = relative_luminance(right);
    let (light, dark) = if a >= b { (a, b) } else { (b, a) };
    (light + 0.05) / (dark + 0.05)
}

fn rounded_channel(value: f64) -> u8 {
    let rounded = value.round();
    if rounded.is_nan() || rounded <= 0.0 {
        return 0;
    }
    if rounded >= 255.0 {
        return 255;
    }
    let mut low = 0u8;
    let mut high = 255u8;
    while low < high {
        let span = high - low;
        let mid = low + span / 2 + span % 2;
        if f64::from(mid) <= rounded {
            low = mid;
        } else {
            high = mid - 1;
        }
    }
    low
}

/// Mix two RGB triples: `t = 0` gives `a`, `t = 1` gives `b`.
#[must_use]
pub fn mix(a: (u8, u8, u8), b: (u8, u8, u8), t: f64) -> (u8, u8, u8) {
    let t = t.clamp(0.0, 1.0);
    let blend = |x: u8, y: u8| -> u8 {
        let value = (f64::from(y) - f64::from(x)).mul_add(t, f64::from(x));
        rounded_channel(value)
    };
    (blend(a.0, b.0), blend(a.1, b.1), blend(a.2, b.2))
}

/// Darken a colour towards black by `amount` (0..=1).
#[must_use]
pub fn shade(rgb: (u8, u8, u8), amount: f64) -> (u8, u8, u8) {
    mix(rgb, (0, 0, 0), amount)
}

/// Lighten a colour towards white by `amount` (0..=1).
#[must_use]
pub fn lift(rgb: (u8, u8, u8), amount: f64) -> (u8, u8, u8) {
    mix(rgb, (255, 255, 255), amount)
}

/// Pick the candidate with the higher contrast against `background`.
#[must_use]
pub fn on(background: (u8, u8, u8), dark: (u8, u8, u8), light: (u8, u8, u8)) -> (u8, u8, u8) {
    if contrast_ratio(background, dark) >= contrast_ratio(background, light) {
        dark
    } else {
        light
    }
}

const ANSI16: [(u8, u8, u8); 16] = [
    (0, 0, 0),
    (128, 0, 0),
    (0, 128, 0),
    (128, 128, 0),
    (0, 0, 128),
    (128, 0, 128),
    (0, 128, 128),
    (192, 192, 192),
    (128, 128, 128),
    (255, 0, 0),
    (0, 255, 0),
    (255, 255, 0),
    (0, 0, 255),
    (255, 0, 255),
    (0, 255, 255),
    (255, 255, 255),
];

const CUBE_LEVELS: [u8; 6] = [0, 95, 135, 175, 215, 255];

fn distance(a: (u8, u8, u8), b: (u8, u8, u8)) -> u32 {
    let dr = i32::from(a.0) - i32::from(b.0);
    let dg = i32::from(a.1) - i32::from(b.1);
    let db = i32::from(a.2) - i32::from(b.2);
    (2 * dr * dr + 4 * dg * dg + 3 * db * db)
        .max(0)
        .cast_unsigned()
}

/// Nearest ANSI 16-colour index (0..=15).
#[must_use]
pub fn nearest_ansi16(rgb: (u8, u8, u8)) -> u8 {
    let mut best = 0u8;
    let mut best_dist = u32::MAX;
    for (index, colour) in ANSI16.iter().enumerate() {
        let dist = distance(rgb, *colour);
        if dist < best_dist {
            best_dist = dist;
            best = u8::try_from(index).unwrap_or_default();
        }
    }
    best
}

/// RGB value of an xterm 256-colour index.
#[must_use]
pub fn xterm_rgb(index: u8) -> (u8, u8, u8) {
    if index < 16 {
        return ANSI16[usize::from(index)];
    }
    if index < 232 {
        let n = usize::from(index - 16);
        return (
            CUBE_LEVELS[n / 36],
            CUBE_LEVELS[(n % 36) / 6],
            CUBE_LEVELS[n % 6],
        );
    }
    let value = 8u8.saturating_add(10u8.saturating_mul(index - 232));
    (value, value, value)
}

/// Nearest xterm 256-colour index (16..=255).
#[must_use]
pub fn nearest_ansi256(rgb: (u8, u8, u8)) -> u8 {
    let mut best = 16u8;
    let mut best_dist = u32::MAX;
    for index in 16..=255u8 {
        let dist = distance(rgb, xterm_rgb(index));
        if dist < best_dist {
            best_dist = dist;
            best = index;
        }
    }
    best
}

/// Build a theme from a Base16 palette (`base00`..`base0F`).
///
/// # Errors
/// Returns a theme error when a required slot is missing or malformed.
pub fn theme_from_base16(
    name: &str,
    label: &str,
    description: &str,
    mode: ThemeMode,
    slots: &BTreeMap<String, String>,
) -> Result<Theme, ThemeError> {
    let slot = |key: &str| -> Result<String, ThemeError> {
        let value = slots.get(key).ok_or_else(|| ThemeError::BadColour {
            role: key.to_owned(),
            value: String::new(),
            reason: String::from("missing base16 slot"),
        })?;
        rgb_from_hex(value).map_err(|reason| ThemeError::BadColour {
            role: key.to_owned(),
            value: value.clone(),
            reason,
        })?;
        Ok(value.to_ascii_lowercase())
    };
    let tokens = Tokens {
        bg: slot("base00")?,
        surface: slot("base01")?,
        text: slot("base05")?,
        muted: slot("base04")?,
        faint: slot("base03")?,
        accent: slot("base0D")?,
        success: slot("base0B")?,
        warning: slot("base0A")?,
        danger: slot("base08")?,
        border: slot("base02")?,
        diff_add: slot("base0B")?,
        diff_remove: slot("base08")?,
        selection: slot("base02")?,
        surface_raised: slot("base02")?,
        focus: slot("base0D")?,
        link: slot("base0C")?,
    };
    let mut syntax = SyntaxTokens::from_tokens(&tokens);
    syntax.keyword = slot("base0E")?;
    syntax.number = slot("base09")?;
    syntax.constant = slot("base09")?;
    syntax.string = slot("base0B")?;
    syntax.comment = slot("base03")?;
    Ok(Theme {
        name: name.to_owned(),
        label: label.to_owned(),
        description: description.to_owned(),
        dark: mode.is_dark(),
        tokens,
        syntax,
        syntax_styles: BTreeMap::new(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn slots() -> BTreeMap<String, String> {
        [
            ("base00", "#1d1f21"),
            ("base01", "#282a2e"),
            ("base02", "#373b41"),
            ("base03", "#969896"),
            ("base04", "#b4b7b4"),
            ("base05", "#c5c8c6"),
            ("base06", "#e0e0e0"),
            ("base07", "#ffffff"),
            ("base08", "#cc6666"),
            ("base09", "#de935f"),
            ("base0A", "#f0c674"),
            ("base0B", "#b5bd68"),
            ("base0C", "#8abeb7"),
            ("base0D", "#81a2be"),
            ("base0E", "#b294bb"),
            ("base0F", "#a3685a"),
        ]
        .into_iter()
        .map(|(key, value)| (key.to_owned(), value.to_owned()))
        .collect()
    }

    #[test]
    fn base16_maps_tokens_roles_and_validates() {
        let theme = theme_from_base16("base16-tomorrow", "Tomorrow", "", ThemeMode::Dark, &slots())
            .unwrap_or_else(|error| panic!("{}: {error:?}", "base16 theme"));
        assert_eq!(theme.tokens.bg, "#1d1f21");
        assert_eq!(theme.tokens.accent, "#81a2be");
    }

    #[test]
    fn derived_colours_and_profiles() {
        let base = rgb_from_hex("#808080").unwrap_or_else(|error| panic!("{error:?}"));
        assert_eq!(shade(base, 1.0), (0, 0, 0));
        assert_eq!(lift(base, 1.0), (255, 255, 255));
        assert_eq!(mix(base, (255, 255, 255), 0.0), base);
        assert!(contrast_ratio((0, 0, 0), (255, 255, 255)) > 20.0);
        assert_eq!(on((255, 255, 255), (0, 0, 0), (255, 255, 255)), (0, 0, 0));
        assert_eq!(nearest_ansi256((255, 0, 0)), 196);
        assert_eq!(nearest_ansi16((255, 0, 0)), 9);
        assert_eq!(ColourProfile::parse("256"), Some(ColourProfile::Ansi256));
        assert_eq!(ColourProfile::parse("mono"), Some(ColourProfile::Mono));
        assert_eq!(ColourProfile::parse("nope"), None);
    }
}
