//! The scheduler reads the class grammar from `replen-plan`; it owns none.
//!
//! `overlap` asks a second question - can two patterns name one path - and
//! answering it used to mean a copy of `class_at` and `CharClass` in
//! `crates/replen-scheduler/src/glob.rs`. A6.11g moved the parser into
//! `crate::replen_plan::glob` and the copy went with it. This test is the crate-local
//! half of that guard: the census in `scripts/scaffold.py` fingerprints the
//! full path grammar (a segment split, a `"**"` segment and a class range), so
//! it sees a copy of the matcher but not a bare class parser, and a class
//! spelling with two readers is the drift A6.11g exists to stop.
//!
//! It is a source check on purpose, like `replen-git`'s `no_bypass`: the copy is
//! dangerous in the code nobody remembered to route through the plan, and a
//! runtime test can only exercise the paths somebody called.

use std::error::Error;
use std::fs;
use std::path::{Path, PathBuf};

type Fallible = Result<(), Box<dyn Error + Send + Sync>>;

#[test]
fn the_scheduler_reads_the_class_grammar_from_the_plan() -> Fallible {
    let source =
        PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/src/replen-scheduler")).join("src");
    let mut checked = 0;
    let mut calls_the_plan = false;
    walk(&source, &mut checked, &mut calls_the_plan)?;
    assert!(checked > 0, "no source files were checked");
    assert!(
        calls_the_plan,
        "no scheduler source names `crate::replen_plan::glob`, so nothing reads the one class parser"
    );
    Ok(())
}

fn walk(directory: &Path, checked: &mut usize, calls_the_plan: &mut bool) -> Fallible {
    for entry in fs::read_dir(directory)? {
        let entry = entry?;
        let path = entry.path();
        if entry.file_type()?.is_dir() {
            walk(&path, checked, calls_the_plan)?;
            continue;
        }
        if path.extension().and_then(|extension| extension.to_str()) != Some("rs") {
            continue;
        }
        *checked += 1;
        let text = fs::read_to_string(&path)?;
        assert!(
            !text.contains("fn class_at"),
            "{} parses character classes itself; call `replen_base::replen_plan::glob::class_at`",
            path.display()
        );
        assert!(
            !text.contains("struct CharClass"),
            "{} declares its own character class; use `replen_base::replen_plan::glob::CharClass`",
            path.display()
        );
        *calls_the_plan |= text.contains("crate::replen_plan::glob");
    }
    Ok(())
}
