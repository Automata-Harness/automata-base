//! The provider conformance suite: one fixture per provider per quirk, and the
//! matrix those fixtures generate.
//!
//! `SPEC.md` section 7.1 says "[OI]-compatible is a spectrum, not a boolean",
//! and `docs/providers.md` says a cell nobody has measured is a hypothesis. This
//! suite is what turns the hypotheses into measurements: every row of the
//! published matrix is a provider record, every `proven` cell is a wire body
//! replayed through the real adapter, and the table in the document is compared
//! against what the fixtures produced rather than read back as prose.
//!
//! # Why the root module is named `conformance`
//!
//! The item's evidence command is `cargo test -p automata-provider --locked --
//! conformance`, and libtest filters on a test's *name*, not on the name of the
//! binary it lives in. A suite whose tests were called `matrix::...` would be
//! selected zero times by that command, and a filter that selects nothing exits
//! zero: the evidence would be green and empty. So the root module is
//! `conformance`, and `#[path]` keeps the files where the item put them.

#[path = "suite/mod.rs"]
mod conformance;
