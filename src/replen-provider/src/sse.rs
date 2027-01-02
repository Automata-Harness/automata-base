//! The server-sent-events parser, which is the part that has to be paranoid.
//!
//! # Why this is not three `split('\n')` calls
//!
//! A `text/event-stream` body arrives in whatever pieces the network felt like
//! delivering. A `data:` line can straddle two reads, a chunk can end between
//! the `\r` and the `\n` of one terminator, and a provider may send nothing for
//! thirty seconds and then a comment to keep the connection alive. A parser
//! built on whole lines therefore works on every fixture and fails in
//! production, so this one is fed bytes and keeps whatever is not yet a line.
//!
//! # What it reports, and why it reports the boring parts
//!
//! [`SseEvent::Comment`] and [`SseEvent::Empty`] are events here even though a
//! strict reading of the format says nothing happened. They exist because the
//! quirk list in `SPEC.md` section 7.1 names "SSE keepalives and empty deltas"
//! as something the adapter must handle, and a fixture cannot prove the adapter
//! dropped something the parser never produced. The adapter drops both; the
//! test sees them arrive first.
//!
//! # What it deliberately does not do
//!
//! It does not know about `[DONE]`, about `choices`, or about any provider.
//! `[DONE]` is a payload like any other here, and the chat decoder recognises
//! it. That keeps the one piece of code that has to be exactly right free of
//! anything that changes when a provider changes.

use core::fmt;

use crate::replen_provider::error::Error;

/// One thing the stream said.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SseEvent {
    /// A `data:` payload, which is the event's value.
    Data(String),
    /// A comment line, which is a keepalive and nothing else.
    Comment,
    /// A blank line that dispatched nothing, which is a chunk boundary.
    Empty,
    /// An event with a name other than the default.
    Named {
        /// The name from the `event:` field.
        event: String,
        /// The payload.
        data: String,
    },
}

impl SseEvent {
    /// The payload, whatever kind of event carried it.
    #[must_use]
    pub fn data(&self) -> Option<&str> {
        match self {
            Self::Data(data) | Self::Named { data, .. } => Some(data),
            Self::Comment | Self::Empty => None,
        }
    }
}

impl fmt::Display for SseEvent {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Data(_) => formatter.write_str("a data event"),
            Self::Comment => formatter.write_str("a comment"),
            Self::Empty => formatter.write_str("an empty event"),
            Self::Named { event, .. } => write!(formatter, "an `{event}` event"),
        }
    }
}

/// An incremental `text/event-stream` parser.
///
/// Feed it bytes with [`SseParser::push`] and call [`SseParser::finish`] once,
/// at end of input. Every event the bytes completed is returned by the call
/// that completed it, in order, so a caller never buffers events itself.
///
/// Line endings may be `\n` or `\r\n`. A lone `\r` is not treated as a
/// terminator: it is legal in the format and no `OI`-compatible endpoint sends
/// one, and treating a stray carriage return inside a payload as a line break
/// would corrupt the one field that must not be corrupted.
#[derive(Clone, Debug, Default)]
pub struct SseParser {
    buffer: Vec<u8>,
    data: String,
    event: Option<String>,
}

impl SseParser {
    /// A parser that has seen nothing.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Feed bytes, returning every event they completed.
    ///
    /// # Errors
    ///
    /// [`Error::BadResponse`] when a completed line is not valid UTF-8.
    pub fn push(&mut self, bytes: &[u8]) -> Result<Vec<SseEvent>, Error> {
        self.buffer.extend_from_slice(bytes);
        let mut events = Vec::new();
        while let Some(position) = self.buffer.iter().position(|byte| *byte == b'\n') {
            let mut line: Vec<u8> = self.buffer.drain(..=position).collect();
            line.pop();
            if line.last() == Some(&b'\r') {
                line.pop();
            }
            if let Some(event) = self.line(&line)? {
                events.push(event);
            }
        }
        Ok(events)
    }

    /// End of input.
    ///
    /// Flushes a final line that arrived without a terminator, and an event
    /// that arrived without the blank line that would have dispatched it. Both
    /// are real: a stream that ends without `[DONE]` ends exactly like that.
    ///
    /// # Errors
    ///
    /// [`Error::BadResponse`] when the last unterminated line is not valid
    /// UTF-8.
    pub fn finish(&mut self) -> Result<Vec<SseEvent>, Error> {
        let mut events = Vec::new();
        if !self.buffer.is_empty() {
            let mut line = core::mem::take(&mut self.buffer);
            if line.last() == Some(&b'\r') {
                line.pop();
            }
            if let Some(event) = self.line(&line)? {
                events.push(event);
            }
        }
        if !self.data.is_empty() || self.event.is_some() {
            events.push(self.dispatch());
        }
        Ok(events)
    }

    /// Handle one complete line.
    fn line(&mut self, bytes: &[u8]) -> Result<Option<SseEvent>, Error> {
        if bytes.is_empty() {
            return Ok(Some(self.dispatch()));
        }
        if bytes.first() == Some(&b':') {
            return Ok(Some(SseEvent::Comment));
        }
        let text = core::str::from_utf8(bytes)
            .map_err(|_| Error::bad_response("an event-stream line is not valid UTF-8"))?;
        let (field, value) = match text.split_once(':') {
            Some((field, value)) => (field, value.strip_prefix(' ').unwrap_or(value)),
            None => (text, ""),
        };
        match field {
            "data" => {
                if !self.data.is_empty() {
                    self.data.push('\n');
                }
                self.data.push_str(value);
            }
            "event" => self.event = Some(value.to_owned()),
            // `id`, `retry`, and anything a provider invented: the payload is
            // what this parser is for, and a field it does not use is not an
            // error.
            _ => {}
        }
        Ok(None)
    }

    /// Dispatch whatever has accumulated.
    fn dispatch(&mut self) -> SseEvent {
        let event = self.event.take();
        let data = core::mem::take(&mut self.data);
        if data.is_empty() {
            return SseEvent::Empty;
        }
        match event.as_deref() {
            None | Some("message") => SseEvent::Data(data),
            Some(name) => SseEvent::Named {
                event: name.to_owned(),
                data,
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{SseEvent, SseParser};

    type Fallible = Result<(), Box<dyn std::error::Error>>;

    fn parse(body: &str) -> Result<Vec<SseEvent>, super::Error> {
        let mut parser = SseParser::new();
        let mut events = parser.push(body.as_bytes())?;
        events.extend(parser.finish()?);
        Ok(events)
    }

    fn payloads(events: &[SseEvent]) -> Vec<&str> {
        events.iter().filter_map(SseEvent::data).collect()
    }

    #[test]
    fn a_body_parses_into_its_payloads() -> Fallible {
        let events = parse("data: one\n\ndata: two\n\n")?;
        assert_eq!(payloads(&events), vec!["one", "two"]);
        Ok(())
    }

    #[test]
    fn a_payload_split_across_reads_is_one_payload() -> Fallible {
        // The case a line-based parser gets wrong: the split lands in the
        // middle of the `data:` keyword, of the payload, and between `\r` and
        // `\n`.
        let body = "data: {\"a\":1}\r\n\r\ndata: {\"b\":2}\r\n\r\n";
        for split in 1..body.len() {
            let mut parser = SseParser::new();
            let (head, tail) = body.split_at(split);
            let mut events = parser.push(head.as_bytes())?;
            events.extend(parser.push(tail.as_bytes())?);
            events.extend(parser.finish()?);
            assert_eq!(
                payloads(&events),
                vec!["{\"a\":1}", "{\"b\":2}"],
                "split at byte {split} lost a payload"
            );
        }
        Ok(())
    }

    #[test]
    fn a_body_delivered_one_byte_at_a_time_is_the_same_body() -> Fallible {
        let body = "data: alpha\n\ndata: beta\n\n";
        let mut parser = SseParser::new();
        let mut events = Vec::new();
        for byte in body.as_bytes() {
            events.extend(parser.push(&[*byte])?);
        }
        events.extend(parser.finish()?);
        assert_eq!(payloads(&events), vec!["alpha", "beta"]);
        Ok(())
    }

    #[test]
    fn a_comment_is_a_keepalive_and_not_a_payload() -> Fallible {
        let events = parse(": ping\n\ndata: real\n\n")?;
        assert_eq!(events.first(), Some(&SseEvent::Comment));
        assert_eq!(payloads(&events), vec!["real"]);
        Ok(())
    }

    #[test]
    fn a_blank_line_with_nothing_buffered_is_an_empty_event() -> Fallible {
        let events = parse("\n\n\ndata: real\n\n")?;
        assert_eq!(
            events.iter().filter(|e| **e == SseEvent::Empty).count(),
            3,
            "three blank lines with nothing buffered: {events:?}"
        );
        assert_eq!(payloads(&events), vec!["real"]);
        Ok(())
    }

    #[test]
    fn a_data_field_with_no_value_is_an_empty_event() -> Fallible {
        let events = parse("data:\n\ndata: real\n\n")?;
        assert_eq!(events.first(), Some(&SseEvent::Empty));
        assert_eq!(payloads(&events), vec!["real"]);
        Ok(())
    }

    #[test]
    fn two_data_lines_are_one_payload_joined_by_a_newline() -> Fallible {
        let events = parse("data: {\"a\":\ndata: 1}\n\n")?;
        assert_eq!(payloads(&events), vec!["{\"a\":\n1}"]);
        Ok(())
    }

    #[test]
    fn an_event_with_a_name_is_not_a_default_event() -> Fallible {
        let events = parse("event: ping\ndata: {}\n\n")?;
        assert_eq!(
            events,
            vec![SseEvent::Named {
                event: String::from("ping"),
                data: String::from("{}"),
            }]
        );
        Ok(())
    }

    #[test]
    fn a_field_with_no_colon_is_a_field_with_an_empty_value() -> Fallible {
        // `retry` and `id` are not payload, and a bare `data` is an empty
        // payload, which is the same shape as `data:`.
        let events = parse("id\ndata\ndata: real\n\n")?;
        assert_eq!(payloads(&events), vec!["real"]);
        Ok(())
    }

    #[test]
    fn a_stream_that_ends_without_a_blank_line_still_delivers() -> Fallible {
        // The `[DONE]`-less ending: the last payload arrived and the connection
        // closed, with no terminator after it.
        let events = parse("data: {\"a\":1}\n\ndata: {\"b\":2}")?;
        assert_eq!(payloads(&events), vec!["{\"a\":1}", "{\"b\":2}"]);
        Ok(())
    }

    #[test]
    fn a_stream_that_ends_inside_a_line_still_delivers_what_completed() -> Fallible {
        let mut parser = SseParser::new();
        let events = parser.push(b"data: whole\n\ndata: half")?;
        assert_eq!(payloads(&events), vec!["whole"]);
        let rest = parser.finish()?;
        assert_eq!(payloads(&rest), vec!["half"]);
        Ok(())
    }

    #[test]
    fn a_line_that_is_not_utf8_is_a_bad_response() -> Fallible {
        let mut parser = SseParser::new();
        let error = parser.push(b"data: \xff\xfe\n\n").err();
        assert!(
            matches!(error, Some(super::Error::BadResponse { .. })),
            "unexpected: {error:?}"
        );
        Ok(())
    }

    #[test]
    fn the_done_sentinel_is_a_payload_here() -> Fallible {
        // The parser has no opinion about it; the decoder recognises it.
        let events = parse("data: [DONE]\n\n")?;
        assert_eq!(payloads(&events), vec!["[DONE]"]);
        Ok(())
    }

    #[test]
    fn finishing_twice_dispatches_nothing_the_second_time() -> Fallible {
        let mut parser = SseParser::new();
        let first = parser.push(b"data: one")?;
        assert_eq!(first, []);
        assert_eq!(payloads(&parser.finish()?), vec!["one"]);
        assert_eq!(parser.finish()?, []);
        Ok(())
    }
}
