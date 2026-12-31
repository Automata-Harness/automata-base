//! Fixture workspace: the cross-file half of the witness.
//!
//! `lib.rs`'s `mixed_in_file_and_cross_file` calls `external`, which is defined
//! here. One file's outline cannot see the other, so the extractor drops the
//! edge and records the name; the reader answers `cross_file` rather than
//! returning nothing for this symbol.

/// A function `lib.rs`'s cross-file test calls.
pub fn external() -> u64 {
    2
}
