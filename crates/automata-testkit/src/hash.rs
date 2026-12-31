//! FNV-1a, 64-bit: the hash behind a cassette key.
//!
//! The cassette keys a record by a hash of its request, and the key has to be
//! stable across machines, across Rust versions and across the two runs of a
//! replay. `std::collections::hash_map::DefaultHasher` is none of those: its
//! output is unspecified and may change between releases, which would turn
//! every committed cassette into a false miss on a toolchain bump.
//!
//! FNV-1a is specified, is four lines, and is not a dependency. It is also not
//! a cryptographic hash and nothing here treats it as one: a cassette detects a
//! collision and refuses it, and a cassette is a recording of a test, not a
//! trust boundary.

const OFFSET_BASIS: u64 = 0xcbf2_9ce4_8422_2325;
const PRIME: u64 = 0x0000_0100_0000_01b3;

/// FNV-1a over `bytes`.
#[must_use]
pub fn fnv1a_64(bytes: &[u8]) -> u64 {
    let mut hash = OFFSET_BASIS;
    for byte in bytes {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(PRIME);
    }
    hash
}

/// FNV-1a over `bytes`, as sixteen lowercase hexadecimal digits.
///
/// Fixed width, so a cassette diff shows a changed key as one changed field
/// rather than a changed field and a changed length.
#[must_use]
pub fn hex64(bytes: &[u8]) -> String {
    format!("{:016x}", fnv1a_64(bytes))
}

#[cfg(test)]
mod tests {
    use super::{fnv1a_64, hex64};

    /// The published FNV-1a 64-bit vectors. If these fail, the function is not
    /// FNV and every cassette key in the tree is worthless.
    #[test]
    fn matches_the_published_vectors() {
        assert_eq!(fnv1a_64(b""), 0xcbf2_9ce4_8422_2325);
        assert_eq!(fnv1a_64(b"a"), 0xaf63_dc4c_8601_ec8c);
        assert_eq!(fnv1a_64(b"foobar"), 0x8594_4171_f739_67e8);
    }

    #[test]
    fn hex_is_fixed_width() {
        assert_eq!(hex64(b""), "cbf29ce484222325");
        assert_eq!(hex64(b"a").len(), 16);
    }

    #[test]
    fn one_flipped_byte_changes_the_hash() {
        assert_ne!(
            fnv1a_64(b"POST /v1/messages"),
            fnv1a_64(b"POST /v1/message")
        );
    }
}
