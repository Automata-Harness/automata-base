//! Request and response headers, with the ones that carry a secret marked.
//!
//! A header is the shortest path a credential takes out of the process: it is
//! set once, it is copied onto every redirect, and it is the first thing a log
//! line or an error message quotes when something goes wrong. So the names that
//! carry one are a closed list here, not a judgement at each call site.
//!
//! Four rules follow from the list:
//!
//! 1. [`Headers::describe`] never renders the value of a name on it. It renders
//!    `[REDACTED]`, so a reader can see the header was present, which is the
//!    part that matters when a request was refused.
//! 2. [`Headers::strip_sensitive`] removes them entirely when a redirect leaves
//!    the origin. A credential is issued to a party, and a redirect to another
//!    party is a different one.
//! 3. [`Headers::strip_reserved`] removes the request headers the client writes
//!    itself - `Host`, `Content-Length` and `Transfer-Encoding` - before the
//!    first hop, so no hop, redirect or otherwise, can carry a name or a
//!    framing the policy never saw.
//! 4. [`Headers::describe`] passes the whole rendered line through the caller's
//!    [`Redactor`], so a value this process resolved is caught even under a name
//!    nobody anticipated - and a credential echoed as a header **name** is
//!    caught by the same filter.
//!
//! A header name is untrusted text as well as a key. A hostile or careless
//! server can echo a token as `X-<token>: 1`, and the model-facing rendering in
//! `replen-tools::http` therefore filters names through the same redactor it uses
//! for values. `{:?}` has no redactor to consult, so it prints neither names nor
//! values: only how many headers there are. A name that no list knows can still
//! be a credential, and a rendering with no filter cannot clear it for printing.
//! [`Headers::describe`] is the diagnostic rendering, and it has the filter.
//!
//! A value is the other half of the same line. HTAB is legal in an HTTP field
//! value and cannot start a second line, so [`Headers::insert`] keeps it; every
//! other control character and U+2028/U+2029 are refused, and
//! [`Headers::describe`] escapes a tab as well as a non-printable, so a value
//! cannot forge or misalign a line whatever built the set. [`Headers::insert`]
//! returns whether it stored the header, so a caller can log the drop instead of
//! losing it silently.

use core::fmt;

use crate::replen_secrets::Redactor;

/// The marker a redacted value becomes, shared with `replen-secrets`.
pub const MARKER: &str = crate::replen_secrets::redact::MARKER;

/// The request header names the client writes itself.
///
/// Lowercase, because [`Headers`] stores names lowercased. A caller may not
/// choose any of them:
///
/// - `host` names the authority the policy checked, and on an allowlisted IP
///   serving several virtual hosts a caller value would route the request to a
///   name the broker never saw;
/// - `content-length` describes the body the client capped;
/// - `transfer-encoding` chooses the framing the client wrote;
/// - `forwarded`, every `x-forwarded-*` name and `x-real-ip` are the same claim
///   in a proxy's vocabulary: a downstream server that trusts one would route,
///   log or authorize for an authority this policy never checked, so the client
///   does not forward a caller's. The `x-forwarded-` family is matched by
///   prefix, not by the members listed below, so a name added to the vocabulary
///   later cannot reopen the seam.
///
/// [`Headers::strip_reserved`] drops them before the first hop, and `reqwest`
/// writes the first three from the URL and the body it was given, so a redirect
/// cannot carry a stale one either.
pub const RESERVED: &[&str] = &[
    "host",
    "content-length",
    "transfer-encoding",
    "forwarded",
    "x-forwarded-for",
    "x-forwarded-host",
    "x-forwarded-port",
    "x-forwarded-proto",
    "x-real-ip",
];

/// The longest header name this type keeps, in bytes.
///
/// A name longer than this is truncated. HTTP field names are short in
/// practice, and a 256-byte name is a log line waiting to be flooded.
const MAX_NAME_LEN: usize = 64;

/// The header names that carry a credential.
///
/// Lowercase, because [`Headers`] stores names lowercased. The list is
/// deliberately generous: a name that is on it and did not need to be costs a
/// `[REDACTED]` in a log, and a name that is missing from it costs a credential.
pub const SENSITIVE: &[&str] = &[
    "authorization",
    "proxy-authorization",
    "cookie",
    "cookie2",
    "set-cookie",
    "set-cookie2",
    "www-authenticate",
    "proxy-authenticate",
    "x-api-key",
    "api-key",
    "x-auth-token",
    "x-amz-security-token",
    "x-goog-api-key",
    "x-hub-signature",
    "private-token",
];

/// An ordered set of headers with lowercase names.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct Headers {
    entries: Vec<(String, String)>,
}

impl fmt::Debug for Headers {
    /// Renders the number of headers, and neither a name nor a value.
    ///
    /// A derived `Debug` printed every value, so `format!("{:?}", headers)` - the
    /// `{:?}` in a log line, a panic message or a transcript - printed the
    /// `Authorization` header. Masking the values on [`SENSITIVE`] was not
    /// enough: a **registered** credential under an unlisted name printed
    /// verbatim, and a credential echoed as a header *name* printed as a key.
    /// A formatter has no [`Redactor`], so there is no name it can prove safe to
    /// print. It says how many arrived, and [`Headers::describe`] is the
    /// rendering that shows names, with the filter applied to the whole line.
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("Headers")
            .field("len", &self.entries.len())
            .finish_non_exhaustive()
    }
}

impl Headers {
    /// No headers.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Set a header, replacing one of the same name.
    ///
    /// The name is lowercased, so `Authorization` and `authorization` are one
    /// header and a caller cannot smuggle a second one past the sensitive-name
    /// check by capitalizing it differently. A name outside the HTTP token
    /// alphabet is refused rather than renamed: an embedded space, a newline,
    /// an escape or a second colon cannot name a real header, and rewriting one
    /// into a different name is how a credential value reaches a log under a
    /// name the sensitive list does not know. A valid name longer than
    /// `MAX_NAME_LEN` is truncated, so a 256-byte name cannot flood a line.
    ///
    /// A value follows the same rule, except for the one character the HTTP
    /// grammar allows: HTAB is legal in a field value and cannot start a
    /// second line, so it is kept. Every other control character and
    /// U+2028/U+2029 are refused rather than escaped, because a newline or a
    /// carriage return would start a second line and an escape could rewrite
    /// the terminal. [`Headers::describe`] escapes a tab as well as one that
    /// reached it anyway.
    ///
    /// Returns whether the header was stored. A refusal leaves the set
    /// unchanged, so a caller can log the drop or turn it into its own refusal;
    /// the call is `#[must_use]` because dropping a header is not silent by
    /// design.
    ///
    /// The one named exception is a **response** header: the transport drops a
    /// server's field that cannot be stored without a count, because there is
    /// no caller action to report and the rest of the answer is still usable. A
    /// caller's **request** header is counted by [`crate::replen_net::Request`] and logged
    /// by [`crate::replen_net::Client`].
    #[must_use = "a refused header is dropped; log it or turn it into a refusal"]
    pub fn insert(&mut self, name: &str, value: &str) -> bool {
        let Some(name) = normalize_name(name) else {
            return false;
        };
        if !value.chars().all(is_field_value) {
            return false;
        }
        if let Some(entry) = self.entries.iter_mut().find(|entry| entry.0 == name) {
            value.clone_into(&mut entry.1);
            return true;
        }
        self.entries.push((name, value.to_owned()));
        true
    }

    /// The value of a header, if it is set.
    #[must_use]
    pub fn get(&self, name: &str) -> Option<&str> {
        let name = normalize_name(name)?;
        self.entries
            .iter()
            .find(|entry| entry.0 == name)
            .map(|entry| entry.1.as_str())
    }

    /// Whether a header is set.
    #[must_use]
    pub fn contains(&self, name: &str) -> bool {
        self.get(name).is_some()
    }

    /// Every header, in the order it was set.
    pub fn iter(&self) -> impl Iterator<Item = (&str, &str)> {
        self.entries
            .iter()
            .map(|entry| (entry.0.as_str(), entry.1.as_str()))
    }

    /// How many headers there are.
    #[must_use]
    pub const fn len(&self) -> usize {
        self.entries.len()
    }

    /// Whether there are none.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Remove every header that carries a credential.
    ///
    /// Called when a redirect changes the origin. Returns how many were
    /// removed, so a caller can say so in a log without naming one.
    pub fn strip_sensitive(&mut self) -> usize {
        let before = self.entries.len();
        self.entries.retain(|entry| !is_sensitive(&entry.0));
        before - self.entries.len()
    }

    /// Remove every request header the client writes itself.
    ///
    /// Called once, before the first hop, so the first request and every
    /// redirect are free of a caller-supplied [`RESERVED`] name and of every
    /// `x-forwarded-*` name, listed or not. Returns how many were removed, so a
    /// caller can log that the request was altered without quoting a value.
    pub fn strip_reserved(&mut self) -> usize {
        let before = self.entries.len();
        self.entries.retain(|entry| !is_reserved(&entry.0));
        before - self.entries.len()
    }

    /// The headers as one line, with every sensitive value redacted.
    ///
    /// This is the form a header line reaches a log in, and the whole line is
    /// passed through `redactor` as well, because a header this list does not
    /// know can still carry a value this process resolved. A control character
    /// or a Unicode line separator in a value is escaped rather than written,
    /// so a set that did not come through [`Headers::insert`] still cannot
    /// forge a second line.
    #[must_use]
    pub fn describe(&self, redactor: &Redactor) -> String {
        let mut line = String::new();
        for (index, (name, value)) in self.entries.iter().enumerate() {
            if index > 0 {
                line.push_str(", ");
            }
            line.push_str(name);
            line.push('=');
            if is_sensitive(name) {
                line.push_str(MARKER);
            } else {
                for character in value.chars() {
                    if is_line_safe(character) {
                        line.push(character);
                    } else {
                        line.extend(character.escape_default());
                    }
                }
            }
        }
        redactor.redact(&line)
    }
}

/// A header name as this type stores and renders it, or `None` when it is not
/// one.
///
/// Lowercased, trimmed, required to be entirely in the HTTP token alphabet and
/// capped at [`MAX_NAME_LEN`]. A name is untrusted text from a caller or a
/// server; an embedded space, a newline, an escape or a second `:` in one must
/// not become a second line or a forged field in a log, and it must not be
/// rewritten into a different name either: `authorization\nx` would become
/// `authorizationx`, and its value would print under a name the sensitive list
/// does not know.
fn normalize_name(name: &str) -> Option<String> {
    let lower = name.trim().to_ascii_lowercase();
    if lower.is_empty() || !lower.chars().all(is_token_character) {
        return None;
    }
    Some(lower.chars().take(MAX_NAME_LEN).collect())
}

/// Whether `character` can be written as itself in a log line.
///
/// A newline or a carriage return would start a second line, and an escape or
/// another control character could rewrite the terminal; U+2028 and U+2029 are
/// line breaks in some renderers but are not in Unicode's `Control` category.
/// A tab is neither: it stays on the line, but it moves the cursor and can
/// misalign a column, so [`Headers::describe`] escapes it too.
const fn is_line_safe(character: char) -> bool {
    !character.is_control() && !matches!(character, '\u{2028}' | '\u{2029}')
}

/// Whether `character` may appear in a value this type stores.
///
/// RFC 9110 `field-content` allows HTAB, which cannot start a second line, so
/// it is the one control character a value may carry. Every other control
/// character (CR, LF, NUL, ESC among them), DEL and U+2028/U+2029 are refused
/// rather than escaped; [`Headers::describe`] escapes a tab at render time so
/// it cannot misalign a line.
const fn is_field_value(character: char) -> bool {
    character == '\t' || is_line_safe(character)
}

/// Whether `character` may appear in an HTTP field name (RFC 9110 `tchar`).
const fn is_token_character(character: char) -> bool {
    character.is_ascii_alphanumeric()
        || matches!(
            character,
            '!' | '#'
                | '$'
                | '%'
                | '&'
                | '\''
                | '*'
                | '+'
                | '-'
                | '.'
                | '^'
                | '_'
                | '`'
                | '|'
                | '~'
        )
}

/// Whether a request header name is the client's to write.
///
/// A name in [`RESERVED`], and any `x-forwarded-*` name whether or not it is
/// listed there: the family is the vocabulary of a proxy, and a member added
/// after this list is still the same claim about an authority the policy never
/// checked.
#[must_use]
pub fn is_reserved(name: &str) -> bool {
    let name = name.trim().to_ascii_lowercase();
    RESERVED.contains(&name.as_str()) || name.starts_with("x-forwarded-")
}

/// Whether a header name carries a credential.
#[must_use]
pub fn is_sensitive(name: &str) -> bool {
    let name = name.trim().to_ascii_lowercase();
    SENSITIVE.contains(&name.as_str())
}

#[cfg(test)]
mod tests {
    use super::{Headers, MARKER, is_sensitive};
    use crate::replen_secrets::Redactor;

    #[test]
    fn the_sensitive_names_cover_the_shapes_that_matter() {
        for name in [
            "Authorization",
            "COOKIE",
            "Proxy-Authorization",
            "Set-Cookie",
            "X-Api-Key",
        ] {
            assert!(is_sensitive(name), "{name}");
        }
        assert!(!is_sensitive("accept"));
        assert!(!is_sensitive("user-agent"));
    }

    #[test]
    fn a_sensitive_value_never_appears_in_a_description() {
        let mut headers = Headers::new();
        assert!(headers.insert("Authorization", "Bearer canary-0f1e2d3c"));
        assert!(headers.insert("Cookie", "session=canary-4a5b6c7d"));
        assert!(headers.insert("Accept", "application/json"));
        let described = headers.describe(&Redactor::new());
        assert!(!described.contains("canary-0f1e2d3c"), "{described}");
        assert!(!described.contains("canary-4a5b6c7d"), "{described}");
        assert!(described.contains(MARKER), "{described}");
        assert!(described.contains("application/json"), "{described}");
    }

    #[test]
    fn a_case_change_does_not_create_a_second_header() {
        let mut headers = Headers::new();
        assert!(headers.insert("Authorization", "one"));
        assert!(headers.insert("authorization", "two"));
        assert_eq!(headers.len(), 1);
        assert_eq!(headers.get("AUTHORIZATION"), Some("two"));
    }

    #[test]
    fn stripping_removes_only_the_credentials() {
        let mut headers = Headers::new();
        assert!(headers.insert("Authorization", "Bearer x"));
        assert!(headers.insert("Accept", "text/html"));
        assert_eq!(headers.strip_sensitive(), 1);
        assert!(!headers.contains("authorization"));
        assert!(headers.contains("accept"));
    }

    #[test]
    fn reserved_request_headers_are_dropped_and_ordinary_ones_are_kept() {
        let mut headers = Headers::new();
        for name in [
            "Host",
            "Content-Length",
            "Transfer-Encoding",
            "Forwarded",
            "X-Forwarded-For",
            "X-Forwarded-Host",
            "X-Forwarded-Port",
            "X-Forwarded-Proto",
            // Not in RESERVED: the family is matched by prefix.
            "X-Forwarded-Server",
            "X-Real-IP",
        ] {
            assert!(headers.insert(name, "caller"), "{name} is a valid field");
        }
        assert!(headers.insert("Accept", "application/json"));
        assert_eq!(headers.strip_reserved(), 10);
        for name in super::RESERVED
            .iter()
            .copied()
            .chain(["x-forwarded-server"])
        {
            assert!(!headers.contains(name), "the client writes `{name}` itself");
        }
        assert!(headers.contains("accept"));
        assert_eq!(
            headers.strip_reserved(),
            0,
            "a second call finds nothing left to drop"
        );
    }

    #[test]
    fn an_invalid_header_name_is_refused_and_a_long_one_is_capped() {
        let mut headers = Headers::new();
        let invalid = [
            "x-evil\nforged: yes",
            "x-esc\u{1b}[31m",
            // A trimmed name would be `authorization`, and a rewritten one
            // would be `authorizationx`: neither can carry this value past the
            // sensitive list, so the whole header is refused.
            "authorization\nx",
            "   ",
        ];
        for name in invalid {
            assert!(
                !headers.insert(name, "Bearer canary-0f1e2d3c"),
                "`{name}` is not a header name"
            );
            assert!(
                headers.get(name).is_none(),
                "`{name}` is not a header name and is not stored"
            );
        }
        assert!(headers.insert(&"a".repeat(256), "value"));
        assert_eq!(headers.len(), 1, "only the valid long name is stored");

        let described = headers.describe(&Redactor::new());
        for text in ["\n", "\u{1b}", "canary-0f1e2d3c", "forged", "authorization"] {
            assert!(
                !described.contains(text),
                "a refused name leaves no line and no value: {described:?}"
            );
        }
        let names: Vec<&str> = headers.iter().map(|(name, _)| name).collect();
        assert_eq!(names.len(), 1, "one header: {names:?}");
        assert_eq!(
            names[0],
            "a".repeat(64),
            "a 256-byte valid name is capped at 64"
        );
    }

    #[test]
    fn a_tab_is_a_legal_value_and_a_control_character_is_refused() {
        let mut headers = Headers::new();
        // RFC 9110 `field-content` allows HTAB: it stays on the line, so it is
        // stored as given. `describe` escapes it anyway, so it cannot misalign
        // a rendered line.
        assert!(
            headers.insert("x-tab", "one\ttwo"),
            "a tab is legal in a field value"
        );
        assert_eq!(headers.get("x-tab"), Some("one\ttwo"));
        let described = headers.describe(&Redactor::new());
        assert!(
            !described.contains('\t'),
            "a tab is escaped in the line: {described:?}"
        );
        assert!(
            described.contains("\\t"),
            "the tab is rendered as its escape: {described:?}"
        );

        for value in [
            "line-one\nforged: yes",
            "line-one\rforged: yes",
            "line-one\u{1b}[31m",
            "line-one\u{0}two",
            "line-one\u{7f}two",
            "line-one\u{2028}two",
        ] {
            assert!(
                !headers.insert("x-test", value),
                "a value with a control character is refused: {value:?}"
            );
            assert!(
                headers.get("x-test").is_none(),
                "a refused value is not stored: {value:?}"
            );
        }
        assert_eq!(headers.len(), 1, "the legal tab is the only header");
        assert!(headers.insert("x-test", "line-one"));
        assert_eq!(headers.get("x-test"), Some("line-one"));

        // A constructor inside this module can bypass `insert`; `describe` is
        // the last surface, so it escapes a break rather than writing one.
        let forced = Headers {
            entries: vec![(
                "x-test".to_owned(),
                "line-one\nforged: yes\r\u{1b}\u{2028}\tend".to_owned(),
            )],
        };
        let described = forced.describe(&Redactor::new());
        for forbidden in ['\n', '\r', '\t', '\u{1b}', '\u{2028}'] {
            assert!(
                !described.contains(forbidden),
                "the description is one line and one column: {described:?}"
            );
        }
        assert!(
            described.contains("forged: yes"),
            "the escaped text is still visible: {described:?}"
        );
        assert!(
            described.contains("\\n"),
            "the newline is rendered as its escape: {described:?}"
        );
        assert!(
            described.contains("\\t"),
            "the tab is rendered as its escape: {described:?}"
        );
    }

    #[test]
    fn a_refused_header_returns_false_and_leaves_the_set_unchanged() {
        let mut headers = Headers::new();
        assert!(headers.insert("x-test", "kept"));
        assert!(!headers.insert("x-test", "line\nforged"));
        assert_eq!(
            headers.get("x-test"),
            Some("kept"),
            "a refused value does not replace the one stored"
        );
        assert!(!headers.insert("x-evil\nforged: yes", "value"));
        assert_eq!(headers.len(), 1);
        assert!(headers.insert("x-test", "replaced"));
        assert_eq!(headers.get("x-test"), Some("replaced"));
    }

    #[test]
    fn a_debug_rendering_prints_neither_a_name_nor_a_value() {
        let mut headers = Headers::new();
        assert!(headers.insert("Authorization", "Bearer canary-0f1e2d3c"));
        assert!(headers.insert("accept", "application/json"));
        assert!(headers.insert("x-canary-7d6e5f4a", "1"));
        let rendered = format!("{headers:?}");
        for text in [
            "authorization",
            "canary-0f1e2d3c",
            "application/json",
            "x-canary-7d6e5f4a",
        ] {
            assert!(
                !rendered.contains(text),
                "a formatter with no redactor prints no header text: {rendered}"
            );
        }
        assert!(
            rendered.contains("len: 3"),
            "it still says how many headers arrived: {rendered}"
        );
    }
}
