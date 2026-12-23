//! The content hash that decides whether a file changed.
//!
//! A watcher event says "something happened near this path". It does not say
//! that the bytes changed: a `touch`, a `chmod`, a save that wrote the same
//! content, or an editor's rename dance all produce events, and a compiler's
//! output directory produces them by the thousand. So the hash is the fact and
//! the event is only a reason to look.
//!
//! `blake3` rather than a hand-written FNV: the digest is compared against one
//! recorded on the previous pass, so a collision is a file silently never
//! re-indexed, and that is the one failure mode this crate cannot detect after
//! the fact. `blake3` is also fast enough that hashing every file on a full pass
//! costs less than reading the tree.
//!
//! The hash is over the file's bytes, not its metadata. A file that was rewritten
//! with the same bytes has the same hash and is skipped, which is exactly right:
//! the graph would get the same rows.

/// The content hash of `bytes`, as lowercase hex.
///
/// Hex rather than raw bytes because the graph stores it as `TEXT` and because a
/// hash that appears in a log or a diff has to be readable.
#[must_use]
pub fn content_hash(bytes: &[u8]) -> String {
    blake3::hash(bytes).to_hex().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_same_bytes_hash_the_same() {
        assert_eq!(content_hash(b"fn main() {}"), content_hash(b"fn main() {}"));
        assert_ne!(
            content_hash(b"fn main() {}"),
            content_hash(b"fn main() { }")
        );
        assert_eq!(content_hash(b"").len(), 64);
        assert!(content_hash(b"a").chars().all(|c| c.is_ascii_hexdigit()));
    }
}
