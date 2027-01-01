//! SHA-256, and the content pin built on it.
//!
//! A lockfile that pins an addon by content is a trust boundary: the pin says
//! "this is the bytes that were reviewed", and a hash that collides by accident
//! turns that sentence into a guess. So the hash here is SHA-256, not the
//! FNV-1a this tree uses for cassette keys - `crate::replen_testkit::hash` says of itself
//! that it is not cryptographic and not a trust boundary, and this is one.
//!
//! # Why it is written out rather than depended on
//!
//! A new external dependency is a plan amendment with
//! `exclusive: [Cargo.toml, Cargo.lock]`, and X7.1 claims none. SHA-256 is
//! fully specified, seventy lines, and pinned by the published vectors in the
//! tests below, so the cost of not taking a dependency is the lines and nothing
//! else. The alternative - a weaker hash the tree already had - would have
//! meant writing "not cryptographic" on a field whose whole job is integrity.
//!
//! # What a digest covers
//!
//! [`Digest::of_addon`] hashes the manifest's bytes and the entry file's bytes
//! as one length-prefixed message. Length prefixes rather than a separator
//! byte, because a manifest is text and an entry may be a binary component: a
//! separator that can occur inside either half would let two different addons
//! hash the same way.

/// The round constants, the first 32 bits of the fractional parts of the cube
/// roots of the first 64 primes (FIPS 180-4, section 4.2.2).
const ROUNDS: [u32; 64] = [
    0x428a_2f98,
    0x7137_4491,
    0xb5c0_fbcf,
    0xe9b5_dba5,
    0x3956_c25b,
    0x59f1_11f1,
    0x923f_82a4,
    0xab1c_5ed5,
    0xd807_aa98,
    0x1283_5b01,
    0x2431_85be,
    0x550c_7dc3,
    0x72be_5d74,
    0x80de_b1fe,
    0x9bdc_06a7,
    0xc19b_f174,
    0xe49b_69c1,
    0xefbe_4786,
    0x0fc1_9dc6,
    0x240c_a1cc,
    0x2de9_2c6f,
    0x4a74_84aa,
    0x5cb0_a9dc,
    0x76f9_88da,
    0x983e_5152,
    0xa831_c66d,
    0xb003_27c8,
    0xbf59_7fc7,
    0xc6e0_0bf3,
    0xd5a7_9147,
    0x06ca_6351,
    0x1429_2967,
    0x27b7_0a85,
    0x2e1b_2138,
    0x4d2c_6dfc,
    0x5338_0d13,
    0x650a_7354,
    0x766a_0abb,
    0x81c2_c92e,
    0x9272_2c85,
    0xa2bf_e8a1,
    0xa81a_664b,
    0xc24b_8b70,
    0xc76c_51a3,
    0xd192_e819,
    0xd699_0624,
    0xf40e_3585,
    0x106a_a070,
    0x19a4_c116,
    0x1e37_6c08,
    0x2748_774c,
    0x34b0_bcb5,
    0x391c_0cb3,
    0x4ed8_aa4a,
    0x5b9c_ca4f,
    0x682e_6ff3,
    0x748f_82ee,
    0x78a5_636f,
    0x84c8_7814,
    0x8cc7_0208,
    0x90be_fffa,
    0xa450_6ceb,
    0xbef9_a3f7,
    0xc671_78f2,
];

/// The initial hash value: the first 32 bits of the fractional parts of the
/// square roots of the first eight primes (FIPS 180-4, section 5.3.3).
const INITIAL: [u32; 8] = [
    0x6a09_e667,
    0xbb67_ae85,
    0x3c6e_f372,
    0xa54f_f53a,
    0x510e_527f,
    0x9b05_688c,
    0x1f83_d9ab,
    0x5be0_cd19,
];

/// The domain separator, so an addon digest can never be mistaken for the
/// digest of the same bytes under another meaning.
const DOMAIN: &[u8] = b"replen-addon.v1";

/// SHA-256 of `bytes`.
#[must_use]
pub fn hash(bytes: &[u8]) -> [u8; 32] {
    let mut state = INITIAL;
    let (blocks, tail) = bytes.as_chunks::<64>();
    for block in blocks {
        compress(&mut state, block);
    }

    // The tail: the remaining bytes, a single `1` bit, zero padding to 56 bytes
    // modulo 64, and the message length in bits as a big-endian 64-bit integer.
    let mut last = [0_u8; 128];
    last[..tail.len()].copy_from_slice(tail);
    last[tail.len()] = 0x80;
    let length = (bytes.len() as u64).wrapping_mul(8);
    let end = if tail.len() < 56 { 64 } else { 128 };
    last[end - 8..end].copy_from_slice(&length.to_be_bytes());
    for block in last[..end].as_chunks::<64>().0 {
        compress(&mut state, block);
    }

    let mut out = [0_u8; 32];
    for (chunk, word) in out.as_chunks_mut::<4>().0.iter_mut().zip(state.iter()) {
        chunk.copy_from_slice(&word.to_be_bytes());
    }
    out
}

/// The eight working variables of one compression, named as FIPS 180-4 section
/// 6.2.2 names them.
///
/// A struct rather than eight bindings because `many_single_char_names` refuses
/// that many one-letter names in one scope, and the letters are the ones a
/// reader comparing this function with the standard expects: renaming them
/// would lose the correspondence, and indexing an array would replace it with
/// arithmetic on positions.
#[derive(Clone, Copy)]
struct Work {
    a: u32,
    b: u32,
    c: u32,
    d: u32,
    e: u32,
    f: u32,
    g: u32,
    h: u32,
}

impl Work {
    /// The working set a block starts from.
    const fn new(state: &[u32; 8]) -> Self {
        Self {
            a: state[0],
            b: state[1],
            c: state[2],
            d: state[3],
            e: state[4],
            f: state[5],
            g: state[6],
            h: state[7],
        }
    }

    /// One round: the round constant and the message word, in FIPS 180-4's
    /// order.
    const fn round(&mut self, constant: u32, word: u32) {
        let big_one = self.e.rotate_right(6) ^ self.e.rotate_right(11) ^ self.e.rotate_right(25);
        let choose = (self.e & self.f) ^ (!self.e & self.g);
        let temp_one = self
            .h
            .wrapping_add(big_one)
            .wrapping_add(choose)
            .wrapping_add(constant)
            .wrapping_add(word);
        let big_zero = self.a.rotate_right(2) ^ self.a.rotate_right(13) ^ self.a.rotate_right(22);
        let majority = (self.a & self.b) ^ (self.a & self.c) ^ (self.b & self.c);
        let temp_two = big_zero.wrapping_add(majority);
        self.h = self.g;
        self.g = self.f;
        self.f = self.e;
        self.e = self.d.wrapping_add(temp_one);
        self.d = self.c;
        self.c = self.b;
        self.b = self.a;
        self.a = temp_one.wrapping_add(temp_two);
    }

    /// The eight values, in the state's order.
    const fn values(self) -> [u32; 8] {
        [
            self.a, self.b, self.c, self.d, self.e, self.f, self.g, self.h,
        ]
    }
}

/// The compression function over one 64-byte block.
fn compress(state: &mut [u32; 8], block: &[u8; 64]) {
    let mut schedule = [0_u32; 64];
    for (slot, chunk) in schedule.iter_mut().zip(block.as_chunks::<4>().0.iter()) {
        *slot = u32::from_be_bytes(*chunk);
    }
    for index in 16..64 {
        let x = schedule[index - 15];
        let y = schedule[index - 2];
        let small_zero = x.rotate_right(7) ^ x.rotate_right(18) ^ (x >> 3);
        let small_one = y.rotate_right(17) ^ y.rotate_right(19) ^ (y >> 10);
        schedule[index] = schedule[index - 16]
            .wrapping_add(small_zero)
            .wrapping_add(schedule[index - 7])
            .wrapping_add(small_one);
    }

    let mut work = Work::new(state);
    for (round, word) in ROUNDS.iter().zip(schedule.iter()) {
        work.round(*round, *word);
    }

    for (slot, value) in state.iter_mut().zip(work.values()) {
        *slot = slot.wrapping_add(value);
    }
}

/// A content pin: the SHA-256 of an addon's manifest and entry, as text.
///
/// The text form is `sha256:` followed by sixty-four lowercase hex digits, so a
/// reader can compare it with `sha256sum` output by eye and a hash of another
/// algorithm can never be mistaken for this one.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Digest([u8; 32]);

impl Digest {
    /// The digest of `bytes`.
    #[must_use]
    pub fn of(bytes: &[u8]) -> Self {
        Self(hash(bytes))
    }

    /// The digest of an addon: its manifest's bytes and its entry's bytes, each
    /// length-prefixed, under the addon domain separator.
    ///
    /// Both halves are required. A digest that covered only the manifest would
    /// pin the declaration and not the code, which is the half an attacker
    /// changes.
    #[must_use]
    pub fn of_addon(manifest: &[u8], entry: &[u8]) -> Self {
        let mut message = Vec::with_capacity(DOMAIN.len() + manifest.len() + entry.len() + 16);
        message.extend_from_slice(DOMAIN);
        message.extend_from_slice(&(manifest.len() as u64).to_le_bytes());
        message.extend_from_slice(manifest);
        message.extend_from_slice(&(entry.len() as u64).to_le_bytes());
        message.extend_from_slice(entry);
        Self::of(&message)
    }

    /// Read the text form, refusing anything that is not `sha256:` followed by
    /// sixty-four lowercase hex digits. Uppercase is refused rather than
    /// folded, so the text form [`Display`](core::fmt::Display) writes is the
    /// only text form read: a pin that parsed a different spelling than the one
    /// the writer produces would make the file and its render disagree.
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        let hex = text.strip_prefix("sha256:")?;
        if hex.len() != 64
            || !hex
                .bytes()
                .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
        {
            return None;
        }
        let mut bytes = [0_u8; 32];
        for (slot, pair) in bytes.iter_mut().zip(hex.as_bytes().as_chunks::<2>().0) {
            let pair = core::str::from_utf8(pair).ok()?;
            *slot = u8::from_str_radix(pair, 16).ok()?;
        }
        Some(Self(bytes))
    }

    /// The raw bytes.
    #[must_use]
    pub const fn bytes(self) -> [u8; 32] {
        self.0
    }
}

impl core::fmt::Display for Digest {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str("sha256:")?;
        for byte in self.0 {
            write!(f, "{byte:02x}")?;
        }
        Ok(())
    }
}

impl core::fmt::Debug for Digest {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        core::fmt::Display::fmt(self, f)
    }
}

#[cfg(test)]
mod tests {
    use super::{Digest, hash};
    use std::fmt::Write as _;

    /// The published vectors from FIPS 180-4 and the NIST examples. If these
    /// fail, this is not SHA-256 and every pin in the tree is worthless.
    #[test]
    fn matches_the_published_vectors() {
        let empty = hash(b"");
        assert_eq!(
            hex(&empty),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            hex(&hash(b"abc")),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert_eq!(
            hex(&hash(
                b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq"
            )),
            "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1"
        );
        assert_eq!(
            hex(&hash(
                b"abcdefghbcdefghicdefghijdefghijkefghijklfghijklmghijklmnhijklmnoijklmnopjklmnopqklmnopqrlmnopqrsmnopqrstnopqrstu"
            )),
            "cf5b16a778af8380036ce59e7b0492370b249b11e8f07a51afac45037afee9d1"
        );
    }

    /// A message of exactly one block, and one of exactly two: the padding
    /// branch that adds a second block is the one a hand-written SHA-256 gets
    /// wrong.
    #[test]
    fn a_block_boundary_is_padded_correctly() {
        assert_eq!(
            hex(&hash(&[b'a'; 55])),
            "9f4390f8d30c2dd92ec9f095b65e2b9ae9b0a925a5258e241c9f1e910f734318"
        );
        assert_eq!(
            hex(&hash(&[b'a'; 56])),
            "b35439a4ac6f0948b6d6f9e3c6af0f5f590ce20f1bde7090ef7970686ec6738a"
        );
        assert_eq!(
            hex(&hash(&[b'a'; 64])),
            "ffe054fe7ae0cb6dc65c3af9b61d5209f439851db43d0ba5997337df154668eb"
        );
    }

    #[test]
    fn one_flipped_byte_changes_the_digest() {
        assert_ne!(hash(b"entry"), hash(b"entrf"));
    }

    #[test]
    fn a_digest_round_trips_through_its_text_form() {
        let digest = Digest::of(b"abc");
        let text = digest.to_string();
        assert_eq!(text.len(), 71);
        assert!(text.starts_with("sha256:"));
        assert_eq!(Digest::parse(&text), Some(digest));
    }

    /// The writer emits lowercase, so the reader accepts only lowercase: a
    /// reader that folded case would accept a text its own render never
    /// produces, and the file would stop being a fixed point of parse+render.
    #[test]
    fn an_uppercase_digest_is_refused() {
        let text = Digest::of(b"abc").to_string();
        let upper = format!("sha256:{}", text["sha256:".len()..].to_ascii_uppercase());
        assert_eq!(Digest::parse(&upper), None, "uppercase hex was accepted");
        assert!(Digest::parse(&text).is_some());
    }

    #[test]
    fn a_digest_that_is_not_sha256_is_refused() {
        for text in [
            "",
            "sha256:",
            "md5:d41d8cd98f00b204e9800998ecf8427e",
            "sha256:zzzz",
            "sha256:e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b85",
            "sha256:e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b8555",
        ] {
            assert_eq!(Digest::parse(text), None, "`{text}` was accepted");
        }
    }

    /// The two halves are length-prefixed, so moving a byte from the manifest
    /// into the entry changes the digest rather than preserving it.
    #[test]
    fn the_two_halves_cannot_be_reshuffled() {
        assert_ne!(Digest::of_addon(b"ab", b"c"), Digest::of_addon(b"a", b"bc"));
        assert_ne!(Digest::of_addon(b"", b""), Digest::of_addon(b"", b"\0"));
    }

    fn hex(bytes: &[u8; 32]) -> String {
        let mut text = String::with_capacity(64);
        for byte in bytes {
            let _ = write!(text, "{byte:02x}");
        }
        text
    }
}
