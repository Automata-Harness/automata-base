//! Selection: which server a workspace and a language get, and why.
//!
//! The order is the item's order, made explicit rather than implied by a
//! vector: the workspace's `lsp.toml` under the marker first, then the global layer, then
//! the built-ins probed for a present root marker and an executable command.
//! The chosen entry is reported with its [`Layer`], and every candidate that
//! did not win is reported with the reason it lost. Nothing is inferred from a
//! file extension: the caller names the language, and the registry is the only
//! thing that maps a language to a command.
//!
//! A workspace entry is an executable contribution, so it is checked against
//! the trust record before it is offered. A refused entry is not run and its
//! place in the report says why. The global layer and the built-in table are
//! the operator's and the harness's and are not gated.
//!
//! # Two servers for one language
//!
//! Different names both survive. The first eligible candidate in selection
//! order is the default, and an explicit request may name another. When a
//! named server fails to start or dies, [`crate::replen_lsp::client::Lsp`] walks the rest
//! of [`Selection::offered`] and reports each fallback in the result, which is
//! why this module returns the whole ordered list and not only the winner.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::replen_config::{Artifact, TrustGate, Verdict};

use crate::replen_lsp::error::LspError;
use crate::replen_lsp::registry::{
    Layer, Registry, ServerEntry, command_on_path, marker_present, roots_present, workspace_file,
};

/// What happened to one candidate.
pub const CHOSEN: &str = "chosen";
/// It is usable and another entry is the default.
pub const ELIGIBLE: &str = "eligible";
/// It could not be used, and the reason says why.
pub const LOST: &str = "lost";
/// The trust record refused it.
pub const REFUSED: &str = "refused";

/// One candidate and its fate, as `server_status` reports it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Candidate {
    /// The entry's name.
    pub name: String,
    /// The command.
    pub command: String,
    /// The layer, `workspace`, `global` or `builtin`.
    pub layer: String,
    /// The priority inside the layer.
    pub priority: i32,
    /// One of [`CHOSEN`], [`ELIGIBLE`], [`LOST`], [`REFUSED`].
    pub status: String,
    /// Why it has that status.
    pub reason: String,
}

impl Candidate {
    fn new(entry: &ServerEntry, status: &str, reason: impl Into<String>) -> Self {
        Self {
            name: entry.name().to_owned(),
            command: entry.command().to_owned(),
            layer: entry.layer.as_str().to_owned(),
            priority: entry.server.priority,
            status: status.to_owned(),
            reason: reason.into(),
        }
    }
}

/// The selection for one language.
#[derive(Clone, Debug)]
pub struct Selection {
    /// The language that was asked about, lowercased.
    pub language: String,
    /// The name an explicit request asked for, when there was one.
    pub explicit: Option<String>,
    /// The default, when one exists.
    pub chosen: Option<ServerEntry>,
    /// Every entry that serves the language, with its fate.
    pub candidates: Vec<Candidate>,
    /// The entries a session attempt may try, winner first.
    pub offered: Vec<ServerEntry>,
    /// Why the winner won, and any fall-through the request already caused.
    pub notes: Vec<String>,
}

impl Selection {
    /// The sentence `server_status` and a refusal quote for the winner.
    #[must_use]
    pub fn reason(&self) -> String {
        let Some(chosen) = &self.chosen else {
            return format!(
                "no server for `{}` is usable; {} candidate{} lost",
                self.language,
                self.candidates.len(),
                if self.candidates.len() == 1 { "" } else { "s" }
            );
        };
        let Some(candidate) = self
            .candidates
            .iter()
            .find(|candidate| candidate.name == chosen.name())
        else {
            return String::new();
        };
        if self.notes.is_empty() {
            candidate.reason.clone()
        } else {
            format!("{} ({})", candidate.reason, self.notes.join("; "))
        }
    }

    /// The default, or the typed refusal naming every candidate.
    ///
    /// # Errors
    ///
    /// [`LspError::TrustRefused`] when the trust record blocks the only
    /// candidate, [`LspError::MissingTool`] when the chosen command is absent,
    /// and otherwise [`LspError::NoServer`] naming every candidate and its
    /// reason.
    pub fn require(&self) -> Result<&ServerEntry, LspError> {
        self.chosen.as_ref().ok_or_else(|| {
            self.trust_refused()
                .or_else(|| self.missing_tool())
                .unwrap_or_else(|| LspError::NoServer {
                    language: self.language.clone(),
                    candidates: self.candidates.clone(),
                })
        })
    }

    /// The typed `lsp-trust-refused` when the trust record is the blocker.
    ///
    /// A workspace candidate that is refused is a command a person configured
    /// and has not accepted; that is a different call from "no server exists",
    /// and the refusal carries the artifact and the accept command. It is only
    /// reached when no candidate could answer.
    #[must_use]
    pub fn trust_refused(&self) -> Option<LspError> {
        // A configured command that is absent has its own concrete fix. When
        // one is present, trust is not the only blocker, and the more precise
        // `missing-tool` is the answer.
        if self.candidates.iter().any(|candidate| {
            candidate.layer != "builtin"
                && candidate.status == LOST
                && candidate.reason.contains("is not on PATH")
        }) {
            return None;
        }
        self.candidates
            .iter()
            .find(|candidate| candidate.layer == "workspace" && candidate.status == REFUSED)
            .map(|candidate| LspError::TrustRefused {
                artifact: format!("lsp:{}@{}", candidate.name, workspace_file()),
                reason: candidate.reason.clone(),
            })
    }

    /// The typed `missing-tool` a configured entry's absent command deserves.
    ///
    /// A built-in that is not installed is the probe finding nothing, which is
    /// `no-server` with every candidate named. A workspace or global entry is a
    /// person's configuration, and a command it names that is not on `PATH` is
    /// a concrete missing tool with a concrete fix: the entry's command. It is
    /// only reported when no other candidate could answer, because a broken
    /// configured server that falls through to a working one is a fallback, not
    /// a refusal.
    #[must_use]
    pub fn missing_tool(&self) -> Option<LspError> {
        self.candidates
            .iter()
            .find(|candidate| {
                candidate.layer != "builtin"
                    && candidate.status == LOST
                    && candidate.reason.contains("is not on PATH")
            })
            .map(|candidate| LspError::MissingTool {
                server: Some(candidate.name.clone()),
                command: candidate.command.clone(),
                override_flag: format!("a `[[server]]` entry for `{}`", self.language),
            })
    }

    /// The JSON `server_status` reports for this language.
    #[must_use]
    pub fn to_json(&self) -> Value {
        json!({
            "language": self.language,
            "explicit": self.explicit,
            "chosen": self.chosen.as_ref().map(ServerEntry::to_json),
            "source": self.chosen.as_ref().map(|entry| entry.layer.as_str()),
            "reason": self.reason(),
            "notes": self.notes,
            "candidates": self.candidates,
        })
    }
}

/// Evaluate one language against the registry and the trust record.
///
/// `search_path` overrides the process `PATH` for the command probe; production
/// passes `None`. It exists so a test can decide which commands exist without
/// mutating the environment under a parallel test binary.
///
/// # Errors
///
/// [`LspError::UnknownServer`] when `explicit` names a server this language does
/// not have.
pub fn evaluate(
    registry: &Registry,
    gate: &TrustGate,
    root: &Path,
    language: &str,
    explicit: Option<&str>,
    search_path: Option<&[PathBuf]>,
) -> Result<Selection, LspError> {
    let language = language.trim().to_ascii_lowercase();
    let explicit = explicit.map(str::trim).filter(|name| !name.is_empty());
    let entries = registry.for_language(&language);
    let mut selection = Selection {
        language: language.clone(),
        explicit: explicit.map(str::to_owned),
        chosen: None,
        candidates: Vec::new(),
        offered: Vec::new(),
        notes: Vec::new(),
    };
    if entries.is_empty() {
        return Ok(selection);
    }
    let mut evaluated: Vec<(ServerEntry, Candidate, bool)> = Vec::new();
    for entry in entries {
        let (candidate, eligible) =
            evaluate_entry(registry, gate, root, &language, &entry, search_path);
        evaluated.push((entry, candidate, eligible));
    }

    let mut winner: Option<usize> = None;
    if let Some(name) = explicit {
        match evaluated
            .iter()
            .position(|(entry, _, _)| entry.name() == name)
        {
            Some(index) => {
                if evaluated[index].2 {
                    winner = Some(index);
                    CHOSEN.clone_into(&mut evaluated[index].1.status);
                    evaluated[index].1.reason =
                        format!("requested by name; it serves `{language}`");
                } else {
                    selection.notes.push(format!(
                        "the requested server `{name}` is not usable: {}; falling through to the \
                         default",
                        evaluated[index].1.reason
                    ));
                }
            }
            None => {
                return Err(LspError::UnknownServer {
                    name: name.to_owned(),
                    language,
                    known: evaluated
                        .iter()
                        .map(|(entry, _, _)| entry.name().to_owned())
                        .collect(),
                });
            }
        }
    }
    if winner.is_none() {
        winner = evaluated.iter().position(|(_, _, eligible)| *eligible);
        if let Some(index) = winner {
            CHOSEN.clone_into(&mut evaluated[index].1.status);
            evaluated[index].1.reason = winning_reason(
                root,
                &language,
                &evaluated[index].0,
                &evaluated[index].1.reason,
            );
        }
    }

    let chosen_name = evaluated
        .iter()
        .find(|(_, candidate, _)| candidate.status == CHOSEN)
        .map(|(entry, _, _)| entry.name().to_owned());
    for (_, candidate, _) in &mut evaluated {
        if candidate.status == ELIGIBLE {
            candidate.reason = format!(
                "serves `{language}` and is not the default; {} was selected",
                chosen_name.as_deref().unwrap_or("no server")
            );
        }
    }

    // The order a session attempt walks: the explicit winner first (already
    // the default here), then every other eligible entry in registry order.
    let mut offered = Vec::new();
    if let Some(index) = winner {
        offered.push(evaluated[index].0.clone());
    }
    for (entry, candidate, eligible) in &evaluated {
        if *eligible
            && Some(entry.name()) != offered.first().map(super::registry::ServerEntry::name)
        {
            offered.push(entry.clone());
            debug_assert_eq!(candidate.status, ELIGIBLE);
        }
    }
    selection.chosen = winner.map(|index| evaluated[index].0.clone());
    selection.candidates = evaluated
        .into_iter()
        .map(|(_, candidate, _)| candidate)
        .collect();
    selection.offered = offered;
    Ok(selection)
}

/// One entry's fate.
fn evaluate_entry(
    registry: &Registry,
    gate: &TrustGate,
    root: &Path,
    language: &str,
    entry: &ServerEntry,
    search_path: Option<&[PathBuf]>,
) -> (Candidate, bool) {
    if entry.layer == Layer::Workspace {
        let refusal = registry.workspace_bytes.as_ref().map_or_else(
            || Some("the workspace registry bytes are unavailable".to_owned()),
            |bytes| match Artifact::lsp(entry.name(), workspace_file(), bytes) {
                Ok(artifact) => match gate.check(&artifact) {
                    Verdict::Accepted => None,
                    verdict => Some(format!(
                        "`{}` is not accepted by the trust record ({}); run `replen trust \
                         accept {}`",
                        artifact.id(),
                        verdict.as_str(),
                        artifact.id()
                    )),
                },
                Err(error) => Some(format!(
                    "the entry could not be read for the trust gate: {error}"
                )),
            },
        );
        if let Some(reason) = refusal {
            return (Candidate::new(entry, REFUSED, reason), false);
        }
    }
    if !command_on_path(entry.command(), search_path) {
        return (
            Candidate::new(
                entry,
                LOST,
                format!("command `{}` is not on PATH", entry.command()),
            ),
            false,
        );
    }
    match entry.layer {
        Layer::BuiltIn => {
            if !entry.server.roots.is_empty() && !roots_present(root, &entry.server.roots) {
                return (
                    Candidate::new(
                        entry,
                        LOST,
                        format!(
                            "none of the root markers ({}) is present",
                            entry
                                .server
                                .roots
                                .iter()
                                .map(|marker| format!("`{marker}`"))
                                .collect::<Vec<String>>()
                                .join(", ")
                        ),
                    ),
                    false,
                );
            }
            (
                Candidate::new(
                    entry,
                    ELIGIBLE,
                    format!(
                        "the probe found `{}` on PATH{}",
                        entry.command(),
                        if entry.server.roots.is_empty() {
                            String::new()
                        } else {
                            format!(" and a root marker for `{language}`")
                        }
                    ),
                ),
                true,
            )
        }
        Layer::Workspace | Layer::Global => (
            Candidate::new(
                entry,
                ELIGIBLE,
                match entry.layer {
                    Layer::Workspace => {
                        "configured in `lsp.toml` under the marker and accepted".to_owned()
                    }
                    _ => format!(
                        "configured in the global layer ({})",
                        entry.path.as_ref().map_or_else(
                            || "lsp.toml".to_owned(),
                            |path| path.display().to_string()
                        )
                    ),
                },
            ),
            true,
        ),
    }
}

/// The sentence for the winning candidate.
fn winning_reason(
    root: &Path,
    language: &str,
    entry: &ServerEntry,
    candidate_reason: &str,
) -> String {
    match entry.layer {
        Layer::Workspace | Layer::Global => candidate_reason.to_owned(),
        Layer::BuiltIn => {
            let markers: Vec<String> = entry
                .server
                .roots
                .iter()
                .filter(|marker| marker_present(root, marker))
                .cloned()
                .collect();
            if markers.is_empty() {
                format!(
                    "the probe selected `{}` for `{language}`: the command is on PATH and the \
                     entry declares no root marker",
                    entry.name()
                )
            } else {
                format!(
                    "the probe selected `{}` for `{language}`: `{}` is on PATH and the root \
                     marker {} is present",
                    entry.name(),
                    entry.command(),
                    markers
                        .iter()
                        .map(|marker| format!("`{marker}`"))
                        .collect::<Vec<String>>()
                        .join(", ")
                )
            }
        }
    }
}
