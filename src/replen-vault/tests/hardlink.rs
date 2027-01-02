//! V4.12 decided the read on the **resolved** path, so a symlink into a denied
//! folder is denied by its target's rule. A hardlink is the other way to give
//! one inode two names, and resolution cannot see it: `public/hard.md` linked
//! to `internal/b.md` resolves to `public/hard.md`, and the `public/` allow
//! matches while the bytes are the internal note's.
//!
//! The test is the probe and both answers to it. The rule allows the public
//! name and denies the internal one; a plain public note reads, the internal
//! note is denied by its rule, and the hardlinked public name is refused with
//! its path and its link count. The direct store read is asserted too, because
//! it is what makes the refusal the authority's rather than the store's: the
//! bytes are reachable, and the name is the only thing that stopped the tool.
//!
//! The last section is the limitation that remains and is stated in
//! `docs/permissions.md`: a **copy** of the same bytes is a new inode with one
//! name, so a path rule reads it. This check refuses a second name, not a
//! content flow; only a content-aware layer could answer the second question.
//!
//! V4.14 decides the **write** side. A write or an edit through a multi-named
//! inode is refused the same way, after the rule has allowed the name; the
//! refusal is raised before the tool reads the note it compares, so a
//! stale-shaped call cannot return the snapshot the read rule refuses. A rename
//! and a delete move a directory entry and not the inode's bytes, so they are
//! not refused - they are the remedy. A stale refusal from one of those is the
//! same path refusal, because a stale refusal is a read of the current bytes.

use std::cell::Cell;
use std::error::Error;
use std::fs;

use replen_base::replen_permissions::{Action, Decision, Pattern, Policy, Rule, Scope};
use replen_base::replen_testkit::TempDir;
use replen_base::replen_vault::index::SectionRef;
use replen_base::replen_vault::store::{BrokerAuthority, DiskStore};
use replen_base::replen_vault::tools::{Precondition, Refusal, Snapshot, Store, Tools};
use replen_base::replen_vault::{NotePath, PathDefect};

#[cfg(unix)]
use std::os::unix::fs::MetadataExt;

/// One vault with a public note, an internal note, and one hardlink between
/// their folders.
#[test]
fn a_hardlink_into_a_denied_note_is_refused() -> Result<(), Box<dyn Error>> {
    let fixture = TempDir::new("vault-hardlink")?;
    let root = fixture.join("vault");
    for folder in ["public", "internal", "_meta"] {
        fs::create_dir_all(root.join(folder))?;
    }
    let mut store = DiskStore::open(&root)?;
    let public = NotePath::parse("public/a.md")?;
    let internal = NotePath::parse("internal/b.md")?;
    let hard = NotePath::parse("public/hard.md")?;
    store.compare_and_write(&public, &Precondition::Absent, "public\n")?;
    store.compare_and_write(&internal, &Precondition::Absent, "SECRET\n")?;
    fs::hard_link(root.join("internal/b.md"), root.join("public/hard.md"))?;

    // The premise: one inode, two directory entries, and the alias reads the
    // denied note's bytes through an ordinary open.
    let named = fs::metadata(root.join("internal/b.md"))?;
    let aliased = fs::metadata(root.join("public/hard.md"))?;
    #[cfg(unix)]
    {
        println!(
            "internal/b.md: inode {}, nlink {}; public/hard.md: inode {}, nlink {}",
            named.ino(),
            named.nlink(),
            aliased.ino(),
            aliased.nlink()
        );
        assert_eq!(
            named.ino(),
            aliased.ino(),
            "the fixture's two names are not one inode"
        );
        assert_eq!(named.nlink(), 2, "the fixture's file has one name");
    }
    assert_eq!(
        fs::read_to_string(root.join("public/hard.md"))?,
        "SECRET\n",
        "the fixture's hardlink does not reach the internal note"
    );

    let policy = read_policy()?;
    let authority = BrokerAuthority::at_vault(&root)?.with_policy(policy);
    let tools = Tools::new(&authority);

    // A note with one name still reads: the rule and the store are untouched.
    assert_eq!(
        tools.note_read(&store, &public)?.source(),
        "public\n",
        "an ordinary public note was affected by the hardlink rule"
    );

    // The store, asked directly, returns the denied bytes. The authority is the
    // layer that refused; a store caller that skips it has no check (its own
    // documentation says so).
    assert_eq!(
        store
            .read(&hard)?
            .ok_or("the hardlink is not a note")?
            .source(),
        "SECRET\n",
        "the hardlink did not reach the internal note's bytes"
    );

    assert_refused_as_hardlinked(tools.note_read(&store, &hard))?;

    // The denied name is still denied **by its rule**: the link fact did not
    // preempt the policy's answer for the name the policy names.
    match tools.note_read(&store, &internal) {
        Err(Refusal::Denied {
            action,
            path,
            reason,
        }) => {
            assert_eq!(action, "vault.read");
            assert_eq!(path, internal);
            assert!(
                reason.contains("internal"),
                "the internal read was not denied by the internal rule: {reason}"
            );
        }
        other => return Err(format!("the internal read was not refused: {other:?}").into()),
    }

    // The other direction: removing the extra name removes the refusal. The
    // name is gone, so the read is missing rather than hardlinked.
    fs::remove_file(root.join("public/hard.md"))?;
    match tools.note_read(&store, &hard) {
        Err(Refusal::Missing { path }) => assert_eq!(path, hard),
        other => return Err(format!("the removed name did not read as missing: {other:?}").into()),
    }

    // A copy is a new inode with one public name, and a path rule reads it.
    // This is the limitation the rule cannot close without reading content,
    // which a permission check does not do; `docs/permissions.md` states it.
    fs::copy(root.join("internal/b.md"), root.join("public/copy.md"))?;
    let copy = NotePath::parse("public/copy.md")?;
    assert_eq!(
        tools.note_read(&store, &copy)?.source(),
        "SECRET\n",
        "a single-named copy should be an ordinary public note"
    );
    Ok(())
}

/// The rule pair the test is about: `public/` reads allowed, `internal/` denied.
fn read_policy() -> Result<Policy, Box<dyn Error>> {
    Policy::build(
        Scope::Workspace,
        vec![
            Rule::new(
                Action::VaultRead,
                Pattern::prefix("public"),
                Decision::Allow,
                Scope::Workspace,
            ),
            Rule::new(
                Action::VaultRead,
                Pattern::prefix("internal"),
                Decision::Deny,
                Scope::Workspace,
            ),
        ],
    )
    .map_err(Into::into)
}

/// A write policy that allows the public name and denies the internal one.
fn write_policy() -> Result<Policy, Box<dyn Error>> {
    Policy::build(
        Scope::Workspace,
        vec![
            Rule::new(
                Action::VaultWrite,
                Pattern::prefix("public"),
                Decision::Allow,
                Scope::Workspace,
            ),
            Rule::new(
                Action::VaultWrite,
                Pattern::prefix("internal"),
                Decision::Deny,
                Scope::Workspace,
            ),
        ],
    )
    .map_err(Into::into)
}

/// A write through the hardlink is refused with its path and link count, never
/// the note's bytes.
fn assert_write_refused_without_bytes(
    result: Result<Snapshot, Refusal>,
) -> Result<(), Box<dyn Error>> {
    let refusal = match result {
        Err(refusal) => refusal,
        Ok(snapshot) => {
            return Err(format!(
                "a write through the hardlink reached the note: {:?}",
                snapshot.source()
            )
            .into());
        }
    };
    println!("vault write on public/hard.md: {refusal}");
    assert_eq!(refusal.code(), "path.invalid");
    // A `Stale`'s Display prints the current hash, so a substring check on the
    // rendered text would not be the proof: the variant is. `Path` carries the
    // path and the link count and has no snapshot member at all.
    assert!(
        !matches!(&refusal, Refusal::Stale(_)),
        "the refusal is the stale snapshot the read rule refuses: {refusal:?}"
    );
    match refusal {
        Refusal::Path { path, defect } => {
            assert_eq!(path, "public/hard.md", "the refusal names a different note");
            assert!(
                matches!(defect, PathDefect::Hardlinked { links: 2 }),
                "the refusal does not carry the link count: {defect}"
            );
        }
        other => {
            return Err(format!("the write failed for the wrong reason: {other:?}").into());
        }
    }
    Ok(())
}

/// A store that counts the calls a tool makes, so a refusal before the read is
/// proof the tool never reached the inode.
struct Counting<'a> {
    inner: &'a mut DiskStore,
    reads: Cell<usize>,
    compares: Cell<usize>,
}

impl<'a> Counting<'a> {
    const fn new(inner: &'a mut DiskStore) -> Self {
        Self {
            inner,
            reads: Cell::new(0),
            compares: Cell::new(0),
        }
    }
}

impl Store for Counting<'_> {
    fn read(&self, path: &NotePath) -> Result<Option<Snapshot>, Refusal> {
        self.reads.set(self.reads.get() + 1);
        self.inner.read(path)
    }

    fn compare_and_write(
        &mut self,
        path: &NotePath,
        expected: &Precondition,
        after: &str,
    ) -> Result<Snapshot, Refusal> {
        self.compares.set(self.compares.get() + 1);
        self.inner.compare_and_write(path, expected, after)
    }

    fn compare_and_delete(
        &mut self,
        path: &NotePath,
        expected: &Precondition,
    ) -> Result<Snapshot, Refusal> {
        self.compares.set(self.compares.get() + 1);
        self.inner.compare_and_delete(path, expected)
    }

    fn compare_and_move(
        &mut self,
        from: &NotePath,
        expected: &Precondition,
        to: &NotePath,
    ) -> Result<Snapshot, Refusal> {
        self.compares.set(self.compares.get() + 1);
        self.inner.compare_and_move(from, expected, to)
    }
}

/// The hash of the fixture's denied bytes.
fn secret_hash(note: &NotePath) -> Precondition {
    Precondition::Hash(
        Snapshot::new(note.clone(), String::from("SECRET\n"))
            .hash()
            .to_owned(),
    )
}

/// A write or an edit through a hardlinked name is refused after the rule
/// allows the name, and the refusal carries no bytes; a rename and a delete
/// still work, because they move a name and not the shared inode.
#[test]
fn a_write_through_a_hardlinked_name_is_refused_without_the_bytes() -> Result<(), Box<dyn Error>> {
    let fixture = TempDir::new("vault-hardlink-write")?;
    let root = fixture.join("vault");
    for folder in ["public", "internal", "_meta"] {
        fs::create_dir_all(root.join(folder))?;
    }
    let mut store = DiskStore::open(&root)?;
    let internal = NotePath::parse("internal/b.md")?;
    let hard = NotePath::parse("public/hard.md")?;
    let moved = NotePath::parse("public/moved.md")?;
    store.compare_and_write(&internal, &Precondition::Absent, "SECRET\n")?;
    fs::hard_link(root.join("internal/b.md"), root.join("public/hard.md"))?;

    // The premise: the store, asked directly with a stale hash, returns the
    // denied bytes in the refusal. The authority is the layer that must
    // preempt that read; the test would pass on a store that simply forgot to
    // compare, which is why the disclosure is exhibited first.
    let wrong = Precondition::Hash(String::from("0000000000000000"));
    match store.compare_and_write(&hard, &wrong, "MINE\n") {
        Err(Refusal::Stale(state)) => {
            assert_eq!(
                state.current().map(Snapshot::source),
                Some("SECRET\n"),
                "the store did not exhibit the disclosure the authority has to stop"
            );
        }
        other => {
            return Err(format!("the store did not produce a stale refusal: {other:?}").into());
        }
    }

    let authority = BrokerAuthority::at_vault(&root)?.with_policy(write_policy()?);
    let tools = Tools::new(&authority);

    // Every byte write and edit, called with a hash the caller could not have
    // read, is the path refusal: the path and the link count, no snapshot.
    let writes: Vec<Result<Snapshot, Refusal>> = vec![
        tools.note_create(&mut store, &hard, "MINE\n", "ses_1"),
        tools.note_update(&mut store, &hard, &wrong, "MINE\n"),
        tools.section_update(
            &mut store,
            &hard,
            &wrong,
            &SectionRef::parse("public/hard.md#x")?,
            "MINE\n",
        ),
        tools.frontmatter_update(
            &mut store,
            &hard,
            &wrong,
            &[(String::from("title"), String::from("MINE"))],
        ),
        tools.note_link(&mut store, &hard, &wrong, "Other"),
        tools.note_unlink(&mut store, &hard, &wrong, "Other"),
    ];
    for write in writes {
        assert_write_refused_without_bytes(write)?;
    }

    // The case the item is titled for: the caller holds the hash the note
    // really has, so a write the tool let through would edit the inode the
    // denied name reaches. The refusal must come before the store is asked
    // anything at all.
    {
        let mut counting = Counting::new(&mut store);
        assert_write_refused_without_bytes(tools.note_update(
            &mut counting,
            &hard,
            &secret_hash(&hard),
            "MINE\n",
        ))?;
        assert_eq!(
            counting.compares.get(),
            0,
            "the valid-hash write reached compare-and-write"
        );
        assert_eq!(
            counting.reads.get(),
            0,
            "the valid-hash write read the note"
        );
    }

    // The refused calls changed no byte and removed no name: both directory
    // entries still read the denied bytes and still name the same inode.
    assert_eq!(fs::read_to_string(root.join("public/hard.md"))?, "SECRET\n");
    assert_eq!(fs::read_to_string(root.join("internal/b.md"))?, "SECRET\n");
    assert_eq!(fs::metadata(root.join("public/hard.md"))?.nlink(), 2);
    assert_eq!(fs::metadata(root.join("internal/b.md"))?.nlink(), 2);

    // A stale delete and a stale move are the same path refusal: a wrong hash
    // must not become the oracle the denied read refused to be.
    assert_write_refused_without_bytes(tools.note_delete(&mut store, &hard, &wrong))?;
    assert_write_refused_without_bytes(tools.note_move(&mut store, &hard, &wrong, &moved))?;

    // The delete is a name operation and still works: the alias goes, the
    // denied note keeps its bytes and its remaining name.
    tools.note_delete(&mut store, &hard, &secret_hash(&hard))?;
    assert!(
        !root.join("public/hard.md").exists(),
        "the delete kept the alias"
    );
    assert_eq!(fs::read_to_string(root.join("internal/b.md"))?, "SECRET\n");
    assert_eq!(fs::metadata(root.join("internal/b.md"))?.nlink(), 1);

    // The move is a name operation too: re-link the denied note, move the
    // alias, and the inode keeps both names. The denied name never moves.
    fs::hard_link(root.join("internal/b.md"), root.join("public/hard.md"))?;
    tools.note_move(&mut store, &hard, &secret_hash(&hard), &moved)?;
    assert!(!root.join("public/hard.md").exists());
    assert_eq!(
        fs::read_to_string(root.join("public/moved.md"))?,
        "SECRET\n"
    );
    assert_eq!(fs::metadata(root.join("internal/b.md"))?.nlink(), 2);
    Ok(())
}

/// The hardlinked public name is refused with its path and its link count.
fn assert_refused_as_hardlinked(result: Result<Snapshot, Refusal>) -> Result<(), Box<dyn Error>> {
    match result {
        Err(refusal) => {
            println!("`vault.read` on public/hard.md: {refusal}");
            assert_eq!(refusal.code(), "path.invalid");
            let rendered = refusal.to_string();
            assert!(
                rendered.contains("public/hard.md"),
                "the refusal does not quote the path: {rendered}"
            );
            assert!(
                rendered.contains("2 names"),
                "the refusal does not quote the link count: {rendered}"
            );
            match refusal {
                Refusal::Path { path, defect } => {
                    assert_eq!(path, "public/hard.md", "the refusal names a different note");
                    assert!(
                        matches!(defect, PathDefect::Hardlinked { links: 2 }),
                        "the refusal does not carry the link count: {defect}"
                    );
                }
                other => {
                    return Err(
                        format!("the hardlink failed for the wrong reason: {other:?}").into(),
                    );
                }
            }
            Ok(())
        }
        Ok(snapshot) => {
            Err(format!("the hardlink read the denied note: {:?}", snapshot.source()).into())
        }
    }
}
