// SPDX-License-Identifier: MIT OR Apache-2.0
//! Embedded tinty-style base16 themes shared by every Automata surface.

use super::{SyntaxTokens, Theme, ThemeMode};

struct TintyScheme {
    name: &'static str,
    label: &'static str,
    description: &'static str,
    dark: bool,
    /// bg, surface, border, muted, faint, text, success, warning, danger, link, accent, keyword.
    colours: [&'static str; 12],
}

const SCHEMES: &[TintyScheme] = &[
    TintyScheme {
        name: "dracula",
        label: "Dracula",
        description: "Classic gothic violet on charcoal",
        dark: true,
        colours: [
            "#282a36", "#44475a", "#6272a4", "#7a7f9a", "#9aa5ce", "#f8f8f2", "#50fa7b", "#ffb86c",
            "#ff5555", "#8be9fd", "#bd93f9", "#ff79c6",
        ],
    },
    TintyScheme {
        name: "one-dark",
        label: "One Dark",
        description: "Atom balanced ink with blue functions",
        dark: true,
        colours: [
            "#282c34", "#353b45", "#3e4451", "#6e7681", "#8b92a1", "#abb2bf", "#98c379", "#e5c07b",
            "#e06c75", "#56b6c2", "#61afef", "#c678dd",
        ],
    },
    TintyScheme {
        name: "one-light",
        label: "One Light",
        description: "Bright laboratory with restrained colour",
        dark: false,
        colours: [
            "#fafafa", "#f0f0f1", "#e5e5e6", "#696c77", "#8c8f99", "#383a42", "#50a14f", "#b36b00",
            "#ca1243", "#0184bc", "#4078f2", "#a626a4",
        ],
    },
    TintyScheme {
        name: "monokai",
        label: "Monokai",
        description: "Loud yellow and magenta classic",
        dark: true,
        colours: [
            "#272822", "#383830", "#49483e", "#8a8778", "#a59f85", "#f8f8f2", "#a6e22e", "#d8b65a",
            "#f92672", "#66d9ef", "#66d9ef", "#ae81ff",
        ],
    },
    TintyScheme {
        name: "material-dark",
        label: "Material Dark",
        description: "Deep teal with pastel primaries",
        dark: true,
        colours: [
            "#263238", "#2e3c43", "#314549", "#607d8b", "#89a3b0", "#eeffff", "#c3e88d", "#ffd54f",
            "#ff5370", "#89ddff", "#82aaff", "#c792ea",
        ],
    },
    TintyScheme {
        name: "material-light",
        label: "Material Light",
        description: "Clean light material surface",
        dark: false,
        colours: [
            "#fafafa", "#edf1f2", "#dfe4e5", "#5f6b70", "#8c979d", "#37474f", "#6a943a", "#a65f00",
            "#cd3b4f", "#1f8a92", "#3f6fb5", "#7c4dff",
        ],
    },
    TintyScheme {
        name: "github-dark",
        label: "GitHub Dark",
        description: "Dimmed code review surface",
        dark: true,
        colours: [
            "#0d1117", "#161b22", "#21262d", "#8b949e", "#6e7681", "#c9d1d9", "#3fb950", "#d29922",
            "#f85149", "#39c5cf", "#58a6ff", "#bc8cff",
        ],
    },
    TintyScheme {
        name: "github-light",
        label: "GitHub Light",
        description: "Paper white developer surface",
        dark: false,
        colours: [
            "#ffffff", "#f6f8fa", "#d0d7de", "#57606a", "#8b949e", "#24292f", "#116329", "#9a6700",
            "#cf222e", "#1b7c83", "#0969da", "#8250df",
        ],
    },
    TintyScheme {
        name: "flexoki-dark",
        label: "Flexoki Dark",
        description: "Warm ink black with earthy accents",
        dark: true,
        colours: [
            "#100f0f", "#1c1b1a", "#282726", "#878580", "#575653", "#cecdc3", "#879a39", "#d0a215",
            "#d14d41", "#3aa99f", "#4385be", "#8b7ec8",
        ],
    },
    TintyScheme {
        name: "flexoki-light",
        label: "Flexoki Light",
        description: "Warm paper with muted primaries",
        dark: false,
        colours: [
            "#fffcf0", "#f2f0e5", "#e6e4d9", "#6f6e69", "#a8a69d", "#100f0f", "#66800b", "#ad8301",
            "#af3029", "#24837b", "#205ea6", "#5e409d",
        ],
    },
    TintyScheme {
        name: "rose-pine-moon",
        label: "Rose Pine Moon",
        description: "Plum moonlight with rose accents",
        dark: true,
        colours: [
            "#232136", "#2a273f", "#393552", "#908caa", "#6e6a86", "#e0def4", "#9ccfd8", "#f6c177",
            "#eb6f92", "#3e8fb0", "#c4a7e7", "#c4a7e7",
        ],
    },
    TintyScheme {
        name: "rose-pine-dawn",
        label: "Rose Pine Dawn",
        description: "Soft dawn paper with muted rose",
        dark: false,
        colours: [
            "#faf4ed", "#fffaf3", "#f2e9e1", "#797593", "#9893a5", "#575279", "#397a83", "#b26a00",
            "#b4637a", "#286983", "#286983", "#907aa9",
        ],
    },
    TintyScheme {
        name: "tokyo-night-storm",
        label: "Tokyo Night Storm",
        description: "Storm blue neon city",
        dark: true,
        colours: [
            "#24283b", "#1f2335", "#292e42", "#737aa2", "#565f89", "#c0caf5", "#9ece6a", "#e0af68",
            "#f7768e", "#7dcfff", "#7aa2f7", "#bb9af7",
        ],
    },
    TintyScheme {
        name: "tokyo-night-light",
        label: "Tokyo Night Light",
        description: "Pale city daylight",
        dark: false,
        colours: [
            "#e1e2e7", "#d0d1d8", "#c4c5cc", "#5a5c75", "#8b8da0", "#343b58", "#33635c", "#8f5f15",
            "#8c4351", "#166775", "#2e5fd0", "#5a4a78",
        ],
    },
    TintyScheme {
        name: "kanagawa-dragon",
        label: "Kanagawa Dragon",
        description: "Muted indigo ink and maple red",
        dark: true,
        colours: [
            "#181616", "#282727", "#393836", "#7a7267", "#625e5a", "#c5c9c5", "#87a987", "#c0a36e",
            "#c34043", "#7aa89f", "#7e9cd8", "#957fb8",
        ],
    },
    TintyScheme {
        name: "kanagawa-lotus",
        label: "Kanagawa Lotus",
        description: "Warm parchment and lotus teal",
        dark: false,
        colours: [
            "#f2ecbc", "#e7ddb5", "#dcd5ac", "#78756e", "#a09c88", "#545464", "#6d8a6b", "#77713f",
            "#c84053", "#4d699b", "#4d699b", "#624c83",
        ],
    },
    TintyScheme {
        name: "everforest-light",
        label: "Everforest Light",
        description: "Mossy light forest paper",
        dark: false,
        colours: [
            "#fdf6e3", "#f4f0d9", "#e9e5cf", "#7d8a7c", "#a6b0a0", "#5c6a72", "#6d8800", "#b77e00",
            "#d33f3b", "#1f7fae", "#1f7fae", "#df69ba",
        ],
    },
    TintyScheme {
        name: "gruvbox-material",
        label: "Gruvbox Material",
        description: "Soft retro warmth on graphite",
        dark: true,
        colours: [
            "#1d2021", "#282828", "#3c3836", "#928374", "#665c54", "#d4be98", "#a9b665", "#d8a657",
            "#ea6962", "#89b482", "#7daea3", "#d3869b",
        ],
    },
    TintyScheme {
        name: "gruvbox-light",
        label: "Gruvbox Light",
        description: "Retro beige workshop daylight",
        dark: false,
        colours: [
            "#fbf1c7", "#f2e5bc", "#ebdbb2", "#7c6f64", "#a89984", "#3c3836", "#727d00", "#b57614",
            "#cc241d", "#2f6e72", "#2f6e72", "#8f3f71",
        ],
    },
    TintyScheme {
        name: "oceanic-next",
        label: "Oceanic Next",
        description: "Deep sea blue with coral warning",
        dark: true,
        colours: [
            "#1b2b34", "#343d46", "#4f5b66", "#7a8794", "#65737e", "#c0c5ce", "#99c794", "#fac863",
            "#ec5f67", "#5fb3b3", "#6699cc", "#c594c5",
        ],
    },
    TintyScheme {
        name: "zenburn",
        label: "Zenburn",
        description: "Low glare grey green terminal",
        dark: true,
        colours: [
            "#3f3f3f", "#4f4f4f", "#5f5f5f", "#9f9f9f", "#7f7f7f", "#dcdccc", "#7f9f7f", "#e3ceab",
            "#cc9393", "#8cd0d3", "#8cd0d3", "#dc8cc3",
        ],
    },
    TintyScheme {
        name: "nightfox",
        label: "Nightfox",
        description: "Arctic night with frost accents",
        dark: true,
        colours: [
            "#192330", "#212d3b", "#29394f", "#7c8aa6", "#5c6a85", "#cdd6e0", "#81b29a", "#deca62",
            "#c94f6d", "#63cdcf", "#719cd6", "#9d79d6",
        ],
    },
    TintyScheme {
        name: "dawnfox",
        label: "Dawnfox",
        description: "Frosted morning paper",
        dark: false,
        colours: [
            "#faf4ed", "#f3e9e2", "#e7d8d0", "#79757f", "#b3a29f", "#575279", "#4f7764", "#b26a00",
            "#b4637a", "#41808a", "#286983", "#907aa9",
        ],
    },
    TintyScheme {
        name: "nordfox",
        label: "Nordfox",
        description: "Nordic blue grey with cold aurora",
        dark: true,
        colours: [
            "#2e3440", "#3b4252", "#434c5e", "#8a94a8", "#5c6a85", "#d8dee9", "#a3be8c", "#ebcb8b",
            "#bf616a", "#88c0d0", "#81a1c1", "#b48ead",
        ],
    },
    TintyScheme {
        name: "darcula",
        label: "Darcula",
        description: "JetBrains dark with amber strings",
        dark: true,
        colours: [
            "#2b2b2b", "#323232", "#3c3f41", "#a4a4a4", "#606366", "#a9b7c6", "#629755", "#ffc66d",
            "#d9534f", "#6fb0c8", "#6897bb", "#9876aa",
        ],
    },
    TintyScheme {
        name: "catppuccin-frappe",
        label: "Catppuccin Frappe",
        description: "Soft muted midnight pastel",
        dark: true,
        colours: [
            "#303446", "#292c3c", "#414559", "#838ba7", "#737994", "#c6d0f5", "#a6d189", "#e5c890",
            "#e78284", "#85c1dc", "#8caaee", "#ca9ee6",
        ],
    },
    TintyScheme {
        name: "catppuccin-macchiato",
        label: "Catppuccin Macchiato",
        description: "Deeper pastel night",
        dark: true,
        colours: [
            "#24273a", "#1e2030", "#363a4f", "#8087a2", "#6e738d", "#cad3f5", "#a6da95", "#eed49f",
            "#ed8796", "#7dc4e4", "#8aadf4", "#c6a0f6",
        ],
    },
    TintyScheme {
        name: "spaceduck",
        label: "Spaceduck",
        description: "Retro space cockpit teal",
        dark: true,
        colours: [
            "#16172d", "#1b1c36", "#292a4d", "#818596", "#686f9a", "#ecf0c1", "#8fbf7f", "#ffa000",
            "#ff6b81", "#5fb3b3", "#7fd1e0", "#c792ea",
        ],
    },
    TintyScheme {
        name: "synthwave-84",
        label: "Synthwave 84",
        description: "Neon arcade magenta and teal",
        dark: true,
        colours: [
            "#1a1b27", "#202133", "#2e2c4a", "#8b93c8", "#636da6", "#d4d7f5", "#72f1b8", "#fede5d",
            "#fe4450", "#03edf9", "#36f9f6", "#ff7edb",
        ],
    },
    TintyScheme {
        name: "everforest-dark",
        label: "Everforest Dark",
        description: "Mossy dark forest canopy",
        dark: true,
        colours: [
            "#2d353b", "#343f44", "#3d484d", "#859289", "#7a8478", "#d3c6aa", "#a7c080", "#dbbc7f",
            "#e67e80", "#83c092", "#83c092", "#d699b6",
        ],
    },
];

pub fn themes() -> Vec<Theme> {
    SCHEMES.iter().map(build).collect()
}

fn build(scheme: &TintyScheme) -> Theme {
    let c = &scheme.colours;
    let colours = [
        c[0], c[1], c[5], c[3], c[4], c[10], c[6], c[7], c[8], c[2], c[6], c[8], c[2], c[1], c[10],
        c[9],
    ];
    let mode = if scheme.dark {
        ThemeMode::Dark
    } else {
        ThemeMode::Light
    };
    let mut theme = super::theme(scheme.name, scheme.label, scheme.description, mode, colours);
    theme.syntax = SyntaxTokens {
        keyword: c[11].to_owned(),
        string: c[6].to_owned(),
        comment: c[4].to_owned(),
        number: c[7].to_owned(),
        function: c[9].to_owned(),
        type_name: c[7].to_owned(),
        operator: c[3].to_owned(),
        constant: c[10].to_owned(),
        variable: c[5].to_owned(),
        punctuation: c[3].to_owned(),
    };
    theme
}

#[cfg(test)]
mod tests {
    #[test]
    fn tinty_catalog_is_large_and_valid() {
        let themes = super::themes();
        assert!(themes.len() >= 30);
        let mut names = std::collections::BTreeSet::new();
        for theme in &themes {
            assert!(names.insert(theme.name.clone()), "duplicate {}", theme.name);
            assert!(theme.tokens.validate().is_ok(), "{}", theme.name);
            assert!(theme.syntax.validate().is_ok(), "{}", theme.name);
        }
    }
}
