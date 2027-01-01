//! The layout: where the vault is, what `replen init` creates, and what a missing
//! vault says.
//!
//! Every fixture here is a workspace created at run time under `/tmp/opencode`.
//! A directory inside the checkout is inside a git repository, and a test that
//! asserts what happens when there is no workspace would find the parent's
//! `.git` instead and pass for the wrong reason.

#[path = "common/layout.rs"]
mod common;

use std::error::Error;

use replen_base::replen_core::WORKSPACE_MARKER;
use replen_base::replen_vault::{Vault, VaultError, Visibility};

#[test]
fn init_creates_the_three_folders_and_is_idempotent() -> Result<(), Box<dyn Error>> {
    let dir = common::TempDir::new("init")?;

    let vault = Vault::init(dir.path())?;
    assert_eq!(
        vault.root(),
        std::fs::canonicalize(dir.join(WORKSPACE_MARKER).join("vault"))?
    );

    for visibility in Visibility::ALL {
        let folder = vault.root().join(visibility.folder());
        assert!(folder.is_dir(), "{} is missing", folder.display());
    }

    // No note, no marker, no index: `init` creates folders and nothing else.
    let mut entries: Vec<String> = std::fs::read_dir(vault.root())?
        .map(|entry| entry.map(|entry| entry.file_name().to_string_lossy().into_owned()))
        .collect::<Result<Vec<String>, std::io::Error>>()?;
    entries.sort();
    assert_eq!(entries, vec!["_meta", "internal", "public"]);

    // Running it again repairs rather than refuses.
    let again = Vault::init(dir.path())?;
    assert_eq!(again.root(), vault.root());
    assert_eq!(again.report()?.note_count(), 0);

    Ok(())
}

#[test]
fn discover_finds_the_vault_of_a_workspace() -> Result<(), Box<dyn Error>> {
    let dir = common::workspace("discover", &[("public/a.md", "# A\n")])?;
    let vault = Vault::discover(dir.path())?;
    assert_eq!(vault.note_paths()?.len(), 1);
    Ok(())
}

#[test]
fn a_missing_vault_is_a_typed_error_naming_replen_init() -> Result<(), Box<dyn Error>> {
    let dir = common::TempDir::new("missing")?;
    std::fs::create_dir_all(dir.join(WORKSPACE_MARKER))?;

    let error = Vault::discover(dir.path());
    let Err(refusal) = error else {
        return Err(String::from("a workspace with no vault must not open").into());
    };

    assert!(matches!(refusal, VaultError::Missing { .. }), "{refusal:?}");
    assert_eq!(refusal.code(), "path.not_found");
    assert!(
        refusal.to_string().contains("replen init"),
        "the refusal must name the command that creates a vault: {refusal}"
    );
    assert!(
        refusal.to_string().contains("vault"),
        "the refusal must name the path: {refusal}"
    );

    Ok(())
}

#[test]
fn a_vault_path_that_is_a_file_is_refused_as_not_a_directory() -> Result<(), Box<dyn Error>> {
    let dir = common::TempDir::new("not-a-dir")?;
    std::fs::create_dir_all(dir.join(WORKSPACE_MARKER))?;
    std::fs::write(dir.join(WORKSPACE_MARKER).join("vault"), "not a directory")?;

    let error = Vault::discover(dir.path());
    assert!(
        matches!(error, Err(VaultError::NotDirectory { .. })),
        "{error:?}"
    );
    Ok(())
}

#[test]
fn discover_from_walks_up_to_the_nearest_workspace() -> Result<(), Box<dyn Error>> {
    let dir = common::workspace("walk-up", &[("internal/a.md", "# A\n")])?;
    let deep = dir.join("some/deep/place");
    std::fs::create_dir_all(&deep)?;

    let vault = Vault::discover_from(&deep)?;
    assert_eq!(
        vault.root(),
        std::fs::canonicalize(dir.join(WORKSPACE_MARKER).join("vault"))?
    );
    Ok(())
}

#[test]
fn discover_from_stops_at_the_nearest_workspace_even_without_a_vault() -> Result<(), Box<dyn Error>>
{
    // An outer workspace with a vault, and an inner workspace without one. The
    // inner one is the answer: a vault belonging to an ancestor workspace is a
    // different workspace's knowledge.
    let outer = common::workspace("outer", &[("public/outer.md", "# Outer\n")])?;
    let inner = outer.join("nested");
    std::fs::create_dir_all(inner.join(WORKSPACE_MARKER))?;

    let error = Vault::discover_from(&inner);
    assert!(
        matches!(error, Err(VaultError::Missing { .. })),
        "{error:?}"
    );
    Ok(())
}

#[test]
fn note_paths_skips_dot_directories_and_files_that_are_not_markdown() -> Result<(), Box<dyn Error>>
{
    let dir = common::workspace(
        "walk",
        &[
            ("public/a.md", "# A\n"),
            ("public/deep/b.md", "# B\n"),
            ("internal/c.md", "# C\n"),
        ],
    )?;
    std::fs::create_dir_all(dir.join(WORKSPACE_MARKER).join("vault/.obsidian"))?;
    std::fs::write(
        dir.join(WORKSPACE_MARKER)
            .join("vault/.obsidian/workspace.json"),
        "{}",
    )?;
    std::fs::write(
        dir.join(WORKSPACE_MARKER).join("vault/.obsidian/hidden.md"),
        "# Hidden\n",
    )?;
    std::fs::write(
        dir.join(WORKSPACE_MARKER).join("vault/public/image.png"),
        "not markdown",
    )?;
    std::fs::write(
        dir.join(WORKSPACE_MARKER).join("vault/public/notes.txt"),
        "not markdown",
    )?;

    let vault = Vault::discover(dir.path())?;
    let found: Vec<String> = vault
        .note_paths()?
        .iter()
        .map(ToString::to_string)
        .collect();

    assert_eq!(
        found,
        vec!["internal/c.md", "public/a.md", "public/deep/b.md"],
        "the walk found something that is not a note"
    );

    Ok(())
}

#[test]
fn the_vault_never_hands_out_a_path_outside_itself() -> Result<(), Box<dyn Error>> {
    // A `NotePath` cannot hold `..`, so the join cannot leave the vault. The
    // refusal happens at construction, which is the only place it can.
    assert!(replen_base::replen_vault::NotePath::parse("../secrets.md").is_err());
    assert!(replen_base::replen_vault::NotePath::parse("public/../../secrets.md").is_err());
    assert!(replen_base::replen_vault::NotePath::parse("/etc/passwd.md").is_err());
    Ok(())
}
