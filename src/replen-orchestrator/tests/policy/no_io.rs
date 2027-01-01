//! No transition reads a clock, a file, a socket or the environment.
//!
//! The claim in the crate documentation is that every input a transition needs
//! arrives as an argument. The dependency list is what the crate *cannot* reach:
//! four workspace crates, none of which is `std`'s I/O surface. This test is what
//! nobody has added to what it can reach. It reads the crate's own sources at
//! compile time and fails on the paths that would make a transition depend on
//! the machine.
//!
//! `include_str!` is resolved by the compiler, so this test performs no I/O of
//! its own: it is a check on text that is already in the binary.
//!
//! # What this is, and what it is not
//!
//! It is a guardrail against accident. It is not containment: a transition that
//! wanted a clock could still reach one through a crate that exposes it, and no
//! text check would see that. The boundary is the permission broker and
//! landlock; this test is the cheaper thing that catches the ordinary mistake.
//!
//! # Why each file is also checked for an anchor
//!
//! An absence check passes on an empty implementation, which would make it a
//! test that asserts nothing about the code it is supposed to protect. So each
//! source is first required to hold the item it is known for, and only then
//! checked for the paths it must not hold: an empty crate fails this file rather
//! than passing it.

/// The crate's own modules: name, text, and the anchor each must hold.
const SOURCES: [(&str, &str, &str); 7] = [
    (
        "lib",
        include_str!("../../src/mod.rs"),
        "pub mod transition;",
    ),
    (
        "transition",
        include_str!("../../src/transition.rs"),
        "pub fn step(",
    ),
    (
        "stuck",
        include_str!("../../src/stuck.rs"),
        "pub fn assess(",
    ),
    (
        "decision",
        include_str!("../../src/decision.rs"),
        "pub fn decide(",
    ),
    ("gate", include_str!("../../src/gate.rs"), "pub fn require("),
    (
        "workflow",
        include_str!("../../src/workflow.rs"),
        "pub use crate::replen_plan::workflow::*;",
    ),
    ("error", include_str!("../../src/error.rs"), "pub enum Veto"),
];

/// The paths that would make a decision depend on the machine.
///
/// The printing macros are here as well as the modules: a `println!` is a write
/// to a file descriptor that needs no import, so a check that only looked for
/// `std::io` would let the commonest form of I/O into a pure function.
const FORBIDDEN: [&str; 14] = [
    "std::time",
    "SystemTime",
    "Instant::now",
    "std::fs",
    "File::open",
    "std::net",
    "TcpStream",
    "std::process",
    "std::env",
    "std::io",
    "println!",
    "eprintln!",
    "print!",
    "dbg!",
];

#[test]
fn the_crate_reads_no_clock_file_or_socket() {
    for (name, text, anchor) in SOURCES {
        assert!(
            text.contains(anchor),
            "{name}.rs does not hold `{anchor}`, so this check is running on nothing"
        );
        for path in FORBIDDEN {
            assert!(
                !text.contains(path),
                "{name}.rs mentions `{path}`, so a transition can depend on the machine"
            );
        }
    }
}

#[test]
fn the_crate_does_not_sleep() {
    // A sleep used as synchronisation is forbidden in this repository, in code
    // and in a command. A transition has nothing to wait for: its inputs are
    // arguments.
    for (name, text, anchor) in SOURCES {
        assert!(
            text.contains(anchor),
            "{name}.rs is not the module expected"
        );
        assert!(
            !text.contains("thread::sleep") && !text.contains("std::thread"),
            "{name}.rs mentions a thread, so something is being waited on"
        );
    }
}

#[test]
fn the_crate_unwraps_nothing_outside_tests() {
    // The workspace lint already refuses the one keyword this test must not
    // name: a crate that inherits `[lints.rust]` cannot compile such a block at
    // all, so a text check for it here would be a weaker duplicate of a compile
    // error. What the lint cannot see is `unwrap` and `expect`, which the house
    // rule forbids outside tests, so that is what this checks: the text before
    // the first `#[cfg(test)]` of each file.
    for (name, text, anchor) in SOURCES {
        assert!(
            text.contains(anchor),
            "{name}.rs is not the module expected"
        );
        let production = text
            .find("#[cfg(test)]")
            .map_or(text, |index| &text[..index]);
        assert!(
            !production.contains(".unwrap()"),
            "{name}.rs unwraps outside a test"
        );
        assert!(
            !production.contains(".expect("),
            "{name}.rs expects outside a test"
        );
    }
}
