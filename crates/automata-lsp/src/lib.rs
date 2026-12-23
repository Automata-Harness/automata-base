//! Language servers: sessions, backends, diagnostics.
//!
//! This crate is the `lsp-mcp` absorption. It keeps what that server knew how to
//! do - a JSON-RPC client, per-language sessions, diagnostics, the session
//! lifecycle - and drops the separate process and the MCP-only surface. The
//! REPL reaches it as `ai.lsp`; [`mcp`] is the tested projection of the same
//! schema table for the MCP server X7.6 will expose, not a second declaration
//! and not a server this crate runs.
//!
//! # The registry is data
//!
//! [`registry::BUILTINS_TOML`] declares clangd, rust-analyzer, pyright, a
//! pylance-class Python server, luau-lsp, bash-language-server, the VS Code JSON
//! language server and `glsl-lsp` in the same file format a workspace writes at
//! `lsp.toml` under the marker. Adding a server of any language is a config entry, not a
//! match arm. [`registry::Registry`] loads three layers - workspace, global,
//! built-in - and records where each entry came from.
//!
//! # Selection is reported, never inferred
//!
//! [`selection`] evaluates the workspace layer first, then the global layer,
//! then the built-ins probed for a present root marker and an executable
//! command. It returns the winner, its layer, every candidate that lost and the
//! reason each lost. Two servers for one language are legal: the first eligible
//! is the default, and a request may name the other. Nothing maps a file
//! extension to a backend; the caller names the language.
//!
//! # A workspace entry is a command, so it is trusted first
//!
//! `lsp.toml` under the marker is a checkout artifact. Adding [`automata_config::ArtifactKind::Lsp`]
//! to the trust record lets a person accept one entry by name and pin the file
//! it came from; until then the entry is refused and the reason reaches the
//! caller. The AI's proposal path is client-only ([`client::Lsp::propose`]) and
//! an accepted proposal is still written into the workspace file and still
//! refused until trusted.
//!
//! # Lifecycle
//!
//! One `session::Session` per `(workspace, language, server)`, started lazily
//! on the first request. [`client::Lsp::reap_idle`] stops sessions unused past
//! the configured window on the next use; a host may call it from its own
//! timer. The crate does not own a timer thread, so "idle shutdown" means
//! reaped before the next acquisition, and the docs say so. A dead server is
//! restarted up to a bound
//! ([`session::SessionConfig::max_restarts`]) and its open documents are
//! replayed, so the caller's request survives. Diagnostics are notifications;
//! `session::Session::diagnostics` waits on the server's publication for a
//! bounded settle window and says `settled: false` when it closed without one.
//!
//! # Positions
//!
//! The public surface is 1-based. [`normalize`] is the only module that adds one
//! to an LSP line or character, and [`session`] is the only module that subtracts
//! one before writing a request.
//!
//! # The check a write earns
//!
//! [`diagnose::after_write`] is the same client asked once, after a write and
//! its formatter are on disk, with the answer shaped for the write's result:
//! the server's own severity, range, message and code for the file that was
//! written, a count of errors elsewhere, and a state that says `settled`,
//! `pending` (with the bound it waited) or `unavailable` (with the typed
//! refusal). It is not a second parser and not a second renderer: the
//! diagnostics are the server's, the positions are [`normalize`]'s, and the
//! client is [`client::Lsp::shared`], so the write path and `ai.lsp` share one
//! set of sessions.
//!
//! # Binding usage is one relation, asked from both ends
//!
//! [`binding`] reads the registrations a caller names and pairs each with the
//! definition of its C++ target, so "which bindings reach this symbol" and
//! "which C++ symbol does this binding wrap" are two answers over one edge set
//! rather than two lookups that could disagree. A pair it cannot resolve is a
//! named blind spot; a name the relation does not hold is refused by name,
//! because an empty list would claim the relation holds nothing for a name it
//! never saw.
//!
//! # The test map is the graph's selection, and says what it is about
//!
//! [`test_map`] answers "which tests exercise this symbol" without walking
//! anything a second time. The attributed rows, the tests the graph cannot
//! attribute and the blind spots are the code graph's own answer, carried
//! unchanged; what this crate adds is the one thing a selection cannot say
//! about itself - whether it is about the caller's tree. A stale index, a
//! missing index, an index with no tests and a graph refusal are four distinct
//! `unknown` states, and none of them is an empty test list.

// Recovered TUI/web/gui/lsp clients predate strict clippy adoption; their
// behaviour is covered by the TUI and web gate tests.
#![allow(
    clippy::assigning_clones,
    clippy::bool_assert_comparison,
    clippy::bool_to_int_with_if,
    clippy::branches_sharing_code,
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    clippy::cast_sign_loss,
    clippy::collapsible_if,
    clippy::collapsible_match,
    dead_code,
    clippy::assert_is_empty,
    clippy::manual_assert_eq,
    clippy::needless_borrow,
    clippy::single_char_pattern,
    clippy::derivable_impls,
    clippy::doc_link_with_quotes,
    clippy::doc_markdown,
    clippy::double_must_use,
    clippy::empty_line_after_doc_comments,
    clippy::expect_used,
    clippy::field_reassign_with_default,
    clippy::format_collect,
    clippy::format_push_string,
    clippy::future_not_send,
    clippy::if_not_else,
    clippy::if_same_then_else,
    clippy::items_after_statements,
    clippy::manual_checked_ops,
    clippy::manual_clamp,
    clippy::manual_div_ceil,
    clippy::manual_is_multiple_of,
    clippy::manual_is_variant_and,
    clippy::map_unwrap_or,
    clippy::match_like_matches_macro,
    clippy::match_same_arms,
    clippy::missing_errors_doc,
    clippy::missing_panics_doc,
    clippy::needless_continue,
    clippy::needless_pass_by_ref_mut,
    clippy::needless_pass_by_value,
    clippy::nonminimal_bool,
    clippy::option_if_let_else,
    clippy::or_fun_call,
    clippy::redundant_clone,
    clippy::semicolon_if_nothing_returned,
    clippy::significant_drop_in_scrutinee,
    clippy::significant_drop_tightening,
    clippy::single_match_else,
    clippy::struct_excessive_bools,
    clippy::too_many_arguments,
    clippy::too_many_lines,
    clippy::uninlined_format_args,
    clippy::unnested_or_patterns,
    clippy::unnecessary_join,
    clippy::unreadable_literal,
    clippy::unused_async,
    clippy::unused_async_trait_impl,
    clippy::unwrap_used,
    clippy::useless_format,
    clippy::useless_let_if_seq
)]

pub mod binding;
pub mod client;
pub mod diagnose;
pub mod error;
pub mod mcp;
pub mod normalize;
pub mod proposal;
pub mod registry;
pub mod rpc;
pub mod selection;
pub mod session;
pub mod test_map;
pub mod tidy;
pub mod tools;

pub use binding::{
    BindingState, Bindings, BindingsOf, BlindSpot, Definition, Edge, Name, Registration, SymbolOf,
    SymbolState, Target,
};
pub use client::{
    CallOutcome, DocumentRequest, HierarchyRequest, Lsp, PositionRequest, RenameRequest,
    workspace_artifact,
};
pub use diagnose::Diagnostics;
pub use error::{LspError, ProposalState};
pub use proposal::{Proposal, proposals_file};
pub use registry::{
    BUILTINS_TOML, ConfiguredServer, GLOBAL_FILE, Layer, Registry, ServerEntry, workspace_file,
};
pub use selection::{Candidate, Selection};
pub use session::SessionConfig;
pub use test_map::{GraphAnswer, TestMap, TestMapState};
pub use tidy::{Provenance, Tidy, TidyReport, TranslationUnit};
