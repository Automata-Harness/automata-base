//! One frame per line, bounded in both directions.
//!
//! `automata-proto` states the same two rules for the daemon protocol
//! (`crates/automata-proto/src/frame.rs`): a frame is one newline-terminated line of
//! UTF-8 with no literal newline in it, and a frame is bounded before the
//! allocation grows. They are the same rules because they are the same shape -
//! newline-delimited JSON-RPC - and they are written twice because the two
//! protocols are two protocols: the daemon's is this tree's own and MCP's is the
//! specification's, and `automata-mcp` does not declare `automata-proto` as a dependency
//! (its census row has none), so the daemon's framer is not reachable from here.
//!
//! # Why a newline and not `Content-Length`
//!
//! MCP's stdio transport says messages are newline-delimited and must not
//! contain an embedded newline. A `Content-Length` header would be a second way
//! to find a message boundary, and a transport with two framings has a
//! smuggling bug in the disagreement between them.
//!
//! # Why the cap is checked before the allocation
//!
//! A peer that never sends a newline would otherwise cost one message's worth of
//! memory per byte it sends. The reader takes at most `limit + 1` bytes, so a
//! hostile or broken server costs one frame's worth of memory and then a typed
//! refusal.

use std::io::{BufRead, Read, Write};

/// The default maximum frame size for an MCP transport: four mebibytes.
///
/// Larger than the daemon protocol's mebibyte, because a `tools/call` result
/// carries a tool's answer rather than a control message, and a result that
/// outgrows this belongs in an artifact with a path and a digest.
pub const MAX_LINE_BYTES: usize = 4 * (1 << 20);

/// Why a line could not be read or written.
#[derive(Debug)]
pub enum LineError {
    /// The frame is longer than the limit the reader was given.
    TooLong {
        /// The limit.
        limit: usize,
    },
    /// The bytes are not UTF-8.
    NotUtf8,
    /// The writer was asked for a frame carrying a newline.
    EmbeddedNewline,
    /// The transport failed.
    Io(std::io::Error),
}

impl From<std::io::Error> for LineError {
    fn from(error: std::io::Error) -> Self {
        Self::Io(error)
    }
}

impl std::fmt::Display for LineError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::TooLong { limit } => write!(f, "the frame is longer than {limit} bytes"),
            Self::NotUtf8 => f.write_str("the frame is not UTF-8"),
            Self::EmbeddedNewline => f.write_str("the frame carries a newline"),
            Self::Io(error) => write!(f, "the transport failed: {error}"),
        }
    }
}

impl std::error::Error for LineError {}

/// Read one frame, or `None` at end of stream.
///
/// The trailing `\n` is removed, and a `\r` before it is removed too, so a
/// server that writes CRLF (a Windows server, or a shell script) frames the same
/// way as one that writes LF.
///
/// # Errors
///
/// Returns [`LineError::TooLong`] when the frame exceeds `limit` bytes,
/// [`LineError::NotUtf8`] when the bytes are not UTF-8, and [`LineError::Io`]
/// when the stream fails. A stream that ends mid-frame is an [`LineError::Io`]
/// with `UnexpectedEof`: half a message is not a message.
pub fn read_line(reader: &mut impl BufRead, limit: usize) -> Result<Option<String>, LineError> {
    let mut buffer = Vec::new();
    let read = reader
        .by_ref()
        .take(limit as u64 + 1)
        .read_until(b'\n', &mut buffer)?;
    if read == 0 {
        return Ok(None);
    }
    if buffer.len() > limit {
        return Err(LineError::TooLong { limit });
    }
    if buffer.last() != Some(&b'\n') {
        return Err(LineError::Io(std::io::Error::new(
            std::io::ErrorKind::UnexpectedEof,
            "the stream ended in the middle of a frame",
        )));
    }
    buffer.pop();
    if buffer.last() == Some(&b'\r') {
        buffer.pop();
    }
    String::from_utf8(buffer)
        .map(Some)
        .map_err(|_| LineError::NotUtf8)
}

/// Write one frame, followed by its newline, and flush.
///
/// # Errors
///
/// Returns [`LineError::EmbeddedNewline`] when the text carries a literal `\n`
/// or `\r` - a frame that could contain a newline could be split across two
/// messages by a peer that reads lines - and [`LineError::Io`] when the write
/// fails.
pub fn write_line(writer: &mut impl Write, text: &str) -> Result<(), LineError> {
    if text.contains('\n') || text.contains('\r') {
        return Err(LineError::EmbeddedNewline);
    }
    writer.write_all(text.as_bytes())?;
    writer.write_all(b"\n")?;
    writer.flush()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{LineError, read_line, write_line};

    #[test]
    fn a_frame_is_one_line_and_the_crlf_form_reads_the_same()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut lf = std::io::Cursor::new(b"{\"a\":1}\n".to_vec());
        assert_eq!(read_line(&mut lf, 64)?.as_deref(), Some("{\"a\":1}"));
        let mut crlf = std::io::Cursor::new(b"{\"a\":1}\r\n".to_vec());
        assert_eq!(read_line(&mut crlf, 64)?.as_deref(), Some("{\"a\":1}"));
        assert_eq!(read_line(&mut crlf, 64)?, None);
        Ok(())
    }

    #[test]
    fn a_frame_past_the_limit_is_refused_before_it_is_read() {
        let mut long = std::io::Cursor::new(vec![b'x'; 128]);
        assert!(matches!(
            read_line(&mut long, 64),
            Err(LineError::TooLong { limit: 64 })
        ));
    }

    #[test]
    fn a_writer_refuses_a_frame_with_a_newline_in_it() {
        let mut out = Vec::new();
        assert!(matches!(
            write_line(&mut out, "a\nb"),
            Err(LineError::EmbeddedNewline)
        ));
        assert_eq!(out, Vec::<u8>::new());
    }
}
