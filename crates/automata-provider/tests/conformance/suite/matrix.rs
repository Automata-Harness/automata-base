//! The matrix: rendered by running the fixtures, and compared with the document.
//!
//! `docs/providers.md` publishes one row per provider. This module produces that
//! table from [`PROVIDERS`] and from what the fixtures actually do, so a cell is
//! a measurement:
//!
//! - `ok` means a fixture exists and the real adapter produced the turn the
//!   quirk declares;
//! - `n/a` means the provider's protocol cannot produce the shape, and the
//!   reason is printed under the table;
//! - `-` means nobody has a recording, which is a task rather than a fact;
//! - `FAIL` means a fixture exists and the adapter did not satisfy it. It cannot
//!   appear in a green build: `conformance_every_provider_answers_every_fixture_it_has`
//!   fails first. It is rendered anyway, because a renderer that could only say
//!   `ok` would be a renderer that could not report the thing it exists to
//!   report.
//!
//! The document is baked in with [`include_str!`], so the comparison needs no
//! working directory and no filesystem: a test that read the document at run
//! time would pass or fail depending on where it was run from.

use super::providers::{PROVIDERS, Provider, Quirk};
use super::{Cell, Verdict, cells, verify};

/// The marker that opens the generated block in `docs/providers.md`.
pub const BEGIN: &str = "<!-- quirk-matrix:begin -->";

/// The marker that closes it.
pub const END: &str = "<!-- quirk-matrix:end -->";

/// The document the matrix is published in.
const DOC: &str = include_str!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../docs/providers.md"
));

/// The block `docs/providers.md` publishes.
///
/// # Errors
///
/// A sentence saying which marker is missing, because a document with no block
/// is a document this suite cannot check.
pub fn published() -> Result<&'static str, String> {
    let after = DOC
        .find(BEGIN)
        .ok_or_else(|| format!("docs/providers.md has no `{BEGIN}` marker"))?
        + BEGIN.len();
    let rest = DOC.get(after..).unwrap_or_default();
    let end = rest
        .find(END)
        .ok_or_else(|| format!("docs/providers.md has no `{END}` marker"))?;
    Ok(rest.get(..end).unwrap_or_default().trim_matches('\n'))
}

/// Render the block by running every fixture.
pub fn render() -> String {
    let mut out = String::new();
    out.push_str("| provider |");
    for quirk in Quirk::ALL {
        out.push_str(&[" `", quirk.key(), "` |"].concat());
    }
    out.push('\n');
    out.push_str("|---|");
    for _ in Quirk::ALL {
        out.push_str("---|");
    }
    out.push('\n');
    for provider in PROVIDERS {
        out.push_str(&["| ", provider.name, " |"].concat());
        for (_, cell) in cells(provider) {
            out.push_str(&[" ", mark(provider, &cell), " |"].concat());
        }
        out.push('\n');
    }

    out.push_str("\nThe rows, and the protocol each one's adapter speaks:\n\n");
    out.push_str("| provider | protocol | what it is |\n|---|---|---|\n");
    for provider in PROVIDERS {
        out.push_str(
            &[
                "| ",
                provider.name,
                " | ",
                // A row with no adapter has no protocol here: rendering the one its
                // record carries would claim an adapter this build does not have.
                if provider.has_adapter() {
                    provider.protocol.label()
                } else {
                    "none"
                },
                " | ",
                provider.note,
                " |\n",
            ]
            .concat(),
        );
    }

    out.push_str("\nWhat each column is, and where it comes from:\n\n");
    out.push_str("| key | what it is | where it comes from |\n|---|---|---|\n");
    for quirk in Quirk::ALL {
        out.push_str(
            &[
                "| `",
                quirk.key(),
                "` | ",
                quirk.bullet(),
                " | ",
                if quirk.bullet().contains("P1.10") {
                    "the item"
                } else {
                    "`SPEC.md` 7.1"
                },
                " |\n",
            ]
            .concat(),
        );
    }

    let reasons = not_applicable_reasons();
    if !reasons.is_empty() {
        out.push_str("\nWhy a cell is `n/a`, in table order:\n\n");
        for (provider, quirk, reason) in reasons {
            out.push_str(&["- `", provider, "` / `", quirk.key(), "`: ", reason, "\n"].concat());
        }
    }
    out
}

/// The mark one cell gets.
fn mark(provider: &Provider, cell: &Cell) -> &'static str {
    match cell {
        Cell::Proven(fixture) => match verify(provider, fixture) {
            Verdict::Handled => "ok",
            Verdict::Failed(_) => "FAIL",
        },
        Cell::NotApplicable(_) => "n/a",
        Cell::Uncovered => "-",
    }
}

/// Every `n/a` cell with the reason it carries, in table order.
fn not_applicable_reasons() -> Vec<(&'static str, Quirk, &'static str)> {
    let mut reasons = Vec::new();
    for provider in PROVIDERS {
        for (quirk, cell) in cells(provider) {
            if let Cell::NotApplicable(reason) = cell {
                reasons.push((provider.name, quirk, reason));
            }
        }
    }
    reasons
}

/// Normalize table-cell padding so formatter-aligned markdown compares equal
/// to the generated block; cell content and row order remain exact.
pub fn normalize(text: &str) -> String {
    text.lines()
        .map(|line| {
            let trimmed = line.trim();
            if trimmed.starts_with('|') && trimmed.ends_with('|') {
                trimmed
                    .split('|')
                    .map(|cell| {
                        let cell = cell.trim();
                        if !cell.is_empty() && cell.chars().all(|c| c == '-') {
                            "---"
                        } else {
                            cell
                        }
                    })
                    .collect::<Vec<_>>()
                    .join("|")
            } else {
                trimmed.to_owned()
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
        .trim()
        .to_owned()
}
