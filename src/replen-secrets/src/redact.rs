//! The redaction filter: one function, every outbound string.
//!
//! `SPEC.md` 7.2 says the filter runs on logs, events, artifacts, errors, the
//! TUI and HTTP. That is one behaviour in six places, so it is one function
//! here: [`redact`] for the patterns alone, and [`Redactor`] when the values
//! this process has actually resolved are known and can be matched verbatim.
//!
//! [`Redactor`] also answers the registration question alone
//! ([`Redactor::contains_registered`] and
//! [`Redactor::ends_with_a_registered_prefix`]), because a caller that refuses
//! a whole payload on a match cannot act on a heuristic: masking on a pattern
//! hit loses part of a string, and refusing on one loses the answer.
//!
//! # What it catches
//!
//! | Shape | Example | Becomes |
//! |---|---|---|
//! | a registered value, anywhere | `value=canary-9f3c...` | `value=[REDACTED]` |
//! | a bearer header | `Authorization: Bearer abc12345` | `Authorization: [REDACTED]` |
//! | an authorization header | `authorization: Basic abc12345` | `Authorization: [REDACTED]` |
//! | a parameter | `?token=abc123456&x=1` | `?token=[REDACTED]&x=1` |
//! | an `sk-`-shaped key | `sk-live-0123456789abcdef` | `sk-[REDACTED]` |
//!
//! # What it does not do, and why
//!
//! **It does not corrupt prose.** A filter that rewrites ordinary sentences is
//! a filter people switch off, and a switched-off filter protects nothing. So
//! the pattern rules are conservative in a way that is written down rather than
//! implied:
//!
//! - A parameter value shorter than [`MIN_PARAMETER_VALUE_LEN`] is left alone,
//!   because `key=value` in a sentence about `key=value` pairs is prose.
//! - A bearer token shorter than [`MIN_BEARER_TOKEN_LEN`] is left alone, so
//!   "Bearer tokens are short-lived" survives.
//! - An `sk-` body shorter than [`MIN_SK_BODY_LEN`] is left alone, so
//!   "sk-learn" survives.
//! - An `Authorization:` line is redacted when it holds one credential, or one
//!   scheme and a credential. A sentence after `authorization:` has more words
//!   than a header value ever does, and is left alone.
//! - `sk-` and every other pattern must start on a word boundary, so
//!   "risk-averse" survives.
//!
//! The conservative thresholds only govern the *patterns*. A registered value
//! is matched verbatim at any length from [`MIN_KNOWN_LEN`] up, wherever it
//! appears, because a value that was resolved is a value whose shape is known.
//!
//! # The gap that remains
//!
//! A value that was never registered and does not match a pattern - a bare
//! credential pasted into a prompt, say - is not caught by shape. That is why
//! every egress path is supposed to hold a [`Redactor`] with the values it
//! resolved rather than call the pattern function alone.

use core::fmt;
use core::fmt::Write as _;

use crate::replen_secrets::secret::Secret;

/// The text a redacted span becomes.
pub const MARKER: &str = "[REDACTED]";

/// The shortest value [`Redactor::register`] will match verbatim.
///
/// A two-character "secret" is not a credential, and replacing every
/// occurrence of it would shred the text it appears in.
pub const MIN_KNOWN_LEN: usize = 4;

/// The shortest bearer token that is treated as a credential.
pub const MIN_BEARER_TOKEN_LEN: usize = 8;

/// The shortest value after `Authorization:` that is treated as a credential.
pub const MIN_AUTHORIZATION_VALUE_LEN: usize = 8;

/// The shortest parameter value that is treated as a credential.
pub const MIN_PARAMETER_VALUE_LEN: usize = 6;

/// The shortest body after `sk-` that is treated as a credential.
pub const MIN_SK_BODY_LEN: usize = 16;

/// The parameter names that carry a credential.
///
/// Longest first, and that order is load-bearing: the scan tries each name at a
/// position, so `api_key` must be tried before `key`.
const PARAMETER_NAMES: &[&str] = &[
    "client_secret",
    "access_token",
    "password",
    "api_key",
    "apikey",
    "passwd",
    "secret",
    "token",
    "key",
];

/// Redact the patterns in a string, with no knowledge of any value.
///
/// Use this where no [`Redactor`] is available - a panic message built before
/// anything was resolved, say. Everywhere else, carry the redactor.
#[must_use]
pub fn redact(text: &str) -> String {
    scan(text, &[])
}

/// A filter that knows the values this process resolved.
///
/// The known values are held as [`Secret`]s, so the filter's own copy is
/// zeroized on drop like every other copy.
pub struct Redactor {
    known: Vec<Secret>,
}

impl Redactor {
    /// A filter with no known values: the patterns only.
    #[must_use]
    pub const fn new() -> Self {
        Self { known: Vec::new() }
    }

    /// Add a value to match verbatim, anywhere in a string.
    ///
    /// Returns whether it was registered: a value shorter than
    /// [`MIN_KNOWN_LEN`] is refused, because matching it would corrupt text
    /// rather than protect it. Registering the same value twice is a no-op.
    ///
    /// The percent-encoded form is registered as well when it differs, because
    /// a credential in a query string is usually encoded, and `sk-live/a+b`
    /// does not contain `sk-live%2Fa%2Bb`.
    pub fn register(&mut self, secret: &Secret) -> bool {
        let value = secret.expose();
        if value.chars().count() < MIN_KNOWN_LEN {
            return false;
        }
        self.insert(value);
        let encoded = percent_encode(value);
        if encoded != value {
            self.insert(&encoded);
        }
        true
    }

    /// How many forms are being matched.
    #[must_use]
    pub const fn len(&self) -> usize {
        self.known.len()
    }

    /// Whether only the patterns are active.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.known.is_empty()
    }

    /// Redact a string.
    #[must_use]
    pub fn redact(&self, text: &str) -> String {
        let known: Vec<&str> = self.known.iter().map(Secret::expose).collect();
        scan(text, &known)
    }

    /// The longest registered value, in bytes.
    ///
    /// A streaming reader holds back this many bytes minus one from its
    /// output until it has seen the rest of the stream, so a value that
    /// straddles two chunks is never emitted even in part.
    #[must_use]
    pub fn max_registered_len(&self) -> usize {
        self.known.iter().map(Secret::len).max().unwrap_or(0)
    }

    /// A copy of this filter with `secret` registered as well.
    ///
    /// The copy is explicit: `Secret` is deliberately not `Clone`, but a
    /// streaming response needs its own share of the registration after the
    /// client that built it returns. The values are copied through
    /// [`Secret::expose`] into fresh zeroizing buffers.
    #[must_use]
    pub fn with_registered(&self, secret: &Secret) -> Self {
        let mut copy = Self::new();
        for known in &self.known {
            copy.insert(known.expose());
        }
        copy.register(secret);
        copy
    }

    /// Whether a value registered here occurs in `text`.
    ///
    /// The patterns are deliberately not consulted. [`Redactor::redact`] answers
    /// "what should be masked"; this answers "was a value this process resolved
    /// seen here", and the two questions have opposite failure costs. A caller
    /// that masks on a pattern hit loses part of a string; a caller that refuses
    /// a whole payload on one loses the answer. The patterns are the
    /// conservative heuristics this module documents, with the gap it documents;
    /// a registered value is the strong half, and this is the query for a caller
    /// that can only afford the strong half.
    #[must_use]
    pub fn contains_registered(&self, text: &str) -> bool {
        self.known.iter().any(|known| text.contains(known.expose()))
    }

    /// Whether `bytes` end with the beginning of a value registered here.
    ///
    /// The input is bytes rather than text because the caller has a truncation
    /// boundary, not a string: the bytes after `bytes` are about to be dropped,
    /// and a non-empty prefix of a registered value there means those bytes
    /// could be the rest of it. A caller that must not leave part of a
    /// credential behind cannot write the prefix on the chance that they are
    /// not, and a prefix cut mid-character is exactly why this is not asked of
    /// a `str`.
    #[must_use]
    pub fn ends_with_a_registered_prefix(&self, bytes: &[u8]) -> bool {
        self.known.iter().any(|known| {
            let value = known.expose().as_bytes();
            let longest = value.len().min(bytes.len());
            (1..=longest).any(|length| bytes.ends_with(&value[..length]))
        })
    }

    fn insert(&mut self, value: &str) {
        if self.known.iter().any(|known| known.expose() == value) {
            return;
        }
        self.known.push(Secret::new(value));
        // Longest first, so a value that contains another is matched whole.
        self.known
            .sort_by_key(|known| core::cmp::Reverse(known.expose().len()));
    }
}

impl Default for Redactor {
    fn default() -> Self {
        Self::new()
    }
}

impl fmt::Debug for Redactor {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Redactor({} known)", self.known.len())
    }
}

fn scan(text: &str, known: &[&str]) -> String {
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut index = 0;
    while index < bytes.len() {
        if let Some((end, replacement)) = match_at(text, bytes, index, known) {
            out.push_str(&replacement);
            index = end;
            continue;
        }
        let Some(character) = text[index..].chars().next() else {
            break;
        };
        out.push(character);
        index += character.len_utf8();
    }
    out
}

/// The first rule that matches at `index`, with the end of the span it covers.
///
/// A registered value wins over every pattern: it is the most specific thing
/// the filter knows.
fn match_at(text: &str, bytes: &[u8], index: usize, known: &[&str]) -> Option<(usize, String)> {
    if let Some(hit) = known_at(text, index, known) {
        return Some(hit);
    }
    if let Some(hit) = authorization_at(bytes, index) {
        return Some(hit);
    }
    if let Some(hit) = bearer_at(bytes, index) {
        return Some(hit);
    }
    if let Some(hit) = parameter_at(text, bytes, index) {
        return Some(hit);
    }
    sk_at(bytes, index)
}

fn known_at(text: &str, index: usize, known: &[&str]) -> Option<(usize, String)> {
    for value in known {
        if text[index..].starts_with(value) {
            return Some((index + value.len(), MARKER.to_owned()));
        }
    }
    None
}

fn authorization_at(bytes: &[u8], index: usize) -> Option<(usize, String)> {
    const NAME: &str = "authorization";
    if !at_boundary(bytes, index) || !starts_with_ignore_case(bytes, index, NAME) {
        return None;
    }
    let mut cursor = index + NAME.len();
    while cursor < bytes.len() && matches!(bytes[cursor], b' ' | b'\t') {
        cursor += 1;
    }
    if cursor >= bytes.len() || bytes[cursor] != b':' {
        return None;
    }
    cursor += 1;
    while cursor < bytes.len() && matches!(bytes[cursor], b' ' | b'\t') {
        cursor += 1;
    }

    let start = cursor;
    while cursor < bytes.len() && !matches!(bytes[cursor], b'\n' | b'\r') {
        cursor += 1;
    }

    // A header value is one credential, or one scheme and a credential. A
    // sentence after `authorization:` is prose, and the filter leaves it be:
    // the alternative is a rule that rewrites documentation about HTTP.
    let value = &bytes[start..cursor];
    let mut tokens = value
        .split(u8::is_ascii_whitespace)
        .filter(|token| !token.is_empty());
    let first = tokens.next()?;
    let second = tokens.next();
    if tokens.next().is_some() {
        return None;
    }
    let credential = match second {
        Some(second) => {
            if !is_authorization_scheme(first) {
                return None;
            }
            second
        }
        None => first,
    };
    if credential.len() < MIN_AUTHORIZATION_VALUE_LEN {
        return None;
    }
    Some((cursor, format!("Authorization: {MARKER}")))
}

fn is_authorization_scheme(token: &[u8]) -> bool {
    ["bearer", "basic", "token", "digest", "negotiate"]
        .iter()
        .any(|scheme| token.eq_ignore_ascii_case(scheme.as_bytes()))
}

fn bearer_at(bytes: &[u8], index: usize) -> Option<(usize, String)> {
    const NAME: &str = "bearer";
    if !at_boundary(bytes, index) || !starts_with_ignore_case(bytes, index, NAME) {
        return None;
    }
    let mut cursor = index + NAME.len();
    if cursor >= bytes.len() || !bytes[cursor].is_ascii_whitespace() {
        return None;
    }
    while cursor < bytes.len() && bytes[cursor].is_ascii_whitespace() {
        cursor += 1;
    }
    let start = cursor;
    while cursor < bytes.len() && is_token_byte(bytes[cursor]) {
        cursor += 1;
    }
    if cursor - start < MIN_BEARER_TOKEN_LEN {
        return None;
    }
    Some((cursor, format!("Bearer {MARKER}")))
}

fn parameter_at(text: &str, bytes: &[u8], index: usize) -> Option<(usize, String)> {
    if !at_boundary(bytes, index) {
        return None;
    }
    for name in PARAMETER_NAMES {
        if !starts_with_ignore_case(bytes, index, name) {
            continue;
        }
        let mut cursor = index + name.len();
        if cursor >= bytes.len() || bytes[cursor] != b'=' {
            continue;
        }
        cursor += 1;
        let start = cursor;
        while cursor < bytes.len() && !is_parameter_delimiter(bytes[cursor]) {
            cursor += 1;
        }
        if cursor - start < MIN_PARAMETER_VALUE_LEN {
            return None;
        }
        let key = &text[index..index + name.len()];
        return Some((cursor, format!("{key}={MARKER}")));
    }
    None
}

fn sk_at(bytes: &[u8], index: usize) -> Option<(usize, String)> {
    if !at_boundary(bytes, index) || !bytes[index..].starts_with(b"sk-") {
        return None;
    }
    let mut cursor = index + 3;
    let start = cursor;
    while cursor < bytes.len() && is_token_byte(bytes[cursor]) {
        cursor += 1;
    }
    if cursor - start < MIN_SK_BODY_LEN {
        return None;
    }
    Some((cursor, format!("sk-{MARKER}")))
}

/// Whether `index` starts a word, so a pattern inside a longer word is not
/// mistaken for a credential.
const fn at_boundary(bytes: &[u8], index: usize) -> bool {
    index == 0 || !is_word_byte(bytes[index - 1])
}

const fn is_word_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_'
}

/// A byte a token can be made of: base64, base64url and the punctuation of a
/// JWT or an API key.
const fn is_token_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~' | b'+' | b'/' | b'=')
}

/// A byte that ends a parameter value.
const fn is_parameter_delimiter(byte: u8) -> bool {
    byte.is_ascii_whitespace()
        || matches!(
            byte,
            b'&' | b'#'
                | b'"'
                | b'\''
                | b','
                | b';'
                | b'}'
                | b']'
                | b')'
                | b'<'
                | b'>'
                | b'|'
                | b'\\'
        )
}

fn starts_with_ignore_case(bytes: &[u8], index: usize, needle: &str) -> bool {
    let needle = needle.as_bytes();
    bytes.len() >= index + needle.len()
        && bytes[index..index + needle.len()].eq_ignore_ascii_case(needle)
}

/// Percent-encode everything outside the unreserved set.
///
/// A credential in a query string is encoded before it is sent, so the encoded
/// form is what a log line actually holds.
fn percent_encode(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~') {
            out.push(char::from(byte));
        } else {
            out.push('%');
            // Writing to a `String` cannot fail, so the result carries nothing.
            let _ = write!(out, "{byte:02X}");
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn redacted(text: &str) -> String {
        redact(text)
    }

    #[test]
    fn a_registered_value_is_replaced_everywhere() {
        let mut redactor = Redactor::new();
        assert!(redactor.register(&Secret::new("hunter2-correct-horse")));
        let text = "first hunter2-correct-horse, then /url/hunter2-correct-horse, then end";
        let filtered = redactor.redact(text);
        assert!(
            !filtered.contains("hunter2-correct-horse"),
            "the value survived the filter"
        );
        assert_eq!(filtered.matches(MARKER).count(), 2);
    }

    #[test]
    fn a_short_value_is_not_registered() {
        let mut redactor = Redactor::new();
        assert!(!redactor.register(&Secret::new("ab")));
        assert!(redactor.is_empty());
        assert_eq!(
            redactor.redact("ab is everywhere in a lab"),
            "ab is everywhere in a lab"
        );
    }

    #[test]
    fn the_percent_encoded_form_is_registered_too() {
        let mut redactor = Redactor::new();
        let secret = Secret::new("sk-live/a+b=c");
        assert!(redactor.register(&secret));
        let encoded = "sk-live%2Fa%2Bb%3Dc";

        // The exact escape, and not only its presence in a query string:
        // `key=` hides the encoding, because `parameter_at` redacts any value
        // of six characters or more whatever it holds. `%2F`, `%2B` and `%3D`
        // are the `{byte:02X}` outputs, so a lowercase hex digit or a
        // different escape reds this line.
        assert!(
            percent_encode(secret.expose()) == encoded,
            "the encoded form of the secret uses upper-case hex escapes"
        );

        // The bare form carries no `key=`, no header and no `sk-` body long
        // enough for a pattern, so only the copy `register` encoded can turn
        // it into the marker.
        assert!(
            redactor.redact(encoded) == MARKER,
            "the encoded form was not registered, so register encoded a different string"
        );

        let filtered = redactor.redact(&format!("GET /v1?key={encoded}"));
        assert!(
            !filtered.contains(encoded),
            "the encoded value survived the filter"
        );
    }

    #[test]
    fn the_longest_registered_value_wins() {
        let mut redactor = Redactor::new();
        redactor.register(&Secret::new("sk-live-0123456789"));
        redactor.register(&Secret::new("sk-live-0123456789abcdef"));
        let filtered = redactor.redact("sk-live-0123456789abcdef");
        assert!(
            filtered == MARKER,
            "the longest registered value must win and be replaced whole"
        );
    }

    #[test]
    fn the_registered_query_ignores_the_patterns() {
        // The question is "was a value this process resolved seen here", not
        // "would masking change the text": a pattern hit is a heuristic, and a
        // caller that refuses a payload cannot act on one.
        let redactor = Redactor::new();
        let pattern_body = "the header was: Bearer abcdefghijklmnop";
        assert_ne!(redactor.redact(pattern_body), pattern_body);
        assert!(
            !redactor.contains_registered(pattern_body),
            "an empty filter knows no registered value"
        );

        let mut redactor = Redactor::new();
        assert!(redactor.register(&Secret::new("canary-7d6e5f4a3b2c1d0e")));
        assert!(redactor.contains_registered("the server says: canary-7d6e5f4a3b2c1d0e"));
        assert!(
            !redactor.contains_registered(pattern_body),
            "a registered value somewhere else does not make a pattern a registration"
        );
    }

    #[test]
    fn a_truncated_registered_value_is_recognised_at_the_end() {
        let mut redactor = Redactor::new();
        assert!(redactor.register(&Secret::new("canary-7d6e5f4a3b2c1d0e")));
        assert!(
            redactor.ends_with_a_registered_prefix(b"the body starts here: canary-7d6e"),
            "a prefix of a registered value at the end is a possible leak"
        );
        assert!(
            !redactor.ends_with_a_registered_prefix(b"the body starts here: canarx"),
            "a value that diverges is not a prefix"
        );
        assert!(
            !redactor.ends_with_a_registered_prefix(b""),
            "an empty tail has no prefix to complete"
        );
        assert!(
            redactor.contains_registered("canary-7d6e5f4a3b2c1d0e"),
            "the full value is found by the other query"
        );
    }

    #[test]
    fn a_value_cut_mid_character_is_still_a_prefix() {
        // The tail is bytes because a truncation boundary has no reason to fall
        // on a character boundary: a registered value cut inside its last
        // character is still a prefix, and a `str` cannot hold that tail.
        let mut redactor = Redactor::new();
        assert!(redactor.register(&Secret::new("clé-secrete")));
        assert!(
            redactor.ends_with_a_registered_prefix("la clé".as_bytes()),
            "the tail ends exactly at one character of the value"
        );
        let mut cut = b"la cl".to_vec();
        cut.push(0xC3); // the first byte of `é`, which is two bytes in UTF-8
        assert!(
            redactor.ends_with_a_registered_prefix(&cut),
            "the tail stops in the middle of a character, and the bytes are still \
             the beginning of the value"
        );
    }

    #[test]
    fn a_bearer_header_is_redacted() {
        let filtered = redacted("Authorization: Bearer abcdefghijklmnop");
        assert!(
            !filtered.contains("abcdefghijklmnop"),
            "the bearer token survived"
        );
        assert!(
            filtered.contains(MARKER),
            "the bearer header was not redacted"
        );
    }

    #[test]
    fn an_authorization_line_is_redacted_in_any_case() {
        for text in [
            "authorization: Basic dXNlcjpwYXNzd29yZA==",
            "AUTHORIZATION: token abcdefghijkl",
            "Authorization:   abcdefghijklmnop",
        ] {
            let filtered = redacted(text);
            assert!(
                !filtered.contains("dXNlcjpwYXNzd29yZA=="),
                "the basic value survived"
            );
            assert!(!filtered.contains("abcdefghijkl"), "the token survived");
            assert!(filtered.contains(MARKER), "the header was not redacted");
        }
    }

    #[test]
    fn a_parameter_is_redacted_and_its_key_is_kept() {
        let cases = [
            ("?token=abcdef123456&x=1", "token="),
            ("api_key=abcdef123456", "api_key="),
            ("password=hunter2hunter2", "password="),
            ("secret=x&key=abcdef123456", "key="),
            ("access_token=abcdef123456", "access_token="),
        ];
        for (text, key) in cases {
            let filtered = redacted(text);
            assert!(
                filtered.contains(key),
                "the `{key}` parameter lost its name"
            );
            assert!(
                filtered.contains(MARKER),
                "the `{key}` value was not redacted"
            );
            assert!(
                !filtered.contains("abcdef123456"),
                "a parameter value survived"
            );
            assert!(!filtered.contains("hunter2hunter2"), "a password survived");
        }
    }

    #[test]
    fn an_sk_shaped_key_is_redacted() {
        let filtered = redacted("key is sk-live-0123456789abcdef and that is all");
        assert!(
            !filtered.contains("sk-live-0123456789abcdef"),
            "the sk-shaped key survived"
        );
        assert!(
            filtered == format!("key is sk-{MARKER} and that is all"),
            "the sk-shaped key was not redacted in place"
        );
    }

    #[test]
    fn ordinary_prose_is_untouched() {
        let prose = concat!(
            "The task-runner keeps a key=value map per node. ",
            "A risk-averse posture is not the same as a secretive one. ",
            "Bearer tokens are short-lived by design. ",
            "See the authorization: none branch for the fallback. ",
            "sk-learn is a course, not a credential. ",
            "The token bucket refills at ten a second."
        );
        assert_eq!(redacted(prose), prose);
    }

    #[test]
    fn multibyte_text_survives_a_match_around_it() {
        let filtered = redacted("cle secrete: sk-live-0123456789abcdef -- fin");
        assert!(
            filtered.starts_with("cle secrete: sk-"),
            "the leading text moved"
        );
        assert!(filtered.ends_with(" -- fin"), "the trailing text moved");
    }

    #[test]
    fn the_debug_form_carries_no_value() {
        let mut redactor = Redactor::new();
        redactor.register(&Secret::new("sk-live-0123456789"));
        let rendered = format!("{redactor:?}");
        assert!(
            !rendered.contains("sk-live"),
            "the redactor debug printed a value"
        );
    }
}
