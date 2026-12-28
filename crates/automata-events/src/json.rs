//! Canonical JSON: the one wire encoding of an event payload.
//!
//! The payload column of the log is text, and a log that is read by a build
//! other than the one that wrote it needs that text to have exactly one
//! spelling. This module is that spelling.
//!
//! Canonical here means three things, and a test holds each of them:
//!
//! - **Object members are sorted by key.** The representation is a
//!   [`BTreeMap`], so two objects built in different orders render to the same
//!   bytes. A `HashMap` here would make the projection hash differ between
//!   runs and quietly break the determinism claim the store is built on.
//! - **The grammar is a subset.** Integers only: no fractions, no exponents,
//!   no leading zeros. An event payload carries counts, identifiers and prose,
//!   never a float whose last bit differs between platforms.
//! - **Strings are escaped one way.** `"`, `\`, and the control characters are
//!   escaped; everything else is written as UTF-8.
//!
//! The parser accepts exactly the grammar the writer emits, plus the standard
//! `\u` escapes, so a hand-written fixture still parses. It refuses anything
//! else rather than guessing, and it bounds the nesting depth so that a
//! corrupt row cannot exhaust the stack of the process that replays it.
//!
//! # Why this is not `serde_json`
//!
//! The workspace pins `serde_json`, and every crate that needs it declares it.
//! This crate does not, and adding a dependency is a change to `Cargo.toml`
//! and `Cargo.lock`, which no single work item owns. A hand-written codec is
//! also the only way to promise the canonical form: `serde_json` renders a
//! `HashMap` in iteration order and a `f64` by its shortest round trip, and
//! both of those are choices this module must not inherit.

use std::collections::BTreeMap;
use std::fmt;
use std::fmt::Write as _;

/// The deepest nesting the parser will follow.
///
/// An event payload is a flat object; sixteen levels is already four times
/// more than anything the vocabulary needs, and the bound is what stops a
/// corrupt row from recursing until the stack ends.
pub const MAX_DEPTH: usize = 16;

/// A JSON value in canonical form.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Json {
    /// `null`.
    Null,
    /// `true` or `false`.
    Bool(bool),
    /// An integer. Payload numbers are never fractional.
    Int(i128),
    /// A string.
    Text(String),
    /// An array, in the order it was written. Arrays are the one place where
    /// order is data, so it is preserved rather than sorted.
    Array(Vec<Json>),
    /// An object, with its members ordered by key.
    Object(BTreeMap<String, Json>),
}

impl Json {
    /// Build an object from a fixed set of members.
    ///
    /// The members are inserted into an ordered map, so the order they are
    /// written in here does not reach the wire.
    #[must_use]
    pub fn object<const N: usize>(fields: [(&str, Json); N]) -> Self {
        let mut members = BTreeMap::new();
        for (key, value) in fields {
            let _ = members.insert(key.to_owned(), value);
        }
        Json::Object(members)
    }

    /// A string value.
    pub fn text(value: impl Into<String>) -> Self {
        Json::Text(value.into())
    }

    /// An integer value.
    #[must_use]
    pub fn int(value: impl Into<i128>) -> Self {
        Json::Int(value.into())
    }

    /// A boolean value.
    #[must_use]
    pub fn bool(value: bool) -> Self {
        Json::Bool(value)
    }

    /// The member named `key`, when this is an object that has one.
    #[must_use]
    pub fn get(&self, key: &str) -> Option<&Json> {
        match self {
            Json::Object(members) => members.get(key),
            _ => None,
        }
    }

    /// The string behind this value, when it is one.
    #[must_use]
    pub fn as_text(&self) -> Option<&str> {
        match self {
            Json::Text(text) => Some(text),
            _ => None,
        }
    }

    /// The boolean behind this value, when it is one.
    #[must_use]
    pub fn as_bool(&self) -> Option<bool> {
        match self {
            Json::Bool(value) => Some(*value),
            _ => None,
        }
    }

    /// The integer behind this value, when it is one.
    #[must_use]
    pub fn as_int(&self) -> Option<i128> {
        match self {
            Json::Int(value) => Some(*value),
            _ => None,
        }
    }

    /// The integer behind this value as a `u64`, when it is one that fits.
    ///
    /// A count that does not fit is `None`, not a truncated number: a budget
    /// that silently loses its top bits is worse than a refusal.
    #[must_use]
    pub fn as_u64(&self) -> Option<u64> {
        match self {
            Json::Int(value) => u64::try_from(*value).ok(),
            _ => None,
        }
    }

    /// Render the canonical text.
    #[must_use]
    pub fn to_text(&self) -> String {
        let mut out = String::new();
        self.write(&mut out);
        out
    }

    /// Parse canonical JSON.
    ///
    /// Whitespace between tokens is accepted and ignored; it never appears in
    /// what this module writes.
    ///
    /// # Errors
    ///
    /// Returns [`JsonError`] when `text` is not the grammar this module writes:
    /// an unexpected token or end, trailing text, a number that is not a bare
    /// integer, an escape the grammar does not allow, a `\u` escape that is not
    /// a scalar value, a raw control byte in a string, or nesting deeper than
    /// [`MAX_DEPTH`].
    pub fn parse(text: &str) -> Result<Json, JsonError> {
        let mut parser = Parser {
            bytes: text.as_bytes(),
            pos: 0,
        };
        parser.skip_whitespace();
        let value = parser.value(0)?;
        parser.skip_whitespace();
        if parser.pos != parser.bytes.len() {
            return Err(JsonError::Trailing { offset: parser.pos });
        }
        Ok(value)
    }

    fn write(&self, out: &mut String) {
        match self {
            Json::Null => out.push_str("null"),
            Json::Bool(true) => out.push_str("true"),
            Json::Bool(false) => out.push_str("false"),
            Json::Int(value) => out.push_str(&value.to_string()),
            Json::Text(text) => write_text(text, out),
            Json::Array(items) => {
                out.push('[');
                for (index, item) in items.iter().enumerate() {
                    if index > 0 {
                        out.push(',');
                    }
                    item.write(out);
                }
                out.push(']');
            }
            Json::Object(members) => {
                out.push('{');
                for (index, (key, value)) in members.iter().enumerate() {
                    if index > 0 {
                        out.push(',');
                    }
                    write_text(key, out);
                    out.push(':');
                    value.write(out);
                }
                out.push('}');
            }
        }
    }
}

/// Write a string as a quoted JSON string, escaped one way.
fn write_text(text: &str, out: &mut String) {
    out.push('"');
    for character in text.chars() {
        match character {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            control if (control as u32) < 0x20 => {
                // The `u32` format of a `char` cannot fail to render.
                let _ = write!(out, "\\u{:04x}", control as u32);
            }
            other => out.push(other),
        }
    }
    out.push('"');
}

/// Why a piece of text is not canonical JSON.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum JsonError {
    /// A token started with a byte the grammar does not allow here.
    Unexpected {
        /// Byte offset of the offending token.
        offset: usize,
        /// What the grammar expected instead.
        expected: &'static str,
    },
    /// The text ended in the middle of a token.
    UnexpectedEnd {
        /// What the grammar expected.
        expected: &'static str,
    },
    /// A value ended before the end of the text.
    Trailing {
        /// Byte offset of the first unconsumed byte.
        offset: usize,
    },
    /// An object or array nested deeper than [`MAX_DEPTH`].
    Depth {
        /// The bound that was exceeded.
        limit: usize,
    },
    /// A number is not an integer in canonical form.
    Number {
        /// Byte offset of the number.
        offset: usize,
    },
    /// An escape sequence is not one the grammar allows.
    Escape {
        /// Byte offset of the backslash.
        offset: usize,
        /// The byte after it.
        byte: u8,
    },
    /// A `\u` escape is not a scalar value.
    Surrogate {
        /// Byte offset of the escape.
        offset: usize,
    },
    /// A raw control character appeared inside a string.
    Control {
        /// Byte offset of the character.
        offset: usize,
        /// The byte.
        byte: u8,
    },
    /// The decoded bytes are not UTF-8. Unreachable for a `&str` input; kept
    /// so the decoder has no panic path.
    Encoding {
        /// Byte offset where decoding stopped.
        offset: usize,
    },
}

impl fmt::Display for JsonError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            JsonError::Unexpected { offset, expected } => {
                write!(f, "byte {offset}: expected {expected}")
            }
            JsonError::UnexpectedEnd { expected } => {
                write!(f, "the text ended early: expected {expected}")
            }
            JsonError::Trailing { offset } => {
                write!(f, "byte {offset}: trailing text after the value")
            }
            JsonError::Depth { limit } => write!(f, "nesting deeper than {limit} levels"),
            JsonError::Number { offset } => {
                write!(f, "byte {offset}: a number must be a bare integer")
            }
            JsonError::Escape { offset, byte } => {
                write!(
                    f,
                    "byte {offset}: `\\{}` is not an escape",
                    char::from(*byte)
                )
            }
            JsonError::Surrogate { offset } => {
                write!(f, "byte {offset}: `\\u` escape is not a scalar value")
            }
            JsonError::Control { offset, byte } => {
                write!(f, "byte {offset}: raw control byte {byte:#04x} in a string")
            }
            JsonError::Encoding { offset } => {
                write!(f, "byte {offset}: the decoded string is not UTF-8")
            }
        }
    }
}

impl std::error::Error for JsonError {}

/// A recursive-descent parser over the canonical grammar.
struct Parser<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl Parser<'_> {
    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }

    fn bump(&mut self) {
        self.pos += 1;
    }

    fn skip_whitespace(&mut self) {
        while let Some(byte) = self.peek() {
            if matches!(byte, b' ' | b'\t' | b'\n' | b'\r') {
                self.bump();
            } else {
                return;
            }
        }
    }

    fn expect(&mut self, byte: u8, expected: &'static str) -> Result<(), JsonError> {
        match self.peek() {
            Some(found) if found == byte => {
                self.bump();
                Ok(())
            }
            Some(_) => Err(JsonError::Unexpected {
                offset: self.pos,
                expected,
            }),
            None => Err(JsonError::UnexpectedEnd { expected }),
        }
    }

    fn value(&mut self, depth: usize) -> Result<Json, JsonError> {
        if depth > MAX_DEPTH {
            return Err(JsonError::Depth { limit: MAX_DEPTH });
        }
        match self.peek() {
            Some(b'{') => self.object(depth),
            Some(b'[') => self.array(depth),
            Some(b'"') => Ok(Json::Text(self.string()?)),
            Some(b't') => self.literal("true", Json::Bool(true)),
            Some(b'f') => self.literal("false", Json::Bool(false)),
            Some(b'n') => self.literal("null", Json::Null),
            Some(byte) if byte == b'-' || byte.is_ascii_digit() => self.number(),
            Some(_) => Err(JsonError::Unexpected {
                offset: self.pos,
                expected: "a value",
            }),
            None => Err(JsonError::UnexpectedEnd {
                expected: "a value",
            }),
        }
    }

    fn literal(&mut self, word: &str, value: Json) -> Result<Json, JsonError> {
        if self.bytes[self.pos..].starts_with(word.as_bytes()) {
            self.pos += word.len();
            Ok(value)
        } else {
            Err(JsonError::Unexpected {
                offset: self.pos,
                expected: "a value",
            })
        }
    }

    fn object(&mut self, depth: usize) -> Result<Json, JsonError> {
        self.expect(b'{', "`{`")?;
        let mut members = BTreeMap::new();
        self.skip_whitespace();
        if self.peek() == Some(b'}') {
            self.bump();
            return Ok(Json::Object(members));
        }
        loop {
            self.skip_whitespace();
            let key = self.string()?;
            self.skip_whitespace();
            self.expect(b':', "`:`")?;
            self.skip_whitespace();
            let value = self.value(depth + 1)?;
            // A repeated key keeps the last value, which is what every JSON
            // reader in the world does. The writer never emits one.
            let _ = members.insert(key, value);
            self.skip_whitespace();
            match self.peek() {
                Some(b',') => self.bump(),
                Some(b'}') => {
                    self.bump();
                    return Ok(Json::Object(members));
                }
                Some(_) => {
                    return Err(JsonError::Unexpected {
                        offset: self.pos,
                        expected: "`,` or `}`",
                    });
                }
                None => {
                    return Err(JsonError::UnexpectedEnd {
                        expected: "`,` or `}`",
                    });
                }
            }
        }
    }

    fn array(&mut self, depth: usize) -> Result<Json, JsonError> {
        self.expect(b'[', "`[`")?;
        let mut items = Vec::new();
        self.skip_whitespace();
        if self.peek() == Some(b']') {
            self.bump();
            return Ok(Json::Array(items));
        }
        loop {
            self.skip_whitespace();
            items.push(self.value(depth + 1)?);
            self.skip_whitespace();
            match self.peek() {
                Some(b',') => self.bump(),
                Some(b']') => {
                    self.bump();
                    return Ok(Json::Array(items));
                }
                Some(_) => {
                    return Err(JsonError::Unexpected {
                        offset: self.pos,
                        expected: "`,` or `]`",
                    });
                }
                None => {
                    return Err(JsonError::UnexpectedEnd {
                        expected: "`,` or `]`",
                    });
                }
            }
        }
    }

    fn string(&mut self) -> Result<String, JsonError> {
        self.expect(b'"', "a string")?;
        let mut bytes: Vec<u8> = Vec::new();
        loop {
            let Some(byte) = self.peek() else {
                return Err(JsonError::UnexpectedEnd { expected: "`\"`" });
            };
            match byte {
                b'"' => {
                    self.bump();
                    break;
                }
                b'\\' => {
                    self.bump();
                    self.escape(&mut bytes)?;
                }
                control if control < 0x20 => {
                    return Err(JsonError::Control {
                        offset: self.pos,
                        byte: control,
                    });
                }
                other => {
                    bytes.push(other);
                    self.bump();
                }
            }
        }
        String::from_utf8(bytes).map_err(|_| JsonError::Encoding { offset: self.pos })
    }

    fn escape(&mut self, out: &mut Vec<u8>) -> Result<(), JsonError> {
        let Some(byte) = self.peek() else {
            return Err(JsonError::UnexpectedEnd {
                expected: "an escape character",
            });
        };
        let offset = self.pos;
        self.bump();
        match byte {
            b'"' => out.push(b'"'),
            b'\\' => out.push(b'\\'),
            b'/' => out.push(b'/'),
            b'b' => out.push(0x08),
            b'f' => out.push(0x0c),
            b'n' => out.push(b'\n'),
            b'r' => out.push(b'\r'),
            b't' => out.push(b'\t'),
            b'u' => {
                let unit = self.hex4()?;
                let scalar = if (0xd800..0xdc00).contains(&unit) {
                    self.expect(b'\\', "a low surrogate")?;
                    self.expect(b'u', "a low surrogate")?;
                    let low = self.hex4()?;
                    if !(0xdc00..0xe000).contains(&low) {
                        return Err(JsonError::Surrogate { offset });
                    }
                    let combined =
                        0x1_0000 + ((u32::from(unit) - 0xd800) << 10) + (u32::from(low) - 0xdc00);
                    char::from_u32(combined).ok_or(JsonError::Surrogate { offset })?
                } else {
                    char::from_u32(u32::from(unit)).ok_or(JsonError::Surrogate { offset })?
                };
                let mut buffer = [0u8; 4];
                out.extend_from_slice(scalar.encode_utf8(&mut buffer).as_bytes());
            }
            other => {
                return Err(JsonError::Escape {
                    offset,
                    byte: other,
                });
            }
        }
        Ok(())
    }

    fn hex4(&mut self) -> Result<u16, JsonError> {
        let mut value: u16 = 0;
        for _ in 0..4 {
            let Some(byte) = self.peek() else {
                return Err(JsonError::UnexpectedEnd {
                    expected: "four hex digits",
                });
            };
            let digit = char::from(byte).to_digit(16).ok_or(JsonError::Escape {
                offset: self.pos,
                byte,
            })?;
            value = (value << 4) | u16::try_from(digit).unwrap_or(0);
            self.bump();
        }
        Ok(value)
    }

    fn number(&mut self) -> Result<Json, JsonError> {
        let start = self.pos;
        if self.peek() == Some(b'-') {
            self.bump();
        }
        let digits = self.pos;
        while matches!(self.peek(), Some(byte) if byte.is_ascii_digit()) {
            self.bump();
        }
        if self.pos == digits {
            return Err(JsonError::Number { offset: start });
        }
        if self.pos - digits > 1 && self.bytes[digits] == b'0' {
            return Err(JsonError::Number { offset: start });
        }
        if matches!(self.peek(), Some(b'.' | b'e' | b'E')) {
            return Err(JsonError::Number { offset: start });
        }
        let text = std::str::from_utf8(&self.bytes[start..self.pos])
            .map_err(|_| JsonError::Number { offset: start })?;
        text.parse::<i128>()
            .map(Json::Int)
            .map_err(|_| JsonError::Number { offset: start })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn objects_render_with_sorted_members() {
        let one = Json::object([
            ("zebra", Json::int(1)),
            ("alpha", Json::int(2)),
            ("mid", Json::int(3)),
        ]);
        let other = Json::object([
            ("mid", Json::int(3)),
            ("alpha", Json::int(2)),
            ("zebra", Json::int(1)),
        ]);
        assert_eq!(one.to_text(), other.to_text());
        assert_eq!(one.to_text(), r#"{"alpha":2,"mid":3,"zebra":1}"#);
    }

    #[test]
    fn scalars_render_canonically() {
        assert_eq!(Json::Null.to_text(), "null");
        assert_eq!(Json::bool(true).to_text(), "true");
        assert_eq!(Json::bool(false).to_text(), "false");
        assert_eq!(Json::int(-17).to_text(), "-17");
        assert_eq!(Json::int(0).to_text(), "0");
        assert_eq!(Json::text("").to_text(), "\"\"");
    }

    #[test]
    fn strings_escape_the_five_ways_and_the_controls() {
        let rendered = Json::text("a\"b\\c\nd\re\tf\u{1}g").to_text();
        assert_eq!(rendered, r#""a\"b\\c\nd\re\tf\u0001g""#);
    }

    #[test]
    fn non_ascii_survives_a_round_trip_as_utf8() {
        // Written with escapes so the source file itself stays ASCII.
        let text = String::from("caf\u{e9} \u{4e16}\u{754c}");
        let json = Json::text(text.as_str());
        let rendered = json.to_text();
        assert_eq!(rendered, format!("\"{text}\""));
        let parsed = Json::parse(&rendered);
        assert_eq!(parsed, Ok(json));
    }

    #[test]
    fn a_unicode_escape_is_accepted_and_re_emitted_as_utf8() {
        let parsed = Json::parse(r#""caf\u00e9""#);
        assert_eq!(parsed, Ok(Json::text("caf\u{e9}")));
        // A surrogate pair is one scalar value.
        let parsed = Json::parse(r#""\ud83d\ude00""#);
        assert_eq!(parsed, Ok(Json::text("\u{1f600}")));
    }

    #[test]
    fn a_lone_surrogate_is_refused() {
        // A high surrogate with no low one after it is a syntax error.
        let parsed = Json::parse(r#""\ud83d""#);
        assert!(parsed.is_err(), "unexpected: {parsed:?}");
        // A high surrogate followed by another high one is a scalar error.
        let parsed = Json::parse(r#""\ud83d\ud83d""#);
        assert!(
            matches!(parsed, Err(JsonError::Surrogate { .. })),
            "unexpected: {parsed:?}"
        );
        // A lone low surrogate is not a scalar value.
        let parsed = Json::parse(r#""\udc00""#);
        assert!(
            matches!(parsed, Err(JsonError::Surrogate { .. })),
            "unexpected: {parsed:?}"
        );
    }

    #[test]
    fn nested_values_round_trip() {
        let value = Json::object([
            (
                "items",
                Json::Array(vec![
                    Json::int(1),
                    Json::text("two"),
                    Json::Null,
                    Json::object([("deep", Json::bool(true))]),
                ]),
            ),
            ("empty", Json::Array(Vec::new())),
            ("none", Json::object([])),
        ]);
        let rendered = value.to_text();
        assert_eq!(Json::parse(&rendered), Ok(value));
        assert_eq!(
            rendered,
            r#"{"empty":[],"items":[1,"two",null,{"deep":true}],"none":{}}"#
        );
    }

    #[test]
    fn whitespace_between_tokens_is_tolerated() {
        let parsed = Json::parse(" { \"a\" : [ 1 , 2 ] } ");
        assert_eq!(
            parsed,
            Ok(Json::object([(
                "a",
                Json::Array(vec![Json::int(1), Json::int(2)])
            )]))
        );
    }

    #[test]
    fn numbers_that_are_not_bare_integers_are_refused() {
        for text in ["1.5", "1e3", "01", "-", "1.0"] {
            let parsed = Json::parse(text);
            assert!(
                matches!(parsed, Err(JsonError::Number { .. })),
                "{text} should be refused, got {parsed:?}"
            );
        }
        // The leading-zero rule does not reject a bare zero.
        assert_eq!(Json::parse("0"), Ok(Json::int(0)));
        assert_eq!(Json::parse("-0"), Ok(Json::int(0)));
    }

    #[test]
    fn malformed_text_is_refused_rather_than_guessed() {
        for text in [
            "{",
            "}",
            "[1,]",
            "{\"a\"}",
            "{\"a\":}",
            "\"unterminated",
            "tru",
            "nul",
            "{} trailing",
            "\"raw\u{1}control\"",
        ] {
            assert!(Json::parse(text).is_err(), "{text:?} should be refused");
        }
    }

    #[test]
    fn nesting_beyond_the_bound_is_refused_instead_of_overflowing() {
        let deep = "[".repeat(MAX_DEPTH + 2) + &"]".repeat(MAX_DEPTH + 2);
        let parsed = Json::parse(&deep);
        assert!(
            matches!(parsed, Err(JsonError::Depth { .. })),
            "unexpected: {parsed:?}"
        );
        let allowed = "[".repeat(MAX_DEPTH) + &"]".repeat(MAX_DEPTH);
        assert!(Json::parse(&allowed).is_ok());
    }

    #[test]
    fn integers_wider_than_i64_round_trip() {
        let big = i128::from(u64::MAX);
        let rendered = Json::int(big).to_text();
        let parsed = Json::parse(&rendered);
        assert_eq!(parsed, Ok(Json::int(big)));
        assert_eq!(parsed.map(|value| value.as_u64()), Ok(Some(u64::MAX)));
    }

    #[test]
    fn a_negative_integer_is_not_a_count() {
        let parsed = Json::parse("-1");
        assert_eq!(
            parsed.map(|value| value.as_u64()),
            Ok(None),
            "a negative number must not be read as a count"
        );
    }

    #[test]
    fn accessors_answer_none_for_the_wrong_shape() {
        let value = Json::object([("a", Json::text("x"))]);
        assert_eq!(value.get("a").and_then(Json::as_text), Some("x"));
        assert_eq!(value.get("b"), None);
        assert_eq!(value.as_text(), None);
        assert_eq!(value.as_int(), None);
        assert_eq!(value.as_bool(), None);
        assert_eq!(Json::int(1).as_text(), None);
    }
}
