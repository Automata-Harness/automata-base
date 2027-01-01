//! The two protocol skills teach the handshake rule `replen-proto` enforces.
//!
//! # Why the suite reads them
//!
//! The `skills` step of the offline gate parses each `SKILL.toml` and the
//! `skills named` step checks that an item's `skills:` field names a file that
//! exists. Neither reads the prose inside `instructions`, so P1.35b's
//! correction from the one-directional `Version::check` to the lockstep
//! `Version::check_peer` was held by nothing: restoring the old sentence
//! reddened no step. A skill is an instruction a model follows at dispatch, and
//! a wrong rule there teaches every client the daemon refuses.
//!
//! # The rule, not the heading
//!
//! The claim is a sentence, so no assertion here names a heading or a section
//! title. A manifest passes when it names `check_peer` and the same minor, and
//! when every `minor no newer` clause is the data rule - the rule for a
//! manifest, a plan or an event log - rather than the handshake. That is the
//! sentence P1.35b replaced, and it fails here whether the restorer brings back
//! the old heading or leaves the corrected one in place beside it.
//!
//! The manifests are read from the checkout under the marker at run time,
//! because the path is built from `replen_base::replen_core::WORKSPACE_MARKER` and `include_str!`
//! takes a literal. A missing manifest fails the test rather than being skipped.
