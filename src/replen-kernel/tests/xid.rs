//! The kernel's identifier grammar, held to the interpreter's.
//!
//! A `done` frame's namespace delta names the model's identifiers, and the
//! runtime that emits them is `CPython`. The host refuses a name the runtime could
//! not have bound, and the runtime refuses to emit a name the host would refuse,
//! so the two halves share one grammar: `XID_Start` then `XID_Continue`, on the
//! NFKC-stable form. The host's copy is [`replen_base::replen_kernel::xid`], and this file is
//! what makes it a copy rather than a claim - it asks `python3` for its own two
//! sets and compares **every code point**, not a sample.
//!
//! Why the tables exist at all: `std` has no XID table. `char::is_alphabetic`
//! is the Alphabetic property, which accepts `x²` (a name Python rejects) and
//! refuses a combining mark (a name Python accepts), so an approximation is
//! wrong in both directions. A Unicode data crate would be a dependency this
//! crate does not have, so the tables are generated - and this test is what
//! keeps them honest, including across a Python upgrade that moves Unicode: the
//! failure names the first code point that moved.

#[path = "support/xid.rs"]
mod support;

use std::io::Read;
use std::path::PathBuf;

use replen_base::replen_kernel::SpawnSpec;
use replen_base::replen_kernel::xid;

use support::Fixture;

/// The checkout's `python/` directory, where the runtime package lives.
fn python_directory() -> PathBuf {
    PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/src/replen-kernel"))
        .parent()
        .and_then(std::path::Path::parent)
        .map_or_else(|| PathBuf::from("python"), |root| root.join("python"))
}

/// The interpreter's own answer, as one range per line.
///
/// The two sets are `c.isidentifier()` and `('a' + c).isidentifier()`: the first
/// is "this character may start a name", the second is "this character may
/// follow one". Both are `CPython`'s rule rather than a restatement of it, which
/// is the whole point - the host is being compared with the interpreter it
/// supervises, not with a second table somebody typed.
const RANGES: &str = "
def ranges(pred):
    out = []
    begin = prev = None
    for cp in range(0x110000):
        if pred(chr(cp)):
            if begin is None:
                begin = cp
            prev = cp
        elif begin is not None:
            out.append((begin, prev))
            begin = None
    if begin is not None:
        out.append((begin, prev))
    return out

start = ranges(str.isidentifier)
cont = ranges(lambda c: ('a' + c).isidentifier())
print(len(start), len(cont))
for low, high in start:
    print('start', low, high)
for low, high in cont:
    print('continue', low, high)
";

/// Which code points each set holds, expanded from the interpreter's ranges.
///
/// A `Vec` rather than an array: a million booleans twice over is more than a
/// test thread's stack, and the tables are the interpreter's own.
fn expected(text: &str) -> Result<(Vec<bool>, Vec<bool>), Box<dyn std::error::Error>> {
    let mut start = vec![false; CODE_POINTS];
    let mut cont = vec![false; CODE_POINTS];
    let mut lines = text.lines();
    let header = lines.next().ok_or("the interpreter printed nothing")?;
    let mut fields = header.split_whitespace();
    let start_count: usize = fields.next().ok_or("no start count")?.parse()?;
    let cont_count: usize = fields.next().ok_or("no continue count")?.parse()?;
    let (mut starts, mut conts) = (0, 0);
    for line in lines {
        let mut fields = line.split_whitespace();
        let which = fields.next().ok_or("a range without a set")?;
        let low: u32 = fields.next().ok_or("a range without a start")?.parse()?;
        let high: u32 = fields.next().ok_or("a range without an end")?.parse()?;
        let set = match which {
            "start" => {
                starts += 1;
                &mut start
            }
            "continue" => {
                conts += 1;
                &mut cont
            }
            other => return Err(format!("unknown set `{other}`").into()),
        };
        for code in low..=high {
            set[usize::try_from(code)?] = true;
        }
    }
    assert_eq!(starts, start_count, "the interpreter's start count");
    assert_eq!(conts, cont_count, "the interpreter's continue count");
    Ok((start, cont))
}

/// The number of code points a `char` can hold.
const CODE_POINTS: usize = 0x0011_0000;

#[test]
fn the_identifier_tables_are_the_interpreter_s() -> Result<(), Box<dyn std::error::Error>> {
    let fixture = Fixture::new("xid")?;
    let mut spec = SpawnSpec::new("python3").cwd(fixture.path());
    spec.args = vec!["-c".into(), RANGES.into()];
    spec.env_set
        .push(("PYTHONPATH".into(), python_directory().into_os_string()));
    spec.stderr_log = fixture.join("xid.stderr.log");
    let mut spawned = replen_base::replen_kernel::process::spawn(&spec)?;
    let mut text = String::new();
    spawned.stdout.read_to_string(&mut text)?;
    let status = spawned.child.wait()?;
    assert!(status.success(), "the interpreter did not answer");
    let (start, cont) = expected(&text)?;

    let mut differences = Vec::new();
    for code in 0..CODE_POINTS {
        let Some(character) = char::from_u32(u32::try_from(code)?) else {
            // A surrogate is not a `char` and cannot be in a name either.
            continue;
        };
        if xid::is_start(character) != start[code] {
            differences.push(format!("U+{code:04X} start"));
        }
        if xid::is_continue(character) != cont[code] {
            differences.push(format!("U+{code:04X} continue"));
        }
        if differences.len() >= 8 {
            break;
        }
    }
    assert!(
        differences.is_empty(),
        "the host's grammar is not the interpreter's at {}; regenerate \
         `crates/replen-kernel/src/xid.rs` from the two expressions in this file",
        differences.join(", ")
    );
    fixture.close()?;
    Ok(())
}

#[test]
fn the_two_names_the_review_named_are_classified_the_way_python_does()
-> Result<(), Box<dyn std::error::Error>> {
    // The two cases the item exists for, asserted on the host's side of the
    // wire: a combining mark continues a name, and a superscript two does not.
    // Both are what `str.isidentifier` says, which is what a cell's namespace
    // holds.
    assert!(xid::is_start('a'));
    assert!(xid::is_continue('\u{335}'), "U+0335 continues a name");
    assert!(!xid::is_start('\u{335}'), "U+0335 does not start one");
    assert!(!xid::is_continue('\u{b2}'), "U+00B2 continues nothing");
    assert!(xid::is_continue('_') && xid::is_start('_'));
    Ok(())
}
