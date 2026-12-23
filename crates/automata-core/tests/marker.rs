//! The census: the workspace marker's name is spelled in one place.
//!
//! [`WORKSPACE_MARKER`] exists so that a rename is a change to one value. A
//! constant is only worth that if a second spelling cannot appear quietly, and
//! this file is the check: it reads the Rust source of the crates that build
//! workspace paths and fails, with `file:line`, on any string literal that
//! names the marker.
//!
//! The scan is comment-aware, so prose is not a hit: a doc comment may discuss
//! the directory (and, after a rename, it should be reworded rather than
//! formatted), and only a string literal is code that has to follow the
//! constant. It also ignores a spelling that is not a path component - `foo.automata`
//! and `a.automata.rs` are ordinary names whose last component merely ends in the
//! marker's letters - and it exempts the one construct that cannot take a
//! constant: the path argument of `include!`, `include_str!` and
//! `include_bytes!`, which the compiler resolves before any value exists.
//!
//! Scope is the five crates that own a workspace path: `automata-core` (the
//! constant), `automata-config`, `automata-workspace`, `automata-vault` and `automata-index`. The
//! other crates' literals are the epic's later slices; widening this list is
//! how a slice joins the census.

use std::fs;
use std::path::{Path, PathBuf};

use automata_core::WORKSPACE_MARKER;

/// The crates this census covers, by directory name under `crates/`.
const COVERED: [&str; 5] = [
    "automata-core",
    "automata-config",
    "automata-workspace",
    "automata-vault",
    "automata-index",
];

/// The one file allowed to spell the name: the constant's declaration.
///
/// One place means one **const**, not one **file**. This file is exempt only
/// for the literal that initialises [`WORKSPACE_MARKER`]; any other marker
/// literal in it - a second `const`, a test fixture, a stray `".automata"` - is a hit
/// like any other. Skipping the file whole would have made the one file a
/// reviewer reads most closely the one file nobody checked.
const DECLARATION: &str = "crates/automata-core/src/lib.rs";

/// The declaration the exemption is for, as it appears immediately before the
/// literal: `pub const WORKSPACE_MARKER: &str = ".automata";`.
const DECLARATION_PREFIX: &str = "WORKSPACE_MARKER: &str =";

/// The macros whose argument is a compile-time path, and so may spell the name.
///
/// The names are the identifier alone, without the `!`: the check matches the
/// macro's final path segment exactly, so `std::include_str!` is exempt while a
/// macro that merely ends in those letters - `automata_include_str!` - is not.
const INCLUDE_MACROS: [&str; 3] = ["include", "include_str", "include_bytes"];

/// One string literal in a source file: what it spells, where it starts, and
/// which line it is on.
struct Spelling {
    text: String,
    start: usize,
    line: usize,
}

/// The repository root, from this crate's own directory.
fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// The `*.rs` files under `directory`, sorted, recursively.
fn rust_files(directory: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    let entries = match fs::read_dir(directory) {
        Ok(entries) => entries,
        // A crate with no `tests/` directory contributes nothing.
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return found,
        Err(error) => panic!("{} must be readable: {error}", directory.display()),
    };
    for entry in entries {
        let entry = match entry {
            Ok(entry) => entry,
            Err(error) => panic!("{} must be readable: {error}", directory.display()),
        };
        let path = entry.path();
        if path.is_dir() {
            found.extend(rust_files(&path));
        } else if path.extension().is_some_and(|extension| extension == "rs") {
            found.push(path);
        }
    }
    found.sort();
    found
}

/// Whether a literal names the marker as a path component.
///
/// The boundary matters: `foo.automata` ends in the marker's letters but is a
/// different name, and a scan that flagged it would force a test that is about
/// a suffix to be written as string surgery. A component is the marker at the
/// start of the literal, or after a separator (`/` in a path, `@` in an
/// artifact identity), and followed by a separator or the end of the literal.
///
/// Both separators are accepted, `/` and `\`. The census reads the source text
/// of the literal, escapes as written, so `"..\\.automata\\x"` reaches this function
/// as the characters `..\\.automata\\x` and the marker is followed by `\`. Accepting
/// only `/` would leave a Windows-style path as the one spelling the census
/// cannot see, and there is nothing to gain by that: a literal that names the
/// marker as a path component is a spelling whatever the platform's separator.
fn spells_marker(text: &str) -> bool {
    let marker = WORKSPACE_MARKER;
    let mut from = 0;
    while let Some(found) = text[from..].find(marker) {
        let at = from + found;
        let before = text[..at].chars().next_back();
        let after = text[at + marker.len()..].chars().next();
        let starts_component = before.is_none_or(|character| {
            !character.is_alphanumeric() && character != '_' && character != '.'
        });
        let ends_component = after.is_none_or(|character| character == '/' || character == '\\');
        if starts_component && ends_component {
            return true;
        }
        from = at + marker.len();
    }
    false
}

/// Whether the literal at `start` is the path argument of an include macro.
///
/// The match is on the macro's **final identifier**, compared exactly. A suffix
/// test would exempt any macro whose name happens to end in `include_str!`, and
/// such a macro resolves its argument at run time like any other call. A
/// leading path (`std::include_str!`, `crate::include_str!`) is still the
/// standard macro, so only the identifier after the last separator counts - and
/// the text before the `(` also carries the statement around the call, so the
/// identifier is the trailing run of name characters, not the whole prefix.
fn include_argument(source: &str, start: usize) -> bool {
    let before = source[..start].trim_end();
    let Some(before) = before.strip_suffix('(') else {
        return false;
    };
    let Some(before) = before.trim_end().strip_suffix('!') else {
        return false;
    };
    let name = before.trim_end();
    let final_segment = name
        .rsplit(|character: char| !character.is_alphanumeric() && character != '_')
        .next()
        .unwrap_or("");
    INCLUDE_MACROS.contains(&final_segment)
}

/// The string literals of a Rust source file, with comments and character
/// literals skipped.
///
/// This is a lexer for one question, not a parser: it knows a line comment, a
/// nested block comment, a character literal, a lifetime, an ordinary string, a
/// raw string and their byte-string forms, and nothing else. Escapes are kept
/// as written rather than interpreted, because a marker written as
/// `\u{2e}ai` would be a spelling this census cannot see - and a spelling no
/// reader can see either.
fn literals(source: &str) -> Vec<Spelling> {
    let bytes = source.as_bytes();
    let mut found = Vec::new();
    let mut index = 0;
    let mut line = 1;
    while index < bytes.len() {
        match bytes[index] {
            b'\n' => {
                line += 1;
                index += 1;
            }
            b'/' if bytes.get(index + 1) == Some(&b'/') => {
                while index < bytes.len() && bytes[index] != b'\n' {
                    index += 1;
                }
            }
            b'/' if bytes.get(index + 1) == Some(&b'*') => {
                let mut depth = 0_u32;
                while index < bytes.len() {
                    if bytes[index] == b'/' && bytes.get(index + 1) == Some(&b'*') {
                        depth += 1;
                        index += 2;
                    } else if bytes[index] == b'*' && bytes.get(index + 1) == Some(&b'/') {
                        depth -= 1;
                        index += 2;
                        if depth == 0 {
                            break;
                        }
                    } else {
                        if bytes[index] == b'\n' {
                            line += 1;
                        }
                        index += 1;
                    }
                }
            }
            b'\'' => index = skip_character(bytes, index),
            b'"' => {
                let (text, next) = read_string(bytes, index + 1);
                found.push(Spelling {
                    text,
                    start: index,
                    line,
                });
                line += source[index..next].matches('\n').count();
                index = next;
            }
            b'r' | b'b' => match raw_string_at(bytes, index) {
                Some((text, next)) => {
                    found.push(Spelling {
                        text,
                        start: index,
                        line,
                    });
                    line += source[index..next].matches('\n').count();
                    index = next;
                }
                None => index += 1,
            },
            _ => index += 1,
        }
    }
    found
}

/// The index after the character literal or lifetime that starts at `index`.
fn skip_character(bytes: &[u8], index: usize) -> usize {
    if bytes.get(index + 1) == Some(&b'\\') {
        let mut end = index + 2;
        if bytes.get(end) == Some(&b'u') && bytes.get(end + 1) == Some(&b'{') {
            while end < bytes.len() && bytes[end] != b'}' {
                end += 1;
            }
        }
        end += 1;
        return if bytes.get(end) == Some(&b'\'') {
            end + 1
        } else {
            end
        };
    }
    if bytes.get(index + 1).is_some_and(|byte| *byte != b'\'')
        && bytes.get(index + 2) == Some(&b'\'')
    {
        return index + 3;
    }
    // A lifetime: the quote is punctuation, not the start of a literal.
    index + 1
}

/// Read an ordinary string body from `start` to its closing quote, and return
/// the text and the index after the quote.
fn read_string(bytes: &[u8], start: usize) -> (String, usize) {
    let mut index = start;
    while index < bytes.len() {
        match bytes[index] {
            b'\\' => index += 2,
            b'"' => {
                let text = String::from_utf8_lossy(&bytes[start..index]).into_owned();
                return (text, index + 1);
            }
            _ => index += 1,
        }
    }
    let text = String::from_utf8_lossy(&bytes[start..]).into_owned();
    (text, bytes.len())
}

/// A raw or byte string starting at `index`, when there is one.
fn raw_string_at(bytes: &[u8], index: usize) -> Option<(String, usize)> {
    let previous_is_word = index
        .checked_sub(1)
        .and_then(|before| bytes.get(before))
        .is_some_and(|byte| byte.is_ascii_alphanumeric() || *byte == b'_');
    if previous_is_word {
        return None;
    }
    let mut at = index;
    if bytes.get(at) == Some(&b'b') {
        at += 1;
    }
    if bytes.get(at) == Some(&b'r') {
        at += 1;
        let mut hashes = 0;
        while bytes.get(at) == Some(&b'#') {
            hashes += 1;
            at += 1;
        }
        if bytes.get(at) != Some(&b'"') {
            return None;
        }
        let start = at + 1;
        let mut end = start;
        while end < bytes.len() {
            if bytes[end] == b'"' {
                let closing = (1..=hashes).all(|offset| bytes.get(end + offset) == Some(&b'#'));
                if closing {
                    let text = String::from_utf8_lossy(&bytes[start..end]).into_owned();
                    return Some((text, end + 1 + hashes));
                }
            }
            end += 1;
        }
        let text = String::from_utf8_lossy(&bytes[start..]).into_owned();
        return Some((text, bytes.len()));
    }
    if bytes.get(at) == Some(&b'"') {
        return Some(read_string(bytes, at + 1));
    }
    None
}

/// Whether the literal at `start` is the initialiser of the marker constant.
///
/// The test is on the text immediately before the literal, trimmed: it must end
/// with the declaration's own head. That is deliberately narrow. A name that
/// merely contains `WORKSPACE_MARKER` - `WORKSPACE_MARKER_ALIAS` - does not end
/// with it, and a second `pub const SECOND: &str = ".automata";` does not either.
fn declares_marker(source: &str, start: usize) -> bool {
    source[..start].trim_end().ends_with(DECLARATION_PREFIX)
}

#[test]
fn the_marker_is_spelled_only_in_the_constant() {
    let root = root();
    let mut hits = Vec::new();
    let mut declared = Vec::new();
    for name in COVERED {
        for part in ["src", "tests"] {
            let directory = root.join("crates").join(name).join(part);
            for file in rust_files(&directory) {
                let relative = file
                    .strip_prefix(&root)
                    .unwrap_or(&file)
                    .display()
                    .to_string();
                let source = match fs::read_to_string(&file) {
                    Ok(source) => source,
                    Err(error) => panic!("{relative} must be readable: {error}"),
                };
                for spelling in literals(&source) {
                    if !spells_marker(&spelling.text) {
                        continue;
                    }
                    let hit = format!("{relative}:{}: {}", spelling.line, spelling.text);
                    if relative == DECLARATION && declares_marker(&source, spelling.start) {
                        declared.push(hit);
                    } else if !include_argument(&source, spelling.start) {
                        hits.push(hit);
                    }
                }
            }
        }
    }
    assert!(
        hits.is_empty(),
        "the workspace marker is spelled outside the {DECLARATION_PREFIX} declaration \
         in {DECLARATION}; build the path from automata_core::WORKSPACE_MARKER instead:\n  {}",
        hits.join("\n  ")
    );
    assert_eq!(
        declared.len(),
        1,
        "{DECLARATION} must hold exactly one marker literal, the \
         {DECLARATION_PREFIX} declaration; found {declared:?}"
    );
}

#[test]
fn the_marker_is_one_directory_name() {
    assert!(!WORKSPACE_MARKER.is_empty(), "the marker cannot be empty");
    assert!(
        !WORKSPACE_MARKER.contains('/') && !WORKSPACE_MARKER.contains('\\'),
        "the marker is one path component, not a path: {WORKSPACE_MARKER}"
    );
    assert!(
        WORKSPACE_MARKER != "." && WORKSPACE_MARKER != "..",
        "the marker is a directory of its own, not a relative reference"
    );
}

#[test]
fn the_declaration_exemption_is_one_const_not_one_file() {
    let marker = WORKSPACE_MARKER;
    let declared = format!("pub const WORKSPACE_MARKER: &str = \"{marker}\";");
    let second = format!("pub const SECOND: &str = \"{marker}\";");
    let alias = format!("pub const WORKSPACE_MARKER_ALIAS: &str = \"{marker}\";");

    for source in [&declared, &second, &alias] {
        let found = literals(source);
        assert_eq!(found.len(), 1, "one literal per source: {source}");
        assert!(spells_marker(&found[0].text));
    }

    let one = literals(&declared);
    assert!(
        declares_marker(&declared, one[0].start),
        "the constant's own initialiser is the one exempt literal"
    );

    let second_literals = literals(&second);
    assert!(
        !declares_marker(&second, second_literals[0].start),
        "a second const in the declaration file is not exempt"
    );
    let alias_literals = literals(&alias);
    assert!(
        !declares_marker(&alias, alias_literals[0].start),
        "a name that merely contains WORKSPACE_MARKER is not the declaration"
    );

    // Two declarations in the file are two exempt literals, which the census
    // rejects by counting them: one place means one const.
    let twice = format!("{declared}\n{declared}");
    let exempt = literals(&twice)
        .into_iter()
        .filter(|spelling| declares_marker(&twice, spelling.start))
        .count();
    assert_eq!(
        exempt, 2,
        "two marker declarations in one file are two exempt literals, which the \
         census's count rejects"
    );
}

#[test]
fn the_scanner_sees_both_path_separators() {
    let marker = WORKSPACE_MARKER;
    // The census reads source text, so a Windows-style path arrives escaped:
    // the literal's bytes are `..\\.automata\\x`. Both separators name a component.
    for text in [
        format!("{marker}/x"),
        format!("..\\{marker}\\x"),
        format!("{marker}\\x"),
        format!("a/{marker}/b"),
    ] {
        assert!(
            spells_marker(&text),
            "{text} names the marker as a component"
        );
    }
    // And a suffix is still not a component, whichever separator follows it.
    for text in [
        format!("foo{marker}"),
        format!("foo{marker}/x"),
        format!("a.{marker}\\x"),
    ] {
        assert!(
            !spells_marker(&text),
            "{text} is a different name, not the marker"
        );
    }
}

#[test]
fn the_scanner_reads_code_and_not_prose() {
    let marker = WORKSPACE_MARKER;
    let source = [
        format!("// a comment naming {marker}/x is prose"),
        format!("/* a block comment naming {marker}/y, /* nested */ still prose */"),
        format!("const KEPT: &str = \"{marker}/kept\";"),
        format!("const SUFFIX: &str = \"not{marker}\";"),
        format!("const RAW: &str = r#\"{marker}/raw\"#;"),
        "const CHAR: char = '\"';".to_owned(),
        "fn f<'a>(s: &'a str) -> &'a str { s }".to_owned(),
        "const PLAIN: &str = \"nothing to see\";".to_owned(),
    ]
    .join("\n");
    let hits: Vec<String> = literals(&source)
        .into_iter()
        .filter(|spelling| spells_marker(&spelling.text))
        .map(|spelling| spelling.text)
        .collect();
    assert_eq!(
        hits,
        [format!("{marker}/kept"), format!("{marker}/raw")],
        "the scan must read the two code literals and ignore the prose, the \
         suffix, the character literal and the lifetime"
    );
}

#[test]
fn the_scanner_exempts_an_include_path() {
    let marker = WORKSPACE_MARKER;
    let source = format!("const B: &str = include_str!(\"{marker}/board.toml\");");
    let found = literals(&source);
    assert_eq!(found.len(), 1, "one literal, the include's argument");
    assert!(spells_marker(&found[0].text));
    assert!(
        include_argument(&source, found[0].start),
        "an include argument is a compile-time path and cannot take a constant"
    );
}

#[test]
fn the_scanner_exempts_a_path_qualified_include() {
    let marker = WORKSPACE_MARKER;
    for name in [
        "std::include_str!",
        "core::include_bytes!",
        "crate::include!",
    ] {
        let source = format!("const B: &str = {name}(\"{marker}/board.toml\");");
        let found = literals(&source);
        assert_eq!(
            found.len(),
            1,
            "{name}: one literal, the include's argument"
        );
        assert!(
            include_argument(&source, found[0].start),
            "{name} is the standard macro behind a path and cannot take a constant"
        );
    }
}

#[test]
fn the_scanner_flags_a_non_include_macro_argument() {
    let marker = WORKSPACE_MARKER;
    // A name that merely *ends* in an include macro's letters is not an include
    // macro: `automata_include_str!` is a call like any other, so its argument is an
    // ordinary value and must be censused. This pins the boundary the exact
    // match draws.
    for name in [
        "env!",
        "automata_include_str!",
        "my_include!",
        "include_strs!",
    ] {
        let source = format!("const B: &str = {name}(\"{marker}/board.toml\");");
        let found = literals(&source);
        assert_eq!(found.len(), 1, "{name}: one literal, the macro's argument");
        assert!(
            spells_marker(&found[0].text),
            "{name}: the argument spells the marker"
        );
        assert!(
            !include_argument(&source, found[0].start),
            "{name} is not an include macro; its argument is an ordinary value \
             and must be censused"
        );
    }
}
