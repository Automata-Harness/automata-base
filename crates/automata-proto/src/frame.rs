//! Newline-delimited framing.
//!
//! One frame is one JSON-RPC message, one line, `\n` terminated, UTF-8. No
//! `Content-Length` header: a shell client and a terminal client both read a
//! line without a parser dependency, and a frame that cannot contain a newline
//! cannot be smuggled across a message boundary.
//!
//! Two rules hold in both directions, and each has a test:
//!
//! - a frame never contains a literal `\n` or `\r`; the writer refuses one and
//!   the reader splits on `\n`, so a JSON string with a newline in it travels
//!   escaped (`\n`, two bytes) and arrives intact;
//! - a frame is bounded. Reading is capped before the allocation grows, so a
//!   peer that never sends a newline costs one frame's worth of memory and then
//!   a typed refusal, not an out-of-memory.

use std::io::{self, BufRead, Read, Write};

/// The default maximum frame size: one mebibyte.
///
/// A prompt with a pasted file can be large, but an event is a notification and
/// bytes belong in an artifact with a path and a digest, so a mebibyte is
/// generous for a control channel.
pub const MAX_FRAME_BYTES: usize = 1 << 20;

/// Why a frame could not be read or written.
#[derive(Debug)]
pub enum FrameError {
    /// The frame is longer than the configured maximum.
    TooLong {
        /// The maximum the reader was given.
        limit: usize,
    },
    /// The bytes are not UTF-8.
    NotUtf8 {
        /// The offset of the first invalid byte.
        offset: usize,
    },
    /// The message could not be encoded.
    Encode(serde_json::Error),
    /// The transport failed.
    Io(io::Error),
}

impl FrameError {
    /// The offset of the first invalid byte, when that is why it failed.
    #[must_use]
    pub fn offset(&self) -> Option<usize> {
        match self {
            FrameError::NotUtf8 { offset } => Some(*offset),
            _ => None,
        }
    }

    /// Whether the transport itself failed, as opposed to the bytes.
    #[must_use]
    pub fn is_io(&self) -> bool {
        matches!(self, FrameError::Io(_))
    }
}

impl core::fmt::Display for FrameError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            FrameError::TooLong { limit } => write!(f, "frame longer than {limit} bytes"),
            FrameError::NotUtf8 { offset } => {
                write!(f, "frame is not UTF-8: invalid byte at offset {offset}")
            }
            FrameError::Encode(error) => write!(f, "frame could not be encoded: {error}"),
            FrameError::Io(error) => write!(f, "transport failed: {error}"),
        }
    }
}

impl std::error::Error for FrameError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            FrameError::Encode(error) => Some(error),
            FrameError::Io(error) => Some(error),
            FrameError::TooLong { .. } | FrameError::NotUtf8 { .. } => None,
        }
    }
}

impl From<io::Error> for FrameError {
    fn from(error: io::Error) -> Self {
        FrameError::Io(error)
    }
}

/// Read one frame, or `None` at end of stream.
///
/// The returned text never contains a newline and is valid UTF-8. The read is
/// capped at `limit + 1` bytes, so a peer that never terminates a line is
/// refused instead of buffered.
///
/// # Errors
///
/// Returns [`FrameError::TooLong`] when the line is longer than `limit` and
/// unterminated, [`FrameError::NotUtf8`] when the bytes are not UTF-8, and
/// [`FrameError::Io`] when the transport fails.
pub fn read_frame<R: BufRead>(reader: &mut R, limit: usize) -> Result<Option<String>, FrameError> {
    let mut bytes = Vec::new();
    // `Take` bounds the allocation: at most one byte past the limit is read, and
    // that byte is only there to tell "exactly at the limit" from "over it".
    let mut limited = Read::take(&mut *reader, limit as u64 + 1);
    let read = limited.read_until(b'\n', &mut bytes)?;
    if read == 0 {
        return Ok(None);
    }
    let terminated = bytes.last() == Some(&b'\n');
    if terminated {
        bytes.pop();
        // A peer that writes CRLF is tolerated: the `\r` is framing, not text.
        if bytes.last() == Some(&b'\r') {
            bytes.pop();
        }
    } else if bytes.len() > limit {
        return Err(FrameError::TooLong { limit });
    }
    let text = core::str::from_utf8(&bytes).map_err(|error| FrameError::NotUtf8 {
        offset: error.valid_up_to(),
    })?;
    Ok(Some(text.to_owned()))
}

/// Write one frame and flush it.
///
/// A frame that already contains a newline is refused rather than escaped: the
/// caller is expected to hand over a serialized message, and a raw newline in
/// one means the message was built by hand.
///
/// # Errors
///
/// Returns [`FrameError::Io`] with [`io::ErrorKind::InvalidInput`] when `frame`
/// contains a newline or a carriage return, and [`FrameError::Io`] when the
/// transport fails.
pub fn write_frame<W: Write>(writer: &mut W, frame: &str) -> Result<(), FrameError> {
    if frame.contains(['\n', '\r']) {
        return Err(FrameError::Io(io::Error::new(
            io::ErrorKind::InvalidInput,
            "a frame may not contain a literal newline",
        )));
    }
    // One buffer, one write. Writing the frame and then its newline is two
    // syscalls with a window between them: a peer that has already refused and
    // closed makes the second one fail with `EPIPE`, so the sender sees a
    // failure for a frame it had in fact delivered. One `write_all` also means
    // two frames from two writers cannot interleave on a shared descriptor.
    let mut terminated = Vec::with_capacity(frame.len() + 1);
    terminated.extend_from_slice(frame.as_bytes());
    terminated.push(b'\n');
    writer.write_all(&terminated)?;
    writer.flush()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frames_round_trip_one_line_at_a_time() -> Result<(), FrameError> {
        let mut buffer: Vec<u8> = Vec::new();
        write_frame(&mut buffer, r#"{"jsonrpc":"2.0","id":1,"method":"hello"}"#)?;
        write_frame(
            &mut buffer,
            r#"{"jsonrpc":"2.0","id":2,"method":"subscribe"}"#,
        )?;
        let mut reader = buffer.as_slice();
        assert_eq!(
            read_frame(&mut reader, MAX_FRAME_BYTES)?.as_deref(),
            Some(r#"{"jsonrpc":"2.0","id":1,"method":"hello"}"#)
        );
        assert_eq!(
            read_frame(&mut reader, MAX_FRAME_BYTES)?.as_deref(),
            Some(r#"{"jsonrpc":"2.0","id":2,"method":"subscribe"}"#)
        );
        assert_eq!(read_frame(&mut reader, MAX_FRAME_BYTES)?, None);
        Ok(())
    }

    #[test]
    fn a_payload_with_a_newline_in_it_never_puts_a_newline_in_the_frame() -> Result<(), FrameError>
    {
        let value = serde_json::json!({"text": "first\nsecond\rthird"});
        let frame = serde_json::to_string(&value).map_err(FrameError::Encode)?;
        assert!(
            !frame.as_bytes().contains(&b'\n'),
            "the frame carries a literal newline: {frame}"
        );
        assert!(
            !frame.as_bytes().contains(&b'\r'),
            "the frame carries a literal carriage return: {frame}"
        );
        let mut buffer: Vec<u8> = Vec::new();
        write_frame(&mut buffer, &frame)?;
        let mut expected = frame.clone().into_bytes();
        expected.push(b'\n');
        assert_eq!(buffer, expected, "a frame is its bytes and one newline");
        let mut reader = buffer.as_slice();
        let read = read_frame(&mut reader, MAX_FRAME_BYTES).ok().flatten();
        assert_eq!(read.as_deref(), Some(frame.as_str()));
        Ok(())
    }

    #[test]
    fn a_frame_and_its_newline_go_out_in_one_write() -> Result<(), FrameError> {
        // A writer that counts calls, so the property is asserted rather than
        // assumed: two calls leave a window in which the peer can close and make
        // the second one fail, for a frame that had already been delivered.
        struct Counting {
            calls: usize,
            bytes: Vec<u8>,
        }
        impl Write for Counting {
            fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
                self.calls += 1;
                self.bytes.extend_from_slice(buf);
                Ok(buf.len())
            }
            fn flush(&mut self) -> io::Result<()> {
                Ok(())
            }
        }
        let mut writer = Counting {
            calls: 0,
            bytes: Vec::new(),
        };
        write_frame(&mut writer, r#"{"a":1}"#)?;
        assert_eq!(writer.calls, 1, "a frame is one write, not two");
        assert_eq!(writer.bytes, b"{\"a\":1}\n");
        Ok(())
    }

    #[test]
    fn writing_a_frame_with_a_literal_newline_is_refused() {
        let mut buffer: Vec<u8> = Vec::new();
        let error = write_frame(&mut buffer, "{\"a\":1}\n{\"b\":2}");
        assert!(matches!(
            error,
            Err(FrameError::Io(ref io)) if io.kind() == io::ErrorKind::InvalidInput
        ));
        assert!(buffer.is_empty(), "a refused frame must write nothing");
    }

    #[test]
    fn a_frame_over_the_limit_is_refused_without_buffering_it() {
        let mut bytes = vec![b'a'; 64];
        bytes.push(b'\n');
        let mut reader = bytes.as_slice();
        let error = read_frame(&mut reader, 16);
        assert!(matches!(error, Err(FrameError::TooLong { limit: 16 })));
    }

    #[test]
    fn a_frame_exactly_at_the_limit_is_accepted() {
        let mut bytes = vec![b'a'; 16];
        bytes.push(b'\n');
        let mut reader = bytes.as_slice();
        let frame = read_frame(&mut reader, 16).ok().flatten();
        assert_eq!(frame.map(|text| text.len()), Some(16));
    }

    #[test]
    fn a_frame_that_is_not_utf8_names_the_offset() {
        let bytes: Vec<u8> = vec![b'{', 0xff, b'}', b'\n'];
        let mut reader = bytes.as_slice();
        let error = read_frame(&mut reader, MAX_FRAME_BYTES);
        assert_eq!(error.err().and_then(|error| error.offset()), Some(1));
    }

    #[test]
    fn a_crlf_terminator_is_framing_not_text() -> Result<(), FrameError> {
        let bytes: &[u8] = b"{\"a\":1}\r\n";
        let mut reader = bytes;
        assert_eq!(
            read_frame(&mut reader, MAX_FRAME_BYTES)?.as_deref(),
            Some(r#"{"a":1}"#)
        );
        Ok(())
    }

    #[test]
    fn an_empty_line_is_a_frame_and_not_an_end_of_stream() -> Result<(), FrameError> {
        let bytes: &[u8] = b"\n{\"a\":1}\n";
        let mut reader = bytes;
        assert_eq!(
            read_frame(&mut reader, MAX_FRAME_BYTES)?.as_deref(),
            Some("")
        );
        assert!(read_frame(&mut reader, MAX_FRAME_BYTES)?.is_some());
        Ok(())
    }
}
