//! Shared Rust UI surface for Automata.
//!
//! The TUI, web frontend and GUI all consume the same scene vocabulary, theme
//! roles and semantic actions. This crate performs no I/O and renders nothing
//! itself; it owns the data every backend agrees on.

pub mod colour;
pub mod custom_pane;
pub mod document;
pub mod layout;
pub mod markdown;
pub mod math;
#[cfg(not(target_arch = "wasm32"))]
pub mod net;
pub mod projection;
pub mod regions;
pub mod scene;
pub mod selection;
#[cfg(not(target_arch = "wasm32"))]
pub mod server;
pub mod show_media;
pub mod slash;
pub mod syntax;
pub mod theme;
pub mod tokens;

pub use colour::ColourProfile;
pub use layout::{Axis, Edges, LayoutBox, Rect, Size, TextMeasure};
pub use scene::{
    Action, BlockKind, ModalKind, Node, NodeId, NodeKind, NodeState, Role, Scene, SemanticNode,
};
pub use syntax::{HighlightSpan, highlight as highlight_syntax};
pub use theme::{
    SYNTAX_ROLE_NAMES, SyntaxStyle, SyntaxTokens, Theme, ThemeCatalog, ThemeError, Tokens,
    is_retired_style_name, resolved_syntax_styles,
};
