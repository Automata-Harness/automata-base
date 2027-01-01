//! A note that writes the same link twice.
//!
//! # The defect this file exists for
//!
//! `note_links` has the identity `(note_id, kind, target)`. A note that writes
//! `[[b]]` in its introduction and again in its conclusion is ordinary prose,
//! and the duplicate is the difference between a note in the graph and a note
//! missing from it. The item was filed from a report that the second row made
//! the whole write fail with `UNIQUE constraint failed`, naming neither the
//! note nor the line. What the tree actually does is below, and it is the other
//! half of the same defect.
//!
//! # What the tree actually did, measured before this change
//!
//! The reported failure **cannot be produced on this tree**: `replen-graph`'s
//! `INSERT_NOTE_LINK` has carried `ON CONFLICT DO NOTHING` since the schema
//! landed, so SQLite collapses the duplicate instead of refusing it. Measured
//! at `5e40bf6`, on a two-note vault whose `public/a.md` writes `[[b]]`
//! twice:
//!
//! ```text
//! OK counts.note_links=2
//! ROW "public/a.md\u{1f}note\u{1f}public/b.md\u{1f}\u{1d}\u{1f}\u{1d}"
//! ```
//!
//! One row stored, two reported. The defect is therefore not a refusal but a
//! **silent** collapse: the batch carries a fact twice, the table holds it
//! once, and the count is a number of rows the graph does not have. The refusal
//! is latent rather than gone - a writer that loses the `ON CONFLICT` clause,
//! or a second writer that does not know the identity, turns an ordinary note
//! into a failed write again, and that failure names no note.
//!
//! # What is decided, and where it is visible
//!
//! A row is a **link target**: one row per `(note, kind, target)`, however many
//! times the note writes the link. The decision is recorded on [`NoteIndex::batch`]
//! and above the identity in `replen_base::replen_graph::schema`.
//!
//! The line is not the row's. The written form and its line stay in the vault's
//! link graph, which recomputes them from the note, and a [`Backlink`] carries
//! the line for a reader. So deduplicating must not touch the occurrences: a
//! fix that collapsed the two `[[b]]`s into one would save a database row and
//! lose the introduction and the conclusion, which is the worse trade.
//!
//! # What each test can detect
//!
//! Two of them fail if the deduplication is removed from `NoteIndex::batch`:
//! the row counts go from two to three, and from one to two. The one that
//! writes the same target two ways fails if the key is the note rather than the
//! target, which is the case such a key would silently swallow. The one that
//! writes twice and then rebuilds fails if either write path stops being
//! idempotent for a note holding a duplicate, which is what makes the
//! deduplication independent of the order the occurrences were collected in.
//!
//! [`Backlink`]: replen_base::replen_vault::Backlink

#[path = "common/duplicate_link.rs"]
mod common;

use std::error::Error;

use replen_base::replen_graph::Graph;
use replen_base::replen_vault::{NoteIndex, NotePath, Vault};

/// The fields `\u{1f}` joins in the graph's canonical dump.
const FIELD: char = '\u{1f}';

/// The rows the canonical dump holds for `note_links`, in dump order.
///
/// The dump lists one table per line-block: the table's name on a line, then
/// one line per row with its columns joined by `\u{1f}`. A value cannot forge
/// that separator because the dump escapes it, so splitting on it is safe.
fn note_links(dump: &str) -> Vec<Vec<String>> {
    let mut rows = Vec::new();
    let mut inside = false;
    for line in dump.lines() {
        if line == "note_links" {
            inside = true;
            continue;
        }
        if !inside {
            continue;
        }
        if !line.contains(FIELD) {
            break;
        }
        rows.push(line.split(FIELD).map(str::to_owned).collect());
    }
    rows
}

/// The four notes the duplicate cases are built from.
///
/// `public/a.md` names `public/b.md` twice, at lines 6 and 14, and `public/b.md`
/// names `public/c.md` once: the neighbour's own link is what proves the
/// duplicate was deduplicated rather than swallowed along with its note.
const NOTES: [(&str, &str); 3] = [
    (
        "public/a.md",
        "---\ntitle: A\nvisibility: public\n---\n\n\
         See [[b]] in the introduction.\n\n\
         ## Details\n\n\
         Nothing to see here.\n\n\
         ## Conclusion\n\n\
         See [[b]] again in the conclusion.\n",
    ),
    (
        "public/b.md",
        "---\ntitle: B\nvisibility: public\n---\n\n# B\n\nSee [[c]].\n",
    ),
    (
        "public/c.md",
        "---\ntitle: C\nvisibility: public\n---\n\n# C\n",
    ),
];

#[test]
fn a_duplicate_link_is_one_row_and_two_occurrences() -> Result<(), Box<dyn Error>> {
    let dir = common::workspace("duplicate-link-twice", &NOTES)?;
    let vault = Vault::discover(dir.path())?;
    let index = NoteIndex::build(&vault)?;
    let a = NotePath::parse("public/a.md")?;
    let b = NotePath::parse("public/b.md")?;

    // The prose is intact: the note wrote two links, on two lines, and the
    // index saw both. Without this, a deduplication that ate the occurrences
    // would still pass every row assertion below.
    let written: Vec<(&Option<NotePath>, usize)> = index
        .outgoing(&a)
        .iter()
        .map(|outgoing| (&outgoing.to, outgoing.site.line))
        .collect();
    assert_eq!(
        written,
        vec![(&Some(b.clone()), 6), (&Some(b.clone()), 14)],
        "the note's two `[[b]]` links are not both there, on lines 6 and 14"
    );

    let batch = index.batch()?;
    assert_eq!(
        batch.counts().note_links,
        2,
        "expected one row for a->b and one for b->c; three means the duplicate was \
         carried twice"
    );

    let mut graph = Graph::open_in(dir.path())?;
    let counts = index.write(&mut graph)?;
    assert_eq!(
        counts.note_links, 2,
        "the write reports rows that the table does not hold"
    );

    let rows = note_links(&graph.canonical_dump()?);
    assert_eq!(
        rows.len(),
        2,
        "expected one row for a->b and one for b->c, got {rows:?}"
    );
    assert_eq!(
        rows[0],
        vec![
            String::from("public/a.md"),
            String::from("note"),
            String::from("public/b.md"),
            String::from('\u{1d}'),
            String::from('\u{1d}'),
        ],
        "the duplicated link is not one row to the note it lands on"
    );
    // The second note's own link is there: deduplicating one note's rows must
    // not be a filter over the whole batch.
    assert_eq!(
        rows[1],
        vec![
            String::from("public/b.md"),
            String::from("note"),
            String::from("public/c.md"),
            String::from('\u{1d}'),
            String::from('\u{1d}'),
        ],
        "the neighbour note lost its own link"
    );

    // A backlink keeps the line, because the line belongs to the written form
    // and the written form is the vault's: this is the consequence the
    // decision accepts, and it has to be visible rather than argued.
    let lines: Vec<usize> = index
        .backlinks(&b)
        .iter()
        .map(|backlink| backlink.line)
        .collect();
    assert_eq!(lines, vec![6, 14], "a backlink lost the line it is on");

    Ok(())
}

#[test]
fn a_duplicate_written_two_ways_is_one_row() -> Result<(), Box<dyn Error>> {
    // `[[b]]` and `[[b#B]]` are two links that resolve to the same note. The
    // identity is the target the link resolves to, not the text it was written
    // as, so this is the same row - and the anchor is not lost, because the
    // anchor belongs to the occurrence the vault keeps.
    let notes: [(&str, &str); 2] = [
        (
            "public/a.md",
            "---\ntitle: A\nvisibility: public\n---\n\nSee [[b]], then [[b#B]].\n",
        ),
        (
            "public/b.md",
            "---\ntitle: B\nvisibility: public\n---\n\n# B\n",
        ),
    ];
    let dir = common::workspace("duplicate-link-anchor", &notes)?;
    let vault = Vault::discover(dir.path())?;
    let index = NoteIndex::build(&vault)?;

    assert_eq!(
        index.outgoing(&NotePath::parse("public/a.md")?).len(),
        2,
        "the fixture did not write two links, so this test proves nothing"
    );
    assert_eq!(index.batch()?.counts().note_links, 1);

    Ok(())
}

#[test]
fn a_duplicate_that_lands_and_one_that_does_not_are_two_rows() -> Result<(), Box<dyn Error>> {
    // The boundary of the rule: `[[b#Nowhere]]` does not land, so it is not the
    // target `public/b.md`. It keeps the address the note wrote, which is how
    // the finding survives the write. A deduplication keyed on the note alone
    // would throw this row away.
    let notes: [(&str, &str); 2] = [
        (
            "public/a.md",
            "---\ntitle: A\nvisibility: public\n---\n\nSee [[b]] and [[b#Nowhere]].\n",
        ),
        (
            "public/b.md",
            "---\ntitle: B\nvisibility: public\n---\n\n# B\n",
        ),
    ];
    let dir = common::workspace("duplicate-link-broken", &notes)?;
    let vault = Vault::discover(dir.path())?;
    let index = NoteIndex::build(&vault)?;

    assert_eq!(index.batch()?.counts().note_links, 2);
    let mut graph = Graph::open_in(dir.path())?;
    index.write(&mut graph)?;
    let rows = note_links(&graph.canonical_dump()?);
    let targets: Vec<&str> = rows
        .iter()
        .map(|row| row.get(2).map_or("", String::as_str))
        .collect();
    assert_eq!(
        targets,
        vec!["b#Nowhere", "public/b.md"],
        "the broken anchor and the note it is written on are one row"
    );

    Ok(())
}

#[test]
fn a_duplicate_link_survives_a_rewrite_and_a_rebuild() -> Result<(), Box<dyn Error>> {
    // The duplicate is a fact about the note, not about when the note was read:
    // a rebuild of the same notes is the same dump, and a second write of the
    // same batch changes nothing. Idempotence is what makes the deduplication
    // order-independent, which is the property a set has and a list does not.
    let dir = common::workspace("duplicate-link-idempotent", &NOTES)?;
    let vault = Vault::discover(dir.path())?;
    let index = NoteIndex::build(&vault)?;
    let mut graph = Graph::open_in(dir.path())?;

    index.write(&mut graph)?;
    let once = graph.canonical_dump()?;
    index.write(&mut graph)?;
    assert_eq!(
        once,
        graph.canonical_dump()?,
        "a second write of the same notes changed the graph"
    );
    index.rebuild(&mut graph)?;
    assert_eq!(
        once,
        graph.canonical_dump()?,
        "a rebuild disagrees with the incremental write on a duplicated link"
    );

    Ok(())
}
