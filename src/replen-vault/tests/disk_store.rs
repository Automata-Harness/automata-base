//! The disk store through the tool layer: the race, the refusal, the bytes.
//!
//! # What this file is for
//!
//! V4.4's lost-update test was sequential. Its store hook fired before the
//! snapshot, so it proved the compare happened at commit time and never
//! exercised two writers that both read the same state. This file runs two
//! threads through the real [`DiskStore`], each with its own handle, a barrier
//! between their reads and their commits, and asserts that the loser's file is
//! the winner's bytes while the loser's refusal carries its own draft and the
//! winner's current hash.
//!
//! # The test can fail
//!
//! [`a_non_atomic_store_reddens_the_lost_update_assertion`] runs the *same*
//! race and the *same* assertion function against [`LooseStore`], a store whose
//! write ignores the precondition. It is `#[should_panic]` on the assertion's
//! message, so the assertion is shown to distinguish a compare-and-swap from a
//! last-writer-wins write rather than merely passing for the real store. The
//! check a reviewer makes by deleting the compare from `DiskStore::update` is
//! the same check this test makes about the scenario.

use std::error::Error;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::Barrier;
use std::thread;

use replen_base::replen_permissions::{Action, Decision, Pattern, Policy, Rule, Scope};
use replen_base::replen_testkit::TempDir;
use replen_base::replen_vault::NotePath;
use replen_base::replen_vault::index::SectionRef;
use replen_base::replen_vault::store::{BrokerAuthority, DiskStore};
use replen_base::replen_vault::tools::{Draft, Precondition, Refusal, Snapshot, Store, Tools};

/// One writer's draft, and what the store did with it.
struct Attempt {
    draft: String,
    result: Result<Snapshot, Refusal>,
}

/// A vault root with its three folders, under the approved fixture root.
fn vault(label: &str) -> Result<(TempDir, PathBuf), Box<dyn Error>> {
    let fixture = TempDir::new(label)?;
    let root = fixture.join("vault");
    for folder in ["public", "internal", "_meta"] {
        fs::create_dir_all(root.join(folder))?;
    }
    Ok((fixture, root))
}

fn note_path(spec: &str) -> Result<NotePath, Box<dyn Error>> {
    Ok(NotePath::parse(spec)?)
}

/// A policy that allows `vault.write` everywhere.
fn allow_writes() -> Result<Policy, Box<dyn Error>> {
    Ok(Policy::build(
        Scope::Workspace,
        vec![Rule::new(
            Action::VaultWrite,
            Pattern::any(),
            Decision::Allow,
            Scope::Workspace,
        )],
    )?)
}

fn authority(root: &Path) -> Result<BrokerAuthority, Box<dyn Error>> {
    Ok(BrokerAuthority::at_vault(root)?.with_policy(allow_writes()?))
}

/// Run two writers that both hold `expected`, release them together, and return
/// both outcomes.
///
/// The barrier sits after both handles are open and after both preconditions
/// are in hand, and before either commit. That is the window a read-then-write
/// store loses an update in: both writers have read the same state, and the
/// store's compare is the only thing that can refuse the second one.
fn race<S, F>(
    open: F,
    root: &Path,
    note: &NotePath,
    drafts: [&'static str; 2],
    expected: [Precondition; 2],
) -> Result<Vec<Attempt>, Box<dyn Error>>
where
    S: Store + Send + 'static,
    F: Fn(&Path) -> Result<S, String> + Send + Sync + Clone + 'static,
{
    let barrier = Arc::new(Barrier::new(2));
    let mut handles = Vec::new();
    for (draft, expected) in drafts.into_iter().zip(expected) {
        let root = root.to_path_buf();
        let note = note.clone();
        let barrier = Arc::clone(&barrier);
        let open = open.clone();
        handles.push(thread::spawn(move || -> Result<Attempt, String> {
            let mut store = open(&root)?;
            barrier.wait();
            let result = store.compare_and_write(&note, &expected, draft);
            Ok(Attempt {
                draft: draft.to_owned(),
                result,
            })
        }));
    }
    let mut attempts = Vec::new();
    for handle in handles {
        attempts.push(handle.join().map_err(|_| "a writer panicked")??);
    }
    Ok(attempts)
}

/// The property: exactly one writer wins, the other is refused with its own
/// draft and the winner's current hash, and the file holds the winner's bytes.
fn assert_no_lost_update(
    attempts: &[Attempt],
    root: &Path,
    note: &NotePath,
) -> Result<(), Box<dyn Error>> {
    assert_eq!(attempts.len(), 2, "the race did not run two writers");
    let winners: Vec<&Attempt> = attempts
        .iter()
        .filter(|attempt| attempt.result.is_ok())
        .collect();
    let losers: Vec<&Attempt> = attempts
        .iter()
        .filter(|attempt| attempt.result.is_err())
        .collect();
    assert_eq!(
        winners.len(),
        1,
        "the compare did not hold: {} writers succeeded ({:?})",
        winners.len(),
        attempts
            .iter()
            .map(|attempt| &attempt.draft)
            .collect::<Vec<_>>()
    );
    assert_eq!(losers.len(), 1, "the race did not produce one loser");

    let winner = winners[0];
    let winner_snapshot = winner
        .result
        .as_ref()
        .map_err(|refusal| format!("the winner was refused: {refusal}"))?;
    let loser = losers[0];
    match &loser.result {
        Err(Refusal::Stale(state)) => {
            assert_eq!(
                state.current_hash(),
                Some(winner_snapshot.hash()),
                "the loser did not see the winner's current hash"
            );
            assert_eq!(
                state.draft(),
                &Draft::Note(loser.draft.clone()),
                "the loser did not get its own draft back"
            );
            assert_eq!(state.path(), note);
        }
        other => return Err(format!("the loser was not refused as stale: {other:?}").into()),
    }

    let store = DiskStore::open(root)?;
    let on_disk = store.read(note)?.ok_or("the note vanished")?;
    assert_eq!(
        on_disk.hash(),
        winner_snapshot.hash(),
        "the file is not the winner's"
    );
    assert_eq!(
        on_disk.source(),
        winner.draft,
        "the file does not hold the winner's bytes"
    );
    assert_ne!(
        on_disk.source(),
        loser.draft,
        "the file holds the loser's draft: the update was lost"
    );
    Ok(())
}

#[test]
fn lost_update_is_refused_by_the_disk_store() -> Result<(), Box<dyn Error>> {
    let (_fixture, root) = vault("disk-lost-update")?;
    let note = note_path("public/a.md")?;
    let mut store = DiskStore::open(&root)?;
    store.compare_and_write(&note, &Precondition::Absent, "v1\n")?;
    let read = store.read(&note)?.ok_or("the note was not created")?;

    let attempts = race(
        |root| DiskStore::open(root).map_err(|error| error.to_string()),
        &root,
        &note,
        ["first\n", "second\n"],
        [Precondition::of(&read), Precondition::of(&read)],
    )?;

    // The quote the item asks for: the loser's refusal, and the file it did not
    // change. Printed so a `--nocapture` run shows both facts.
    for attempt in &attempts {
        match &attempt.result {
            Ok(snapshot) => println!("winner {}: {}", snapshot.path(), snapshot.hash()),
            Err(refusal) => println!("loser {}: {refusal}", attempt.draft.trim_end()),
        }
    }
    println!(
        "file after the race: {:?}",
        fs::read_to_string(store.path_of(&note))?
    );

    assert_no_lost_update(&attempts, &root, &note)
}

#[test]
fn lost_update_is_refused_when_two_creates_race() -> Result<(), Box<dyn Error>> {
    let (_fixture, root) = vault("disk-create-race")?;
    let note = note_path("public/a.md")?;

    let attempts = race(
        |root| DiskStore::open(root).map_err(|error| error.to_string()),
        &root,
        &note,
        ["first\n", "second\n"],
        [Precondition::Absent, Precondition::Absent],
    )?;

    let winners: Vec<&Attempt> = attempts
        .iter()
        .filter(|attempt| attempt.result.is_ok())
        .collect();
    assert_eq!(
        winners.len(),
        1,
        "two creates both succeeded: {:?}",
        attempts
            .iter()
            .map(|attempt| (&attempt.draft, &attempt.result))
            .collect::<Vec<_>>()
    );
    let loser = attempts
        .iter()
        .find(|attempt| attempt.result.is_err())
        .ok_or("the create race had no loser")?;
    match &loser.result {
        Err(Refusal::Stale(state)) => {
            assert_eq!(
                state.current().map(Snapshot::source),
                Some(winners[0].draft.as_str()),
                "the loser was not shown the note that appeared first"
            );
            assert_eq!(state.draft(), &Draft::Note(loser.draft.clone()));
        }
        other => return Err(format!("the loser was not refused as stale: {other:?}").into()),
    }
    assert_eq!(
        fs::read_to_string(root.join("public/a.md"))?,
        winners[0].draft
    );
    Ok(())
}

/// A store with no compare and no atomic rename: the defect the assertion above
/// must catch.
///
/// It is not a model of the production store; it is the control. The same race
/// and the same [`assert_no_lost_update`] run against it, and the assertion
/// panics because both writes land. If a change to `DiskStore` made it behave
/// like this, the test above would fail with the same message.
struct LooseStore {
    root: PathBuf,
}

impl LooseStore {
    fn new(root: &Path) -> Self {
        Self {
            root: root.to_path_buf(),
        }
    }

    fn path_of(&self, note: &NotePath) -> PathBuf {
        self.root.join(note.as_str())
    }
}

impl Store for LooseStore {
    fn read(&self, path: &NotePath) -> Result<Option<Snapshot>, Refusal> {
        match fs::read_to_string(self.path_of(path)) {
            Ok(source) => Ok(Some(Snapshot::new(path.clone(), source))),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(Refusal::Store {
                path: path.clone(),
                operation: "read",
                reason: error.to_string(),
            }),
        }
    }

    fn compare_and_write(
        &mut self,
        path: &NotePath,
        _expected: &Precondition,
        after: &str,
    ) -> Result<Snapshot, Refusal> {
        fs::write(self.path_of(path), after).map_err(|error| Refusal::Store {
            path: path.clone(),
            operation: "write",
            reason: error.to_string(),
        })?;
        Ok(Snapshot::new(path.clone(), after.to_owned()))
    }

    fn compare_and_delete(
        &mut self,
        path: &NotePath,
        _expected: &Precondition,
    ) -> Result<Snapshot, Refusal> {
        Err(Refusal::Store {
            path: path.clone(),
            operation: "delete",
            reason: String::from("the loose store is only used to lose an update"),
        })
    }

    fn compare_and_move(
        &mut self,
        from: &NotePath,
        _expected: &Precondition,
        _to: &NotePath,
    ) -> Result<Snapshot, Refusal> {
        Err(Refusal::Store {
            path: from.clone(),
            operation: "move",
            reason: String::from("the loose store is only used to lose an update"),
        })
    }
}

#[test]
#[should_panic(expected = "the compare did not hold")]
fn a_non_atomic_store_reddens_the_lost_update_assertion() {
    if let Err(error) = non_atomic_lost_update() {
        panic!("the non-atomic fixture must build: {error}");
    }
}

fn non_atomic_lost_update() -> Result<(), Box<dyn Error>> {
    let (_fixture, root) = vault("loose-lost-update")?;
    let note = note_path("public/a.md")?;
    let mut store = LooseStore::new(&root);
    store.compare_and_write(&note, &Precondition::Absent, "v1\n")?;
    let read = store.read(&note)?.ok_or("the note was not created")?;

    let attempts = race(
        |root| Ok(LooseStore::new(root)),
        &root,
        &note,
        ["first\n", "second\n"],
        [Precondition::of(&read), Precondition::of(&read)],
    )?;
    assert_no_lost_update(&attempts, &root, &note)
}

#[test]
fn store_section_update_preserves_every_other_byte_on_disk() -> Result<(), Box<dyn Error>> {
    let (_fixture, root) = vault("disk-section")?;
    let note = note_path("public/a.md")?;
    let source = "---\nz: 1\na: 2\n---\n# One  \r\nfirst  \r\n\r\n## Two\r\nsecond\r\n\r\n### Three\r\nthird\r\n\r\n## Four\r\nfourth";
    let mut store = DiskStore::open(&root)?;
    store.compare_and_write(&note, &Precondition::Absent, source)?;

    let authority = authority(&root)?;
    let tools = Tools::new(&authority);
    let snapshot = tools.note_read(&store, &note)?;
    let section = SectionRef::parse("public/a.md#four")?;
    let updated = tools.section_update(
        &mut store,
        &note,
        &Precondition::of(&snapshot),
        &section,
        "last",
    )?;

    let boundary = source
        .find("## Four")
        .ok_or("the fixture has no `## Four`")?;
    let expected = format!("{}## Four\r\nlast", &source[..boundary]);
    assert_eq!(
        updated.source(),
        expected,
        "the tool computed different bytes"
    );
    assert_eq!(
        fs::read_to_string(store.path_of(&note))?,
        expected,
        "the disk writer did not write the bytes the tool computed"
    );
    assert!(
        expected.starts_with(&source[..boundary]),
        "a byte before the target section moved"
    );
    assert!(
        !expected.ends_with('\n'),
        "the note's missing final newline was added"
    );
    assert!(
        expected.contains("# One  \r\nfirst  \r\n"),
        "trailing spaces or CRLF did not survive"
    );
    Ok(())
}

#[test]
fn store_move_checks_both_paths_before_it_moves() -> Result<(), Box<dyn Error>> {
    let (_fixture, root) = vault("disk-move-authority")?;
    let from = note_path("public/a.md")?;
    let to = note_path("internal/a.md")?;
    let mut store = DiskStore::open(&root)?;
    store.compare_and_write(&from, &Precondition::Absent, "source\n")?;

    let policy = Policy::build(
        Scope::Workspace,
        vec![
            Rule::new(
                Action::VaultWrite,
                Pattern::any(),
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
    )?;
    let authority = BrokerAuthority::at_vault(&root)?.with_policy(policy);
    let tools = Tools::new(&authority);
    let snapshot = tools.note_read(&store, &from)?;

    match tools.note_move(&mut store, &from, &Precondition::of(&snapshot), &to) {
        Err(Refusal::Denied { path, .. }) => {
            assert_eq!(path, to, "the refusal is not on the destination path");
        }
        other => return Err(format!("the move was not refused: {other:?}").into()),
    }
    assert_eq!(
        store
            .read(&from)?
            .ok_or("the source was moved despite the refusal")?
            .source(),
        "source\n"
    );
    assert_eq!(store.read(&to)?, None, "the destination was created");
    Ok(())
}

#[test]
fn store_authority_refuses_a_write_a_deny_covers() -> Result<(), Box<dyn Error>> {
    let (_fixture, root) = vault("disk-authority-default")?;
    let note = note_path("public/a.md")?;
    let mut store = DiskStore::open(&root)?;
    store.compare_and_write(&note, &Precondition::Absent, "first\n")?;

    let policy = Policy::build(
        Scope::Workspace,
        vec![Rule::new(
            Action::VaultWrite,
            Pattern::any(),
            Decision::Deny,
            Scope::Workspace,
        )],
    )?;
    let authority: BrokerAuthority = BrokerAuthority::at_vault(&root)?.with_policy(policy);
    let tools = Tools::new(&authority);
    let snapshot = tools.note_read(&store, &note)?;
    match tools.note_update(&mut store, &note, &Precondition::of(&snapshot), "second\n") {
        Err(Refusal::Denied { action, reason, .. }) => {
            assert_eq!(action, "vault.write");
            assert!(
                reason.contains("workspace"),
                "the refusal names the rule's layer: {reason}"
            );
        }
        other => return Err(format!("the write was not refused: {other:?}").into()),
    }
    assert_eq!(
        store.read(&note)?.ok_or("the note was deleted")?.source(),
        "first\n"
    );
    Ok(())
}

#[test]
fn store_read_refuses_a_symlink_that_leaves_the_vault() -> Result<(), Box<dyn Error>> {
    let (fixture, root) = vault("disk-symlink-read")?;
    let outside = fixture.join("outside.md");
    fs::write(&outside, "OUTSIDE\n")?;
    let link = root.join("public").join("link.md");
    std::os::unix::fs::symlink(&outside, &link)?;
    assert_eq!(
        fs::read_to_string(&link)?,
        "OUTSIDE\n",
        "the fixture's link does not resolve outside the vault"
    );

    let store = DiskStore::open(&root)?;
    let authority = BrokerAuthority::at_vault(&root)?;
    let tools = Tools::new(&authority);
    let note = note_path("public/link.md")?;

    match tools.note_read(&store, &note) {
        Err(Refusal::Denied {
            action,
            path: denied,
            reason,
        }) => {
            assert_eq!(action, "vault.read");
            assert_eq!(denied, note);
            assert!(
                reason.contains("path.outside_workspace"),
                "the refusal does not name the escape: {reason}"
            );
        }
        Ok(snapshot) => {
            return Err(format!(
                "the symlink read outside the vault: {:?}",
                snapshot.source()
            )
            .into());
        }
        other => return Err(format!("the read failed for the wrong reason: {other:?}").into()),
    }
    Ok(())
}

/// The rule decides the read, on the path the store will read.
///
/// The policy has an explicit `VaultRead allow` for `public/` and a
/// `VaultRead deny` for `internal/`, so the public row is a rule and not the
/// class default. A plain internal note is denied by the internal rule, and
/// `public/link.md -> internal/b.md` is denied by that same **internal** rule
/// because the authority asks the broker about the resolved path. Before that
/// change the alias matched the `public` allow and returned `SECRET`.
#[test]
fn store_read_asks_vault_read_and_the_rule_decides() -> Result<(), Box<dyn Error>> {
    let (_fixture, root) = vault("disk-read-rule")?;
    let mut store = DiskStore::open(&root)?;
    let public = note_path("public/a.md")?;
    let internal = note_path("internal/b.md")?;
    let alias = note_path("public/link.md")?;
    store.compare_and_write(&public, &Precondition::Absent, "public\n")?;
    store.compare_and_write(&internal, &Precondition::Absent, "SECRET\n")?;
    std::os::unix::fs::symlink(root.join("internal/b.md"), root.join("public/link.md"))?;

    let policy = Policy::build(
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
    )?;
    let authority = BrokerAuthority::at_vault(&root)?.with_policy(policy);
    let tools = Tools::new(&authority);

    let allowed = tools.note_read(&store, &public)?;
    println!(
        "`vault.read` on public/a.md: allowed by the public rule: {:?}",
        allowed.source()
    );
    assert_eq!(
        allowed.source(),
        "public\n",
        "the public read was not allowed by its own rule"
    );
    match tools.note_read(&store, &internal) {
        Err(Refusal::Denied {
            action,
            path: denied,
            reason,
        }) => {
            println!("`vault.read` on internal/b.md: {action} {denied}: {reason}");
            assert_eq!(action, "vault.read");
            assert_eq!(denied, internal);
            assert!(
                reason.contains("internal"),
                "the internal read was not denied by the internal rule: {reason}"
            );
        }
        other => return Err(format!("the internal read was not refused: {other:?}").into()),
    }
    match tools.note_read(&store, &alias) {
        Err(Refusal::Denied {
            action,
            path: denied,
            reason,
        }) => {
            println!("`vault.read` on public/link.md: {action} {denied}: {reason}");
            assert_eq!(action, "vault.read");
            assert_eq!(denied, alias);
            assert!(
                reason.contains("internal"),
                "the alias was not denied by the rule its target names: {reason}"
            );
        }
        Ok(snapshot) => {
            return Err(
                format!("the alias read the resolved note: {:?}", snapshot.source()).into(),
            );
        }
        other => return Err(format!("the alias failed for the wrong reason: {other:?}").into()),
    }
    Ok(())
}
