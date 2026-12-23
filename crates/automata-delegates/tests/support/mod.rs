//! A scratch directory under the approved fixture root, removed when it drops.
//!
//! `automata_testkit::TempDir` is the one implementation of that root: it reads
//! `AUTOMATA_TEST_TMPDIR`, falls back to the host's temporary directory joined with
//! `opencode`, and raises when its cleanup cannot remove the directory. Two
//! copies of that logic would disagree the day the root moves, and
//! `scripts/gates/tmpdir.py` exists to keep the count of implementations at one.
//!
//! The delegate tests start `/bin/sh` and write its summary and stderr into the
//! fixture. Nothing here creates a Python interpreter or touches a provider, so
//! `cargo test -p automata-delegates --locked` runs on a host with no runtime
//! installed.

#![allow(dead_code)]

pub use automata_testkit::TempDir as Fixture;
