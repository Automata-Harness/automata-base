//! The reviewer's write path is absent, and this test is what keeps it absent.
//!
//! # The claim, and the hole the doctests leave
//!
//! `ReadOnlyGrant` has a read set and a run set: no write set, no `write`
//! method, and no constructor that takes a write capability. That is the whole
//! argument for "the reviewer never writes" being a property of the type rather
//! than a request in a prompt.
//!
//! The crate's two `compile_fail` doctests pin the *constructor* (`E0271`, a
//! write's item type where a read belongs) and the absence of
//! `Grant::from_read_only` (`E0599`). Neither pins the method set. A reviewer
//! proved the gap by adding
//!
//! ```text
//! pub fn write(&self, capability: &WriteCapability) -> Option<Admitted>
//! ```
//!
//! to `impl ReadOnlyGrant`: all thirty-seven tests stayed green, and so did
//! `--doc` at four. Nothing in the crate can see a method it never calls, so an
//! invariant no test can falsify is a comment, not a wall.
//!
//! # Why a source scan, and not a third doctest
//!
//! A `compile_fail,E0599` doctest calling `ReadOnlyGrant::write` would pin the
//! name `write` and nothing else. A door spelled `admit_write`, `widen` or
//! `into_grant` compiles, and the doctest stays green because it never mentions
//! it. This test reads the crate's own source instead, the way
//! `replen-vault`'s `the_only_writer_in_the_crate_is_write_normalized` pins that
//! crate's single write site: the offender list is a literal, and the equality
//! against it is the whole assertion.
//!
//! Two properties, because they fail differently:
//!
//! 1. [`the_read_only_grant_names_no_write_door`] pins the method set of
//!    `impl ReadOnlyGrant` to the five names it ships with. *Any* addition
//!    fails, whatever it is called and whatever it returns, so the door cannot
//!    reappear under a spelling nobody thought of.
//! 2. [`the_only_write_door_in_the_crate_is_grant_write`] pins the crate's
//!    proof-minting surface: exactly one function anywhere in `src/` can turn a
//!    `WriteCapability` into an `Admitted`, and it is `Grant::write`. A door
//!    added to `Authority`, to `Role`, or beside `Grant` is caught here even
//!    though it is outside the `ReadOnlyGrant` block.
//!
//! # What this test cannot see
//!
//! It reads text, not types, so it cannot prove that `Admitted` is unforgeable;
//! the private field is what does that. It also cannot see a door added to a
//! *different* crate. It pins this crate's write surface, which is the claim
//! the module doc makes.

use std::error::Error;
use std::path::{Path, PathBuf};

/// The methods `impl ReadOnlyGrant` is allowed to name, sorted.
///
/// `new`, the two doors it holds, and the two accessors a report reads. There
/// is no entry for a write, and the failure message says what to do if a future
/// item believes it needs one.
const READ_ONLY_METHODS: [&str; 5] = ["new", "read", "reads", "run", "runs"];

/// The one write door in the crate, as `file: fn`.
const THE_WRITE_DOOR: &str = "grant.rs: write";

/// One `fn` definition: its name, its signature, and where it sits.
struct Definition {
    /// The function's name, without the `fn` keyword.
    name: String,
    /// Everything from `fn` to the end of the return type, whitespace collapsed.
    signature: String,
    /// The line the `fn` keyword is on, counted from the start of the text that
    /// was scanned. [`without_comments`] keeps every newline, so for a whole
    /// file this is the file's own line number.
    line: usize,
}

#[test]
fn the_read_only_grant_names_no_write_door() -> Result<(), Box<dyn Error>> {
    let source = crate_source();
    let mut named: Vec<String> = Vec::new();

    for file in rust_files(&source)? {
        let text = without_comments(&std::fs::read_to_string(&file)?);
        for body in impl_bodies(&text, "ReadOnlyGrant") {
            for definition in definitions(&body) {
                named.push(definition.name);
            }
        }
    }

    // Sorted, so that the literal above is the whole assertion and a duplicate
    // method - a second `impl ReadOnlyGrant` block, say - shows up as one.
    named.sort();

    assert_eq!(
        named,
        READ_ONLY_METHODS.to_vec(),
        "`impl ReadOnlyGrant` must name exactly {READ_ONLY_METHODS:?}, and it names {named:?}. \
         A method on this type is a door on every read-only role, and the reviewer's write path \
         is meant to be absent rather than denied: a dispatcher holding this grant cannot even \
         name the call it would make to write. If the addition is genuinely not a door - it \
         cannot mint an `Admitted` from a write capability - add its name above and say in the \
         commit why it cannot."
    );

    Ok(())
}

#[test]
fn the_only_write_door_in_the_crate_is_grant_write() -> Result<(), Box<dyn Error>> {
    let source = crate_source();
    let mut offenders: Vec<String> = Vec::new();
    // The same sites with their line numbers, so that two entries in the list
    // above cannot look identical in the failure message.
    let mut located: Vec<String> = Vec::new();

    for file in rust_files(&source)? {
        let text = without_comments(&std::fs::read_to_string(&file)?);
        for definition in definitions(&text) {
            // A write door is a function that can mint the proof from a write
            // capability: it names `WriteCapability` in its parameters and
            // `Admitted` in what it returns. `WriteScope::admits` takes a
            // `WriteCapability` and answers `bool`, so it is a predicate and
            // not a door, and it is correctly absent from this list.
            if definition.signature.contains("WriteCapability")
                && definition.signature.contains("Admitted")
            {
                offenders.push(format!("{}: {}", relative(&source, &file), definition.name));
                located.push(format!(
                    "{}:{}: {}",
                    relative(&source, &file),
                    definition.line,
                    definition.name
                ));
            }
        }
    }

    assert_eq!(
        offenders,
        vec![String::from(THE_WRITE_DOOR)],
        "exactly one function in replen-roles may turn a `WriteCapability` into an `Admitted`, and \
         it is `Grant::write`; these are the sites that do: {located:?}. A second entry is a \
         second write path, and the read-only types exist so that there is one, on the writing \
         grant alone."
    );

    Ok(())
}

/// The crate's own `src/`, which is what these tests read.
fn crate_source() -> PathBuf {
    Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/src/replen-roles")).join("src")
}

/// Every `.rs` file under `root`, recursively, sorted.
fn rust_files(root: &Path) -> Result<Vec<PathBuf>, Box<dyn Error>> {
    let mut found = Vec::new();
    let mut stack = vec![root.to_path_buf()];

    while let Some(directory) = stack.pop() {
        for entry in std::fs::read_dir(&directory)? {
            let entry = entry?;
            let path = entry.path();
            let kind = entry.file_type()?;
            if kind.is_dir() {
                stack.push(path);
            } else if path.extension().is_some_and(|extension| extension == "rs") {
                found.push(path);
            }
        }
    }

    found.sort();
    Ok(found)
}

/// `file` as a failure message writes it: relative to `src/`.
fn relative(source: &Path, file: &Path) -> String {
    file.strip_prefix(source)
        .unwrap_or(file)
        .display()
        .to_string()
}

/// `text` with every comment replaced by nothing, and its newlines kept.
///
/// Without this, a doc comment that says "there is no `fn write` here" reads as
/// a definition of one, and the test fails on its own explanation. Newlines
/// survive so a `//` comment cannot glue two lines into a definition.
fn without_comments(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut characters = text.chars().peekable();

    while let Some(character) = characters.next() {
        if character == '/' && characters.peek() == Some(&'/') {
            for next in characters.by_ref() {
                if next == '\n' {
                    out.push('\n');
                    break;
                }
            }
        } else if character == '/' && characters.peek() == Some(&'*') {
            characters.next();
            let mut previous = '\0';
            for next in characters.by_ref() {
                if next == '\n' {
                    out.push('\n');
                }
                if previous == '*' && next == '/' {
                    break;
                }
                previous = next;
            }
        } else {
            out.push(character);
        }
    }

    out
}

/// Whether `word` starts at `index` and is not part of a longer identifier.
fn at_word(characters: &[char], index: usize, word: &str) -> bool {
    let word: Vec<char> = word.chars().collect();
    let end = index + word.len();
    if end > characters.len() || characters[index..end] != word[..] {
        return false;
    }
    let before = index.checked_sub(1).and_then(|at| characters.get(at));
    if before.is_some_and(|c| c.is_alphanumeric() || *c == '_') {
        return false;
    }
    let after = characters.get(end);
    !after.is_some_and(|c| c.is_alphanumeric() || *c == '_')
}

/// Every `fn` definition in `text`, which must already be comment-free.
fn definitions(text: &str) -> Vec<Definition> {
    let characters: Vec<char> = text.chars().collect();
    let mut found = Vec::new();
    let mut index = 0;

    while index < characters.len() {
        if !at_word(&characters, index, "fn") {
            index += 1;
            continue;
        }

        let mut cursor = index + 2;
        while cursor < characters.len() && characters[cursor].is_whitespace() {
            cursor += 1;
        }
        let name_start = cursor;
        while cursor < characters.len()
            && (characters[cursor].is_alphanumeric() || characters[cursor] == '_')
        {
            cursor += 1;
        }
        if cursor == name_start {
            index += 2;
            continue;
        }
        let name: String = characters[name_start..cursor].iter().collect();

        // The signature runs from `fn` to the `{` of the body, or to the `;` of
        // a declaration, whichever comes first at bracket depth zero.
        let mut end = cursor;
        let mut depth = 0usize;
        while end < characters.len() {
            match characters[end] {
                '(' => depth += 1,
                ')' => depth = depth.saturating_sub(1),
                '{' | ';' if depth == 0 => break,
                _ => {}
            }
            end += 1;
        }
        let signature: String = characters[index..end]
            .iter()
            .collect::<String>()
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");

        found.push(Definition {
            name,
            signature,
            line: 1 + characters[..index].iter().filter(|c| **c == '\n').count(),
        });
        index = end.max(index + 2);
    }

    found
}

/// The body of every `impl ... <type_name> ... { ... }` block in `text`.
///
/// `text` must already be comment-free. A `;` where the body's `{` would be
/// means a declaration rather than a block, and is skipped.
fn impl_bodies(text: &str, type_name: &str) -> Vec<String> {
    let characters: Vec<char> = text.chars().collect();
    let mut bodies = Vec::new();
    let mut index = 0;

    while index < characters.len() {
        if !at_word(&characters, index, "impl") {
            index += 1;
            continue;
        }

        let mut header_end = index + 4;
        while header_end < characters.len()
            && characters[header_end] != '{'
            && characters[header_end] != ';'
        {
            header_end += 1;
        }
        if header_end >= characters.len() || characters[header_end] == ';' {
            index = header_end + 1;
            continue;
        }

        let header: String = characters[index..header_end].iter().collect();
        let mut depth = 0usize;
        let mut body_end = header_end;
        while body_end < characters.len() {
            match characters[body_end] {
                '{' => depth += 1,
                '}' => {
                    depth = depth.saturating_sub(1);
                    if depth == 0 {
                        break;
                    }
                }
                _ => {}
            }
            body_end += 1;
        }

        if header.contains(type_name) {
            bodies.push(characters[header_end..body_end].iter().collect());
        }
        index = body_end + 1;
    }

    bodies
}
