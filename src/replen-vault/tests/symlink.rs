//! A note path that is a symlink is resolved before it is read.
//!
//! # The defect this file exists for
//!
//! `Vault::read` resolved the note path with the permission crate's
//! `PathResource::normalize` for the hardlink check, but it discarded an
//! `EscapesRoot` error with `if let Ok(...)` and then opened
//! `self.path_of(note)`. A direct `Vault::read` of
//! `public/link.md -> <outside>` therefore returned the outside bytes.
//! `note_paths` skips symlinks, so an index built by walking never reaches one;
//! the reader still has to refuse, because it is the reader the index, the
//! report and the knowledge fusion all use.
//!
//! # The two directions
//!
//! [`a_note_symlink_that_resolves_outside_is_refused`] proves the link is real
//! by reading it with `fs::read`, then asserts the vault refuses it as
//! `VaultError::NotePath` with `PathDefect::EscapesVault`. The second test
//! proves the refusal is about the escape and not about symlinks in general: a
//! link whose target stays inside the vault reads that target.

#[path = "common/symlink.rs"]
mod common;

use std::error::Error;
use std::fs;

use replen_base::replen_core::WORKSPACE_MARKER;
use replen_base::replen_vault::{NotePath, PathDefect, Vault, VaultError};

#[test]
fn a_note_symlink_that_resolves_outside_is_refused() -> Result<(), Box<dyn Error>> {
    let dir = common::workspace("symlink-outside", &[("public/a.md", "# A\n")])?;
    let outside = dir.join("outside.md");
    fs::write(&outside, "# Outside\n")?;
    let link = dir.join(WORKSPACE_MARKER).join("vault/public/link.md");
    std::os::unix::fs::symlink(&outside, &link)?;

    // The premise: the link is real and an ordinary open follows it out of the
    // vault. The vault's own reader must not.
    assert_eq!(
        fs::read_to_string(&link)?,
        "# Outside\n",
        "the fixture's link does not resolve outside the vault"
    );

    let vault = Vault::discover(dir.path())?;
    let note = NotePath::parse("public/link.md")?;
    match vault.read(&note) {
        Err(refusal) => {
            println!("`Vault::read` on public/link.md: {refusal}");
            assert_eq!(refusal.code(), "path.invalid");
            match refusal {
                VaultError::NotePath { path, reason } => {
                    assert_eq!(path, "public/link.md", "the refusal names a different note");
                    assert_eq!(
                        reason,
                        PathDefect::EscapesVault,
                        "the refusal does not name the escape: {reason}"
                    );
                }
                other => {
                    return Err(format!(
                        "the symlink outside failed for the wrong reason: {other:?}"
                    )
                    .into());
                }
            }
        }
        Ok(read) => {
            return Err(format!(
                "a direct `Vault::read` followed the link outside the vault: {:?}",
                read.source()
            )
            .into());
        }
    }
    Ok(())
}

#[test]
fn a_note_symlink_that_stays_inside_reads_its_target() -> Result<(), Box<dyn Error>> {
    let dir = common::workspace("symlink-inside", &[("internal/b.md", "# B\n")])?;
    let target = dir.join(WORKSPACE_MARKER).join("vault/internal/b.md");
    let link = dir.join(WORKSPACE_MARKER).join("vault/public/link.md");
    std::os::unix::fs::symlink(&target, &link)?;

    let vault = Vault::discover(dir.path())?;
    let note = vault.read(&NotePath::parse("public/link.md")?)?;
    assert_eq!(
        note.path().as_str(),
        "public/link.md",
        "the inside link must read as the note the caller named"
    );
    assert_eq!(
        note.source(),
        "# B\n",
        "an inside symlink must still read the note it names"
    );
    Ok(())
}
